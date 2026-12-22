use super::*;

impl Workspace {
    pub(super) fn invoke(&mut self, mut payload: Value, cx: &mut Context<Self>) {
        if (payload["op"] == "open" && payload["kind"] == "subtitle")
            || (payload["op"] == "command" && payload["name"].as_str().is_some_and(|name| name.starts_with("recent/subtitle/")))
        {
            return self.request_document_action(DocumentAction::Open(payload), cx);
        }
        if payload["op"] == "command" {
            if let Some((tool, subtool)) = payload["name"]
                .as_str()
                .and_then(visual_panel::command_tool)
            {
                self.follow_visual_command(tool, subtool, cx);
            }
            match payload["name"].as_str() {
                Some("app/exit") => return self.request_document_action(DocumentAction::Quit, cx),
                Some("subtitle/new") => return self.request_document_action(DocumentAction::New, cx),
                Some("subtitle/close") => return self.request_document_action(DocumentAction::Close, cx),
                Some("app/new_window") => {
                    self.open_new_window(cx);
                    return;
                }
                Some("app/about") => {
                    self.open_about(cx);
                    return;
                }
                Some("app/log") => {
                    self.open_log(cx);
                    return;
                }
                Some("app/language") => {
                    self.open_language(cx);
                    return;
                }
                Some("app/updates") => {
                    self.open_updates(cx);
                    return;
                }
                Some("edit/font") => {
                    self.open_font(cx);
                    return;
                }
                Some("tool/export") => {
                    self.open_export(cx);
                    return;
                }
                Some("tool/font_collector") => {
                    self.open_font_collector(cx);
                    return;
                }
                Some("tool/time/kanji") => {
                    self.open_kanji(cx);
                    return;
                }
                Some("subtitle/open/video") => {
                    self.pick_file("video", cx);
                    return;
                }
                Some(
                    name @ ("edit/color/primary"
                    | "edit/color/secondary"
                    | "edit/color/outline"
                    | "edit/color/shadow"),
                ) => {
                    let kind = match name {
                        "edit/color/secondary" => "secondary",
                        "edit/color/outline" => "outline",
                        "edit/color/shadow" => "shadow",
                        _ => "primary",
                    };
                    self.request_color(kind, cx);
                    return;
                }
                Some(name @ ("audio/save/clip" | "keyframe/save" | "timecode/save")) => {
                    self.save_media_file(
                        match name {
                            "audio/save/clip" => "audio_clip",
                            "keyframe/save" => "keyframes",
                            _ => "timecodes",
                        },
                        cx,
                    );
                    return;
                }
                Some("subtitle/spellcheck") => {
                    self.open_tool(Panel::Spelling, cx, |view, cx| {
                        view.spelling_request(json!({"action":"state"}), cx)
                    });
                    return;
                }
                Some("app/toggle/toolbar") => {
                    self.preferences_request(json!({"action":"apply","fields":{"App/Show Toolbar":if self.snapshot.show_toolbar {"0"} else {"1"}}}), cx);
                    return;
                }
                Some("app/options") => {
                    self.open_tool(Panel::Preferences, cx, |view, cx| {
                        view.preferences_request(json!({"action":"state"}), cx)
                    });
                    return;
                }
                Some("subtitle/attachment") => {
                    self.open_tool(Panel::Attachments, cx, |view, cx| {
                        view.attachment_request(json!({"action":"state"}), cx)
                    });
                    return;
                }
                Some("subtitle/open/charset") => {
                    self.open_tool(Panel::Files, cx, |view, cx| {
                        view.files.page = FilePage::Encoding;
                        view.file_tools_request(json!({"action":"state"}), cx);
                        view.pick_encoded_subtitle(cx);
                    });
                    return;
                }
                Some("subtitle/open/autosave") => {
                    self.open_tool(Panel::Files, cx, |view, cx| {
                        view.files.page = FilePage::Recovery;
                        view.file_tools_request(json!({"action":"state"}), cx);
                    });
                    return;
                }
                Some("subtitle/open") => {
                    self.pick_file("subtitle", cx);
                    return;
                }
                Some(
                    name @ ("video/open/dummy"
                    | "video/jump"
                    | "video/aspect/custom"
                    | "video/details"),
                ) => {
                    let page = match name {
                        "video/open/dummy" => VideoPage::Dummy,
                        "video/jump" => VideoPage::Jump,
                        "video/aspect/custom" => VideoPage::Aspect,
                        _ => VideoPage::Details,
                    };
                    self.open_tool(Panel::VideoSettings, cx, move |view, cx| {
                        view.video_settings.page = page;
                        view.video_settings.initialized = false;
                        view.video_settings_request("state", cx);
                    });
                    return;
                }
                Some("video/open") => {
                    self.pick_file("video", cx);
                    return;
                }
                Some("video/copy_coordinates") => {
                    self.copy_video_coordinates(cx);
                    return;
                }
                Some(
                    name @ ("video/frame/copy" | "video/frame/copy/raw" | "video/frame/copy/subs"),
                ) => {
                    self.copy_video_frame(
                        match name {
                            "video/frame/copy/raw" => "raw",
                            "video/frame/copy/subs" => "subs",
                            _ => "display",
                        },
                        cx,
                    );
                    return;
                }
                Some("video/zoom/in") => {
                    self.video_zoom_by(1., cx);
                    return;
                }
                Some("video/zoom/out") => {
                    self.video_zoom_by(-1., cx);
                    return;
                }
                Some("video/zoom/100") => {
                    self.video_zoom_actual(cx);
                    return;
                }
                Some("video/reset_pan") => {
                    self.video_view.pan = (0., 0.);
                    cx.notify();
                    return;
                }
                Some("video/detach") => {
                    self.show_video_window(cx);
                    return;
                }
                Some("audio/open") => {
                    self.pick_file("audio", cx);
                    return;
                }
                Some("keyframe/open") => {
                    self.pick_file("keyframes", cx);
                    return;
                }
                Some("timecode/open") => {
                    self.pick_file("timecodes", cx);
                    return;
                }
                Some("subtitle/save/as") => return self.save_document(true, None, cx),
                Some("subtitle/save") => return self.save_document(false, None, cx),
                Some(
                    name @ ("app/display/subs"
                    | "app/display/video_subs"
                    | "app/display/audio_subs"
                    | "app/display/full"),
                ) => {
                    // Container visibility and menu checks belong to this workspace.
                    self.show_audio = matches!(name, "app/display/audio_subs" | "app/display/full");
                    self.show_video = matches!(name, "app/display/video_subs" | "app/display/full");
                    self.sync_display_mode(cx);
                    cx.notify();
                    return;
                }
                Some(name) if is_fast_audio_command(name) => {
                    self.audio_command_fast(name.to_owned(), cx);
                    return;
                }
                Some(name)
                    if name.starts_with("audio/go_to") || name.starts_with("audio/scroll/") =>
                {
                    // These commands only move the waveform within the workspace.
                    let state = &self.snapshot.audio;
                    let start = match name {
                        "audio/go_to/start" => state.start - self.audio.span / 2,
                        "audio/go_to/end" => state.end - self.audio.span / 2,
                        "audio/scroll/left" => {
                            self.audio.view_start
                                - (self.audio.span * 128
                                    / f32::from(self.audio.bounds.borrow().size.width).max(1.)
                                        as i64)
                        }
                        "audio/scroll/right" => {
                            self.audio.view_start
                                + (self.audio.span * 128
                                    / f32::from(self.audio.bounds.borrow().size.width).max(1.)
                                        as i64)
                        }
                        _ => (state.start + state.end - self.audio.span) / 2,
                    };
                    self.audio.view_start =
                        start.clamp(0, (state.duration - self.audio.span).max(0));
                    self.refresh_audio(cx);
                    cx.notify();
                    return;
                }
                Some("am/manager" | "am/meta") => {
                    self.open_tool(Panel::Automation, cx, |view, cx| {
                        view.automation_request(json!({"action":"state"}), cx)
                    });
                    return;
                }
                Some("am/reload" | "am/reload/autoload") => {
                    let action = if payload["name"] == "am/reload" {
                        "reload_all"
                    } else {
                        "rescan"
                    };
                    self.automation_request(json!({"action":action}), cx);
                    return;
                }
                Some("edit/line/paste/over") => {
                    self.open_tool(Panel::Paste, cx, |view, cx| view.paste_request(false, cx));
                    return;
                }
                Some("tool/line/select") => {
                    self.open_search(true, cx);
                    return;
                }
                Some("subtitle/find" | "edit/find_replace") => {
                    self.open_search(false, cx);
                    return;
                }
                Some("subtitle/find/next") => {
                    if self.find_panel.initialized
                        && !self.find_panel.find.read(cx).value().is_empty()
                    {
                        self.search_request("find", cx);
                    } else {
                        self.open_search(false, cx);
                    }
                    return;
                }
                Some("tool/time/postprocess") => {
                    self.open_tool(Panel::Processor, cx, |view, cx| {
                        view.processor_request("state", cx)
                    });
                    return;
                }
                Some("tool/resampleres") => {
                    self.open_tool(Panel::Resample, cx, |view, cx| {
                        view.resample_request("state", cx)
                    });
                    return;
                }
                Some("time/shift") => {
                    self.open_tool(Panel::Timing, cx, |view, cx| {
                        view.shift_times_request("state", cx)
                    });
                    return;
                }
                Some("tool/style/assistant") => {
                    self.open_tool(Panel::Styling, cx, |view, cx| {
                        view.styling.line_id = -1;
                        view.styling.focus_pending = true;
                        view.refresh_document(cx);
                        view.styling_action("start", None, cx);
                    });
                    return;
                }
                Some("tool/styling_assistant/commit") => {
                    self.styling_action("commit", None, cx);
                    return;
                }
                Some("tool/styling_assistant/preview") => {
                    self.styling_action("preview", None, cx);
                    return;
                }
                Some("tool/translation_assistant") => {
                    self.open_tool(Panel::Translation, cx, |view, cx| {
                        view.translation_action("start", cx)
                    });
                    return;
                }
                Some(name) if name.starts_with("tool/translation_assistant/") => {
                    let action = match name.rsplit('/').next().unwrap_or_default() {
                        "commit" => "commit",
                        "preview" => "preview",
                        "next" => "next",
                        "prev" => "prev",
                        _ => "insert_original",
                    };
                    self.translation_action(action, cx);
                    return;
                }
                Some("tool/style/manager") => {
                    self.open_tool(Panel::Styles, cx, |view, cx| {
                        view.refresh_document(cx);
                        view.refresh_library(cx);
                    });
                    return;
                }
                Some("subtitle/properties") => {
                    self.open_tool(Panel::Project, cx, |view, cx| view.refresh_document(cx));
                    return;
                }
                _ => {}
            }
        }
        if payload["op"] == "audio_action"
            && matches!(
                payload["action"].as_str(),
                Some("snap" | "gain" | "volume" | "rate")
            )
        {
            self.audio_action_fast(payload, cx);
            return;
        }
        if payload["op"] == "command" && self.selected_line >= 0 {
            let range = self.editor.read(cx).selected_range();
            // The host indexes the escaped ASS text in UTF-8 bytes.
            let raw = self.editor.read(cx).value();
            let start = ass_offset(&raw, range.start);
            let end = if range.is_empty() { start } else { ass_offset(&raw, range.end) };
            payload["text_selection"] = json!([start, end]);
        }
        self.submit(payload, None, cx);
    }

    pub(super) fn handle_key(
        &mut self,
        event: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.host_dialog, Some(HostDialog::Kanji(_))) {
            self.handle_kanji_key(event, window, cx);
            return;
        }
        let key = &event.keystroke;
        // The script dialog owns the keyboard while it is up: its keys never
        // reach the document, and the window's own shortcuts stay quiet.
        if self.script_dialog.is_some() {
            if self.handle_script_dialog_key(event, window, cx) {
                cx.stop_propagation();
            }
            cx.notify();
            return;
        }
        // A host notice behaves like a modal: Enter or Escape acknowledges it.
        if !self.notices.is_empty()
            && matches!(key.key.as_str(), "escape" | "enter" | "return" | "space")
        {
            self.notices.remove(0);
            cx.notify();
            return;
        }
        if self.active_panel == Panel::Hotkeys && self.hotkeys.recording {
            if key.key == "escape" {
                self.hotkeys.recording = false;
            } else if !matches!(
                key.key.as_str(),
                "shift" | "control" | "alt" | "cmd" | "platform"
            ) {
                let mut combo = String::new();
                if if cfg!(target_os = "macos") {
                    key.modifiers.platform
                } else {
                    key.modifiers.control
                } {
                    combo.push_str("Ctrl-");
                }
                if key.modifiers.alt {
                    combo.push_str("Alt-");
                }
                if key.modifiers.shift {
                    combo.push_str("Shift-");
                }
                combo.push_str(&hotkey_key(&key.key));
                self.hotkeys
                    .key
                    .update(cx, |state, cx| state.set_value(combo, window, cx));
                self.hotkeys.recording = false;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let primary = if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        };
        if primary && key.modifiers.shift && key.key == "p" {
            self.active_panel = Panel::Commands;
            self.refresh_catalog(cx);
            self.command_search
                .update(cx, |state, cx| state.focus(window, cx));
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let translation_focused = self
            .translation
            .editor
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let styling_focused = self
            .styling
            .input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let assistant_context = if self.active_panel == Panel::Translation && translation_focused {
            Some("Translation Assistant")
        } else if self.active_panel == Panel::Styling && styling_focused {
            Some("Styling Assistant")
        } else {
            None
        };
        if let Some(context) = assistant_context {
            let shortcut = match key.key.as_str() {
                "f8" => "F8",
                "pageup" => "PageUp",
                "pagedown" => "PageDown",
                "home" => "Home",
                "end" => "End",
                "insert" => "Insert",
                _ => "",
            };
            if !shortcut.is_empty() && !primary && !key.modifiers.alt && !key.modifiers.shift {
                if let Some(command) = self.catalog.shortcut(context, shortcut) {
                    let name = command.name.clone();
                    if context == "Styling Assistant"
                        && matches!(name.as_str(), "grid/line/next" | "grid/line/prev")
                    {
                        self.styling_action(
                            if name.ends_with("next") {
                                "next"
                            } else {
                                "prev"
                            },
                            None,
                            cx,
                        );
                    } else {
                        self.invoke(json!({"op":"command", "name":name}), cx);
                    }
                    cx.stop_propagation();
                    return;
                }
            }
        }
        let editor_focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let input_focused = window.has_focused_input(cx);
        let command_search_focused = self
            .command_search
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if editor_focused {
            if key.modifiers.alt && !primary && !key.modifiers.shift
                && matches!(key.key.as_str(), "1" | "2" | "3" | "4")
            {
                let combo = format!("Alt-{}", key.key);
                if let Some(command) = self.catalog.shortcut("Subtitle Edit Box", &combo) {
                    self.invoke(json!({"op":"command", "name": command.name}), cx);
                    cx.stop_propagation();
                    return;
                }
            }
            let line_break =
                key.key == "enter" && key.modifiers.shift && !primary && !key.modifiers.alt;
            let hard_space = key.key == "space"
                && if cfg!(target_os = "macos") {
                    key.modifiers.alt && !primary && !key.modifiers.shift
                } else {
                    primary && key.modifiers.shift && !key.modifiers.alt
                };
            if line_break || hard_space {
                let text = if hard_space {
                    "\\h"
                } else if self.snapshot.appearance.soft_line_break {
                    "\\n"
                } else {
                    "\\N"
                };
                self.editor
                    .update(cx, |state, cx| state.replace(text, window, cx));
                self.editor_dirty_line = self.selected_line;
                let text = self.editor_text(cx);
                self.invoke(json!({"op":"edit", "id":self.selected_line, "ids":self.snapshot.selected, "text":text}), cx);
                cx.stop_propagation();
                return;
            }
        }
        // A character key belongs to whichever text field has focus. With no text
        // focus there is nothing to type into, so the key is only a shortcut:
        // macOS reports Option+letter as a character, and dropping those here is
        // what used to make every Alt+letter binding dead in the grid.
        if event.prefer_character_input
            && (input_focused || editor_focused || command_search_focused)
        {
            return;
        }
        // A form field keeps the keys that would type into it, but command
        // shortcuts still have to reach the catalog: pressing Cmd+S with the
        // filter box focused must save, not be swallowed.
        if input_focused && !editor_focused && !command_search_focused && !primary {
            return;
        }
        if command_search_focused {
            if !primary
                || matches!(
                    key.key.as_str(),
                    "a" | "c" | "v" | "x" | "left" | "right" | "up" | "down"
                )
            {
                return;
            }
            let mut binding = Vec::new();
            if primary {
                binding.push("Ctrl");
            }
            if key.modifiers.alt {
                binding.push("Alt");
            }
            if key.modifiers.shift {
                binding.push("Shift");
            }
            let key_name = hotkey_key(&key.key);
            binding.push(&key_name);
            if let Some(command) = self.catalog.shortcut("Subtitle Grid", &binding.join("-")) {
                let name = command.name.clone();
                self.invoke(json!({"op":"command","name":name}), cx);
                cx.stop_propagation();
            }
            return;
        }
        if editor_focused
            && (!primary
                || matches!(
                    key.key.as_str(),
                    "a" | "c" | "v" | "x" | "left" | "right" | "up" | "down"
                ))
        {
            return;
        }
        let mut combo = String::new();
        if primary {
            combo.push_str("Ctrl-");
        }
        if key.modifiers.alt {
            combo.push_str("Alt-");
        }
        if key.modifiers.shift {
            combo.push_str("Shift-");
        }
        let name = hotkey_key(&key.key);
        combo.push_str(&name);
        let context = if command_search_focused {
            "Subtitle Grid"
        } else {
            self.key_context(window, cx)
        };
        if context == "Video" && self.timeline.five_second_arrows && matches!(combo.as_str(), "Left" | "Right") {
            self.skip_video(combo == "Right", cx);
            cx.stop_propagation();
            return;
        }
        let command = self.catalog.shortcut(context, &combo).or_else(|| {
            let keypad = keypad_name(&key.key)?;
            let alternate = combo.strip_suffix(&name)?;
            self.catalog
                .shortcut(context, &format!("{alternate}{keypad}"))
        });
        if let Some(command) = command {
            let name = command.name.clone();
            self.invoke(json!({"op":"command", "name":name}), cx);
            cx.stop_propagation();
        } else if context == "Video" && combo == "Space" {
            // Space plays and pauses, as in the transport row: video/play only
            // starts playback, so the toggle has to pick the stop side itself.
            let name = if self.snapshot.playing {
                "video/stop"
            } else {
                "video/play"
            };
            self.invoke(json!({"op":"command", "name":name}), cx);
            cx.stop_propagation();
        }
    }

    /// Resolve the Aegisub hotkey context from the widget that owns the keyboard.
    pub(super) fn key_context(&self, window: &mut Window, cx: &mut Context<Self>) -> &'static str {
        if self.editor.read(cx).focus_handle(cx).is_focused(window) {
            return "Subtitle Edit Box";
        }
        match self.key_focus {
            KeyFocus::Audio => "Audio",
            KeyFocus::Video => "Video",
            KeyFocus::Grid => match self.active_panel {
                Panel::Visual => "Video",
                _ => "Subtitle Grid",
            },
        }
    }

    pub(crate) fn set_key_focus(&mut self, focus: KeyFocus, cx: &mut Context<Self>) {
        let media_changed = match focus {
            KeyFocus::Video => {
                let changed = self.last_media_focus != MediaFocus::Video;
                self.last_media_focus = MediaFocus::Video;
                changed
            }
            KeyFocus::Audio => {
                let changed = self.last_media_focus != MediaFocus::Audio;
                self.last_media_focus = MediaFocus::Audio;
                changed
            }
            KeyFocus::Grid => false,
        };
        if self.key_focus != focus || media_changed {
            self.key_focus = focus;
            if self.subtitle_follow_playback && matches!(focus, KeyFocus::Video | KeyFocus::Audio) {
                self.follow_subtitle_playback(true, cx);
            }
            cx.notify();
        }
    }

    /// Claim the shortcut context for a panel the user just clicked. The window
    /// also has to focus the workspace itself: clicking a plain div leaves no
    /// focused element behind, and then no key ever reaches `handle_key`.
    pub(crate) fn claim_key_focus(
        &mut self,
        focus: KeyFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_key_focus(focus, cx);
        self.focus_handle.focus(window, cx);
    }

    /// Which panel owns the keyboard right now. The focused one gets an accent
    /// outline, so the shortcut context is visible instead of implicit.
    pub(super) fn focus_area(&self, window: &mut Window, cx: &mut Context<Self>) -> KeyFocus {
        if self.editor.read(cx).focus_handle(cx).is_focused(window) {
            return KeyFocus::Grid;
        }
        match self.key_focus {
            KeyFocus::Grid => match self.active_panel {
                Panel::Visual => KeyFocus::Video,
                _ => KeyFocus::Grid,
            },
            other => other,
        }
    }

    /// Shortcut hints for the status bar. Keys come from the host hotkey table so
    /// remapped bindings show up here too; the labels are the short UI names.
    pub(super) fn shortcut_hints(&self, context: &str) -> Option<(&'static str, Vec<(String, &'static str)>)> {
        let (_, label, items) = SHORTCUT_HINTS
            .iter()
            .find(|(name, _, _)| *name == context)?;
        let hints: Vec<_> = items
            .iter()
            .filter_map(|(command, text)| {
                if context == "Video" && self.timeline.five_second_arrows {
                    match *command {
                        "video/frame/prev" => return Some((pretty_key("Left"), "后退 5 秒")),
                        "video/frame/next" => return Some((pretty_key("Right"), "前进 5 秒")),
                        _ => {}
                    }
                }
                self.catalog
                    .keys(context, command)
                    .map(|key| (pretty_key(key), *text))
            })
            .take(4)
            .collect();
        (!hints.is_empty()).then_some((*label, hints))
    }
}
