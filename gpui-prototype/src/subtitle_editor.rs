use super::*;
use anyhow::Context as _;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};

impl Workspace {
    pub(super) fn jump_to_line(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let lines = &self.snapshot.lines;
        let row = value.parse::<usize>().ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < lines.len())
            .ok_or_else(|| format!("请输入 1 到 {} 之间的行号", lines.len()))?;
        let index = match &self.subtitle_filter_cache {
            Some((_, rows)) => rows.binary_search(&row)
                .map_err(|_| format!("第 {} 行已被筛选隐藏", row + 1))?,
            None => row,
        };
        let id = lines[row].id;
        self.list_scroll_handle.scroll_to_item_strict_with_offset(
            index, gpui_kit::ScrollStrategy::Top, 2,
        );
        self.claim_key_focus(KeyFocus::Grid, window, cx);
        self.line_jump.update(cx, |state, cx| state.set_value("", window, cx));
        self.status = format!("已定位到第 {} 行", row + 1);
        self.select_lines(id, false, false, cx);
        Ok(())
    }

    fn select_lines(&mut self, id: i64, extend: bool, toggle: bool, cx: &mut Context<Self>) {
        if extend {
            self.select_range(self.selected_line, id, cx);
            return;
        }
        let mut ids = if toggle {
            self.snapshot.selected.clone()
        } else {
            vec![]
        };
        if toggle {
            if ids.contains(&id) {
                ids.retain(|selected| *selected != id);
            } else {
                ids.push(id);
            }
        } else {
            ids.push(id);
        }
        // Keep an active row when removing one row from a multi-selection.
        let active = if ids.contains(&id) {
            id
        } else if ids.is_empty() {
            ids.push(id);
            id
        } else if ids.contains(&self.selected_line) {
            self.selected_line
        } else {
            ids[0]
        };
        self.invoke(json!({"op":"select", "id":active, "ids":ids}), cx);
    }

    /// Select every row between two ids in script order, with `target` active.
    /// Press-and-drag in the grid passes the row the press landed on, which is
    /// what makes a drag paint one contiguous block instead of a fresh range
    /// from wherever the cursor happens to be.
    fn select_range(&mut self, anchor: i64, target: i64, cx: &mut Context<Self>) {
        let (Some(anchor_index), Some(target_index)) = (
            self.snapshot
                .lines
                .iter()
                .position(|line| line.id == anchor),
            self.snapshot
                .lines
                .iter()
                .position(|line| line.id == target),
        ) else {
            return;
        };
        let ids: Vec<i64> = self.snapshot.lines
            [anchor_index.min(target_index)..=anchor_index.max(target_index)]
            .iter()
            .map(|line| line.id)
            .collect();
        self.invoke(json!({"op":"select", "id":target, "ids":ids}), cx);
    }

    pub(super) fn pending_draft(&mut self, cx: &mut Context<Self>) -> Option<Value> {
        if self.editor_dirty_line != self.selected_line || self.selected_line < 0 {
            return None;
        }
        self.pending_edits.fetch_add(1, Ordering::Relaxed);
        Some(
            json!({"op":"edit", "id":self.selected_line, "ids":self.snapshot.selected, "text":self.editor_text(cx)}),
        )
    }

    pub(super) fn commit_properties(&mut self, cx: &mut Context<Self>) {
        let current = self
            .snapshot
            .lines
            .iter()
            .find(|line| line.id == self.selected_line);
        let Some(line) = current else {
            return;
        };
        let (start, end) = line.timing(self.autocommit_timing);
        let mut fields = serde_json::Map::new();
        for (key, input) in &self.property_inputs {
            let value = input.read(cx).value().to_string();
            let parsed: Result<Value> = match *key {
                "start" | "end" => {
                    if self.time_in_frames {
                        let fps = self.snapshot.fps.unwrap_or(0.);
                        if fps <= 0. {
                            Err(anyhow::anyhow!("没有视频帧率，无法按帧输入"))
                        } else {
                            value
                                .trim()
                                .parse::<i64>()
                                .map(|frame| {
                                    Value::from((frame as f64 * 1000. / fps).round() as i64)
                                })
                                .context("请输入帧号")
                        }
                    } else {
                        parse_time(&value).map(Value::from)
                    }
                }
                "layer" | "margin_left" | "margin_right" | "margin_vertical" => {
                    value.parse::<i64>().map(Value::from).context("请输入整数")
                }
                _ => Ok(Value::from(value)),
            };
            let value = match parsed {
                Ok(value) => value,
                Err(error) => {
                    self.status = format!("{key}：{error}");
                    cx.notify();
                    return;
                }
            };
            let previous = match *key {
                "start" => json!(start),
                "end" => json!(end),
                "layer" => json!(line.layer),
                "style" => json!(line.style),
                "actor" => json!(line.actor),
                "effect" => json!(line.effect),
                "margin_left" => json!(line.margin[0]),
                "margin_right" => json!(line.margin[1]),
                _ => json!(line.margin[2]),
            };
            if value != previous {
                fields.insert((*key).into(), value);
            }
        }
        self.invoke(
            json!({"op":"line_fields", "ids":self.snapshot.selected, "fields":fields}),
            cx,
        );
    }

    /// Aegisub stores line breaks as `\N` (or `\n` for soft breaks); a literal
    /// newline inside a Dialogue field would corrupt the file.
    pub(super) fn editor_text(&self, cx: &mut Context<Self>) -> String {
        let raw = self.editor.read(cx).value().to_string();
        escape_line_breaks(raw, self.snapshot.appearance.soft_line_break)
    }

    /// Line inspector. `rail` is the copy that lives beside the text editor:
    /// narrower, no card chrome, and its own scroll.
    /// Height the stacked properties card reserves inside the editor section.
    fn properties_height(&self) -> f32 {
        if self.properties_more { 95. } else { 56. }
    }

    fn render_properties(
        &self,
        rail: Option<f32>,
        split: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = Palette::current(cx);
        // Inline label + field. The label above each box cost a full text line
        // per row, which is what made this panel four rows tall.
        let inline = |key: &'static str, label: &'static str, grow: f32| {
            div()
                .h_flex()
                .items_center()
                .gap_1p5()
                .flex_basis(gpui_kit::px(0.))
                .flex_grow(grow)
                .flex_shrink(1.)
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(label),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&self.property_inputs[key])
                            .id(format!("property-{key}"))
                            .aria_label(label)
                            .h(px(32.))
                            .w_full(),
                    ),
                )
        };
        let commented = self
            .snapshot
            .lines
            .iter()
            .find(|line| line.id == self.selected_line)
            .is_some_and(|line| line.comment);
        let more = self.properties_more;
        // Margins, layer and effect are used on maybe one line in twenty, so they
        // hide behind one toggle instead of holding a permanent row.
        let more_button = Button::new("properties-more")
            .rounded(gpui_kit::px(999.))
            .px(gpui_kit::px(9.))
            .py(gpui_kit::px(5.))
            .child(Icon::new(IconName::Settings2).size(px(15.)))
            .accessibility_label(if more {
                "收起边距与图层"
            } else {
                "展开边距与图层"
            })
            .tooltip(if more {
                "收起边距与图层"
            } else {
                "展开边距与图层"
            })
            .when(more, |button| button.bg(p.selected).text_color(p.accent))
            .ghost()
            .on_click(cx.listener(|view, _, _, cx| {
                view.properties_more = !view.properties_more;
                cx.notify();
            }));
        let toggle_comment = Button::new("toggle-comment")
            .rounded(gpui_kit::px(999.))
            .px(gpui_kit::px(9.))
            .py(gpui_kit::px(5.))
            .child(Icon::new(IconName::Captions).size(px(15.)))
            .accessibility_label(if commented { "改为对白" } else { "改为注释" })
            .tooltip(if commented { "改为对白" } else { "改为注释" })
            .when(commented, |button| button.bg(p.selected).text_color(p.accent))
            .ghost()
            .disabled(self.selected_line < 0)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.invoke(json!({"op": "line_fields", "ids": view.snapshot.selected, "fields": {"comment": !commented}}), cx);
            }));
        // Enter commits while typing, so this stays an icon rather than a pill.
        let apply = Button::new("apply-line-fields")
            .rounded(gpui_kit::px(999.))
            .px(gpui_kit::px(9.))
            .py(gpui_kit::px(5.))
            .child(Icon::new(IconName::Check).size(px(15.)))
            .accessibility_label("应用修改")
            .tooltip("应用修改")
            .primary()
            .disabled(self.selected_line < 0 || !self.properties_dirty)
            .on_click(cx.listener(|view, _, _, cx| view.commit_properties(cx)));
        let core = div()
            .h_flex()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .w_full()
            .min_w_0()
            .child(div().flex_basis(px(520.)).flex_grow(1.).min_w_0()
                .child(line_field_row(cx, self, &p)))
            .child(div().h_flex().items_center().gap_1p5().flex_shrink_0()
                .child(more_button)
                .child(toggle_comment)
                .child(apply));
        let more_row = more.then(|| {
            div()
                .h_flex()
                .items_center()
                .gap_2()
                .w_full()
                .min_w_0()
                .child(inline("margin_left", "左", 1.))
                .child(inline("margin_right", "右", 1.))
                .child(inline("margin_vertical", "垂直", 1.))
                .child(inline("layer", "图层", 1.))
                .child(inline("effect", "效果", 2.))
        });
        div()
            .id("line-properties")
            .v_flex()
            .min_w_0()
            .min_h_0()
            .when(rail.is_some(), |panel| {
                panel
                    .w(px(rail.unwrap_or(272.)))
                    .flex_shrink_0()
                    .h_full()
                    .p_3()
                    .gap_3()
                    .border_l_1()
                    .border_color(p.divider)
            })
            .when(rail.is_none(), |panel| {
                panel
                    // The panel sizes to its fields; letting it flex made it lose
                    // the fight with the editor and the list.
                    .flex_none()
                    .min_h(px(self.properties_height()))
                    .border_color(p.border)
                    .when(split, |panel| panel.border_t_1())
                    .when(!split, |panel| {
                        panel
                            .border_1()
                            .bg(p.surface)
                            .shadow(crate::page::card_shadow(Theme::global(cx).is_dark()))
                    })
                    .p_2()
                    .gap(px(7.))
            })
            .child(core)
            .children(more_row)
    }

    fn subtitle_column_width(&self, column: SubtitleColumn, secondary: f32) -> f32 {
        self.subtitle_column_widths
            .iter()
            .find(|(key, _)| *key == column)
            .map(|(_, width)| *width)
            .unwrap_or_else(|| column.default_width(secondary))
    }

    pub(super) fn set_subtitle_column_width(&mut self, column: SubtitleColumn, width: f32) {
        match self
            .subtitle_column_widths
            .iter_mut()
            .find(|(key, _)| *key == column)
        {
            Some(entry) => entry.1 = width,
            None => self.subtitle_column_widths.push((column, width)),
        }
    }

    pub(super) fn save_subtitle_widths(&self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let widths = serde_json::to_string(&self.subtitle_column_widths).unwrap();
        cx.spawn(async move |view, cx| {
            if let Err(error) = bridge
                .call(json!({"op":"preferences", "action":"grid_widths", "widths":widths}))
                .await
            {
                let _ = view.update(cx, |view, cx| {
                    view.status = format!("保存列宽失败：{error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Adds or removes an optional column, keeping the canonical left-to-right
    /// order so a re-added column returns to where it was.
    fn toggle_subtitle_column(&mut self, column: SubtitleColumn) {
        const ORDER: [SubtitleColumn; 8] = [
            SubtitleColumn::IdLayer,
            SubtitleColumn::Time,
            SubtitleColumn::StyleActor,
            SubtitleColumn::Cps,
            SubtitleColumn::Layer,
            SubtitleColumn::Effect,
            SubtitleColumn::Actor,
            SubtitleColumn::Comment,
        ];
        if let Some(index) = self.subtitle_columns.iter().position(|key| *key == column) {
            self.subtitle_columns.remove(index);
            return;
        }
        let rank = |column: SubtitleColumn| {
            ORDER
                .iter()
                .position(|key| *key == column)
                .unwrap_or(usize::MAX)
        };
        let position = self
            .subtitle_columns
            .iter()
            .position(|key| rank(*key) > rank(column))
            .unwrap_or(self.subtitle_columns.len());
        self.subtitle_columns.insert(position, column);
    }

    pub(super) fn render_subtitle_panel(
        &mut self,
        rail: Option<f32>,
        editor_split: Option<(f32, gpui_kit::AnyElement)>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dark = Theme::global(cx).is_dark();
        let p = Palette::new(dark);
        let appearance = &self.snapshot.appearance;
        let line_bg = appearance.color("Colour/Subtitle Grid/Background/Background", p.surface);
        let foreground = appearance.color("Colour/Subtitle Grid/Standard", p.text);
        let cps_colors = [
            (
                appearance.cps_error as f64,
                appearance.color("Colour/Subtitle Grid/CPS Error", gpui_kit::component::Theme::global(cx).danger),
            ),
            (appearance.cps_warning as f64, p.warning),
        ];
        let selected_foreground =
            appearance.color("Colour/Subtitle Grid/Selection", p.selected_text);
        let comment_bg = appearance.color("Colour/Subtitle Grid/Background/Comment", p.inset);
        let selected_comment_bg = appearance.color(
            "Colour/Subtitle Grid/Background/Selected Comment",
            p.selected,
        );
        let inframe_bg = appearance.color("Colour/Subtitle Grid/Background/Inframe", p.inframe);
        let (follow_source, follow_time) = self.active_playback_target();
        let highlight_time = if self.subtitle_follow_playback {
            follow_time
        } else if appearance.highlight_visible && self.snapshot.video {
            Some(self.snapshot.video_time)
        } else {
            None
        };
        let follow_active = self.subtitle_follow_playback;
        let sync_active = self.video_audio_sync;
        let follow_tooltip = if sync_active {
            "跟随播放（音画同步）：自动滚动并高亮当前播放字幕"
        } else if follow_source == MediaFocus::Audio {
            "跟随播放（当前焦点：音频）：自动滚动并高亮音频进度字幕"
        } else {
            "跟随播放（当前焦点：视频）：自动滚动并高亮视频进度字幕"
        };
        let focus_grid = appearance.focus_grid;
        // The option is a point size. GPUI's logical pixel is a point on macOS
        // but 1/96 inch elsewhere, so only Windows and Linux need the 4/3
        // points-to-pixels conversion the wxWidgets grid got from wxDC.
        let points_to_px = if cfg!(target_os = "macos") {
            1.
        } else {
            4. / 3.
        };
        let grid_size = if appearance.grid_size > 0 {
            (appearance.grid_size as f32 * points_to_px).clamp(4., 56.)
        } else {
            12.
        };
        let grid_font = appearance.grid_font.clone();
        // Secondary columns scale with the configured grid font so the list
        // reads as one type scale instead of 16px text beside 11px labels.
        let secondary_size = (grid_size * 0.9).clamp(12., 22.);
        let min_text_width = if editor_split.is_some() { 80. } else { MIN_TEXT_COLUMN };
        // Column widths follow the type size, otherwise a larger grid font
        // pushes the time range into the style column. Anything the user has
        // dragged keeps its pixel width instead.
        let columns: std::rc::Rc<Vec<(SubtitleColumn, f32)>> = std::rc::Rc::new(
            self.subtitle_columns
                .iter()
                .map(|column| (*column, self.subtitle_column_width(*column, secondary_size)))
                .collect(),
        );
        let active_columns = self.subtitle_columns.clone();
        // Adding columns must not push the text column off the panel, so once
        // the fixed columns no longer fit they shrink together (down to a per
        // column floor) instead of overflowing.
        let grid_width = self.subtitle_grid_width;
        let columns: std::rc::Rc<Vec<(SubtitleColumn, f32)>> = if grid_width > 0. {
            let room = grid_width - 26. - COLUMN_GAP * columns.len() as f32 - min_text_width;
            let total: f32 = columns.iter().map(|(_, width)| *width).sum();
            if total > room && room > 0. {
                // Widths the user dragged are honoured; only the untouched
                // columns give way, so resizing one column actually resizes it.
                let dragged: Vec<bool> = columns
                    .iter()
                    .map(|(column, _)| {
                        self.subtitle_column_widths
                            .iter()
                            .any(|(other, _)| other == column)
                    })
                    .collect();
                let fixed: f32 = columns
                    .iter()
                    .zip(&dragged)
                    .filter(|(_, dragged)| **dragged)
                    .map(|((_, width), _)| *width)
                    .sum();
                let floors: f32 = columns
                    .iter()
                    .zip(&dragged)
                    .filter(|(_, dragged)| !**dragged)
                    .map(|((column, width), _)| column.min_width().min(*width))
                    .sum();
                let auto: f32 = total - fixed;
                if fixed + floors <= room {
                    let factor = (room - fixed - floors) / (auto - floors).max(1.);
                    std::rc::Rc::new(
                        columns
                            .iter()
                            .zip(&dragged)
                            .map(|((column, width), dragged)| {
                                if *dragged {
                                    (*column, *width)
                                } else {
                                    let floor = column.min_width().min(*width);
                                    (*column, floor + (*width - floor) * factor)
                                }
                            })
                            .collect(),
                    )
                } else {
                    // Even the floors do not fit: everything shrinks so the
                    // text column keeps its minimum instead of running off.
                    let factor = room / total;
                    std::rc::Rc::new(
                        columns
                            .iter()
                            .map(|(column, width)| (*column, *width * factor))
                            .collect(),
                    )
                }
            } else {
                columns
            }
        } else {
            columns
        };
        let menu_weak = cx.weak_entity();
        let size_weak = cx.weak_entity();
        let row_height = (grid_size * 1.6 + 12.).max(36.);
        let stripe = p.surface;
        let border = appearance.color("Colour/Subtitle Grid/Lines", p.divider);
        let header_bg = appearance.color("Colour/Subtitle Grid/Header", p.inset);
        let muted = p.muted;
        // The list follows the same toggle as the start/end fields; otherwise the
        // grid keeps timecodes while the editor shows frame numbers.
        let frame_rate = self
            .time_in_frames
            .then_some(())
            .and(self.snapshot.fps)
            .filter(|fps| *fps > 0.);
        let selected_bg = appearance.color("Colour/Subtitle Grid/Background/Selection", p.selected);
        let accent = p.accent;
        let selected = self.snapshot.selected.clone();
        let weak = cx.weak_entity();
        let time_font = Theme::global(cx).mono_font_family.clone();
        let lines = self.snapshot.lines.clone();
        let live_timing = self.autocommit_timing;
        let query = self.search.read(cx).value().to_lowercase();
        if query.is_empty() {
            self.subtitle_filter_cache = None;
        } else if self.subtitle_filter_cache.as_ref().is_none_or(|(old, _)| old != &query) {
            let indices = lines.iter().enumerate()
                .filter_map(|(i, line)| matches_subtitle_filter(line, &query).then_some(i))
                .collect();
            self.subtitle_filter_cache = Some((query, Arc::new(indices)));
        }
        let indices = self.subtitle_filter_cache.as_ref().map(|(_, rows)| rows.clone());
        let editor = Editor::new(&self.editor)
            .font_family(Theme::global(cx).font_family.clone())
            .aria_label("所选字幕文本")
            .bg(appearance.color("Colour/Subtitle/Background", p.inset))
            .text_color(appearance.color("Colour/Subtitle/Syntax/Normal", p.text))
            .when(appearance.edit_size > 0, |editor| {
                editor.text_size(px((appearance.edit_size as f32 * 4. / 3.).clamp(4., 56.)))
            })
            .when(!appearance.edit_font.is_empty(), |editor| {
                editor.font_family(appearance.edit_font.clone())
            });
        let mut format_toolbar = div().h_flex().gap_1().items_center().flex_shrink_0();
        // One palette button with the four colour slots behind a menu: four
        // identical AB buttons said nothing about which slot they edited.
        let color_weak = cx.weak_entity();
        let color_menu = Button::new("format-color")
            .rounded(gpui_kit::px(999.))
            .px(px(9.))
            .py(px(4.))
            .ghost()
            .tooltip("字幕颜色：主要色 / 次要色 / 描边颜色 / 阴影颜色")
            .child(Icon::new(IconName::Palette).size(px(15.)))
            .child(Icon::new(IconName::ChevronDown).size(px(11.)))
            .dropdown_menu(move |mut menu, _, _| {
                for (label, kind) in [
                    ("主要色", "primary"),
                    ("次要色", "secondary"),
                    ("描边颜色", "outline"),
                    ("阴影颜色", "shadow"),
                ] {
                    let target = color_weak.clone();
                    let name = format!("edit/color/{kind}");
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let name = name.clone();
                        let _ = target.update(cx, |view, cx| {
                            view.invoke(json!({"op": "command", "name": name}), cx);
                        });
                    }));
                }
                menu
            });
        for (id, label, icon, name) in [
            ("format-bold", "粗体", IconName::Bold, "edit/style/bold"),
            (
                "format-italic",
                "斜体",
                IconName::Italic,
                "edit/style/italic",
            ),
            (
                "format-underline",
                "下划线",
                IconName::Underline,
                "edit/style/underline",
            ),
            (
                "format-strikeout",
                "删除线",
                IconName::Strikethrough,
                "edit/style/strikeout",
            ),
            ("format-font", "字体", IconName::ALargeSmall, "edit/font"),
            (
                "split-preserve",
                "光标处分行",
                IconName::Scissors,
                "edit/line/split/preserve",
            ),
            ("copy-lines", "复制行", IconName::Copy, "edit/line/copy"),
            ("cut-lines", "剪切行", IconName::Scissors, "edit/line/cut"),
            ("paste-lines", "粘贴行", IconName::Inbox, "edit/line/paste"),
        ] {
            let enabled = self
                .catalog
                .command(name)
                .is_some_and(|command| command.can_invoke());
            format_toolbar = format_toolbar.child(
                Button::new(id)
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(8.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(icon).size(px(15.)))
                    .accessibility_label(label)
                    .tooltip(label)
                    .ghost()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":name}), cx)
                    })),
            );
        }
        format_toolbar = format_toolbar.child(color_menu);
        // Keep the display toggles with the formatting controls in the header.
        format_toolbar = format_toolbar
            .child(div().mx_1().h(px(16.)).w(px(1.)).flex_shrink_0().bg(p.divider))
            .child(crate::page::with_tooltip(
                crate::page::toggle_chip(
                    cx,
                    "editor-frame-mode",
                    // The row is shared with the formatting controls, so the
                    // disabled state gets a short label; the tooltip explains it.
                    if self.snapshot.fps.is_some() {
                        "按帧显示"
                    } else {
                        "按帧"
                    },
                    self.time_in_frames,
                    self.snapshot.fps.is_none(),
                )
                .flex_shrink_0()
                .on_click(cx.listener(|view, _, window, cx| {
                    view.time_in_frames = !view.time_in_frames;
                    let fps = view.snapshot.fps.unwrap_or(0.);
                    if fps > 0. {
                        for key in ["start", "end"] {
                            let text = view.property_inputs[key].read(cx).value().to_string();
                            let ms = if view.time_in_frames {
                                parse_time(&text).ok()
                            } else {
                                text.trim()
                                    .parse::<f64>()
                                    .ok()
                                    .map(|frame| (frame * 1000. / fps).round() as i64)
                            };
                            if let Some(ms) = ms {
                                let shown = if view.time_in_frames {
                                    format!("{}", (ms as f64 * fps / 1000.).round() as i64)
                                } else {
                                    let centis = (ms as f64 / 10.).round() as i64;
                                    format!(
                                        "{}:{:02}.{:02}",
                                        centis / 6000,
                                        (centis / 100) % 60,
                                        centis % 100
                                    )
                                };
                                view.property_inputs[key]
                                    .update(cx, |state, cx| state.set_value(shown, window, cx));
                            }
                        }
                    }
                    cx.notify();
                })),
                if self.snapshot.fps.is_some() {
                    "时间按帧号显示，而不是时间码"
                } else {
                    "没有视频帧率，无法按帧输入"
                },
            ))
            .child(
                crate::page::toggle_chip(
                    cx,
                    "editor-show-original",
                    "显示原始字幕",
                    self.show_original,
                    false,
                )
                .flex_shrink_0()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.show_original = !view.show_original;
                    cx.notify();
                })),
            );
        // Playback lives next to the text it affects: jumping frames or replaying
        // the current line used to require moving the pointer to the video panel.
        let mut playback_toolbar = div()
            .h_flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            // Keep the transport controls grouped beside the text actions.
            .rounded(gpui_kit::px(999.))
            .border_1()
            .border_color(p.divider)
            .px_1()
            .py_1();
        for (id, label, icon, name) in [
            (
                "editor-play",
                "播放/暂停",
                if self.snapshot.playing {
                    IconName::Pause
                } else {
                    IconName::Play
                },
                "video/play",
            ),
            (
                "editor-prev-frame",
                "上一帧",
                IconName::ChevronLeft,
                "video/frame/prev",
            ),
            (
                "editor-next-frame",
                "下一帧",
                IconName::ChevronRight,
                "video/frame/next",
            ),
            (
                "editor-play-line-video",
                "播放当前行视频",
                IconName::Video,
                "video/play/line",
            ),
            (
                "editor-play-line-audio",
                "播放当前行音频",
                IconName::AudioLines,
                "audio/play/selection",
            ),
            ("editor-undo", "撤销", IconName::Undo2, "edit/undo"),
            ("editor-redo", "重做", IconName::Redo2, "edit/redo"),
        ] {
            let enabled = self
                .catalog
                .command(name)
                .is_some_and(|command| command.can_invoke());
            playback_toolbar = playback_toolbar.child(
                Button::new(id)
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(icon).size(px(15.)))
                    .accessibility_label(label)
                    .tooltip(label)
                    .ghost()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":name}), cx)
                    })),
            );
        }
        let row_count = indices.as_ref().map_or(lines.len(), |rows| rows.len());
        let split = editor_split.is_some();
        let properties_rail =
            rail.map(|width| self.render_properties(Some(width), split, cx).into_any_element());
        // Without the side rail the inspector stacks under the editor, and the
        // style/role/layer/effect row moves back into it.
        let stacked_properties = rail
            .is_none()
            .then(|| self.render_properties(None, split, cx).into_any_element());
        let rail_handle = rail.map(|rail_width| {
            div()
                .id("properties-rail-resize-handle")
                .role(gpui_kit::Role::Splitter)
                .aria_label("调整行属性宽度")
                .w(px(6.))
                .h_full()
                .flex_shrink_0()
                .cursor_col_resize()
                .h_flex()
                .items_center()
                .justify_center()
                .child(div().w(px(1.)).h_full().bg(p.divider))
                .hover(|v| v.bg(p.accent.opacity(0.18)))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |view, event: &gpui_kit::MouseDownEvent, _, cx| {
                        view.layout_drag = Some(WorkspaceResizeDrag::PropertiesRail {
                            start_x: event.position.x,
                            start_width: rail_width,
                        });
                        cx.notify();
                    }),
                )
        });
        // The editor header navigates lines instead of resizing the panel: the
        // rail handle already resizes it, and stepping through dialogue is what
        // timing work actually needs.
        let (previous_line, next_line) = {
            let index = self
                .snapshot
                .lines
                .iter()
                .position(|line| line.id == self.selected_line);
            match index {
                Some(index) => (
                    index.checked_sub(1).map(|i| self.snapshot.lines[i].id),
                    self.snapshot.lines.get(index + 1).map(|line| line.id),
                ),
                None => (
                    self.snapshot.lines.last().map(|line| line.id),
                    self.snapshot.lines.first().map(|line| line.id),
                ),
            }
        };
        let editor_height = self.subtitle_editor_height;
        // The four line-text actions of the classic edit box, directly under the
        // text they rewrite; they used to be reachable only from the palette.
        let mut text_actions = div().h_flex().gap_1().items_center().flex_shrink_0();
        for (id, label, tip, name, icon) in [
            (
                "text-revert",
                "还原",
                "恢复到载入本行时的原文",
                "edit/revert",
                IconName::Undo2,
            ),
            (
                "text-clear",
                "清除",
                "清空整行文本",
                "edit/clear",
                IconName::Eraser,
            ),
            (
                "text-clear-text",
                "清除文本",
                "清除文本，保留特效标签",
                "edit/clear/text",
                IconName::Delete,
            ),
            (
                "text-insert-original",
                "插入原文",
                "在光标处插入原文",
                "edit/insert_original",
                IconName::TextCursorInput,
            ),
        ] {
            let enabled = self
                .catalog
                .command(name)
                .is_some_and(|command| command.can_invoke());
            text_actions = text_actions.child(
                Button::new(id)
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .icon(icon)
                    .label(label)
                    .tooltip(tip)
                    .ghost()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.invoke(json!({"op": "command", "name": name}), cx)
                    })),
            );
        }
        let editor_content = div()
            .v_flex()
            .min_w_0()
            // Without a floor the editor loses every share negotiation to the
            // properties card and the list, and collapses to nothing.
            .when(split || rail.is_some(), |content| {
                content.flex_1().min_h(px(150.))
            })
            .when(!split && rail.is_none(), |content| {
                content.h(px(editor_height)).flex_shrink_0()
            })
            .gap_2()
            .when(rail.is_some(), |content| content.py_3().pl_3().pr_2())
            .when(rail.is_none(), |content| content.px_3().py_3())
            .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .h_flex()
                                    .h(px(26.))
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(Icon::new(IconName::Pencil).size(px(15.)).text_color(p.muted))
                                    .child(div().text_size(px(crate::workspace_theme::WORKSPACE_TEXT)).font_semibold().child("文本编辑")),
                            )
                            .child(
                                div()
                                    .id("subtitle-editor-format-toolbar")
                                    .h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(format_toolbar)
                                    .overflow_x_scrollbar(),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(
                                        Button::new("previous-subtitle-line")
                                            .rounded(gpui_kit::px(999.))
                                            .small()
                                            .px(gpui_kit::px(9.))
                                            .py(gpui_kit::px(3.))
                                            .child(Icon::new(IconName::ChevronUp).size(px(15.)))
                                            .accessibility_label("上一条字幕")
                                            .tooltip("上一条字幕")
                                            .ghost()
                                            .disabled(previous_line.is_none())
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if let Some(id) = previous_line {
                                                    view.select_lines(id, false, false, cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new("next-subtitle-line")
                                            .rounded(gpui_kit::px(999.))
                                            .small()
                                            .px(gpui_kit::px(9.))
                                            .py(gpui_kit::px(3.))
                                            .child(Icon::new(IconName::ChevronDown).size(px(15.)))
                                            .accessibility_label("下一条字幕")
                                            .tooltip("下一条字幕")
                                            .ghost()
                                            .disabled(next_line.is_none())
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                if let Some(id) = next_line {
                                                    view.select_lines(id, false, false, cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new("apply-edit").rounded(gpui_kit::px(999.)).small().px(gpui_kit::px(13.)).py(gpui_kit::px(3.))
                                            .icon(IconName::Check)
                                            .label("应用文本")
                                            .ghost()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let id = this.selected_line;
                                                let text = this.editor_text(cx);
                                                this.invoke(json!({"op":"edit", "id":id, "ids":this.snapshot.selected, "text":text}), cx);
                                            })),
                                    ),
                            )
                    )
                    .when(self.show_original, |col| {
                        col.child(
                            div()
                                .flex_shrink_0()
                                .truncate()
                                .text_sm()
                                .text_color(p.muted)
                                .child(self.editor_original.clone()),
                        )
                    })
                    .child(editor.flex_1().min_h(px(40.)))
                    .children(self.ass.hint(&p))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("subtitle-editor-text-actions")
                                    .h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(text_actions)
                                    .overflow_x_scrollbar(),
                            )
                            .child(div().flex_shrink_0().child(playback_toolbar)),
                    );
        let editor_section = div()
            .id("subtitle-editor-section")
            .flex_shrink_0()
            .min_w_0()
            .when(rail.is_some(), |section| section.h_flex().items_stretch())
            .when(rail.is_none(), |section| section.v_flex())
            // In split view the outer card paints the entire editor surface.
            .when(!split, |section| {
                section
                    .rounded_t(px(crate::workspace_theme::RADIUS_LG - 1.))
                    .bg(p.surface)
                    .border_b_1()
                    .border_color(border)
            })
            .child(editor_content)
            .children(rail_handle)
            .children(properties_rail)
            .children(stacked_properties);
        let subtitle_list = div()
            .v_flex()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .h_flex()
                    .h(px(44.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    // The card clips to a rectangle, so a tinted strip needs its
                    // own rounded corners to stay inside the card outline.
                    .rounded_t(px(crate::workspace_theme::RADIUS_LG - 1.))
                    .bg(p.raised)
                    .border_b_1()
                    .border_color(p.divider)
                    .child(
                        Icon::new(IconName::Captions)
                            .size(px(15.))
                            .text_color(p.muted),
                    )
                    .child(div().text_size(px(crate::workspace_theme::WORKSPACE_TEXT)).font_semibold().child("字幕列表"))
                    .child(
                        div()
                            .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                            .text_color(p.muted)
                            .child(format!("{} 行", row_count)),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("subtitle-video-audio-sync")
                            .small()
                            .ghost()
                            .rounded_full()
                            .flex_shrink_0()
                            .icon(if sync_active {
                                IconName::Link
                            } else {
                                IconName::Unlink
                            })
                            .selected(sync_active)
                            .toggled(sync_active)
                            .accessibility_label("音画同步")
                            .tooltip("音画同步：视频播放带动波形滚动，音频播放同步视频画面")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.video_audio_sync = !view.video_audio_sync;
                                view.preferences_request(
                                    json!({"action":"apply", "fields":{"Video/Audio Sync": if view.video_audio_sync { "1" } else { "0" }}}),
                                    cx,
                                );
                                if view.video_audio_sync {
                                    let focus = match view.key_focus {
                                        KeyFocus::Audio => MediaFocus::Audio,
                                        KeyFocus::Video => MediaFocus::Video,
                                        KeyFocus::Grid => view.last_media_focus,
                                    };
                                    if focus == MediaFocus::Audio && view.snapshot.audio.loaded {
                                        let pos = if view.snapshot.audio.playing {
                                            view.snapshot.audio.position
                                        } else {
                                            view.last_audio_position
                                                .unwrap_or(view.snapshot.audio.start)
                                        };
                                        view.sync_video_to_audio_time(pos, true, cx);
                                    } else if view.snapshot.video && view.snapshot.audio.loaded {
                                        if view.audio.follow_time(
                                            &view.snapshot.audio,
                                            view.snapshot.video_time,
                                        ) {
                                            view.audio.sync_viewport(cx);
                                            if view.active_panel == Panel::Subtitles {
                                                view.refresh_audio(cx);
                                            }
                                        }
                                    }
                                    if view.subtitle_follow_playback {
                                        view.follow_subtitle_playback(true, cx);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("subtitle-follow-playback")
                            .small()
                            .ghost()
                            .rounded_full()
                            .flex_shrink_0()
                            .icon(IconName::Locate)
                            .selected(follow_active)
                            .toggled(follow_active)
                            .accessibility_label("跟随播放")
                            .tooltip(follow_tooltip)
                            .on_click(cx.listener(|view, _, _, cx| {
                                let value = if view.subtitle_follow_playback { "0" } else { "1" };
                                view.preferences_request(
                                    json!({"action":"apply", "fields":{"Video/Follow Playback":value}}),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("subtitle-scroll-top")
                            .small()
                            .ghost()
                            .rounded_full()
                            .flex_shrink_0()
                            .icon(IconName::ArrowUpToLine)
                            .accessibility_label("回到顶端")
                            .tooltip("回到字幕列表顶端")
                            .disabled(row_count == 0)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.list_scroll_handle.scroll_to_item_strict_with_offset(
                                    0,
                                    gpui_kit::ScrollStrategy::Top,
                                    0,
                                );
                                cx.notify();
                            })),
                    )
                    .child(page::with_tooltip(
                        div()
                            .id("subtitle-line-jump-tip")
                            .w(px(86.))
                            .flex_shrink_0()
                            .child(
                                Input::new(&self.line_jump)
                                    .id("subtitle-line-jump")
                                    .aria_label("输入行号，按回车跳转")
                                    .prefix(Icon::new(IconName::Hash).size(px(13.)))
                                    .w_full()
                                    .disabled(lines.is_empty()),
                            ),
                        "输入行号，按 Enter 跳转",
                    ))
                    .child(
                        Button::new("subtitle-columns")
                            .rounded(gpui_kit::px(999.))
                            .small()
                            .px(gpui_kit::px(13.))
                            .py(gpui_kit::px(3.))
                            .icon(IconName::Columns3)
                            .label("列")
                            .tooltip("添加或移除字幕列表的列")
                            .ghost()
                            .dropdown_menu(move |mut menu, _, _| {
                                let weak = menu_weak.clone();
                                for column in SubtitleColumn::optional() {
                                    let weak = weak.clone();
                                    let active = active_columns.contains(&column);
                                    menu = menu.item(
                                        PopupMenuItem::new(column.label())
                                            .checked(active)
                                            .on_click(move |_, _, cx| {
                                                let _ = weak.update(cx, |view, cx| {
                                                    view.toggle_subtitle_column(column);
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    )
                    .child(
                        Input::new(&self.search)
                            .id("subtitle-search")
                            .prefix(Icon::new(IconName::Search).size(px(13.)))
                            .w(px(190.))
                            .min_w_0()
                            .flex_shrink(1.),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .h(px(32.))
                    .flex_shrink_0()
                    .px_3()
                    // Rows inset their text by the selection bar's 2px; the
                    // header needs the same inset or its labels sit 2px off.
                    .pl(px(14.))
                    .items_center()
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border)
                    .children(columns.iter().map(|(column, width)| {
                        let column = *column;
                        let width = *width;
                        div()
                            .h_flex()
                            .h_full()
                            .items_center()
                            .relative()
                            .w(px(width))
                            .flex_shrink_0()
                            .mr(px(COLUMN_GAP))
                            .text_size(px(secondary_size))
                            .text_color(muted)
                            .child(column.label())
                            // Only the divider resizes the column: the label
                            // keeps the normal cursor and its full hit area.
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right(px(-3.))
                                    .w(px(7.))
                                    .cursor_col_resize()
                                    .hover(|grip| grip.bg(muted.opacity(0.12)))
                                    .on_mouse_down(
                                        gpui_kit::MouseButton::Left,
                                        cx.listener(
                                            move |view, event: &gpui_kit::MouseDownEvent, _, cx| {
                                                view.layout_drag =
                                                    Some(WorkspaceResizeDrag::SubtitleColumn {
                                                        column,
                                                        start_x: event.position.x,
                                                        start_width: width,
                                                    });
                                                cx.stop_propagation();
                                                cx.notify();
                                            },
                                        ),
                                    ),
                            )
                            .child(column_rule(muted.opacity(0.28)))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(min_text_width))
                            .text_size(px(secondary_size))
                            .text_color(muted)
                            .child("字幕文本"),
                    )
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(90.))
                    // A drag ends wherever the button is released, including on
                    // the padding between rows, so the viewport clears it and
                    // not just the row that started it.
                    .capture_any_mouse_up(cx.listener(
                        |view, _: &gpui_kit::MouseUpEvent, _, cx| {
                            if view.grid_drag_anchor.take().is_some() {
                                cx.notify();
                            }
                        },
                    ))
                    .child(
                        // The grid needs its own width to decide whether the
                        // columns still fit, and layout only knows it here.
                        canvas(
                            move |bounds, _, cx| {
                                let width = f32::from(bounds.size.width);
                                let _ = size_weak.update(cx, |view, cx| {
                                    if (view.subtitle_grid_width - width).abs() > 1. {
                                        view.subtitle_grid_width = width;
                                        cx.notify();
                                    }
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        uniform_list(
                            "subtitle-rows",
                            row_count,
                            cx.processor(move |_, range: Range<usize>, _, _| {
                                range
                                    .map(|index| {
                                        let line = &lines[indices.as_ref().map_or(index, |rows| rows[index])];
                                        let (start, end) = line.timing(live_timing);
                                        let is_active = selected.contains(&line.id);
                                        let is_in_playback = highlight_time
                                            .is_some_and(|t| start <= t && t < end);
                                        let row_bg = if is_active && line.comment {
                                            selected_comment_bg
                                        } else if is_active {
                                            selected_bg
                                        } else if line.comment {
                                            comment_bg
                                        } else if is_in_playback {
                                            inframe_bg
                                        } else if line.row % 2 == 1 {
                                            stripe
                                        } else {
                                            line_bg
                                        };
                                        let weak = weak.clone();
                                        div()
                                        .id(format!("subtitle-row-{}", line.id))
                                        .h(px(row_height))
                                        .text_size(px(grid_size))
                                        .whitespace_nowrap()
                                        .when(!grid_font.is_empty(), |row| {
                                            row.font_family(grid_font.clone())
                                        })
                                        .relative()
                                        .w_full()
                                        .h_flex()
                                        .items_center()
                                        .px_3()
                                        .pl(px(14.))
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(border)
                                        .when(!is_active && !line.comment && is_in_playback, |row| {
                                            row.child(
                                                div()
                                                    .ml(px(-14.))
                                                    .mr(px(11.))
                                                    .h_full()
                                                    .w(px(3.))
                                                    .flex_shrink_0()
                                                    .bg(p.success),
                                            )
                                        })
                                        .when(
                                            !is_active && line.comment,
                                            |row| {
                                                // Comments get their own stripe so the
                                                // tinted background is not the only cue.
                                                row.child(
                                                    div()
                                                        .ml(px(-14.))
                                                        .mr(px(12.))
                                                        .h_full()
                                                        .w(px(2.))
                                                        .flex_shrink_0()
                                                        .bg(p.warning.opacity(0.75)),
                                                )
                                            },
                                        )
                                        .when(is_active, |row| {
                                            // The selection accent is its own bar:
                                            // a left border shares one colour with
                                            // the divider, which also turned the
                                            // row's bottom line blue.
                                            row.child(
                                                div()
                                                    .ml(px(-14.))
                                                    .mr(px(12.))
                                                    .h_full()
                                                    .w(px(2.))
                                                    .flex_shrink_0()
                                                    .bg(accent),
                                            )
                                        })
                                        .cursor_pointer()
                                        .on_mouse_down(gpui_kit::MouseButton::Left, {
                                            let weak = weak.clone();
                                            let id = line.id;
                                            move |event: &gpui_kit::MouseDownEvent, window, cx| {
                                                let _ = weak.update(cx, |view, cx| {
                                                    view.key_focus = KeyFocus::Grid;
                                                    if focus_grid {
                                                        view.focus_handle.focus(window, cx);
                                                    }
                                                    // The press both selects and arms a
                                                    // drag, so sliding from here paints
                                                    // a block starting on this row.
                                                    view.grid_drag_anchor = Some(id);
                                                    view.grid_drag_row = id;
                                                    view.follow_suppressed = true;
                                                    if event.click_count == 2 {
                                                        view.invoke(json!({"op":"select", "id":id, "ids":[id], "double_click":true}), cx);
                                                        return;
                                                    }
                                                    view.select_lines(
                                                        id,
                                                        event.modifiers.shift,
                                                        event.modifiers.control
                                                            || event.modifiers.platform,
                                                        cx,
                                                    );
                                                });
                                            }
                                        })
                                        .on_mouse_down(gpui_kit::MouseButton::Right, {
                                            let weak = weak.clone();
                                            move |_, window, cx| {
                                                let _ = weak.update(cx, |view, cx| {
                                                    view.key_focus = KeyFocus::Grid;
                                                    view.focus_handle.focus(window, cx);
                                                });
                                            }
                                        })
                                        .on_mouse_move({
                                            let weak = weak.clone();
                                            let id = line.id;
                                            move |event: &gpui_kit::MouseMoveEvent, _, cx| {
                                                let _ = weak.update(cx, |view, cx| {
                                                    if event.pressed_button
                                                        != Some(gpui_kit::MouseButton::Left)
                                                    {
                                                        view.grid_drag_anchor = None;
                                                        return;
                                                    }
                                                    let Some(anchor) = view.grid_drag_anchor
                                                    else {
                                                        return;
                                                    };
                                                    if view.grid_drag_row == id {
                                                        return;
                                                    }
                                                    view.grid_drag_row = id;
                                                    view.follow_suppressed = true;
                                                    view.select_range(anchor, id, cx);
                                                });
                                            }
                                        })
                                        .children(columns.iter().map(|(column, width)| {
                                            let column = *column;
                                            subtitle_cell(
                                                column,
                                                *width,
                                                line,
                                                (start, end),
                                                secondary_size,
                                                time_font.clone(),
                                                muted,
                                                accent,
                                                accent.opacity(0.28),
                                                frame_rate,
                                                &cps_colors,
                                            )
                                        }))
                                        .children({
                                            // A glyph per special tag, parked at the row's
                                            // right edge so it never squeezes the columns.
                                            let mut badges =
                                                div().h_flex().items_center().gap_1().flex_shrink_0();
                                            let mut any = false;
                                            if line.comment {
                                                badges = badges
                                                    .child(tag_badge(IconName::Captions, p.warning));
                                                any = true;
                                            }
                                            if has_karaoke_tag(&line.text) {
                                                badges =
                                                    badges.child(tag_badge(IconName::AudioLines, accent));
                                                any = true;
                                            }
                                            if has_effect_tag(&line.text) {
                                                badges =
                                                    badges.child(tag_text_badge("FX", accent));
                                                any = true;
                                            }
                                            any.then_some(div().pl(px(8.)).flex_shrink_0().child(badges))
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(min_text_width))
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_size(px(grid_size))
                                                .text_color(if is_active {
                                                    selected_foreground
                                                } else {
                                                    foreground
                                                })
                                                .child(line.display_text.clone()),
                                        )
                                        .context_menu({
                                            let weak = weak.clone();
                                            let id = line.id;
                                            move |menu, window, cx| {
                                                subtitle_context_menu(menu, id, weak.clone(), window, cx)
                                            }
                                        })
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.list_scroll_handle)
                        .size_full(),
                    )
                    .child(
                        Scrollbar::vertical(&self.list_scroll_handle)
                            .mode(ScrollbarMode::Always)
                            .styles(|styles| styles.thumb(|thumb| thumb.bg(p.grip))),
                    ),
            );
        let editor_height = editor_height
            + if rail.is_none() { self.properties_height() } else { 0. };
        let card_border = if focused { p.accent } else { p.border };
        if let Some((width, divider)) = editor_split {
            let card = || {
                div()
                    .v_flex()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(px(crate::workspace_theme::RADIUS_LG))
                    .border_1()
                    .border_color(card_border)
            };
            return div()
                .h_flex()
                .items_stretch()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .gap_1()
                .child(
                    card().w(px(width)).flex_shrink_0().bg(p.surface).child(
                        div()
                            .id("split-subtitle-editor-scroll")
                            .v_flex()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(editor_section.flex_grow(1.).min_h(px(editor_height))),
                    ),
                )
                .child(divider)
                .child(
                    card()
                        .flex_1()
                        .min_w_0()
                        .bg(line_bg)
                        .pb(px(crate::workspace_theme::RADIUS_LG))
                        .child(subtitle_list.flex_1()),
                );
        }
        div()
            .relative()
            .v_flex()
            .flex_1()
            .min_w_0()
            .min_h(px(300.))
            .overflow_hidden()
            .rounded(px(crate::workspace_theme::RADIUS_LG))
            .border_1()
            .border_color(card_border)
            .bg(line_bg)
            // The list viewport paints a square background that gpui clips to
            // a rectangle, so it covers the card's rounded bottom corners.
            // Stop the list a radius short of the edge instead.
            .pb(px(crate::workspace_theme::RADIUS_LG))
            .shadow(crate::page::card_shadow(dark))
            // When properties stack below the editor, `editor_content` owns the
            // resizable height directly so a wrapped or expanded properties row
            // is never clipped.
            .child(
                editor_section
                    .when(rail.is_some(), |section| section.h(px(editor_height)))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .id("subtitle-editor-list-resize-handle")
                    .aria_label("调整字幕编辑区高度")
                    .h(px(6.))
                    .w_full()
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .cursor_row_resize()
                    .bg(p.surface)
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(p.muted.opacity(0.7)),
                    )
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, cx| {
                            view.layout_drag = Some(WorkspaceResizeDrag::SubtitleEditor {
                                start_y: event.position.y,
                                start_height: view.subtitle_editor_height,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(subtitle_list.flex_1().min_h_0())
    }
}
