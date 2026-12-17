use super::*;
use anyhow::Context as _;

impl Workspace {
    /// Asks the host for the waveform slices the view is missing, at most a few
    /// at a time. Each slice is a fraction of the viewport and is kept once
    /// decoded, so scrolling a long recording reuses everything already seen
    /// instead of re-rendering the whole width on every step.
    pub(super) fn refresh_audio(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot.audio.loaded {
            return;
        }
        let marker_view = (
            self.snapshot.audio.epoch,
            self.audio.view_start,
            self.audio.span,
        );
        if !self.audio.marker_loading && self.audio.marker_view != Some(marker_view) {
            self.audio.marker_loading = true;
            let bridge = self.bridge.clone();
            let weak = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                let result = bridge
                    .call(json!({"op":"audio_action", "action":"view", "start":marker_view.1, "span":marker_view.2}))
                    .await
                    .and_then(|value| serde_json::from_value::<AudioState>(value).context("invalid audio markers"));
                let _ = weak.update(cx, |view, cx| {
                    view.audio.marker_loading = false;
                    let mut redraw = false;
                    match result {
                        Ok(state) => {
                            if state.epoch == marker_view.0 && state.epoch == view.snapshot.audio.epoch {
                                view.audio.marker_view = Some(marker_view);
                                if (view.audio.view_start, view.audio.span) == (marker_view.1, marker_view.2) {
                                    view.snapshot.audio.markers = state.markers;
                                    redraw = true;
                                }
                            }
                            // A scroll during the request sends only its newest viewport.
                            view.refresh_audio(cx);
                        }
                        Err(error) => {
                            view.status = format!("音频标记更新失败：{error:#}");
                            redraw = true;
                        }
                    }
                    if redraw { cx.notify(); }
                });
            }).detach();
        }
        let sent = self.audio.tile_inflight.len();
        if sent >= TILE_INFLIGHT_LIMIT {
            return;
        }
        let (epoch, revision) = (
            self.snapshot.audio.epoch,
            self.snapshot.audio.render_revision,
        );
        // The slice bitmap is rendered at the track's own measured height, so the
        // spectrum fills the container exactly instead of taking on the bitmap's
        // own aspect ratio, and a taller track is re-rendered rather than scaled.
        let bounds = *self.audio.bounds.borrow();
        let track = f32::from(bounds.size.height);
        if track <= 0.5 {
            // The track has not been laid out yet; the first paint records its
            // height and the next refresh asks for slices at that size.
            return;
        }
        let height = audio_panel::track_pixels(track);
        let width = f32::from(bounds.size.width).max(1.);
        let view_start = self.audio.view_start;
        let view_end = view_start + self.audio.span;
        let center = view_start + self.audio.span / 2;
        let mut missing: Vec<_> = self
            .audio
            .wanted_tiles(epoch, revision, self.snapshot.audio.duration, height, width)
            .into_iter()
            .filter(|key| self.audio.needs_tile(key, self.snapshot.audio.decoded_samples))
            .filter(|key| !self.audio.tile_inflight.contains(key))
            .collect();
        // Visible slices first, nearest the centre of the view first; the spare
        // slices on either side only prefetch.
        missing.sort_by_key(|key| {
            let visible = key.start() < view_end && key.start() + key.span > view_start;
            (!visible, (key.start() + key.span / 2 - center).abs())
        });
        missing.truncate(TILE_INFLIGHT_LIMIT - sent);
        for key in missing {
            self.audio.tile_inflight.push(key);
            let bridge = self.bridge.clone();
            let weak = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                let result = bridge
                    .audio_render(json!({"op":"audio_render", "start":key.start(), "span":key.span, "mode":key.mode, "gain":key.gain, "width":key.width, "height":key.height}))
                    .await
                    .and_then(|(reply, pixels)| {
                        if (reply.state.epoch, reply.state.render_revision) != (key.epoch, key.revision) {
                            return Ok(None);
                        }
                        if i64::from(reply.width) != key.width || i64::from(reply.height) != key.height {
                            return Err(anyhow!(
                                "audio render came back {}x{} for a {}x{} request",
                                reply.width,
                                reply.height,
                                key.width,
                                key.height
                            ));
                        }
                        let start = reply.view_start.round() as i64;
                        let decode_until = reply.decode_until;
                        let image = reply.into_render_image(pixels)?;
                        Ok(Some((start, decode_until, image)))
                    });
                let _ = weak.update(cx, |view, cx| {
                    view.audio.tile_inflight.retain(|pending| *pending != key);
                    let mut redraw = false;
                    match result {
                        // A slice is drawn where the host actually started it,
                        // so one that lands after the view moved on is still
                        // useful the next time that stretch of time shows up.
                        Ok(Some((start, decode_until, Some(image))))
                            if key.epoch == view.snapshot.audio.epoch
                                && key.revision == view.snapshot.audio.render_revision =>
                        {
                            redraw = key.mode == view.audio.mode
                                && start < view.audio.view_start + view.audio.span
                                && start + key.span > view.audio.view_start;
                            view.audio.store_tile(key, start, decode_until, image, cx);
                            view.refresh_audio(cx);
                        }
                        // Stale generation: ignored, but the queue keeps moving.
                        Ok(_) => view.refresh_audio(cx),
                        // A failed render is not chained again here, so a broken
                        // slice cannot spin; the next snapshot or gesture retries.
                        Err(error) => {
                            view.status = format!("音频画面生成失败：{error:#}");
                            redraw = true;
                        }
                    }
                    if redraw { cx.notify(); }
                });
            })
            .detach();
        }
    }

    pub(super) fn audio_command_fast(&mut self, name: String, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op":"command", "name":name, "audio_state":true}))
                .await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(reply) => {
                        let was_video = view.snapshot.playing;
                        let was_audio = view.snapshot.audio.playing;
                        if let Some(playing) = reply["playing"].as_bool() {
                            view.snapshot.playing = playing;
                        }
                        if let Ok(state) = serde_json::from_value::<AudioState>(reply["audio"].clone())
                        {
                            view.snapshot.audio = state;
                        }
                        view.audio.sync_playback(&view.snapshot.audio, cx);
                        if view.snapshot.audio.playing || view.snapshot.playing {
                            view.poll_wake.wake();
                        }
                        if was_video != view.snapshot.playing
                            || was_audio != view.snapshot.audio.playing
                        {
                            cx.notify();
                        }
                    }
                    Err(error) => {
                        view.status = format!("操作失败：{error}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn audio_action_fast(&mut self, payload: Value, cx: &mut Context<Self>) {
        let is_gain = payload["action"] == "gain";
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.call(payload).await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(reply) => {
                        if let Ok(state) = serde_json::from_value::<AudioState>(reply) {
                            view.audio.gain = state.gain;
                            view.snapshot.audio = state;
                            view.audio.sync_playback(&view.snapshot.audio, cx);
                            if is_gain {
                                view.refresh_audio(cx);
                            }
                        }
                    }
                    Err(error) => {
                        view.status = format!("音频操作失败：{error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn audio_drag_sensitivity(&self) -> i64 {
        (self.audio.span * self.snapshot.audio.drag_sensitivity
            / f32::from(self.audio.bounds.borrow().size.width).max(1.) as i64)
            .clamp(1, 10000)
    }

    fn audio_drag_snap(&self, snap_inverted: bool) -> i64 {
        if self.snapshot.audio.snap != snap_inverted {
            (self.audio.span * self.snapshot.audio.snap_distance
                / f32::from(self.audio.bounds.borrow().size.width).max(1.) as i64)
                .clamp(0, 10000)
        } else {
            0
        }
    }

    pub(super) fn begin_audio_drag(&mut self, down: AudioDragDown, cx: &mut Context<Self>) {
        self.audio.pointer_down = true;
        self.audio.finish_drag = false;
        self.audio.drag_moved = false;
        self.audio.pending_ms = None;
        self.audio.snap_inverted = down.snap_inverted;
        let sensitivity = self.audio_drag_sensitivity();
        let (current_start, current_end) = self.audio.effective_selection(&self.snapshot.audio);
        if let Some((optimistic, preview)) = OptimisticDrag::begin(
            down,
            current_start,
            current_end,
            sensitivity,
            self.snapshot.audio.duration,
            self.snapshot.audio.drag_timing,
            self.snapshot.audio.karaoke,
        ) {
            self.audio.optimistic = Some(optimistic);
            self.audio.set_drag_overlay(true, Some(preview), cx);
        } else {
            self.audio.optimistic = None;
            self.audio.set_drag_overlay(true, None, cx);
        }
        if self.audio.drag_inflight {
            // Never drop rapid clicks: supersede any unsent down and drop stale
            // drag updates from the previous gesture once its RPC completes.
            self.audio.queued_down = Some(down);
            self.audio.gesture = None;
            return;
        }
        self.dispatch_audio_down(down, cx);
    }

    pub(super) fn move_audio_drag(
        &mut self,
        position_x: gpui_kit::Pixels,
        snap_inverted: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.audio.drag_moved
            && f32::from(position_x - self.audio.drag_origin_x).abs() < 3.
        {
            return;
        }
        self.audio.drag_moved = true;
        self.audio.snap_inverted = snap_inverted;
        let ms = self.audio.time_at(position_x, &self.snapshot.audio);
        if let Some(optimistic) = self.audio.optimistic {
            self.audio
                .set_drag_overlay(true, Some(optimistic.moved(ms)), cx);
        }
        self.audio.pending_ms = Some(ms);
        self.flush_audio_drag(cx);
    }

    pub(super) fn end_audio_drag(
        &mut self,
        button: gpui_kit::MouseButton,
        position_x: gpui_kit::Pixels,
        snap_inverted: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.audio.pointer_down || Some(button) != self.audio.drag_button {
            return;
        }
        self.audio.pointer_down = false;
        self.audio.drag_button = None;
        self.audio.snap_inverted = snap_inverted;
        if self.audio.drag_moved {
            let ms = self.audio.time_at(position_x, &self.snapshot.audio);
            if let Some(optimistic) = self.audio.optimistic {
                self.audio
                    .set_drag_overlay(false, Some(optimistic.moved(ms)), cx);
            }
            self.audio.optimistic = None;
            self.audio.pending_ms = Some(ms);
            self.audio.finish_drag = true;
            self.flush_audio_drag(cx);
        } else {
            self.audio.optimistic = None;
            self.audio.pending_ms = None;
            self.audio.finish_drag = false;
            if !self.audio.drag_inflight && self.audio.queued_down.is_none() {
                self.audio.gesture = None;
                self.audio.set_drag_overlay(false, None, cx);
                cx.notify();
            } else {
                // Keep the optimistic preview visible while the `down` RPC
                // finishes so there is no snap-back frame.
                let preview = self.audio.drag_preview;
                self.audio.set_drag_overlay(false, preview, cx);
            }
        }
    }

    fn dispatch_audio_down(&mut self, down: AudioDragDown, cx: &mut Context<Self>) {
        self.audio.drag_inflight = true;
        let sensitivity = self.audio_drag_sensitivity();
        let snap = self.audio_drag_snap(down.snap_inverted);
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({
                    "op": "audio_action",
                    "action": "down",
                    "ms": down.ms,
                    "right": down.right,
                    "control": down.control,
                    "alt": down.alt,
                    "sensitivity": sensitivity,
                    "snap": snap,
                }))
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.audio.drag_inflight = false;
                match result {
                    Ok(reply) => {
                        let gesture = reply["gesture"].as_u64();
                        if let Ok(state) = serde_json::from_value::<AudioState>(reply) {
                            view.sync_autocommit_active_line(&state);
                            view.snapshot.audio = state;
                            view.audio.sync_playback(&view.snapshot.audio, cx);
                        }
                        if let Some(next_down) = view.audio.queued_down.take() {
                            view.dispatch_audio_down(next_down, cx);
                            return;
                        }
                        view.audio.gesture = gesture;
                        if view.audio.pending_ms.is_some() {
                            view.flush_audio_drag(cx);
                            return;
                        }
                        if !view.audio.pointer_down {
                            view.audio.gesture = None;
                            view.audio.set_drag_overlay(false, None, cx);
                            cx.notify();
                        } else if view.snapshot.audio.karaoke {
                            cx.notify();
                        } else {
                            view.audio.set_drag_overlay(
                                true,
                                Some((view.snapshot.audio.start, view.snapshot.audio.end)),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        view.audio.clear_drag_state(cx);
                        view.status = format!("音频选区失败：{error}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn flush_audio_drag(&mut self, cx: &mut Context<Self>) {
        if self.audio.drag_inflight {
            return;
        }
        if let Some(next_down) = self.audio.queued_down.take() {
            self.dispatch_audio_down(next_down, cx);
            return;
        }
        let (Some(gesture), Some(ms)) = (self.audio.gesture, self.audio.pending_ms.take()) else {
            return;
        };
        self.audio.drag_inflight = true;
        let finished = self.audio.finish_drag;
        if finished {
            self.audio.finish_drag = false;
        }
        let dragged = self.audio.drag_moved;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        let snap = self.audio_drag_snap(self.audio.snap_inverted);
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({
                    "op": "audio_action",
                    "action": if finished { "up" } else { "drag" },
                    "ms": ms,
                    "gesture": gesture,
                    "snap": snap,
                    "dragged": dragged,
                }))
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.audio.drag_inflight = false;
                match result {
                    Ok(reply) => {
                        if let Ok(state) = serde_json::from_value::<AudioState>(reply) {
                            view.sync_autocommit_active_line(&state);
                            view.snapshot.audio = state;
                            view.audio.sync_playback(&view.snapshot.audio, cx);
                        }
                        if let Some(next_down) = view.audio.queued_down.take() {
                            view.dispatch_audio_down(next_down, cx);
                            return;
                        }
                        if finished {
                            view.audio.gesture = None;
                            view.audio.set_drag_overlay(false, None, cx);
                            cx.notify();
                            return;
                        }
                        if view.audio.pending_ms.is_some() {
                            view.flush_audio_drag(cx);
                            return;
                        }
                        if !view.audio.pointer_down {
                            view.audio.gesture = None;
                            view.audio.set_drag_overlay(false, None, cx);
                            cx.notify();
                        } else if view.snapshot.audio.karaoke {
                            cx.notify();
                        } else {
                            // Pointer paused briefly during drag: reflect the
                            // exact host-snapped boundary on the overlay.
                            view.audio.set_drag_overlay(
                                true,
                                Some((view.snapshot.audio.start, view.snapshot.audio.end)),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        view.audio.clear_drag_state(cx);
                        view.status = format!("音频拖动失败：{error}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Keeps the active line's cached grid timestamps aligned after a drag
    /// settles when auto-commit is enabled, without waiting for a full snapshot.
    fn sync_autocommit_active_line(&mut self, state: &AudioState) {
        if !state.autocommit || state.karaoke || self.selected_line < 0 {
            return;
        }
        self.autocommit_timing = Some((self.selected_line, state.start, state.end));
    }
}
