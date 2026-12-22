use super::*;
use anyhow::Context as _;

impl Workspace {
    pub(super) fn show_video_window(&mut self, cx: &mut Context<Self>) {
        if self.detached == Some(Panel::Video) {
            return;
        }
        match focus_or_open_panel_window(cx, self.bridge.clone(), Panel::Video) {
            Ok(_) => {
                self.video_popped = true;
                self.status = "视频画面已在独立窗口".to_owned();
            }
            Err(error) => {
                self.video_popped = false;
                self.status = format!("无法打开视频窗口：{error}");
            }
        }
        cx.notify();
    }

    pub(super) fn sync_video_to_audio_time(
        &mut self,
        time_ms: i64,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.snapshot.video || self.timeline.dragging {
            return;
        }
        let target = time_ms.max(0);
        if !force
            && self
                .audio_video_sync_last_ms
                .is_some_and(|last| (target - last).abs() < 15)
        {
            return;
        }
        if self.audio_video_sync_inflight {
            self.audio_video_sync_pending = Some(target);
            return;
        }
        self.audio_video_sync_inflight = true;
        self.audio_video_sync_last_ms = Some(target);
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            invoke_weak(&bridge, &weak, cx, json!({"op":"seek", "time_ms":target})).await;
            let _ = weak.update(cx, |view, cx| {
                view.audio_video_sync_inflight = false;
                if let Some(next) = view.audio_video_sync_pending.take() {
                    if view.video_audio_sync && view.snapshot.video && !view.snapshot.playing {
                        view.sync_video_to_audio_time(next, true, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn flush_video_seek(&mut self, cx: &mut Context<Self>) {
        // One seek at a time. A seek restarts the decoder at the previous
        // keyframe, so issuing the next one while the last is still running
        // throws that work away. The newest position waits in `pending_frame`
        // and is flushed when the current seek returns.
        if self.timeline.seeking || !self.snapshot.video {
            return;
        }
        let Some(frame) = self.timeline.pending_frame.take() else {
            if !self.timeline.dragging && std::mem::take(&mut self.timeline.resume_after_drag) {
                self.invoke(json!({"op":"command", "name":"video/play"}), cx);
            }
            return;
        };
        self.timeline.seeking = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            invoke_weak(&bridge, &weak, cx, json!({"op":"seek", "frame":frame})).await;
            let _ = weak.update(cx, |view, cx| {
                view.timeline.seeking = false;
                view.flush_video_seek(cx);
            });
        })
        .detach();
    }

    pub(super) fn select_visual_tool(
        &mut self,
        mode: &'static str,
        subtool: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = Panel::Visual;
        self.visual.view_tool = ViewTool::Edit;
        self.video_view.pan_drag = None;
        self.visual.tool = mode;
        if let Some(subtool) = subtool {
            self.visual.subtool = subtool;
        }
        self.visual.bounds.replace(gpui_kit::Bounds::default());
        self.visual
            .canvas_bounds
            .replace(gpui_kit::Bounds::default());
        self.visual.queue.clear();
        self.visual.commands.clear();
        self.visual.drawn = None;
        self.visual.dragging = false;
        cx.notify();
    }

    pub(super) fn select_view_tool(&mut self, tool: ViewTool, cx: &mut Context<Self>) {
        self.visual.queue.clear();
        if self.visual.dragging {
            self.queue_visual(json!({"action":"cancel"}), cx);
        }
        self.visual.view_tool = tool;
        self.visual.dragging = false;
        self.visual.commands.clear();
        self.visual.drawn = None;
        self.video_view.pan_drag = None;
        cx.notify();
    }

    /// A `video/tool/*` command switches the host tool without this panel
    /// hearing about it, and the next request would switch it straight back.
    /// On the visual page the tool is reselected as a toolbar click would be;
    /// elsewhere it is only remembered for the next visit.
    pub(super) fn follow_visual_command(
        &mut self,
        tool: &'static str,
        subtool: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.active_panel == Panel::Visual {
            self.select_visual_tool(tool, subtool, cx);
            return;
        }
        self.visual.tool = tool;
        if let Some(subtool) = subtool {
            self.visual.subtool = subtool;
        }
        self.visual.commands.clear();
        self.visual.drawn = None;
    }

    /// Sends one interaction to the visual tool. Requests are serialised: the
    /// host answers with the drawing commands for the resulting state, and a
    /// second request in flight would draw over the first one's answer.
    pub(super) fn queue_visual(&mut self, mut request: Value, cx: &mut Context<Self>) {
        if !self.snapshot.video {
            return;
        }
        if (self.snapshot.playing || self.visual.view_tool != ViewTool::Edit)
            && !matches!(request["action"].as_str(), Some("cancel" | "up"))
        {
            return;
        }
        let bounds = *self.visual.canvas_bounds.borrow();
        if bounds.size.width < px(16.) || bounds.size.height < px(16.) {
            return;
        }
        request["op"] = json!("visual");
        request["tool"] = json!(self.visual.tool);
        request["width"] = json!(f32::from(bounds.size.width).round() as i64);
        request["height"] = json!(f32::from(bounds.size.height).round() as i64);
        if self.visual.tool == "vector_clip" {
            request["subtool"] = json!(self.visual.subtool);
        }
        // Only the newest pointer move matters; a drag step that was never
        // seen still has to be applied, so nothing but moves is coalesced.
        let replace = self.visual.queue.back().is_some_and(|previous| {
            previous["action"] == request["action"]
                && matches!(request["action"].as_str(), Some("move" | "draw"))
        });
        if replace {
            self.visual.queue.pop_back();
        }
        self.visual.queue.push_back(request);
        self.flush_visual(cx);
    }

    fn flush_visual(&mut self, cx: &mut Context<Self>) {
        if self.visual.loading {
            return;
        }
        let Some(request) = self.visual.queue.pop_front() else {
            return;
        };
        self.visual.loading = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        let changes = matches!(
            request["action"].as_str(),
            Some("down" | "double" | "toggle_move" | "up")
        ) || self.visual.dragging;
        let request_epoch = self.video_epoch;
        let refresh_catalog = matches!(request["action"].as_str(), Some("draw" | "up"));
        cx.spawn(async move |_, cx| {
            let result = bridge.call(request).await.and_then(|value| {
                serde_json::from_value::<VisualReply>(value).context("invalid visual drawing")
            });
            let snapshot = if changes && result.is_ok() {
                bridge.snapshot().await.ok()
            } else {
                None
            };
            let _ = weak.update(cx, |view, cx| {
                view.visual.loading = false;
                match result {
                    Ok(reply) => {
                        let bounds = *view.visual.canvas_bounds.borrow();
                        if view.video_epoch == request_epoch
                            && !view.snapshot.playing
                            && view.visual.view_tool == ViewTool::Edit
                            && reply.tool == view.visual.tool
                            && reply.width == f32::from(bounds.size.width).round() as i64
                            && reply.height == f32::from(bounds.size.height).round() as i64
                            && (reply.tool != "vector_clip" || reply.subtool == view.visual.subtool)
                        {
                            view.visual.commands = reply.commands;
                        }
                    }
                    Err(error) => view.status = format!("视觉工具失败：{error}"),
                }
                if let Some(snapshot) = snapshot {
                    view.apply_snapshot(snapshot, cx);
                    view.refresh_video_frame(cx);
                }
                if refresh_catalog {
                    view.refresh_catalog(cx);
                }
                view.flush_visual(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the picture of the previous video and resets zoom and pan.
    pub(super) fn reset_video_view(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.video_view.image.take() {
            cx.drop_image(old, None);
        }
        self.manual_video_transform = false;
        self.video_view.serial = -1;
        self.video_view.frame = -1;
        self.video_view.retries = 0;
        self.video_view.zoom = 1.;
        self.video_view.source_size = None;
        self.video_view.pan = (0., 0.);
        self.video_view.pan_drag = None;
        self.video_view.screenshot_hold = None;
    }

    pub(super) fn horizontal_video_active(&self) -> bool {
        self.horizontal_video
            && self.active_panel == Panel::Subtitles
            && self.show_video
            && !self.show_audio
            && !self.video_popped
    }

    fn bottom_fit(&self) -> bool {
        self.horizontal_video_active() && !self.manual_video_transform
    }

    pub(super) fn video_transform(&self) -> (f32, (f32, f32)) {
        if self.bottom_fit() {
            bottom_width_transform(
                *self.video_view.bounds.borrow(),
                self.snapshot.aspect as f32,
            )
        } else {
            (self.video_view.zoom, self.video_view.pan)
        }
    }

    fn begin_manual_transform(&mut self) {
        if self.bottom_fit() {
            (self.video_view.zoom, self.video_view.pan) = self.video_transform();
            self.manual_video_transform = true;
        }
    }

    /// Ratio between the fitted picture and the frame's native pixels.
    fn video_fit_scale(&self) -> Option<f32> {
        let (source_width, source_height) = self.video_view.source_size?;
        let area = *self.video_view.bounds.borrow();
        let width = f32::from(area.size.width);
        let height = f32::from(area.size.height);
        if width <= 0. || height <= 0. {
            return None;
        }
        let scale = (width / source_width as f32).min(height / source_height as f32);
        (scale > 0. && scale.is_finite()).then_some(scale)
    }

    /// Zoom shown to the user, relative to the frame's native pixels; the
    /// internal `zoom` value remains relative to the fitted picture.
    fn video_zoom_percent(&self) -> f32 {
        self.video_transform().0 * self.video_fit_scale().unwrap_or(1.) * 100.
    }

    /// Zooms the picture by `steps` wheel notches; going back to the fit
    /// recentres it. The lower bound leaves room for small sources at 100%.
    pub(super) fn video_zoom_by(&mut self, steps: f32, cx: &mut Context<Self>) {
        self.begin_manual_transform();
        let view = &mut self.video_view;
        view.zoom = (view.zoom * 1.10_f32.powf(steps)).clamp(0.125, 10.);
        if view.zoom <= 1. {
            view.pan = (0., 0.);
        }
        cx.notify();
    }

    fn video_fit_window(&mut self, cx: &mut Context<Self>) {
        self.manual_video_transform = self.horizontal_video_active();
        self.video_view.zoom = 1.;
        self.video_view.pan = (0., 0.);
        cx.notify();
    }

    /// Fits the picture width to the playback viewport, allowing vertical cropping.
    fn video_fit_width(&mut self, cx: &mut Context<Self>) {
        if self.horizontal_video_active() {
            self.manual_video_transform = false;
            cx.notify();
            return;
        }
        let Some((source_width, _)) = self.video_view.source_size else {
            return;
        };
        let area = *self.video_view.bounds.borrow();
        let width = f32::from(area.size.width);
        let Some(fit_scale) = self.video_fit_scale() else {
            return;
        };
        let width_scale = width / source_width as f32;
        self.video_view.zoom = (width_scale / fit_scale).max(0.125);
        self.video_view.pan = (0., 0.);
        cx.notify();
    }

    /// Shows a percentage of the frame's native pixels.
    fn video_zoom_to_percent(&mut self, percent: f32, cx: &mut Context<Self>) {
        let Some(scale) = self.video_fit_scale() else {
            return;
        };
        self.manual_video_transform = self.horizontal_video_active();
        self.video_view.zoom = (percent / 100. / scale).clamp(0.125, 10.);
        self.video_view.pan = (0., 0.);
        cx.notify();
    }

    /// Shows one native source pixel per logical screen pixel.
    pub(super) fn video_zoom_actual(&mut self, cx: &mut Context<Self>) {
        self.video_zoom_to_percent(100., cx);
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn sync_native_video(&mut self, window: &Window, cx: &mut Context<Self>) {
        let was_visible = self.native_visible;
        if self.preview_shown() && self.uses_subtitle_layer() {
            if self.subtitle_layer_poll.is_none() {
                self.subtitle_layer_poll = Some(self.poll_subtitle_layer(cx));
            }
        } else if self.subtitle_layer_poll.is_some()
            || self.subtitle_layer_image.is_some()
            || self.subtitle_layer.is_some()
        {
            self.clear_subtitle_layer(cx);
        }
        self.update_native_video(window, cx);
        if !self.native_visible {
            if let Some(layer) = self.subtitle_layer.as_mut() {
                layer.hide();
            }
            if self.subtitle_layer_texture.is_none() {
                self.subtitle_layer_texture = self
                    .subtitle_layer_image
                    .as_ref()
                    .map(|image| image.texture());
            }
        }
        // The host paints the picture again once mpv stops drawing it.
        if was_visible && !self.native_visible {
            self.refresh_video_frame(cx);
        }
    }

    /// Whether a GPUI layer is drawn over the picture. mpv draws into a window
    /// of its own, above every layer the host paints in this one, so any
    /// overlay that lands on the picture has to be drawn while mpv steps
    /// aside: popovers (dropdowns, selects, colour pickers) register
    /// themselves with the Base global while open, and a notice covers the
    /// whole window with a scrim.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn overlay_over_picture(&self, cx: &App) -> bool {
        gpui_kit::base::GlobalState::is_in_deferred_context(cx) || !self.notices.is_empty()
    }

    /// Whether this workspace owns a visible preview. A panel window shows its
    /// own panel; the main window steps aside while the preview lives elsewhere.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn preview_shown(&self) -> bool {
        self.snapshot.video
            && !self.video_popped
            && self.show_video
            && self
                .detached
                .is_none_or(|panel| matches!(panel, Panel::Video | Panel::Visual))
            && matches!(
                self.active_panel,
                Panel::Subtitles | Panel::Video | Panel::Visual
            )
    }

    fn uses_subtitle_layer(&self) -> bool {
        cfg!(any(target_os = "macos", target_os = "windows"))
            && self.snapshot.subtitles_provider.starts_with("CSRI/")
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn update_native_video(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.native_visible = false;
        // Only the host's DummyVideoProvider understands synthetic ?dummy: paths.
        if !self.snapshot.video
            || self.snapshot.video_path.is_empty()
            || self.snapshot.video_path.starts_with("?dummy:")
            || self.video_popped
        {
            self.mpv_surface = None;
            return;
        }
        let bounds = *self.video_view.bounds.borrow();
        if !self.preview_shown() || bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            if let Some(surface) = self.mpv_surface.as_mut() {
                surface.place(bounds, false);
            }
            return;
        }
        let path = self.snapshot.video_path.clone();
        if self.native_video_failed.as_deref() == Some(path.as_str()) {
            self.mpv_surface = None;
            self.subtitle_layer = None;
            return;
        }
        // mpv's window covers the picture, but rounding inside it can still
        // leave a row or column of its own, painted in the card's colour.
        let background = rgb_hex(Palette::current(cx).inset);
        let needs_surface = self
            .mpv_surface
            .as_ref()
            .map_or(true, |surface| surface.path() != path);
        if needs_surface {
            self.subtitle_layer = None;
            self.mpv_surface = None;
            match MpvSurface::new(window, &path, background) {
                Ok(surface) => self.mpv_surface = Some(surface),
                Err(error) => {
                    self.native_video_failed = Some(path.clone());
                    let status = format!("原生视频不可用：{error}");
                    if self.status != status {
                        self.status = status;
                    }
                    return;
                }
            }
        }
        // Playback does not need editing handles. Keep it on the native
        // renderer instead of copying every decoded frame through the bridge.
        let (zoom, view_pan) = self.video_transform();
        let fit = zoom == 1. && view_pan == (0., 0.);
        let overlay = (self.active_panel == Panel::Visual
            && self.visual.view_tool == ViewTool::Edit
            && !self.snapshot.playing)
            || self.snapshot.video_overscan
            || self.snapshot.progress.is_some()
            || self.host_dialog.is_some()
            || self.color_dialog.is_some()
            || self.script_dialog.is_some()
            || self.theme_reveal.is_active()
            // Both mpv's window and the host's dialogs are windows of their
            // own; the host's layers never reach over either.
            || self.overlay_over_picture(cx);
        let csri = self.uses_subtitle_layer();
        if csri && !overlay && self.subtitle_layer.is_none() {
            self.subtitle_layer = subtitle_overlay::SubtitleLayer::new(window).ok();
        }
        let wants = !overlay && (!csri || self.subtitle_layer.is_some());
        let frame_secs = self
            .snapshot
            .fps
            .filter(|fps| *fps > 0.)
            .map_or(0., |fps| 1. / fps);
        let Some(surface) = self.mpv_surface.as_mut() else {
            return;
        };
        surface.set_background(background);
        let viewport = if fit {
            fitted_picture(bounds, self.snapshot.aspect as f32)
        } else {
            bounds
        };
        let picture = fitted_picture(viewport, self.snapshot.aspect as f32);
        let pan = (
            view_pan.0 * f32::from(bounds.size.width) / (f32::from(picture.size.width) * zoom),
            view_pan.1 * f32::from(bounds.size.height) / (f32::from(picture.size.height) * zoom),
        );
        surface.set_view(self.snapshot.aspect, zoom, pan);
        self.native_visible = wants;
        let audio_drives_video =
            self.video_audio_sync && self.snapshot.audio.playing && !self.snapshot.playing;
        let effective_playing = self.snapshot.playing || audio_drives_video;
        let effective_time = if audio_drives_video {
            self.snapshot.audio.position
        } else {
            self.snapshot.video_time
        };
        surface.sync(
            effective_playing,
            effective_time,
            self.snapshot.playback_rate,
            frame_secs,
        );
        // Preserve the requested visibility while Win32 hides owned popups.
        // A playback tick must not re-show either layer with SWP_SHOWWINDOW.
        #[cfg(target_os = "windows")]
        if self.native_visible && !crate::tool_window::can_show_video(window) {
            return;
        }
        surface.place(viewport, self.native_visible);
        if self.native_visible
            && let Some(layer) = self.subtitle_layer.as_mut()
        {
            let picture = transformed_picture(bounds, self.snapshot.aspect as f32, zoom, view_pan);
            layer.place(
                viewport,
                picture,
                surface.native_window(),
                self.subtitle_layer_image.as_ref(),
            );
        }
        if csri {
            surface.clear_subtitles();
        } else if self.native_visible
            && !self.native_subs_inflight
            && surface.subtitle_revision() != Some(self.snapshot.revision)
        {
            self.request_native_subtitles(cx);
        }
    }

    /// Discards a subtitle layer when its picture or renderer goes away.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn clear_subtitle_layer(&mut self, cx: &mut Context<Self>) {
        self.subtitle_layer_poll = None;
        self.subtitle_layer = None;
        self.subtitle_layer_image = None;
        if let Some(texture) = self.subtitle_layer_texture.take() {
            cx.drop_image(texture, None);
        }
    }

    /// Feeds both compositors while the preview is visible. The host sends
    /// pixels only when they change, including when the video is paused.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn poll_subtitle_layer(&self, cx: &mut Context<Self>) -> gpui_kit::Task<()> {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let mut since = -1;
            loop {
                let delay = match bridge.subtitle_layer(since).await {
                    Ok((reply, pixels)) => {
                        since = reply.serial;
                        let delay = if reply.animated {
                            16
                        } else {
                            reply.next_change.clamp(16, 500)
                        };
                        let applied = weak.update(cx, |view, cx| {
                            if !reply.unchanged {
                                if let Some(texture) = view.subtitle_layer_texture.take() {
                                    cx.drop_image(texture, None);
                                }
                                view.subtitle_layer_image = (!reply.empty).then(|| {
                                    Arc::new(subtitle_overlay::Image {
                                        video_width: reply.video_width,
                                        video_height: reply.video_height,
                                        x: reply.x,
                                        y: reply.y,
                                        width: reply.width,
                                        height: reply.height,
                                        rgba: pixels,
                                    })
                                });
                                cx.notify();
                            }
                            if view.snapshot.playing { delay } else { 100 }
                        });
                        match applied {
                            Ok(delay) => delay,
                            _ => break,
                        }
                    }
                    Err(_) => break,
                };
                cx.background_executor()
                    .timer(Duration::from_millis(delay.max(16) as u64))
                    .await;
            }
            let _ = weak.update(cx, |view, _| view.subtitle_layer_poll = None);
        })
    }

    /// Asks the host for the current subtitles as a temporary ASS file and loads
    /// them into mpv. One request is in flight at a time.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn request_native_subtitles(&mut self, cx: &mut Context<Self>) {
        self.native_subs_inflight = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.native_subtitles().await;
            let _ = weak.update(cx, |view, cx| {
                view.native_subs_inflight = false;
                match result {
                    Ok((path, revision)) if !view.uses_subtitle_layer() => {
                        if let Some(surface) = view.mpv_surface.as_mut() {
                            if let Err(error) = surface.load_subtitles(&path, revision) {
                                view.status = format!("原生字幕不可用：{error}");
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(error) => view.status = format!("读取字幕失败：{error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    pub(super) fn sync_native_video(&mut self, _window: &Window, _cx: &mut Context<Self>) {}

    /// Reads the newest frame from the host, starting a fresh retry budget.
    pub(super) fn refresh_video_frame(&mut self, cx: &mut Context<Self>) {
        self.video_view.retries = 25;
        self.fetch_video_frame(cx);
    }

    /// One `video_frame` request at a time. With no video the picture is dropped.
    fn fetch_video_frame(&mut self, cx: &mut Context<Self>) {
        // While mpv holds the picture, it also decodes the frame the host clock
        // points at; fetching pixels here as well would send every frame twice
        // over the bridge for nothing.
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if self.native_visible && (self.snapshot.playing || self.snapshot.audio.playing) {
            return;
        }
        if !self.snapshot.video {
            if self.video_view.image.is_some() {
                self.reset_video_view(cx);
                cx.notify();
            }
            return;
        }
        // The popped-out window paints the picture; fetching it here as well
        // would send every frame twice over the bridge for nothing.
        if self.video_popped && self.detached.is_none() {
            return;
        }
        if self.video_view.inflight {
            return;
        }
        self.video_view.inflight = true;
        let since = self.video_view.serial;
        let raw = self.uses_subtitle_layer();
        let epoch = self.video_epoch;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.video_frame(since, raw).await;
            let _ = weak.update(cx, |view, cx| {
                view.video_view.inflight = false;
                if raw != view.uses_subtitle_layer() {
                    view.fetch_video_frame(cx);
                    return;
                }
                match result {
                    Ok((head, pixels)) => view.apply_video_frame(head, pixels, epoch, cx),
                    Err(error) => {
                        view.status = format!("读取视频画面失败：{error:#}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn apply_video_frame(
        &mut self,
        head: VideoFrameHead,
        pixels: Vec<u8>,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        if epoch != self.video_epoch {
            // The video changed while the frame was in flight.
            self.fetch_video_frame(cx);
            return;
        }
        if !pixels.is_empty() {
            let Some(image) = image::RgbaImage::from_raw(head.width, head.height, pixels) else {
                self.status = "视频画面数据与尺寸不符".into();
                cx.notify();
                return;
            };
            let image =
                std::sync::Arc::new(gpui_kit::RenderImage::new([VideoImageFrame::new(image)]));
            if let Some(old) = self.video_view.image.replace(image) {
                cx.drop_image(old, None);
            }
            self.video_view.serial = head.serial;
            self.video_view.frame = head.frame;
            self.video_view.source_size = Some((head.width, head.height));
            cx.notify();
        } else if !head.unchanged {
            // The host dropped its frame, e.g. while a new video loads.
            if let Some(old) = self.video_view.image.take() {
                cx.drop_image(old, None);
            }
            self.video_view.serial = head.serial;
            self.video_view.frame = -1;
            cx.notify();
        }
        // While playing, keep asking for the newest frame instead of waiting
        // for the next playback poll: the poll also carries the document and is
        // deliberately slower than the video, so letting it gate the picture
        // turns a fast video into a low-frame-rate one.
        let playing = self.snapshot.playing || self.snapshot.audio.playing;
        if playing {
            // The retry budget is for seeks, not for continuous playback.
            self.video_view.retries = 25;
        }
        if (playing || self.video_view.frame != self.snapshot.frame) && self.video_view.retries > 0
        {
            if !playing {
                self.video_view.retries -= 1;
            }
            let weak = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(if playing { 10 } else { 40 }))
                    .await;
                let _ = weak.update(cx, |view, cx| view.fetch_video_frame(cx));
            })
            .detach();
        }
    }

    pub(super) fn max_video_panel_height(&self, window: &Window) -> f32 {
        let viewport_h = f32::from(window.viewport_size().height);
        let audio_reserve = if self.show_audio || self.video_popped {
            self.audio_panel_height + 110.
        } else {
            0.
        };
        (viewport_h - audio_reserve - 380.).max(160.)
    }

    /// The preview picture at the display aspect ratio, capped in width. The
    /// frame is a GPU texture painted here; the wheel zooms it and the left or
    /// middle button pans it.
    fn video_region(
        &self,
        window: &Window,
        fill: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = Palette::current(cx);
        let aspect = if self.snapshot.video && self.snapshot.aspect > 0. {
            self.snapshot.aspect as f32
        } else {
            16. / 9.
        };
        let bounds = self.video_view.bounds.clone();
        let zoom = self.video_view.zoom;
        let (pan_x, pan_y) = self.video_view.pan;
        let bottom_fit = self.bottom_fit();
        let stacked_height = (!fill)
            .then_some(self.video_panel_height)
            .flatten()
            .or_else(|| {
                self.horizontal_video_active()
                    .then(|| f32::from(window.viewport_size().height) * 0.4)
            })
            .map(|height| height.clamp(120., self.max_video_panel_height(window)));
        let mut area = div()
            .relative()
            .overflow_hidden()
            .w_full()
            .bg(p.inset)
            .when(fill, |area| area.flex_1().min_h_0())
            .when(!fill, |area| match stacked_height {
                Some(height) => area.h(px(height)),
                None => {
                    // A definite width keeps the aspect ratio from measuring
                    // against the card's full width, which would leave the card
                    // hundreds of pixels taller than the picture it holds.
                    area.w(px(560.))
                        .max_w(gpui_kit::relative(1.))
                        .mx_auto()
                        .aspect_ratio(aspect)
                }
            })
            .on_scroll_wheel(
                cx.listener(|view, event: &gpui_kit::ScrollWheelEvent, _, cx| {
                    if view.active_panel == Panel::Visual && view.visual.view_tool != ViewTool::Zoom
                    {
                        return;
                    }
                    let delta = match event.delta {
                        gpui_kit::ScrollDelta::Pixels(delta) => f32::from(delta.y) / 40.,
                        gpui_kit::ScrollDelta::Lines(delta) => delta.y,
                    };
                    if delta != 0. {
                        view.video_zoom_by(delta, cx);
                    }
                }),
            )
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, cx| {
                    if view.active_panel == Panel::Visual {
                        match view.visual.view_tool {
                            ViewTool::Edit => return,
                            ViewTool::Zoom => {
                                view.video_zoom_by(
                                    if event.modifiers.shift { -1. } else { 1. },
                                    cx,
                                );
                                return;
                            }
                            ViewTool::Pan => {}
                        }
                    } else if view.video_transform().0 <= 1. {
                        return;
                    }
                    view.video_view.pan_drag = Some((
                        gpui_kit::MouseButton::Left,
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        view.video_transform().1,
                    ));
                }),
            )
            .on_mouse_down(
                gpui_kit::MouseButton::Middle,
                cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, _| {
                    if view.active_panel == Panel::Visual && view.visual.view_tool != ViewTool::Pan
                    {
                        return;
                    }
                    view.video_view.pan_drag = Some((
                        gpui_kit::MouseButton::Middle,
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        view.video_transform().1,
                    ));
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    view.video_view.pointer =
                        Some((f32::from(event.position.x), f32::from(event.position.y)));
                    let Some((button, x, y, origin)) = view.video_view.pan_drag else {
                        return;
                    };
                    if event.pressed_button != Some(button) {
                        view.video_view.pan_drag = None;
                        return;
                    }
                    view.begin_manual_transform();
                    let area = *view.video_view.bounds.borrow();
                    let width = f32::from(area.size.width).max(1.);
                    let height = f32::from(area.size.height).max(1.);
                    view.video_view.pan = (
                        origin.0 + (f32::from(event.position.x) - x) / width,
                        origin.1 + (f32::from(event.position.y) - y) / height,
                    );
                    cx.notify();
                }),
            )
            .on_mouse_up(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, _, _, _| view.video_view.pan_drag = None),
            )
            .on_mouse_up(
                gpui_kit::MouseButton::Middle,
                cx.listener(|view, _, _, _| view.video_view.pan_drag = None),
            )
            .on_mouse_up_out(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, _, _, _| view.video_view.pan_drag = None),
            )
            .on_mouse_up_out(
                gpui_kit::MouseButton::Middle,
                cx.listener(|view, _, _, _| view.video_view.pan_drag = None),
            );
        if !self.snapshot.video {
            // No picture yet: the placeholder takes the whole area instead of
            // the card collapsing to its title and transport rows.
            area = area.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .v_flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Play).size(px(26.)).text_color(p.muted))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(p.muted)
                                    .child("打开视频后在预览区检查字幕位置"),
                            )
                            .child(
                                Button::new("empty-open-video")
                                    .rounded(gpui_kit::px(999.))
                                    .small()
                                    .px(gpui_kit::px(13.))
                                    .py(gpui_kit::px(3.))
                                    .label("打开视频")
                                    .child(Icon::new(IconName::FolderOpen).size(px(15.)))
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.pick_file("video", cx)),
                                    ),
                            ),
                    ),
            );
        }
        let video = self.video_view.image.clone();
        let guides = (self.snapshot.video && self.snapshot.video_overscan)
            .then(|| p.muted.opacity(0.55));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let subtitles = if self.native_visible {
            None
        } else {
            self.subtitle_layer_image
                .as_ref()
                .zip(self.subtitle_layer_texture.as_ref())
                .map(|(image, texture)| (image.clone(), texture.clone()))
        };
        area = area.child(
            canvas(
                move |area, window, _| {
                    if bounds.replace(area) != area {
                        window.request_animation_frame();
                    }
                },
                move |bounds, (), window, _| {
                    let (zoom, pan) = if bottom_fit {
                        bottom_width_transform(bounds, aspect)
                    } else {
                        (zoom, (pan_x, pan_y))
                    };
                    let picture = transformed_picture(bounds, aspect, zoom, pan);
                    if let Some(video) = video {
                        let _ = window.paint_image(
                            bounds,
                            picture,
                            Default::default(),
                            video,
                            0,
                            false,
                        );
                        #[cfg(any(target_os = "macos", target_os = "windows"))]
                        if let Some((image, texture)) = subtitles {
                            let _ = window.paint_image(
                                bounds,
                                image.bounds_in(picture),
                                Default::default(),
                                texture,
                                0,
                                false,
                            );
                        }
                    }
                    if let Some(color) = guides {
                        // Action and title safe margins follow the picture, including zoom and pan.
                        for inset in [0.05_f32, 0.10] {
                            let margin = gpui_kit::point(picture.size.width * inset, picture.size.height * inset);
                            let rect = gpui_kit::Bounds::from_corners(
                                picture.origin + margin, picture.bottom_right() - margin,
                            );
                            window.paint_quad(gpui_kit::outline(rect, color, gpui_kit::BorderStyle::Solid));
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        );
        if self.snapshot.video && self.active_panel == Panel::Visual {
            area = area.child(self.visual.overlay(
                aspect,
                zoom,
                (pan_x, pan_y),
                self.snapshot.visual_autohide,
                self.snapshot.playing,
                cx,
            ));
        }
        area
    }

    fn hold_screenshot_button(&mut self, window: &Window, cx: &mut Context<Self>) {
        let panel = self.active_panel;
        let timer = cx.background_executor().timer(Duration::from_millis(500));
        self.video_view.screenshot_hold = Some(cx.spawn_in(window, async move |weak, cx| {
            timer.await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.video_view.screenshot_hold = None;
                    let preview_open = view.active_panel == panel
                        && (panel != Panel::Subtitles || (view.show_video && !view.video_popped));
                    let bounds = view.video_view.screenshot_bounds.get();
                    if preview_open
                        && view.snapshot.video
                        && window.is_window_active()
                        && bounds.contains(&window.mouse_position())
                    {
                        view.invoke(json!({"op": "command", "name": "video/frame/save"}), cx);
                    }
                });
            });
        }));
    }

    fn render_screenshot_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::{ClickEvent, MouseButton};

        let bounds = self.video_view.screenshot_bounds.clone();
        div()
            .flex_shrink_0()
            .on_children_prepainted(move |children, _, _| bounds.set(children[0]))
            .child(
                Button::new("video-screenshot")
                    .rounded(px(999.))
                    .small()
                    .icon(IconName::Camera)
                    .accessibility_label("截图")
                    .tooltip("左键复制带字幕截图 · 右键复制无字幕截图 · 长按保存 PNG")
                    .ghost()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| view.hold_screenshot_button(window, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.video_view.screenshot_hold = None),
                    )
                    .map(|mut button| {
                        button.interactivity().on_aux_click(cx.listener(
                            |view, event: &ClickEvent, _, cx| {
                                if event.is_right_click() {
                                    view.copy_video_frame("raw", cx);
                                }
                            },
                        ));
                        button
                    })
                    .on_click(cx.listener(|view, event: &ClickEvent, _, cx| {
                        // A completed hold has already consumed the mouse press.
                        if !matches!(event, ClickEvent::Mouse(_))
                            || view.video_view.screenshot_hold.take().is_some()
                        {
                            view.copy_video_frame("display", cx);
                        }
                    })),
            )
    }

    pub(super) fn render_player(
        &self,
        window: &Window,
        fill: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = Palette::current(cx);
        let readout = if self.snapshot.video {
            use std::fmt::Write;
            let mut text = format!(
                "{:.2}:1 · {} fps",
                self.snapshot.aspect,
                self.snapshot
                    .fps
                    .map(|fps| format!("{fps:.3}"))
                    .unwrap_or_else(|| "VFR".into())
            );
            if let Some(line) = self.snapshot.lines.iter().find(|line| line.id == self.snapshot.active) {
                let _ = write!(text, " · 当前句帧 {}–{}", line.start_frame, line.end_frame);
            }
            text
        } else {
            "未加载视频".into()
        };
        let zoom_percent = self.video_zoom_percent();
        // Zoom and pan are local to the view; mpv and the workspace both place
        // the picture from them, so these buttons only touch local state.
        let controls = div()
            .h_flex()
            .gap_1()
            .flex_wrap()
            .items_center()
            .child(crate::video_timeline::rate_button(
                "video-rate-cycle",
                self.snapshot.playback_rate,
                cx,
            ))
            .child(
                Button::new("video-content-out")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::ZoomOut).size(px(15.)))
                    .accessibility_label("缩小画面")
                    .tooltip("缩小画面")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.video_zoom_by(-1., cx))),
            )
            .child(
                div()
                    .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                    .text_color(p.muted)
                    .w(px(48.))
                    .text_center()
                    .child(format!("{zoom_percent:.0}%")),
            )
            .child(
                Button::new("video-content-in")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::ZoomIn).size(px(15.)))
                    .accessibility_label("放大画面")
                    .tooltip("放大画面")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.video_zoom_by(1., cx))),
            )
            .child(
                Button::new("video-fit-menu")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(10.))
                    .py(gpui_kit::px(3.))
                    .label("适应")
                    .tooltip("缩放预设")
                    .outline()
                    .dropdown_menu({
                        let weak = cx.weak_entity();
                        move |mut menu, _, _| {
                            for (label, percent) in [
                                ("适应窗口", 0.),
                                ("适应宽度", -1.),
                                ("50%", 50.),
                                ("100%", 100.),
                                ("200%", 200.),
                                ("400%", 400.),
                            ] {
                                let weak = weak.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, _, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            if percent == 0. {
                                                view.video_fit_window(cx);
                                            } else if percent < 0. {
                                                view.video_fit_width(cx);
                                            } else {
                                                view.video_zoom_to_percent(percent, cx);
                                            }
                                        });
                                    },
                                ));
                            }
                            menu
                        }
                    }),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_1().bg(p.divider))
            .child(
                Button::new("video-pan-menu")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::Move).size(px(15.)))
                    .accessibility_label("平移画面")
                    .tooltip("平移画面")
                    .ghost()
                    .dropdown_menu({
                        let weak = cx.weak_entity();
                        move |mut menu, _, _| {
                            for (label, dx, dy) in [
                                ("向左平移", -20., 0.),
                                ("向右平移", 20., 0.),
                                ("向上平移", 0., -20.),
                                ("向下平移", 0., 20.),
                            ] {
                                let weak = weak.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(
                                    move |_, _, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            let area = *view.video_view.bounds.borrow();
                                            let width = f32::from(area.size.width).max(1.);
                                            let height = f32::from(area.size.height).max(1.);
                                            view.begin_manual_transform();
                                            view.video_view.pan.0 += dx / width;
                                            view.video_view.pan.1 += dy / height;
                                            cx.notify();
                                        });
                                    },
                                ));
                            }
                            menu
                        }
                    }),
            )
            .child(
                Button::new("video-overscan")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::Frame).size(px(15.)))
                    .label("安全区")
                    .toggled(self.snapshot.video_overscan)
                    .tooltip("电视过扫描安全区")
                    .ghost()
                    .selected(self.snapshot.video_overscan)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"video/show_overscan"}), cx)
                    })),
            );
        // Keep the camera with the title when the picture controls wrap.
        let header = div()
            .h_flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .flex_shrink_0()
            .rounded_t(px(crate::workspace_theme::RADIUS_LG - 1.))
            .bg(p.surface)
            .text_color(p.text)
            .child({
                let popped = self.detached == Some(Panel::Video);
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(Icon::new(IconName::Play).size(px(14.)).text_color(p.muted))
                    .child(
                        div()
                            .id("video-surface-title")
                            .flex_shrink_0()
                            .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                            .font_semibold()
                            .when(!popped, |title| {
                                title
                                    .cursor_pointer()
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.show_video_window(cx);
                                    }))
                            })
                            .child(if popped { "视频" } else { "视频预览" }),
                    )
                    .when(self.snapshot.video, |title| {
                        title.child(self.render_screenshot_button(cx))
                    })
                    .when(
                        self.active_panel == Panel::Subtitles && !self.show_audio,
                        |title| {
                            title.child(
                                Button::new("horizontal-video-layout")
                                    .small()
                                    .rounded(px(999.))
                                    .ghost()
                                    .label("水平排布")
                                    .tooltip("视频在上，下方并排显示文本编辑和字幕列表，拖动分隔条调整大小")
                                    .toggled(self.horizontal_video)
                                    .selected(self.horizontal_video)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.horizontal_video = !view.horizontal_video;
                                        view.manual_video_transform = false;
                                        view.video_view.zoom = 1.;
                                        view.video_view.pan = (0., 0.);
                                        cx.notify();
                                    })),
                            )
                        },
                    )
            })
            .when(self.snapshot.video, |row| row.child(controls));
        // The seek bar is not built here: `Timeline::render` owns it so it can
        // sit on the seam between this readout and the transport row.
        div()
            .v_flex()
            .w_full()
            .min_w_0()
            .min_h_0()
            .when(fill, |card| card.flex_1())
            .when(!fill, |card| card.flex_shrink_0())
            .overflow_hidden()
            .rounded(px(crate::workspace_theme::RADIUS_LG))
            .border_1()
            .border_color(if focused { p.accent } else { p.border })
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.claim_key_focus(KeyFocus::Video, window, cx)
                }),
            )
            .child(header)
            .child(self.video_region(window, fill, cx))
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .bg(p.inset)
                    .border_t_1()
                    .border_color(p.divider)
                    .text_color(p.muted)
                    .child(div().flex_shrink_0().child(readout))
                    .when(f32::from(window.viewport_size().width) > 1100., |v| {
                        v.child(div().min_w_0().truncate().child(if self.active_panel == Panel::Visual {
                            "先选择画面拖动或画面缩放工具"
                        } else {
                            "滚轮缩放与拖动在视频区域中进行"
                        }))
                    }),
            )
            .child(self.timeline.render(&self.snapshot, cx))
    }
}
