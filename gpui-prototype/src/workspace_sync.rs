use super::*;
use anyhow::Context as _;

impl Workspace {
    pub(super) fn apply_snapshot(&mut self, mut snapshot: Snapshot, cx: &mut Context<Self>) {
        if !self.subtitle_widths_loaded {
            self.subtitle_column_widths =
                serde_json::from_str(&snapshot.appearance.grid_widths).unwrap_or_default();
            self.subtitle_widths_loaded = true;
        }
        let was_playing = self.snapshot.playing || self.snapshot.audio.playing;
        self.video_audio_sync = snapshot.video_audio_sync;
        self.subtitle_follow_playback = snapshot.video_follow_playback;
        // A tool's command reply can drain the same host queue as the main poll.
        let notices = std::mem::take(&mut snapshot.notices);
        let mut forwarded = std::mem::take(&mut snapshot.commands);
        if self.detached.is_some() && (!notices.is_empty() || !forwarded.is_empty()) {
            let commands = std::mem::take(&mut forwarded);
            cx.defer(move |cx| {
                if let Some(main) = MAIN_VIEW.with(|main| main.borrow().clone()) {
                    let _ = main.update(cx, |view, cx| {
                        view.notices.extend(notices);
                        for name in commands {
                            view.invoke(json!({"op":"command", "name":name}), cx);
                        }
                        cx.notify();
                    });
                }
            });
        } else {
            self.notices.extend(notices);
        }
        if snapshot.playing != self.snapshot.playing {
            self.visual.drawn = None;
            if snapshot.playing {
                self.visual.queue.clear();
                if self.visual.dragging {
                    self.queue_visual(json!({"action":"cancel"}), cx);
                    self.visual.dragging = false;
                }
            }
        }
        let document_changed = snapshot.file != self.snapshot.file;
        let details_changed = snapshot.details_revision != self.snapshot.details_revision;
        let catalog_immediate = snapshot.modified != self.snapshot.modified
            || snapshot.selected.len().min(2) != self.snapshot.selected.len().min(2)
            || snapshot.video != self.snapshot.video
            || snapshot.timecodes != self.snapshot.timecodes
            || snapshot.show_toolbar != self.snapshot.show_toolbar
            || document_changed
            || details_changed;
        let catalog_debounced = !catalog_immediate
            && (snapshot.revision != self.snapshot.revision
                || snapshot.selected != self.snapshot.selected);
        if document_changed {
            self.document.style_form.dirty.clear();
            self.document.script_form.dirty.clear();
            self.properties_dirty = false;
        }
        if snapshot.audio.render_revision != self.snapshot.audio.render_revision {
            self.audio.tile_inflight.clear();
        }
        self.audio.gain = snapshot.audio.gain;
        let audio_changed = snapshot.audio.epoch != self.snapshot.audio.epoch
            || snapshot.audio.loaded != self.snapshot.audio.loaded;
        if audio_changed {
            self.audio.view_start = 0;
            self.last_audio_position = None;
            self.clear_audio_image(cx);
            self.audio.tile_inflight.clear();
            self.audio.clear_drag_state(cx);
        }
        let active_exists = snapshot.lines.iter().any(|line| line.id == snapshot.active);
        let selected = if active_exists { snapshot.active } else { -1 };
        let active_changed = selected != self.selected_line;
        if active_changed || audio_changed {
            self.audio.follow_selection(&snapshot.audio);
        }
        if snapshot.audio.spectrum != self.snapshot.audio.spectrum {
            self.audio.mode = if snapshot.audio.spectrum {
                "spectrum"
            } else {
                "waveform"
            };
        }
        self.selected_line = selected;
        // Keep two preceding rows in view when timing advances. Pointer
        // gestures keep the picked row where it was hit.
        if active_changed && !self.follow_suppressed && selected >= 0 {
            let filter = self.search.read(cx).value().to_lowercase();
            if let Some(index) = snapshot
                .lines
                .iter()
                .filter(|line| matches_subtitle_filter(line, &filter))
                .position(|line| line.id == selected)
            {
                self.list_scroll_handle.scroll_to_item_strict_with_offset(
                    index,
                    gpui_kit::ScrollStrategy::Top,
                    2,
                );
            }
        }
        self.follow_suppressed = false;
        let media_changed = snapshot.video_epoch != self.video_epoch
            || snapshot.video != self.snapshot.video
            || snapshot.aspect != self.snapshot.aspect;
        if document_changed || snapshot.revision != self.snapshot.revision {
            self.subtitle_filter_cache = None;
            if self.active_panel == Panel::Translation && self.translation.state.available {
                let state = &self.translation.state;
                match snapshot.lines.iter().find(|line| line.id == state.id) {
                    None => self.translation.state = TranslationState::default(),
                    Some(line) if line.text != state.line_text => self.translation_action("inspect", cx),
                    _ => {}
                }
            }
        }
        if snapshot.video_epoch != self.video_epoch {
            // A new or unloaded video starts with its own picture, zoom and pan.
            self.reset_video_view(cx);
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            self.clear_subtitle_layer(cx);
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if snapshot.subtitles_provider != self.snapshot.subtitles_provider {
            self.clear_subtitle_layer(cx);
            if let Some(image) = self.video_view.image.take() {
                cx.drop_image(image, None);
            }
            self.video_view.serial = -1;
            self.video_view.frame = -1;
        }
        self.video_epoch = snapshot.video_epoch;
        if active_changed {
            self.editor_line_id = -1;
            self.editor_dirty_line = -1;
        } else if self.editor_dirty_line == selected {
            if let Some(line) = snapshot.lines.iter().find(|line| line.id == selected) {
                if self.editor_text(cx) == line.text {
                    self.editor_dirty_line = -1;
                }
            }
        }
        self.last_state_sig = Some(snapshot.state_signature());
        self.autocommit_timing = None;
        self.title_dirty |= match self.detached {
            None => document_changed,
            Some(Panel::Video) => document_changed || self.snapshot.video_path != snapshot.video_path,
            _ => false,
        };
        let was_audio_playing = self.snapshot.audio.playing;
        let prev_video_time = self.snapshot.video_time;
        self.snapshot = snapshot;
        if self.snapshot.audio.playing {
            self.last_audio_position = Some(self.snapshot.audio.position);
        }
        if !was_playing && self.snapshot.playing {
            self.last_media_focus = MediaFocus::Video;
        } else if !was_audio_playing && self.snapshot.audio.playing && !self.snapshot.playing {
            self.last_media_focus = MediaFocus::Audio;
        }
        self.audio.sync_playback(&self.snapshot.audio, cx);
        let scrolled = if self.snapshot.audio.playing {
            if self.video_audio_sync {
                self.audio
                    .follow_time(&self.snapshot.audio, self.snapshot.audio.position)
            } else {
                self.audio.follow_playback(&self.snapshot.audio)
            }
        } else if self.video_audio_sync
            && self.snapshot.video
            && (self.snapshot.playing || self.snapshot.video_time != prev_video_time)
            && !self.audio.is_dragging_or_pending()
        {
            self.audio
                .follow_time(&self.snapshot.audio, self.snapshot.video_time)
        } else {
            false
        };
        if scrolled {
            self.audio.sync_viewport(cx);
        }
        if self.video_audio_sync && self.snapshot.video && !self.snapshot.playing {
            if self.snapshot.audio.playing {
                self.sync_video_to_audio_time(self.snapshot.audio.position, false, cx);
            } else if was_audio_playing {
                if let Some(pos) = self.last_audio_position {
                    self.sync_video_to_audio_time(pos, true, cx);
                }
            }
        }
        if self.subtitle_follow_playback {
            self.follow_subtitle_playback(false, cx);
        }
        if !was_playing && (self.snapshot.playing || self.snapshot.audio.playing) {
            self.poll_wake.wake();
        }
        self.sync_script_dialog(cx);
        if catalog_immediate {
            self.refresh_catalog(cx);
        } else if catalog_debounced {
            self.schedule_catalog_refresh(cx);
        }
        if details_changed || document_changed || media_changed {
            self.refresh_document(cx);
        }
        if self.active_panel == Panel::Subtitles {
            self.refresh_audio(cx);
        }
        self.refresh_video_frame(cx);
        if self.active_panel == Panel::Attachments
            && self.snapshot.revision != self.attachments.state.revision
        {
            self.attachment_request(json!({"action":"state"}), cx);
        }
        let visual_state = (
            self.snapshot.revision,
            self.snapshot.frame,
            self.snapshot.active,
            self.video_epoch as i64,
        );
        if self.active_panel == Panel::Visual
            && !self.snapshot.playing
            && self.visual.view_tool == ViewTool::Edit
            && !self.visual.dragging
            && self.visual.drawn != Some(visual_state)
        {
            self.visual.drawn = Some(visual_state);
            self.queue_visual(json!({"action":"draw"}), cx);
        }
        for name in forwarded {
            self.invoke(json!({"op": "command", "name": name}), cx);
        }
        cx.notify();
    }

    /// Which media clock the subtitle list follows and highlights. While one
    /// stream is playing it always wins (Aegisub plays only one at a time);
    /// while paused, video-audio sync unifies both and otherwise focus picks.
    pub(super) fn active_playback_target(&self) -> (MediaFocus, Option<i64>) {
        if self.snapshot.playing && self.snapshot.video {
            return (MediaFocus::Video, Some(self.snapshot.video_time));
        }
        if self.snapshot.audio.playing && self.snapshot.audio.loaded {
            return (MediaFocus::Audio, Some(self.snapshot.audio.position));
        }
        let audio_time = self.last_audio_position.unwrap_or(self.snapshot.audio.start);
        if self.video_audio_sync {
            if self.snapshot.video {
                return (MediaFocus::Video, Some(self.snapshot.video_time));
            }
            if self.snapshot.audio.loaded {
                return (MediaFocus::Audio, Some(audio_time));
            }
            return (MediaFocus::Video, None);
        }
        let focus = match self.key_focus {
            KeyFocus::Audio => MediaFocus::Audio,
            KeyFocus::Video => MediaFocus::Video,
            KeyFocus::Grid => self.last_media_focus,
        };
        match focus {
            MediaFocus::Audio if self.snapshot.audio.loaded => {
                (MediaFocus::Audio, Some(audio_time))
            }
            MediaFocus::Video if self.snapshot.video => {
                (MediaFocus::Video, Some(self.snapshot.video_time))
            }
            _ if self.snapshot.video => (MediaFocus::Video, Some(self.snapshot.video_time)),
            _ if self.snapshot.audio.loaded => (MediaFocus::Audio, Some(audio_time)),
            _ => (focus, None),
        }
    }

    pub(super) fn follow_subtitle_playback(
        &mut self,
        force_scroll: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let (_, Some(time_ms)) = self.active_playback_target() else {
            return false;
        };
        let live_timing = self.autocommit_timing;
        let filter = self.search.read(cx).value().to_lowercase();
        let matched = self
            .snapshot
            .lines
            .iter()
            .filter(|line| matches_subtitle_filter(line, &filter))
            .enumerate()
            .find_map(|(visible_index, line)| {
                let (start, end) = line.timing(live_timing);
                (start <= time_ms && time_ms < end).then_some((visible_index, line.id))
            });
        match matched {
            Some((visible_index, line_id)) => {
                if force_scroll || self.last_followed_line_id != Some(line_id) {
                    self.last_followed_line_id = Some(line_id);
                    self.list_scroll_handle.scroll_to_item_strict_with_offset(
                        visible_index,
                        gpui_kit::ScrollStrategy::Top,
                        2,
                    );
                    true
                } else {
                    false
                }
            }
            None => {
                if self.last_followed_line_id.is_some() {
                    self.last_followed_line_id = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub(super) fn apply_playback(&mut self, playback: PlaybackSnapshot, cx: &mut Context<Self>) {
        if self.snapshot.video != playback.video || self.video_epoch != playback.video_epoch {
            return;
        }
        let frame = self.snapshot.frame;
        let prev_video_time = self.snapshot.video_time;
        let prev_rate = self.snapshot.playback_rate;
        let prev_audio_rate = self.snapshot.audio.rate;
        let playing = self.snapshot.playing;
        let audio_playing = self.snapshot.audio.playing;
        let prev_audio_position = self.snapshot.audio.position;
        let audio_start = self.snapshot.audio.start;
        let audio_end = self.snapshot.audio.end;
        self.snapshot.frame = playback.frame;
        self.snapshot.video_time = playback.video_time;
        if playback.playback_rate > 0. {
            self.snapshot.playback_rate = playback.playback_rate;
            self.snapshot.audio.rate = playback.playback_rate;
        }
        self.snapshot.playing = playback.playing;
        self.snapshot.audio.playing = playback.audio_playing;
        self.snapshot.audio.position = playback.audio_position;
        if self.snapshot.audio.playing {
            self.last_audio_position = Some(self.snapshot.audio.position);
        }
        if !playing && self.snapshot.playing {
            self.last_media_focus = MediaFocus::Video;
        } else if !audio_playing && self.snapshot.audio.playing && !self.snapshot.playing {
            self.last_media_focus = MediaFocus::Audio;
        }
        if !self.audio.is_dragging_or_pending()
            && playback.audio_epoch == self.snapshot.audio.epoch
        {
            self.snapshot.audio.start = playback.audio_start;
            self.snapshot.audio.end = playback.audio_end;
        }
        let more_audio_decoded = playback.audio_epoch == self.snapshot.audio.epoch
            && playback.audio_decoded_samples > self.snapshot.audio.decoded_samples;
        if more_audio_decoded {
            self.snapshot.audio.decoded_samples = playback.audio_decoded_samples;
        }
        self.audio.sync_playback(&self.snapshot.audio, cx);
        let scrolled = if self.snapshot.audio.playing {
            if self.video_audio_sync {
                self.audio
                    .follow_time(&self.snapshot.audio, self.snapshot.audio.position)
            } else {
                self.audio.follow_playback(&self.snapshot.audio)
            }
        } else if self.video_audio_sync
            && self.snapshot.video
            && (self.snapshot.playing || self.snapshot.video_time != prev_video_time)
            && !self.audio.is_dragging_or_pending()
        {
            self.audio
                .follow_time(&self.snapshot.audio, self.snapshot.video_time)
        } else {
            false
        };
        if scrolled {
            self.audio.sync_viewport(cx);
        }
        if (scrolled || more_audio_decoded) && self.active_panel == Panel::Subtitles {
            self.refresh_audio(cx);
        }
        if self.video_audio_sync && self.snapshot.video && !self.snapshot.playing {
            if self.snapshot.audio.playing {
                self.sync_video_to_audio_time(self.snapshot.audio.position, false, cx);
            } else if audio_playing {
                if let Some(pos) = self.last_audio_position {
                    self.sync_video_to_audio_time(pos, true, cx);
                }
            }
        }
        let followed = if self.subtitle_follow_playback {
            self.follow_subtitle_playback(false, cx)
        } else {
            false
        };
        // Repaint only when a visible playback value changes.
        if self.snapshot.frame != frame
            || self.snapshot.playback_rate != prev_rate
            || self.snapshot.audio.rate != prev_audio_rate
            || self.snapshot.playing != playing
            || self.snapshot.audio.playing != audio_playing
            || self.snapshot.audio.start != audio_start
            || self.snapshot.audio.end != audio_end
            || scrolled
            || followed
            || (self.video_audio_sync
                && self.snapshot.audio.playing
                && self.snapshot.audio.position != prev_audio_position)
        {
            cx.notify();
        }
        if self.snapshot.frame != frame {
            self.refresh_video_frame(cx);
        }
    }

    fn schedule_catalog_refresh(&mut self, cx: &mut Context<Self>) {
        let seq = self.catalog_debounce_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let counter = self.catalog_debounce_seq.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            if counter.load(Ordering::Relaxed) != seq {
                return;
            }
            if let Some(view) = weak.upgrade() {
                let _ = view.update(cx, |view, cx| view.refresh_catalog(cx));
            }
        })
        .detach();
    }

    pub(super) fn refresh_document(&mut self, cx: &mut Context<Self>) {
        if !self.document_refresh.request() {
            return;
        }
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op":"document"}))
                .await
                .and_then(|value| {
                    serde_json::from_value::<DocumentDetails>(value)
                        .context("invalid document details")
                });
            let _ = weak.update(cx, |view, cx| {
                if view.document_refresh.finish() {
                    return view.refresh_document(cx);
                }
                match result {
                    Ok(details) => view.document.details = details,
                    Err(error) => view.status = format!("项目属性读取失败：{error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_display_mode(&mut self, cx: &mut Context<Self>) {
        if self.detached.is_some() {
            return;
        }
        for command in &mut Arc::make_mut(&mut self.catalog).commands {
            command.active = match command.name.as_str() {
                "app/display/subs" => !self.show_audio && !self.show_video,
                "app/display/audio_subs" => self.show_audio && !self.show_video,
                "app/display/video_subs" => !self.show_audio && self.show_video,
                "app/display/full" => self.show_audio && self.show_video,
                _ => continue,
            };
        }
        install_native_menus(&self.catalog, cx);
    }

    pub(super) fn refresh_catalog(&mut self, cx: &mut Context<Self>) {
        self.catalog_debounce_seq.fetch_add(1, Ordering::Relaxed);
        if !self.catalog_refresh.request() {
            return;
        }
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op":"catalog"}))
                .await
                .and_then(|value| {
                    serde_json::from_value::<Catalog>(value).context("invalid command catalog")
                });
            let _ = weak.update(cx, |view, cx| {
                if view.catalog_refresh.finish() {
                    return view.refresh_catalog(cx);
                }
                match result {
                    Ok(catalog) => {
                        view.catalog = Arc::new(catalog);
                        view.sync_display_mode(cx);
                    }
                    Err(error) => view.status = format!("命令读取失败：{error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
