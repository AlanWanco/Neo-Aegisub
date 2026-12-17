use super::*;

impl Workspace {
    pub(super) fn request_color(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op": "color", "action": "query", "kind": kind}))
                .await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(value) => {
                    let hex = value["color"].as_str().unwrap_or("#FFFFFF").to_owned();
                    let recent = value["recent"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    view.open_color_dialog(kind, &hex, recent, cx);
                }
                Err(error) => {
                    view.status = format!("无法读取颜色：{error}");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_color_dialog(
        &mut self,
        kind: &'static str,
        hex: &str,
        recent: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let (title, hint) = match kind {
            "secondary" => ("次色", "设置当前位置的 \\2c 卡拉 OK 颜色"),
            "outline" => ("描边色", "设置当前位置的 \\3c 描边颜色"),
            "shadow" => ("阴影色", "设置当前位置的 \\4c 阴影颜色"),
            _ => ("主色", "设置当前位置的 \\c 主填充颜色"),
        };
        // ASS stores alpha inverted: &H00& is opaque and &HFF& is clear.
        let colour = crate::colour_picker::parse_hex_colour(hex)
            .unwrap_or_else(|| gpui_kit::rgba(0xffff_ffff).into());
        self.color_dialog = Some(ColorDialog {
            title,
            hint,
            pending: Some(colour),
            error: None,
            loading: false,
            recent,
        });
        cx.notify();
    }

    fn apply_color_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.color_dialog.as_mut() else {
            return;
        };
        let Some(picked) = self.color_picker.read(cx).value() else {
            dialog.error = Some("请先选择颜色".into());
            cx.notify();
            return;
        };
        let color = crate::colour_picker::format_hex_colour(picked).to_uppercase();
        dialog.loading = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op": "color", "action": "apply", "color": color}))
                .await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(_) => {
                        view.color_dialog = None;
                        view.status = "已应用颜色".into();
                        view.refresh_document(cx);
                    }
                    Err(error) => {
                        if let Some(dialog) = view.color_dialog.as_mut() {
                            dialog.loading = false;
                            dialog.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_color_dialog(&mut self, cx: &mut Context<Self>) {
        if self.color_dialog.is_none() {
            return;
        }
        self.color_dialog = None;
        cx.notify();
        let bridge = self.bridge.clone();
        cx.spawn(async move |_, _| {
            let _ = bridge
                .call(json!({"op": "color", "action": "cancel"}))
                .await;
        })
        .detach();
    }

    /// Long host tasks (indexing a video, collecting fonts) report their state
    /// through the snapshot; this draws the card the wx progress dialog used to.
    pub(super) fn render_progress_card(&mut self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let progress = self.snapshot.progress.clone()?;
        let p = Palette::current(cx);
        let border = p.border;
        let fraction = progress.fraction.clamp(-1., 1.);
        let percent = if fraction < 0. {
            None
        } else {
            Some((fraction * 100.).round() as i32)
        };
        let fill: f32 = if fraction < 0. {
            0.28
        } else {
            fraction.max(0.02) as f32
        };

        Some(
            div()
                .id("host-progress")
                .w(px(460.))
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
                            Icon::new(IconName::Clock3)
                                .size(px(16.))
                                .text_color(p.accent),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(if progress.title.is_empty() {
                                    "处理中".to_string()
                                } else {
                                    progress.title.clone()
                                }),
                        ),
                )
                .child(
                    div()
                        .v_flex()
                        .gap_3()
                        .px(px(20.))
                        .py(px(16.))
                        .text_sm()
                        .text_color(p.text)
                        .child(if progress.message.is_empty() {
                            "正在处理…".to_string()
                        } else {
                            progress.message.clone()
                        })
                        .child(
                            div()
                                .h(px(6.))
                                .w_full()
                                .rounded(px(999.))
                                .bg(p.inset)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(fill))
                                        .rounded(px(999.))
                                        .bg(p.accent),
                                ),
                        )
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_xs().text_color(p.muted).child(match percent {
                                    Some(percent) => format!("{percent}%"),
                                    None => "正在计算进度…".to_string(),
                                }))
                                .when(progress.cancellable, |row| {
                                    row.child(
                                        Button::new("progress-cancel")
                                            .label("取消")
                                            .ghost()
                                            .rounded(px(999.))
                                            .small()
                                            .px(px(13.))
                                            .py(px(3.))
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.cancel_progress(cx)
                                            })),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    fn cancel_progress(&mut self, cx: &mut Context<Self>) {
        self.invoke(json!({"op": "progress_cancel"}), cx);
    }

    pub(super) fn render_color_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let p = Palette::current(cx);
        let Some(dialog) = self.color_dialog.as_mut() else {
            return None;
        };
        if let Some(colour) = dialog.pending.take() {
            self.color_picker
                .update(cx, |state, cx| state.set_value(colour, window, cx));
        }
        let current = self
            .color_picker
            .read(cx)
            .value()
            .unwrap_or_else(|| gpui_kit::rgba(0xffff_ffff).into());
        let preview_label = {
            let hex = crate::colour_picker::format_hex_rgb(current).to_uppercase();
            let opacity = (current.a * 100.).round() as i32;
            format!("{hex} · {opacity}%")
        };
        let title = dialog.title;
        let hint = dialog.hint;
        let error = dialog.error.clone();
        let loading = dialog.loading;
        let recent = dialog.recent.clone();
        let featured: Vec<gpui_kit::Hsla> = recent
            .iter()
            .filter_map(|hex| crate::colour_picker::parse_hex_colour(hex))
            .collect();
        let card = div()
            .id("color-dialog")
            .w(px(480.))
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            )
            .max_w_full()
            .v_flex()
            .rounded(px(workspace_theme::RADIUS_LG))
            .border_1()
            .border_color(p.border)
            .bg(p.surface)
            .overflow_hidden()
            .shadow_lg()
            .child(
                div()
                    .v_flex()
                    .gap_1()
                    .px(px(20.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(p.divider)
                    .rounded_t(px(workspace_theme::RADIUS_LG - 1.))
                    .child(div().text_size(px(15.)).font_semibold().child(title))
                    .child(div().text_xs().text_color(p.muted).child(hint)),
            )
            .child(
                div()
                    .v_flex()
                    .gap_3()
                    .p(px(20.))
                    .child(
                        div()
                            .relative()
                            .h(px(56.))
                            .w_full()
                            .rounded(px(workspace_theme::RADIUS_SM))
                            .border_1()
                            .border_color(p.border)
                            .bg(p.inset)
                            .overflow_hidden()
                            // overflow_hidden clips to a rectangle, so the fill
                            // has to carry the radius itself or it paints over
                            // the four corners of the rounded frame.
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(workspace_theme::RADIUS_SM))
                                    .bg(current),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .h_flex()
                                    .items_end()
                                    .justify_end()
                                    .p(px(8.))
                                    .child(
                                        div()
                                            .rounded(px(6.))
                                            .bg(p.surface)
                                            .px(px(6.))
                                            .py(px(2.))
                                            .text_xs()
                                            .text_color(p.muted)
                                            .child(preview_label),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .gap_3()
                            .items_center()
                            .child(crate::page::field_label(cx, "颜色"))
                            .child({
                                // The same picker as the settings page; the
                                // host's recent colours ride along as its
                                // featured row.
                                let mut picker = ColorPicker::new(&self.color_picker)
                                    .anchor(gpui_kit::Anchor::TopLeft)
                                    .accessibility_label(title);
                                if !featured.is_empty() {
                                    picker = picker.featured_colors(featured);
                                }
                                picker
                            }),
                    )
                    .when_some(error, |v, error| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(gpui_kit::rgb(0xFF6B6B))
                                .child(error),
                        )
                    }),
            )
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .px(px(20.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(p.divider)
                    .rounded_b(px(workspace_theme::RADIUS_LG - 1.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child("只影响当前行与所选行的 override 标签"),
                    )
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                Button::new("color-cancel")
                                    .label("取消")
                                    .ghost()
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.cancel_color_dialog(cx)),
                                    ),
                            )
                            .child(
                                Button::new("color-apply")
                                    .label("应用")
                                    .primary()
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .disabled(loading)
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.apply_color_dialog(cx)),
                                    ),
                            ),
                    ),
            );
        Some(card.into_any_element())
    }
}
