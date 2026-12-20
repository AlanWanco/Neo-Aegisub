use super::*;


impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(dark) = self.theme_reveal.advance(self.snapshot.dark, window, cx) {
            if dark != Theme::global(cx).is_dark() {
                Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
                workspace_theme::apply(cx);
            }
        }
        let show_audio = self.show_audio || self.video_popped;
        self.audio.set_cursor_visible(
            self.active_panel == Panel::Subtitles
                && show_audio
                && self.notices.is_empty()
                && self.snapshot.progress.is_none()
                && self.script_dialog.is_none()
                && self.host_dialog.is_none()
                && self.color_dialog.is_none()
                && !self.theme_reveal.is_active(),
            cx,
        );
        let compact = self.sidebar_collapsed
            .unwrap_or(f32::from(window.viewport_size().width) < 1150.);
        let sidebar_width = gpui_kit::base::spring("workspace-sidebar-width",
            if compact { 60_f32 } else { 164_f32 },
            gpui_kit::base::Spring::new(Duration::from_millis(280)).with_damping(0.85),
            window, cx);
        let focus_area = self.focus_area(window, cx);
        self.sync_native_video(window, cx);
        let mut template = false;
        if let Some(line) = self
            .snapshot
            .lines
            .iter()
            .find(|line| line.id == self.selected_line)
        {
            template = line.comment && line.effect.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("template"));
            if self.editor_line_id != line.id {
                self.ass.invalidate();
                // "Show original" means the text this line had when it was picked,
                // so it is captured on selection rather than every frame.
                self.editor_original = line.text.clone();
                let text = line.text.clone();
                self.editor
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.editor_line_id = line.id;
                self.editor_dirty_line = -1;
            } else if self.editor_dirty_line != line.id
                && !self.editor.read(cx).focus_handle(cx).is_focused(window)
                && self.editor.read(cx).value().as_ref() != line.text
            {
                // A change made in Aegisub (undo, Lua, or the original editor) replaces the local draft.
                // Never while the editor has focus: `set_value` resets the selection to
                // 0..0, and doing that in the middle of an IME composition throws the
                // caret back to the start of the line.
                let text = line.text.clone();
                self.editor
                    .update(cx, |state, cx| state.set_value(text, window, cx));
            }
        }
        if let Some([start, end]) = self.pending_text_selection.take() {
            self.editor
                .update(cx, |state, cx| state.set_selected_range(start..end, cx));
        }
        self.refresh_ass_editor(template, window, cx);
        if let Some(line) = self
            .snapshot
            .lines
            .iter()
            .find(|line| line.id == self.selected_line)
        {
            if self.properties_line_id != line.id || !self.properties_dirty {
                for (key, input) in &self.property_inputs {
                    let value = match *key {
                        "start" | "end" => {
                            let ms = if self.snapshot.audio.loaded {
                                if *key == "start" {
                                    self.snapshot.audio.start
                                } else {
                                    self.snapshot.audio.end
                                }
                            } else if *key == "start" {
                                line.start
                            } else {
                                line.end
                            };
                            if self.time_in_frames {
                                self.snapshot
                                    .fps
                                    .filter(|fps| *fps > 0.)
                                    .map(|fps| (ms as f64 * fps / 1000.).round() as i64)
                                    .map(|frame| frame.to_string())
                                    .unwrap_or_else(|| format_time(ms))
                            } else {
                                format_time(ms)
                            }
                        }
                        "layer" => line.layer.to_string(),
                        "style" => line.style.clone(),
                        "actor" => line.actor.clone(),
                        "effect" => line.effect.clone(),
                        "margin_left" => line.margin[0].to_string(),
                        "margin_right" => line.margin[1].to_string(),
                        _ => line.margin[2].to_string(),
                    };
                    if input.read(cx).value().as_ref() != value {
                        input.update(cx, |state, cx| state.set_value(value, window, cx));
                    }
                }
                self.properties_line_id = line.id;
                self.properties_dirty = false;
            }
        }
        if !self.timeline.dragging
            && !self.timeline.seeking
            && self.timeline.pending_frame.is_none()
        {
            let position =
                self.snapshot.frame as f32 / (self.snapshot.frame_count - 1).max(1) as f32;
            if (self.timeline.slider.read(cx).value().start() - position).abs() > 0.000001 {
                self.timeline
                    .slider
                    .update(cx, |state, cx| state.set_value(position, window, cx));
            }
        }
        if let Some(text) = self.translation.pending_text.take() {
            self.translation
                .editor
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        if self.translation.focus_pending && self.active_panel == Panel::Translation {
            self.translation.focus_pending = false;
            self.translation
                .editor
                .update(cx, |state, cx| state.focus(window, cx));
        }
        if self.active_panel == Panel::Styling {
            self.styling.sync(&self.snapshot, window, cx);
        }
        self.document.sync(window, cx);
        self.timing.sync(window, cx);
        self.resample.sync(window, cx);
        self.processor.sync(window, cx);
        self.video_settings.sync(window, cx);
        if self.active_panel == Panel::Spelling {
            self.spelling.sync(window, cx);
        }
        if self.active_panel == Panel::Preferences {
            PreferencesPanel::sync(self, window, cx);
        }
        if self.active_panel == Panel::Hotkeys {
            self.hotkeys.sync(window, cx);
        }
        if self.active_panel == Panel::Search {
            self.find_panel.sync(window, cx);
        }
        let dark = Theme::global(cx).is_dark();
        let p = Palette::new(dark);
        let canvas = p.canvas;
        let border = p.divider;
        let muted = p.muted;
        let root = div()
            .id("aegisub-gpui-workspace")
            .track_focus(&self.focus_handle)
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| view.open_dropped(paths, cx)))
            .on_mouse_move(
                cx.listener(|view, event: &gpui_kit::MouseMoveEvent, window, cx| {
                    if let Some(drag) = view.layout_drag {
                        if event.pressed_button == Some(gpui_kit::MouseButton::Left) {
                            match drag {
                                WorkspaceResizeDrag::SubtitleEditor {
                                    start_y,
                                    start_height,
                                } => {
                                    view.subtitle_editor_height = (start_height
                                        + f32::from(event.position.y - start_y))
                                    .clamp(150., 420.);
                                }
                                WorkspaceResizeDrag::AudioPanel {
                                    start_y,
                                    start_height,
                                } => {
                                    view.audio_panel_height = (start_height
                                        + f32::from(event.position.y - start_y))
                                    .clamp(64., 320.);
                                }
                                WorkspaceResizeDrag::VideoPanel {
                                    start_y,
                                    start_height,
                                } => {
                                    let max_height = view.max_video_panel_height(window);
                                    view.video_panel_height = Some(
                                        (start_height + f32::from(event.position.y - start_y))
                                            .clamp(120., max_height),
                                    );
                                }
                                WorkspaceResizeDrag::PropertiesRail {
                                    start_x,
                                    start_width,
                                } => {
                                    // The inspector sits on the right, so dragging
                                    // the handle left makes it wider.
                                    view.properties_rail_width = Some(
                                        (start_width - f32::from(event.position.x - start_x))
                                            .clamp(200., 520.),
                                    );
                                }
                                WorkspaceResizeDrag::ColumnSplit {
                                    subtitle_editor,
                                    start_x,
                                    start_width,
                                } => {
                                    let split = if subtitle_editor {
                                        &mut view.subtitle_split
                                    } else {
                                        &mut view.column_split
                                    };
                                    *split = Some(start_width + f32::from(event.position.x - start_x));
                                }
                                WorkspaceResizeDrag::SubtitleColumn {
                                    column,
                                    start_x,
                                    start_width,
                                } => {
                                    let width = (start_width
                                        + f32::from(event.position.x - start_x))
                                    .clamp(40., 600.);
                                    view.set_subtitle_column_width(column, width);
                                }
                                WorkspaceResizeDrag::StylePreview {
                                    start_y,
                                    start_height,
                                } => {
                                    view.style_preview_height = (start_height
                                        + f32::from(event.position.y - start_y))
                                    .clamp(64., 320.);
                                }
                            }
                            cx.notify();
                        } else {
                            // The button came up somewhere the drag root never
                            // saw: end the gesture here and persist it, or the
                            // new width would only live until the next launch.
                            if matches!(drag, WorkspaceResizeDrag::SubtitleColumn { .. }) {
                                view.save_subtitle_widths(cx);
                            }
                            view.layout_drag = None;
                        }
                    }
                }),
            )
            .on_mouse_up(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(drag) = view.layout_drag.take() {
                        if matches!(drag, WorkspaceResizeDrag::SubtitleColumn { .. }) {
                            view.save_subtitle_widths(cx);
                        }
                        cx.notify();
                    }
                }),
            )
            .capture_any_mouse_up(cx.listener(|view, _, _, cx| {
                if let Some(drag) = view.layout_drag.take() {
                    if matches!(drag, WorkspaceResizeDrag::SubtitleColumn { .. }) {
                        view.save_subtitle_widths(cx);
                    }
                    cx.notify();
                }
            }))
            .size_full()
            .overflow_hidden()
            .h_flex()
            .items_stretch()
            .bg(canvas)
            .text_color(p.text);
        let mut body = div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if self.active_panel == Panel::Subtitles {
            let show_video = self.show_video && !self.video_popped;
            let viewport = window.viewport_size();
            let width = f32::from(viewport.width);
            let wide = width >= 1080.;
            let side_by_side = show_video && wide;
            let split_editor = show_audio
                && !show_video
                && wide
                && viewport.width >= viewport.height
                && window.display(cx).is_none_or(|display| {
                    let size = display.bounds().size;
                    size.width >= size.height
                });
            let sidebar = if self.detached.is_some() { 0. } else { sidebar_width };
            let body_width = (width - sidebar - 48.).max(320.);
            let column_width = if split_editor {
                let split_width = width - sidebar - 28.; // Padding, two gaps and divider.
                self.subtitle_split
                    .unwrap_or(split_width * 0.55)
                    .clamp(420., (split_width - 500.).max(420.))
            } else {
                self.column_split
                    .unwrap_or((body_width - 12.) / 2.)
                    .clamp(280., (body_width - 280.).max(280.))
            };
            // The inspector stacks under the editor, so there is no side rail
            // to size or drag any more.
            let properties_rail: Option<f32> = None;
            let grip = p.grip.opacity(0.7);
            let audio_handle = div()
                .id("audio-panel-resize-handle")
                .aria_label("调整音频波形高度")
                .role(gpui_kit::Role::Splitter)
                .h(px(4.))
                .w_full()
                .flex_shrink_0()
                .h_flex()
                .items_center()
                .justify_center()
                .cursor_row_resize()
                .child(div().w(px(48.)).h(px(3.)).rounded(px(2.)).bg(grip))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, cx| {
                        view.layout_drag = Some(WorkspaceResizeDrag::AudioPanel {
                            start_y: event.position.y,
                            start_height: view.audio_panel_height,
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            let video_handle = (!side_by_side && show_video).then(|| {
                div()
                    .id("video-panel-resize-handle")
                    .aria_label("调整视频预览高度")
                    .role(gpui_kit::Role::Splitter)
                    .h(px(4.))
                    .w_full()
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .cursor_row_resize()
                    .child(div().w(px(48.)).h(px(3.)).rounded(px(2.)).bg(grip))
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, cx| {
                            let start_height = view.video_panel_height.unwrap_or_else(|| {
                                f32::from(view.video_view.bounds.borrow().size.height).max(120.)
                            });
                            view.layout_drag = Some(WorkspaceResizeDrag::VideoPanel {
                                start_y: event.position.y,
                                start_height,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
            });
            let mut column_handle = (side_by_side || split_editor).then(|| {
                div()
                    .id(if split_editor {
                        "subtitle-editor-list-column-handle"
                    } else {
                        "workspace-column-resize-handle"
                    })
                    .aria_label(if split_editor {
                        "调整文本编辑与字幕列表宽度"
                    } else {
                        "调整视频与字幕列表宽度"
                    })
                    .role(gpui_kit::Role::Splitter)
                    .w(px(4.))
                    .h_full()
                    .flex_shrink_0()
                    .v_flex()
                    .items_center()
                    .justify_center()
                    .cursor_col_resize()
                    .child(div().h(px(48.)).w(px(3.)).rounded(px(2.)).bg(grip))
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(move |view, event: &gpui_kit::MouseDownEvent, _, cx| {
                            view.layout_drag = Some(WorkspaceResizeDrag::ColumnSplit {
                                subtitle_editor: split_editor,
                                start_x: event.position.x,
                                start_width: column_width,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            });
            let mut columns = div()
                .h_flex()
                .items_stretch()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .gap_1();
            if show_audio || show_video {
                let mut left = div()
                    .v_flex()
                    .when(side_by_side, |column| {
                        column.w(px(column_width)).h_full().flex_shrink_0()
                    })
                    .when(!side_by_side, |column| column.w_full().flex_shrink_0())
                    .min_w_0()
                    .min_h_0()
                    .gap_0p5();
                if show_audio {
                    let line = self.snapshot.lines.iter().find(|line| line.id == self.selected_line);
                    left = left
                        .child(self.audio.render_compact(
                            &self.snapshot,
                            self.audio_panel_height,
                            focus_area == KeyFocus::Audio,
                            line,
                            cx,
                        ))
                        .child(audio_handle);
                }
                if show_video {
                    left = left
                        .child(self.render_player(
                            window,
                            side_by_side,
                            focus_area == KeyFocus::Video,
                            cx,
                        ))
                        .children(video_handle);
                }
                columns = columns.child(left);
                if side_by_side {
                    columns = columns.children(column_handle.take());
                }
            }
            columns = columns.child({
                let editor_split = column_handle.map(|handle| (column_width, handle));
                let p = crate::workspace_theme::Palette::current(cx);
                let focused = focus_area == KeyFocus::Grid;
                div()
                    .v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(!split_editor, |card| {
                        card.overflow_hidden()
                            .rounded(px(crate::workspace_theme::RADIUS_LG))
                            .border_1()
                            .border_color(if focused { p.accent } else { p.border })
                    })
                    .child(self.render_subtitle_panel(properties_rail, editor_split, focused, cx))
            });
            if !side_by_side {
                columns = columns.flex_col();
            }
            body = body.child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .gap_1()
                    .p_2()
                    .child(columns),
            );
        } else if self.active_panel == Panel::Video {
            // The popped-out preview owns the whole window: picture, readout and
            // transport, with the same view state the embedded card uses.
            if std::mem::take(&mut self.video_title_dirty) {
                let mut title = String::from("Neo Aegisub · 视频");
                for path in [&self.snapshot.file, &self.snapshot.video_path] {
                    if !path.starts_with("?dummy:") {
                        if let Some(name) = std::path::Path::new(path).file_name() {
                            title.push_str(" · ");
                            title.push_str(&name.to_string_lossy());
                        }
                    }
                }
                window.set_window_title(&title);
            }
            body = body.child(self.render_player(window, true, true, cx));
        } else if self.active_panel == Panel::Visual {
            body = body.child(
                page::page(cx, "visual-panel")
                    .child(self.visual.toolbar(cx))
                    .child(self.render_player(window, true, true, cx))
                    .child(page::hint(
                        cx,
                        "字幕工具调整控制点；画面拖动/缩放只改变预览。播放时隐藏编辑手柄，暂停后恢复。",
                    )),
            );
        } else if self.active_panel == Panel::Commands {
            body = body.child(self.render_commands(cx));
        } else if self.active_panel == Panel::Styling {
            body = body.child(
                self.styling
                    .render(&self.snapshot, &self.document.details, cx),
            );
        } else if self.active_panel == Panel::Translation {
            body = body.child(self.translation.render(
                self.snapshot.video,
                self.snapshot.audio.loaded,
                cx,
            ));
        } else if self.active_panel == Panel::Automation {
            body = body.child(self.automation.render(&self.catalog, cx));
        } else if self.active_panel == Panel::Spelling {
            body = body.child(self.spelling.render(cx));
        } else if self.active_panel == Panel::Files {
            body = body.child(self.files.render(cx));
        } else if self.active_panel == Panel::Preferences {
            body = body.child(self.preferences.render(cx));
        } else if self.active_panel == Panel::Hotkeys {
            body = body.child(self.hotkeys.render(&self.catalog, cx));
        } else if self.active_panel == Panel::Attachments {
            body = body.child(self.attachments.render(cx));
        } else if self.active_panel == Panel::VideoSettings {
            let audio_duration_ms = self
                .snapshot
                .audio
                .loaded
                .then_some(self.snapshot.audio.duration)
                .filter(|&ms| ms > 0);
            body = body.child(self.video_settings.render(audio_duration_ms, cx));
        } else if self.active_panel == Panel::Paste {
            body = body.child(self.paste.render(&self.snapshot, cx));
        } else if self.active_panel == Panel::Search {
            body = body.child(self.find_panel.render(&self.snapshot, cx));
        } else if self.active_panel == Panel::Processor {
            body = body.child(self.processor.render(cx));
        } else if self.active_panel == Panel::Resample {
            body = body.child(self.resample.render(cx));
        } else if self.active_panel == Panel::Timing {
            body = body.child(self.timing.render(&self.snapshot, cx));
        } else if self.active_panel == Panel::Styles {
            self.refresh_style_preview(cx);
            body = body.child(self.document.render_styles(self.style_preview_height, cx));
        } else {
            body = body.child(self.document.render_project(cx));
        }
        // Pages with their own toolbars do not own the keyboard shortcuts.
        let hints = match self.active_panel {
            Panel::Subtitles | Panel::Visual => self.shortcut_hints(self.key_context(window, cx)),
            _ => None,
        };
        let body = body.child(
            div()
                .h_flex()
                .h(px(26.))
                .flex_shrink_0()
                .px_3()
                .gap_4()
                .items_center()
                .justify_between()
                .bg(p.surface)
                .border_t_1()
                .border_color(border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.))
                        .text_color(muted)
                        .child(self.status.clone()),
                )
                .when_some(hints, |bar, (label, items)| {
                    bar.child(
                        div()
                            .h_flex()
                            .flex_shrink_0()
                            .gap_3()
                            .items_center()
                            .text_size(px(11.))
                            .text_color(muted)
                            .child(div().flex_shrink_0().child(label))
                            .children(items.into_iter().map(|(key, text)| {
                                div()
                                    .h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(crate::workspace_theme::RADIUS_SM - 3.))
                                            .bg(p.inset)
                                            .border_1()
                                            .border_color(border)
                                            .text_size(px(10.))
                                            .child(key),
                                    )
                                    .child(div().child(text))
                            })),
                    )
                })
                .child(
                    div()
                        .h_flex()
                        .gap_3()
                        .text_xs()
                        .text_color(muted)
                        .child(if self.snapshot.video {
                            let frame = if self.video_view.frame >= 0 {
                                self.video_view.frame
                            } else {
                                self.snapshot.frame
                            };
                            format!("视频帧 {} / {}", frame + 1, self.snapshot.frame_count)
                        } else {
                            "无视频".into()
                        })
                        .child(if self.snapshot.file.is_empty() {
                            "未命名字幕".to_owned()
                        } else {
                            std::path::Path::new(&self.snapshot.file)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("未命名字幕")
                                .to_owned()
                        }),
                ),
        );
        // A detached window shows one tool and nothing else: no sidebar, no
        // legacy menu bar, no document toolbar.
        let detached = self.detached.is_some();
        let workspace = root
            .when(!detached, |v| v.child(self.render_menu(window, sidebar_width, cx)))
            .child(
                div()
                    .v_flex()
                    .h_full()
                    .overflow_hidden()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(!cfg!(target_os = "macos") && !detached, |bar| {
                        bar.child(self.render_legacy_menus(window, cx))
                    })
                    .when(self.snapshot.show_toolbar && !detached, |v| {
                        v.child(self.render_toolbar(cx))
                    })
                    // A detached window has no chrome around the page, so the
                    // page's own padding is all that keeps content off the edge.
                    .when(detached, |v| v.p_3())
                    .child(body),
            );
        let mut layered = div()
            .relative()
            .size_full()
            .capture_key_down(cx.listener(Self::handle_key))
            .child(workspace);
        if let Some(card) = self.render_color_dialog(window, cx) {
            layered = layered.child(
                div()
                    .absolute()
                    .inset_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.42))
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.cancel_color_dialog(cx)),
                    )
                    .child(card),
            );
        }
        if let Some(card) = self.render_host_dialog(window, cx) {
            layered = layered.child(
                div()
                    .absolute()
                    .inset_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.42))
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.close_host_dialog(cx)),
                    )
                    .child(card),
            );
        }
        if let Some(card) = self.render_progress_card(cx) {
            layered = layered.child(
                div()
                    .absolute()
                    .inset_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.42))
                    .child(card),
            );
        }
        if let Some(card) = self.render_script_dialog(window, cx) {
            layered = layered.child(card);
        }
        if self.notices.is_empty() {
            return div().relative().size_full().child(layered)
                .children(self.theme_reveal.overlay()).into_any_element();
        }
        let notice = self.notices[0].clone();
        let remaining = self.notices.len() - 1;
        let suppress_checked = self.notice_suppress && !notice.suppress.is_empty();
        let card = div()
            .id("host-notice")
            .w(px(520.))
            .max_w_full()
            .v_flex()
            .rounded(px(workspace_theme::RADIUS_LG))
            .border_1()
            .border_color(border)
            .bg(p.surface)
            .overflow_hidden()
            .shadow_lg()
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .px(px(20.))
                    .py(px(14.))
                    .bg(p.raised)
                    .rounded_t(px(workspace_theme::RADIUS_LG - 1.))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(16.))
                            .text_color(p.warning),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(notice.title.clone()),
                    ),
            )
            .child(
                div()
                    .v_flex()
                    .gap_2()
                    .px(px(20.))
                    .py(px(16.))
                    .text_sm()
                    .text_color(p.text)
                    .children(
                        notice
                            .body
                            .split('\n')
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(|line| div().child(line.to_owned())),
                    ),
            )
            // Long option labels (the YCbCr matrix ones run past 40 characters)
            // cannot share one footer row with the actions, so they stack.
            .when(!notice.choices.is_empty(), |card| {
                let labels = notice.choices.clone();
                let mut list = div().v_flex().w_full().gap_2().px(px(20.)).pb(px(4.));
                for (index, label) in labels.iter().enumerate() {
                    list = list.child(
                        Button::new(format!("notice-choice-{index}"))
                            .label(label.clone())
                            .w_full()
                            .whitespace_normal()
                            .rounded(px(10.))
                            .px(px(13.))
                            .py(px(8.))
                            .when(index == 0, |button| button.ghost())
                            .when(index > 0, |button| button.primary())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.invoke(json!({"op":"notice_choice","index":index}), cx);
                                if !view.notices.is_empty() {
                                    view.notices.remove(0);
                                }
                                cx.notify();
                            })),
                    );
                }
                card.child(list)
            })
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .px(px(20.))
                    .pb(px(16.))
                    .child(div().text_xs().text_color(muted).child(if remaining > 0 {
                        format!("还有 {remaining} 条提示")
                    } else {
                        String::new()
                    }))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .when(notice.kind == "unsaved", |row| {
                                row.child(
                                    Button::new("notice-cancel")
                                        .label("取消")
                                        .ghost()
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.notices.remove(0);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("notice-save")
                                        .label("保存")
                                        .primary()
                                        .rounded(px(999.))
                                        .px(px(13.))
                                        .py(px(3.))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.save_document(false, view.notices[0].action, cx);
                                            view.notice_suppress = false;
                                            if !view.notices.is_empty() {
                                                view.notices.remove(0);
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("notice-save-as")
                                        .label("另存为")
                                        .rounded(px(999.))
                                        .px(px(13.))
                                        .py(px(3.))
                                        .ghost()
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.save_document(true, view.notices[0].action, cx);
                                            view.notice_suppress = false;
                                            if !view.notices.is_empty() {
                                                view.notices.remove(0);
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("notice-discard")
                                        .label("不保存")
                                        .rounded(px(999.))
                                        .px(px(13.))
                                        .py(px(3.))
                                        .ghost()
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.submit(json!({"op":"notice_discard"}), view.notices[0].action, cx);
                                            view.notice_suppress = false;
                                            if !view.notices.is_empty() {
                                                view.notices.remove(0);
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(notice.kind == "linked", |row| {
                                row.child(div().flex_1())
                                    .child(
                                        Button::new("notice-linked-skip")
                                            .label("不打开")
                                            .rounded(px(999.))
                                            .px(px(13.))
                                            .py(px(3.))
                                            .ghost()
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.invoke(
                                                    json!({"op":"linked_files","apply":false}),
                                                    cx,
                                                );
                                                if !view.notices.is_empty() {
                                                    view.notices.remove(0);
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("notice-linked-apply")
                                            .label("确定")
                                            .primary()
                                            .rounded(px(999.))
                                            .px(px(13.))
                                            .py(px(3.))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.invoke(
                                                    json!({"op":"linked_files","apply":true}),
                                                    cx,
                                                );
                                                if !view.notices.is_empty() {
                                                    view.notices.remove(0);
                                                }
                                                cx.notify();
                                            })),
                                    )
                            })
                            .when(!notice.choices.is_empty(), |row| {
                                row.child(
                                    Button::new("notice-choice-cancel")
                                        .label("取消")
                                        .rounded(px(999.))
                                        .px(px(13.))
                                        .py(px(3.))
                                        .ghost()
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.invoke(
                                                json!({"op":"notice_choice","index":-1}),
                                                cx,
                                            );
                                            if !view.notices.is_empty() {
                                                view.notices.remove(0);
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(
                                notice.kind != "unsaved"
                                    && notice.kind != "linked"
                                    && notice.choices.is_empty()
                                    && !notice.suppress.is_empty(),
                                |row| {
                                    let key = notice.suppress.clone();
                                    row.child(
                                        Button::new("host-notice-suppress")
                                            .label("下次不再提示")
                                            .rounded(px(999.))
                                            .px(px(13.))
                                            .py(px(3.))
                                            .ghost()
                                            .selected(suppress_checked)
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.notice_suppress = !view.notice_suppress;
                                                cx.notify();
                                            })),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        Button::new("dismiss-host-notice")
                                            .label("知道了")
                                            .primary()
                                            .rounded(px(999.))
                                            .small()
                                            .px(px(13.))
                                            .py(px(3.))
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if view.notice_suppress && !key.is_empty() {
                                                    view.invoke(
                                                        json!({"op":"notice_suppress","key":key}),
                                                        cx,
                                                    );
                                                }
                                                view.notice_suppress = false;
                                                if !view.notices.is_empty() {
                                                    view.notices.remove(0);
                                                }
                                                cx.notify();
                                            })),
                                    )
                                },
                            )
                            .when(
                                notice.kind != "unsaved"
                                    && notice.kind != "linked"
                                    && notice.choices.is_empty()
                                    && notice.suppress.is_empty(),
                                |row| {
                                    row.child(
                                        Button::new("dismiss-host-notice")
                                            .label("知道了")
                                            .primary()
                                            .rounded(px(999.))
                                            .small()
                                            .px(px(13.))
                                            .py(px(3.))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.notice_suppress = false;
                                                if !view.notices.is_empty() {
                                                    view.notices.remove(0);
                                                }
                                                cx.notify();
                                            })),
                                    )
                                },
                            ),
                    ),
            );
        let layered = layered
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::hsla(0., 0., 0., 0.42))
                    .child(card),
            )
            .into_any_element();
        div().relative().size_full().child(layered)
            .children(self.theme_reveal.overlay()).into_any_element()
    }
}
