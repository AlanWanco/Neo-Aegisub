use super::*;
use anyhow::Context as _;

const BRIDGE_POOL_LIMIT: usize = 6;

#[derive(Clone)]
pub(super) struct Bridge {
    endpoint: String,
    token: String,
    pool: Arc<Mutex<Vec<TcpStream>>>,
    pub(super) poll_wake: PollWake,
}

const MAX_AUDIO_HEADER_BYTES: usize = 64 * 1024;
/// Largest frame body accepted from the host: 8192 x 8192 BGRA8.
pub(super) const MAX_VIDEO_FRAME_BYTES: usize = 8192 * 8192 * 4;

impl Bridge {
    pub(super) fn new(endpoint: String, token: String) -> Self {
        Self {
            endpoint,
            token,
            pool: Arc::new(Mutex::new(Vec::new())),
            poll_wake: PollWake::default(),
        }
    }

    /// Borrows a persistent TCP connection from the pool or opens a new one
    /// with `TCP_NODELAY` enabled so small interactive requests never wait on
    /// Nagle / delayed ACK.
    async fn checkout(&self) -> Result<(TcpStream, bool)> {
        if let Some(stream) = self
            .pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
        {
            return Ok((stream, true));
        }
        let address: SocketAddr = self
            .endpoint
            .parse()
            .context("invalid local bridge endpoint")?;
        let stream = TcpStream::connect(address)
            .await
            .context("Neo Aegisub bridge is unavailable")?;
        let _ = stream.set_nodelay(true);
        Ok((stream, false))
    }

    fn checkin(&self, stream: TcpStream) {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < BRIDGE_POOL_LIMIT {
            pool.push(stream);
        }
    }

    fn encode_request(&self, mut body: Value) -> Result<Vec<u8>> {
        body["token"] = Value::String(self.token.clone());
        body["keep_alive"] = Value::Bool(true);
        let mut bytes = serde_json::to_vec(&body)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    pub(super) async fn call(&self, body: Value) -> Result<Value> {
        let bytes = self.encode_request(body)?;
        for attempt in 0..2 {
            let (mut stream, reused) = self.checkout().await?;
            if let Err(error) = stream.write_all(&bytes).await {
                if reused && attempt == 0 {
                    continue;
                }
                return Err(error).context("could not write to Neo Aegisub bridge");
            }
            let mut response = Vec::new();
            let mut chunk = [0u8; 65536];
            let mut read_error = None;
            loop {
                match stream.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(read) => {
                        response.extend_from_slice(&chunk[..read]);
                        if response.last() == Some(&b'\n') {
                            break;
                        }
                    }
                    Err(error) => {
                        read_error = Some(error);
                        break;
                    }
                }
            }
            if let Some(error) = read_error {
                if reused && attempt == 0 && response.is_empty() {
                    continue;
                }
                return Err(error).context("could not read Neo Aegisub bridge response");
            }
            if response.is_empty() && reused && attempt == 0 {
                continue;
            }
            let clean_eof_free = response.ends_with(b"\n")
                && response.iter().position(|&b| b == b'\n') == Some(response.len() - 1);
            let value: Value =
                serde_json::from_slice(&response).context("invalid Neo Aegisub bridge response")?;
            let ok = value.get("ok").and_then(Value::as_bool) != Some(false);
            if clean_eof_free && ok {
                self.checkin(stream);
            }
            if !ok {
                return Err(anyhow!(
                    value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Neo Aegisub command failed")
                        .to_owned()
                ));
            }
            return Ok(value);
        }
        Err(anyhow!("Neo Aegisub bridge closed unexpectedly"))
    }

    /// Sends a request answered by one JSON header line followed by exactly
    /// `byte_length` raw bytes. The header is read up to its newline and the
    /// body by its declared length, since the pixels may contain newline bytes.
    /// An `ok:false` reply carries no body.
    pub(super) async fn raw_call(&self, body: Value, max_body: usize) -> Result<(Value, Vec<u8>)> {
        let bytes = self.encode_request(body)?;
        for attempt in 0..2 {
            let (mut stream, reused) = self.checkout().await?;
            if let Err(error) = stream.write_all(&bytes).await {
                if reused && attempt == 0 {
                    continue;
                }
                return Err(error).context("could not write to Neo Aegisub bridge");
            }
            let mut received = Vec::new();
            let mut chunk = [0u8; 65536];
            let mut retry = false;
            let header_end = loop {
                if let Some(position) = received.iter().position(|byte| *byte == b'\n') {
                    break position;
                }
                if received.len() > MAX_AUDIO_HEADER_BYTES {
                    return Err(anyhow!(
                        "bridge reply header exceeds {MAX_AUDIO_HEADER_BYTES} bytes"
                    ));
                }
                match stream.read(&mut chunk).await {
                    Ok(0) => {
                        if reused && attempt == 0 && received.is_empty() {
                            retry = true;
                            break 0;
                        }
                        return Err(anyhow!(
                            "Neo Aegisub bridge closed before the reply header ended"
                        ));
                    }
                    Ok(read) => received.extend_from_slice(&chunk[..read]),
                    Err(error) => {
                        if reused && attempt == 0 && received.is_empty() {
                            retry = true;
                            break 0;
                        }
                        return Err(error).context("could not read Neo Aegisub bridge response");
                    }
                }
            };
            if retry {
                continue;
            }
            let header: Value = serde_json::from_slice(&received[..header_end])
                .context("invalid Neo Aegisub bridge response")?;
            if header.get("ok").and_then(Value::as_bool) == Some(false) {
                return Err(anyhow!(
                    header
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Neo Aegisub command failed")
                        .to_owned()
                ));
            }
            let length = header
                .get("byte_length")
                .and_then(Value::as_u64)
                .context("bridge reply has no byte_length")? as usize;
            if length > max_body {
                return Err(anyhow!(
                    "bridge reply body of {length} bytes exceeds {max_body}"
                ));
            }
            // Bytes that arrived with the header are the start of the body.
            let mut body = received.split_off(header_end + 1);
            if body.len() > length {
                return Err(anyhow!(
                    "bridge sent {} bytes after its header, expected {length}",
                    body.len()
                ));
            }
            let have = body.len();
            body.resize(length, 0);
            stream
                .read_exact(&mut body[have..])
                .await
                .context("Neo Aegisub bridge closed before the body ended")?;
            self.checkin(stream);
            return Ok((header, body));
        }
        Err(anyhow!("Neo Aegisub bridge closed unexpectedly"))
    }

    /// Requests one audio waveform or spectrum bitmap.
    pub(super) async fn audio_render(&self, body: Value) -> Result<(AudioImage, Vec<u8>)> {
        let most = audio_panel::TILE_MAX_WIDTH as usize * audio_panel::TILE_MAX_HEIGHT as usize * 4;
        let (header, pixels) = self.raw_call(body, most).await?;
        let reply: AudioImage = serde_json::from_value(header).context("invalid audio display")?;
        let length = reply.body_length()?;
        if pixels.len() != length {
            return Err(anyhow!(
                "audio render sent {} bytes, expected {length}",
                pixels.len()
            ));
        }
        Ok((reply, pixels))
    }

    /// Requests the renderer's subtitles as a bitmap for the native overlay
    /// above mpv. `since` is the serial already uploaded; the host then answers
    /// with an empty body.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) async fn subtitle_layer(&self, since: i64) -> Result<(SubtitleBitmap, Vec<u8>)> {
        // A 4K frame is 33 MB; the crop is bounded by it.
        let most = 128 * 1024 * 1024;
        let (header, pixels) =
            self.raw_call(json!({"op": "subtitle_layer", "since": since}), most)
                .await?;
        let reply: SubtitleBitmap =
            serde_json::from_value(header).context("invalid subtitle bitmap")?;
        if pixels.len() as i64 != reply.byte_length {
            return Err(anyhow!(
                "subtitle bitmap sent {} bytes, expected {}",
                pixels.len(),
                reply.byte_length
            ));
        }
        Ok((reply, pixels))
    }

    /// Requests the newest video frame. `since` is the serial of the frame the
    /// caller already holds; the host then answers with an empty body.
    pub(super) async fn video_frame(&self, since: i64, raw: bool) -> Result<(VideoFrameHead, Vec<u8>)> {
        let (header, pixels) = self
            .raw_call(
                json!({"op": "video_frame", "since": since, "variant": if raw { "raw_preview" } else { "display" }}),
                MAX_VIDEO_FRAME_BYTES,
            )
            .await?;
        let head: VideoFrameHead =
            serde_json::from_value(header).context("invalid video frame header")?;
        if head.pixel_format != "bgra8" {
            return Err(anyhow!(
                "unsupported video pixel format {}",
                head.pixel_format
            ));
        }
        if pixels.len() != head.width as usize * head.height as usize * 4 {
            return Err(anyhow!(
                "video frame body of {} bytes does not match {}x{}",
                pixels.len(),
                head.width,
                head.height
            ));
        }
        Ok((head, pixels))
    }

    pub(super) async fn snapshot(&self) -> Result<Snapshot> {
        let value = self.call(json!({"op": "snapshot"})).await?;
        serde_json::from_value(value).context("invalid document snapshot")
    }

    pub(super) async fn playback(&self) -> Result<PlaybackSnapshot> {
        let value = self.call(json!({"op": "playback"})).await?;
        serde_json::from_value(value).context("invalid playback snapshot")
    }

    /// Writes the current subtitles to a host-owned temporary ASS file for mpv.
    /// Returns its path and the document revision it holds.
    pub(super) async fn native_subtitles(&self) -> Result<(String, u64)> {
        let value = self.call(json!({"op": "native_subtitles"})).await?;
        let path = value
            .get("path")
            .and_then(Value::as_str)
            .context("bridge reply has no subtitle path")?
            .to_owned();
        let revision = value
            .get("revision")
            .and_then(Value::as_u64)
            .context("bridge reply has no subtitle revision")?;
        Ok((path, revision))
    }
}
