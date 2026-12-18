use super::*;

pub(super) struct ExportRates {
    initial: String,
    video: Option<f64>,
    has_vfr: bool,
    variable: bool,
    reverse: bool,
    inputs: Option<[Entity<InputState>; 2]>,
    error: Option<String>,
}

impl Workspace {
    /// The host can answer a colour pick with its own wx dialog; the front end
    /// asks for the starting colour first so the picker can be ours.
    fn dialog_call(
        &mut self,
        action: &'static str,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &Value, &mut Context<Self>) + 'static,
    ) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.call(json!({"op": "dialog", "action": action})).await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(value) => {
                    apply(view, &value, cx);
                    cx.notify();
                }
                Err(error) => {
                    view.status = format!("对话框请求失败：{error}");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_about(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("about", cx, |view, value, _| {
            let text = |key: &str| value[key].as_str().unwrap_or("").to_owned();
            view.host_dialog = Some(HostDialog::About {
                version: text("version"),
                long_version: text("long_version"),
                build_time: text("build_time"),
                credit: text("credit"),
                official: value["official"].as_bool().unwrap_or(false),
            });
        });
    }

    pub(super) fn open_updates(&mut self, cx: &mut Context<Self>) {
        self.host_dialog = Some(HostDialog::Updates(UpdateState {
            enabled: true,
            checking: true,
            source: FORK_RELEASES_URL.into(),
            message: "正在检查更新…".into(),
            ..Default::default()
        }));
        cx.notify();
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let mut action = "updates";
            loop {
                let result = bridge
                    .call(json!({"op": "dialog", "action": action}))
                    .await
                    .and_then(|value| {
                        serde_json::from_value::<UpdateState>(value).map_err(Into::into)
                    });
                let checking = weak
                    .update(cx, |view, cx| {
                        let Some(HostDialog::Updates(state)) = &mut view.host_dialog else {
                            return false;
                        };
                        match result {
                            Ok(value) => *state = value,
                            Err(error) => {
                                state.checking = false;
                                state.message = format!("检查更新失败：{error}");
                            }
                        }
                        cx.notify();
                        state.checking
                    })
                    .unwrap_or(false);
                if !checking {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                if !weak
                    .update(cx, |view, _| {
                        matches!(view.host_dialog, Some(HostDialog::Updates(_)))
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                action = "update_state";
            }
        })
        .detach();
    }

    pub(super) fn open_log(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("log", cx, |view, value, _| {
            let entries = Self::read_log_entries(value);
            view.host_dialog = Some(HostDialog::Log { entries });
        });
    }

    fn refresh_log(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("log", cx, |view, value, _| {
            if let Some(HostDialog::Log { entries }) = &mut view.host_dialog {
                *entries = Self::read_log_entries(value);
            }
        });
    }

    fn read_log_entries(value: &Value) -> Vec<LogEntry> {
        value["entries"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|entry| LogEntry {
                        section: entry["section"].as_str().unwrap_or("").to_owned(),
                        message: entry["message"].as_str().unwrap_or("").to_owned(),
                        severity: entry["severity"].as_str().unwrap_or("").to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn copy_log(&mut self, cx: &mut Context<Self>) {
        let Some(HostDialog::Log { entries }) = &self.host_dialog else {
            return;
        };
        let query = self.log_filter.read(cx).value().to_lowercase();
        let text = entries
            .iter()
            .filter(|entry| entry.matches(&query))
            .map(|entry| format!("[{}] {}: {}", entry.severity, entry.section, entry.message))
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
    }

    /// Copies the displayed frame, or the host's raw/subtitles-only render, as
    /// a PNG on the clipboard. The host owns frame decoding and PNG encoding.
    pub(super) fn copy_video_frame(&mut self, variant: &'static str, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .raw_call(
                    json!({"op": "video_frame", "since": -1, "variant": variant, "format": "png"}),
                    MAX_VIDEO_FRAME_BYTES,
                )
                .await;
            match result {
                Ok((header, bytes)) if !bytes.is_empty() && header["pixel_format"] == "png" => {
                    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, bytes);
                    let _ = weak.update(cx, |view, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem {
                            entries: vec![gpui_kit::ClipboardEntry::Image(image)],
                        });
                        view.status = "画面已复制到剪贴板".to_owned();
                        cx.notify();
                    });
                }
                Ok(_) => set_status(&weak, cx, "复制画面失败：主机没有返回图像".to_owned()),
                Err(error) => set_status(&weak, cx, format!("复制画面失败：{error}")),
            }
        })
        .detach();
    }

    /// Copies the pointer's position in the source video, the same `(x, y)`
    /// text the old display produced.
    pub(super) fn copy_video_coordinates(&mut self, cx: &mut Context<Self>) {
        let (Some((px, py)), Some(image)) = (self.video_view.pointer, &self.video_view.image)
        else {
            self.status = "指针不在画面上".to_owned();
            cx.notify();
            return;
        };
        let area = *self.video_view.bounds.borrow();
        let aw = f32::from(area.size.width).max(1.);
        let ah = f32::from(area.size.height).max(1.);
        let size = image.size(0);
        let iw = size.width.0.max(1) as f32;
        let ih = size.height.0.max(1) as f32;
        let zoom = self.video_view.zoom;
        let (pan_x, pan_y) = self.video_view.pan;
        let vw = aw * zoom;
        let vh = ah * zoom;
        let scale = (vw / iw).min(vh / ih);
        let (dw, dh) = (iw * scale, ih * scale);
        let left = aw * ((1. - zoom) / 2. + pan_x) + (vw - dw) / 2.;
        let top = ah * ((1. - zoom) / 2. + pan_y) + (vh - dh) / 2.;
        let x = ((px - left) / dw * iw).floor();
        let y = ((py - top) / dh * ih).floor();
        if x < 0. || y < 0. || x >= iw || y >= ih {
            self.status = "指针不在画面上".to_owned();
            cx.notify();
            return;
        }
        let text = format!("({}, {})", x as i64, y as i64);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
        self.status = format!("已复制坐标 {text}");
        cx.notify();
    }

    pub(super) fn open_language(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("languages", cx, |view, value, _| {
            let items = value["languages"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|item| LanguageItem {
                            code: item["code"].as_str().unwrap_or("").to_owned(),
                            name: item["name"].as_str().unwrap_or("").to_owned(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            view.host_dialog = Some(HostDialog::Language {
                items,
                active: value["active"].as_str().unwrap_or("").to_owned(),
                restart: false,
                note: value["note"].as_str().map(str::to_owned),
            });
        });
    }

    pub(super) fn open_export(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("export_formats", cx, |view, value, _| {
            let formats = value["formats"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|format| ExportFormat {
                            framerate: format["framerate"] == true,
                            name: format["name"].as_str().unwrap_or("").to_owned(),
                            description: format["description"].as_str().unwrap_or("").to_owned(),
                            checked: format["checked"].as_bool().unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let encodings = value["encodings"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let encoding = value["encoding"].as_str().unwrap_or("").to_owned();
            view.host_dialog = Some(HostDialog::Export {
                rates: ExportRates {
                    initial: format!("{:.3}", value["input_fps"].as_f64().unwrap_or(23.976)),
                    video: value["video_fps"].as_f64(),
                    has_vfr: value["vfr"] == true,
                    variable: value["vfr"] == true,
                    reverse: false,
                    inputs: None,
                    error: None,
                },
                formats,
                encodings,
                encoding,
                busy: false,
            });
        });
    }

    fn export_script(&mut self, cx: &mut Context<Self>) {
        let Some(HostDialog::Export {
            formats,
            rates,
            encoding,
            busy,
            ..
        }) = &mut self.host_dialog
        else {
            return;
        };
        if *busy {
            return;
        }
        let filters: Vec<String> = formats
            .iter()
            .filter(|format| format.checked)
            .map(|format| format.name.clone())
            .collect();
        let mut request = json!({"op":"dialog", "action":"export", "filters":filters, "encoding":encoding});
        if formats.iter().any(|f| f.checked && f.framerate) {
            let Some([input, output]) = &rates.inputs else { return };
            let input = input.read(cx).value().trim().to_owned();
            let output = output.read(cx).value().trim().to_owned();
            let valid = |s: &str| s.parse::<f64>().is_ok_and(|fps| fps > 0. && fps <= 1000.);
            if !valid(&input) || (!rates.variable && !valid(&output)) {
                rates.error = Some("帧率必须大于 0 且不超过 1000".into());
                cx.notify();
                return;
            }
            request["framerate"] = json!({"input":input, "output":output, "vfr":rates.variable, "reverse":rates.reverse});
        }
        rates.error = None;
        *busy = true;
        let stem = std::path::Path::new(&self.snapshot.file)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "subtitles".to_owned());
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("导出字幕")
                .set_file_name(format!("{stem}.ass"))
                .save_file()
                .await
            else {
                let _ = weak.update(cx, |view, cx| {
                    if let Some(HostDialog::Export { busy, .. }) = &mut view.host_dialog {
                        *busy = false;
                    }
                    cx.notify();
                });
                return;
            };
            let path = file.path().to_string_lossy().to_string();
            request["path"] = json!(path);
            let result = bridge.call(request).await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(_) => {
                        view.host_dialog = None;
                        view.status = format!("已导出到 {path}");
                    }
                    Err(error) => {
                        if let Some(HostDialog::Export { busy, rates, .. }) = &mut view.host_dialog {
                            *busy = false;
                            rates.error = Some(format!("导出失败：{error}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn font_report(value: &Value) -> HostDialog {
        let fonts = value["fonts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|font| FontEntry {
                name: font["name"].as_str().unwrap_or_default().to_owned(),
                size: font["size"].as_i64().unwrap_or_default(),
            })
            .collect();
        let mut diagnostics = Vec::new();
        for (key, prefix) in [("errors", "失败："), ("skipped", "同名文件已跳过："), ("diagnostics", "")] {
            for message in value[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
                diagnostics.push(format!("{prefix}{}", message.trim()));
            }
        }
        let summary = match value["copied"].as_u64() {
            Some(copied) => format!(
                "已复制 {copied} 个，跳过 {} 个，失败 {} 个 · {}",
                value["skipped"].as_array().map_or(0, Vec::len),
                value["errors"].as_array().map_or(0, Vec::len),
                value["destination"].as_str().unwrap_or_default(),
            ),
            None => "复制时会跳过同名文件，保留已有内容。".into(),
        };
        HostDialog::Fonts { fonts, diagnostics, summary, busy: false }
    }

    pub(super) fn open_font_collector(&mut self, cx: &mut Context<Self>) {
        self.dialog_call("font_collect", cx, |view, value, _| {
            view.host_dialog = Some(Self::font_report(value));
        });
    }

    fn copy_fonts(&mut self, cx: &mut Context<Self>) {
        let Some(HostDialog::Fonts { busy, .. }) = &mut self.host_dialog else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Some(directory) = rfd::AsyncFileDialog::new()
                .set_title("选择字体保存目录")
                .pick_folder()
                .await
            else {
                let _ = weak.update(cx, |view, cx| {
                    if let Some(HostDialog::Fonts { busy, .. }) = &mut view.host_dialog {
                        *busy = false;
                    }
                    cx.notify();
                });
                return;
            };
            let result = match directory.path().to_str() {
                Some(destination) => bridge.call(json!({
                    "op": "dialog",
                    "action": "font_copy",
                    "destination": destination,
                })).await.map_err(|error| error.to_string()),
                None => Err("目录路径不是有效的 UTF-8 文本".to_owned()),
            };
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(value) => {
                        let report = Self::font_report(&value);
                        if let HostDialog::Fonts { summary, .. } = &report {
                            view.status = summary.clone();
                        }
                        if matches!(view.host_dialog, Some(HostDialog::Fonts { busy: true, .. })) {
                            view.host_dialog = Some(report);
                        }
                    }
                    Err(error) => {
                        view.status = format!("复制字体失败：{error}");
                        if let Some(HostDialog::Fonts { busy, summary, .. }) = &mut view.host_dialog {
                            *busy = false;
                            summary.clone_from(&view.status);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_font(&mut self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let faces = bridge
                .call(json!({"op": "dialog", "action": "fonts"}))
                .await;
            let state = bridge
                .call(json!({"op": "dialog", "action": "font_state"}))
                .await;
            let _ = weak.update(cx, |view, cx| {
                let (Ok(faces), Ok(state)) = (faces, state) else {
                    view.status = "无法读取字体列表".into();
                    cx.notify();
                    return;
                };
                if !state["available"].as_bool().unwrap_or(false) {
                    view.status = "先选中一行字幕再改字体".into();
                    cx.notify();
                    return;
                }
                let faces = faces["fonts"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|face| face.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                view.host_dialog = Some(HostDialog::Font {
                    faces,
                    state: FontState {
                        face: state["face"].as_str().unwrap_or("").to_owned(),
                        size: state["size"].as_i64().unwrap_or(20),
                        bold: state["bold"].as_bool().unwrap_or(false),
                        italic: state["italic"].as_bool().unwrap_or(false),
                        underline: state["underline"].as_bool().unwrap_or(false),
                    },
                    error: None,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_language(&mut self, code: String, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge
                .call(json!({"op": "dialog", "action": "set_language", "code": code}))
                .await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(value) => {
                    if let Some(HostDialog::Language { restart, .. }) = view.host_dialog.as_mut() {
                        *restart = value["restart"].as_bool().unwrap_or(false);
                    }
                    view.status = if value["restart"].as_bool().unwrap_or(false) {
                        "界面语言已保存，重启后生效".into()
                    } else {
                        "界面语言已保存".into()
                    };
                    cx.notify();
                }
                Err(error) => {
                    view.status = format!("切换语言失败：{error}");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_font(&mut self, cx: &mut Context<Self>) {
        let Some(HostDialog::Font { state, error, .. }) = self.host_dialog.as_mut() else {
            return;
        };
        if state.size < 1 || state.size > 999 {
            *error = Some("字号需要在 1 到 999 之间".into());
            cx.notify();
            return;
        }
        let payload = json!({
            "op": "dialog",
            "action": "font_apply",
            "face": state.face,
            "size": state.size,
            "bold": state.bold,
            "italic": state.italic,
            "underline": state.underline,
        });
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.call(payload).await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(_) => {
                    view.host_dialog = None;
                    view.status = "已应用字体".into();
                    view.refresh_document(cx);
                }
                Err(error) => {
                    if let Some(HostDialog::Font { error: slot, .. }) = view.host_dialog.as_mut() {
                        *slot = Some(format!("应用失败：{error}"));
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn close_host_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(HostDialog::Export { formats, busy, .. }) = &self.host_dialog {
            if *busy { return; }
            let filters: Vec<_> = formats.iter().filter(|f| f.checked).map(|f| &f.name).collect();
            let request = json!({"op":"dialog", "action":"export_selection", "filters":filters});
            let bridge = self.bridge.clone();
            let weak = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                if let Err(error) = bridge.call(request).await {
                    let _ = weak.update(cx, |view, cx| {
                        view.status = format!("保存导出滤镜失败：{error}");
                        cx.notify();
                    });
                }
            }).detach();
        }
        if matches!(&self.host_dialog, Some(HostDialog::Kanji(state)) if state.busy()) {
            return;
        }
        self.host_dialog = None;
        cx.notify();
    }

    pub(super) fn render_host_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let p = Palette::current(cx);
        let Some(mut dialog) = self.host_dialog.take() else {
            return None;
        };
        let font_query = self.font_filter.read(cx).value().to_lowercase();
        let log_query = self.log_filter.read(cx).value().to_lowercase();

        let (title, hint, body, _footer): (
            gpui_kit::SharedString,
            gpui_kit::SharedString,
            gpui_kit::AnyElement,
            gpui_kit::AnyElement,
        ) = match &mut dialog {
            HostDialog::Updates(state) => {
                let mut body = div()
                    .v_flex()
                    .gap_3()
                    .child(div().text_sm().child(state.message.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(format!("当前版本：{}", state.current_version)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(state.source.clone()),
                    );
                for (index, release) in state.releases.iter().enumerate() {
                    let url = release.url.clone();
                    body = body.child(
                        div()
                            .v_flex()
                            .gap_2()
                            .child(div().text_sm().font_semibold().child(release.name.clone()))
                            .when(!release.description.is_empty(), |v| {
                                v.child(
                                    div()
                                        .id(("update-description", index))
                                        .max_h(px(220.))
                                        .overflow_y_scrollbar()
                                        .text_xs()
                                        .child(release.description.clone()),
                                )
                            })
                            .child(
                                Button::new(("open-release", index))
                                    .label("下载此版本")
                                    .primary()
                                    .small()
                                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                            ),
                    );
                }
                body = body.child(
                    div()
                        .h_flex()
                        .gap_2()
                        .child(
                            Button::new("updates-source")
                                .label("查看发布页")
                                .ghost()
                                .small()
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.open_url(FORK_RELEASES_URL)),
                                ),
                        )
                        .child(
                            Button::new("updates-check")
                                .label("重新检查")
                                .small()
                                .disabled(state.checking || !state.enabled)
                                .on_click(cx.listener(|view, _, _, cx| view.open_updates(cx))),
                        ),
                );
                (
                    "检查更新".into(),
                    "AlanWanco/Neo-Aegisub · 正式版与预览版".into(),
                    body.into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::About {
                version,
                long_version,
                build_time,
                credit,
                official,
            } => {
                let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
                let mut add = |label: &'static str, value: String| {
                    rows.push(
                        div()
                            .h_flex()
                            .gap_3()
                            .items_baseline()
                            .child(
                                div()
                                    .w(px(96.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(p.muted)
                                    .child(label),
                            )
                            .child(div().text_sm().child(value))
                            .into_any_element(),
                    );
                };
                add("版本", version.clone());
                if long_version != version {
                    add("构建", long_version.clone());
                }
                if !build_time.is_empty() {
                    add("构建时间", build_time.clone());
                }
                if !credit.is_empty() {
                    add("构建者", credit.clone());
                }
                add(
                    "发布版本",
                    if *official { "正式版" } else { "开发版" }.to_owned(),
                );
                add("界面", "GPUI 工作台".to_owned());
                add("图标", "Papirus Development Team · GPL-3.0".to_owned());
                drop(add);
                let rows = div().v_flex().gap_2().children(rows).child(
                    Button::new("about-project")
                        .label("项目与发布版本")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(FORK_RELEASES_URL))),
                );
                (
                    "关于 Neo Aegisub".into(),
                    "字幕编辑与卡拉 OK 打轴工具".into(),
                    rows.into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Log { entries } => {
                let shown: Vec<&LogEntry> = entries
                    .iter()
                    .filter(|entry| entry.matches(&log_query))
                    .collect();
                let mut list = div()
                    .id("host-dialog-log")
                    .v_flex()
                    .gap_1()
                    .h(px(340.))
                    .overflow_y_scrollbar()
                    .rounded(px(workspace_theme::RADIUS_MD))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.inset)
                    .p(px(8.));
                for (index, entry) in shown.iter().enumerate() {
                    let tone: gpui_kit::Hsla = match entry.severity.as_str() {
                        "error" | "exception" | "assert" => gpui_kit::rgb(0xFF6B6B).into(),
                        "warning" => gpui_kit::rgb(0xE0A030).into(),
                        _ => p.muted,
                    };
                    list = list.child(
                        div()
                            .id(("log-entry", index))
                            .h_flex()
                            .gap_2()
                            .items_start()
                            .child(
                                div()
                                    .w(px(120.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(tone)
                                    .child(entry.section.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(p.text)
                                    .child(entry.message.clone()),
                            ),
                    );
                }
                (
                    "日志".into(),
                    format!("最近 {} 条记录，仅显示末尾 400 条", shown.len()).into(),
                    div()
                        .v_flex()
                        .gap_2()
                        .child(self.log_filter.clone())
                        .child(
                            div()
                                .h_flex()
                                .gap_2()
                                .child(
                                    Button::new("log-refresh")
                                        .label("刷新日志")
                                        .ghost()
                                        .small()
                                        .on_click(
                                            cx.listener(|view, _, _, cx| view.refresh_log(cx)),
                                        ),
                                )
                                .child(
                                    Button::new("log-copy")
                                        .label("复制筛选结果")
                                        .ghost()
                                        .small()
                                        .on_click(cx.listener(|view, _, _, cx| view.copy_log(cx))),
                                ),
                        )
                        .child(list)
                        .into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Language {
                items,
                active,
                restart,
                note,
            } => {
                let mut list = div()
                    .id("host-dialog-language")
                    .v_flex()
                    .gap_1()
                    .h(px(340.))
                    .overflow_y_scrollbar()
                    .rounded(px(workspace_theme::RADIUS_MD))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.inset)
                    .p(px(8.));
                for item in items.iter() {
                    let code = item.code.clone();
                    list =
                        list.child(
                            crate::page::list_row(
                                cx,
                                format!("language-{}", item.code),
                                item.name.clone(),
                                &item.code == active,
                                false,
                            )
                            .on_click(cx.listener(
                                move |view, _, _, cx| view.apply_language(code.clone(), cx),
                            )),
                        );
                }
                (
                    "界面语言".into(),
                    if let Some(note) = note {
                        note.clone().into()
                    } else if *restart {
                        "已保存，重启后生效".into()
                    } else {
                        "选择界面显示语言".into()
                    },
                    div().v_flex().gap_2().child(list).into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Font {
                faces,
                state,
                error,
            } => {
                let matching: Vec<&String> = faces
                    .iter()
                    .filter(|face| {
                        font_query.is_empty() || face.to_lowercase().contains(&font_query)
                    })
                    .collect();
                let mut list = div()
                    .id("host-dialog-fonts")
                    .v_flex()
                    .gap_1()
                    .h(px(260.))
                    .overflow_y_scrollbar()
                    .rounded(px(workspace_theme::RADIUS_MD))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.inset)
                    .p(px(8.));
                for face in matching.iter().take(300) {
                    let picked = face.as_str().to_owned();
                    list = list.child(
                        crate::page::list_row(
                            cx,
                            format!("font-{picked}"),
                            picked.clone(),
                            picked == state.face,
                            false,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(HostDialog::Font { state, .. }) = view.host_dialog.as_mut()
                            {
                                state.face = picked.clone();
                            }
                            cx.notify();
                        })),
                    );
                }
                let size_row = div()
                    .h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_xs().text_color(p.muted).child("字号"))
                    .child(
                        Button::new("font-size-down")
                            .label("−")
                            .ghost()
                            .rounded(px(999.))
                            .small()
                            .px(px(13.))
                            .py(px(3.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(HostDialog::Font { state, .. }) =
                                    view.host_dialog.as_mut()
                                {
                                    state.size = (state.size - 1).max(1);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .text_center()
                            .text_sm()
                            .child(state.size.to_string()),
                    )
                    .child(
                        Button::new("font-size-up")
                            .label("+")
                            .ghost()
                            .rounded(px(999.))
                            .small()
                            .px(px(13.))
                            .py(px(3.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(HostDialog::Font { state, .. }) =
                                    view.host_dialog.as_mut()
                                {
                                    state.size = (state.size + 1).min(999);
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(16.)).into_any_element())
                    .child(font_flag_button(
                        cx,
                        "font-bold",
                        "粗体",
                        state.bold,
                        |state| state.bold = !state.bold,
                    ))
                    .child(font_flag_button(
                        cx,
                        "font-italic",
                        "斜体",
                        state.italic,
                        |state| state.italic = !state.italic,
                    ))
                    .child(font_flag_button(
                        cx,
                        "font-underline",
                        "下划线",
                        state.underline,
                        |state| state.underline = !state.underline,
                    ));
                let body = div()
                    .v_flex()
                    .gap_2()
                    .child(self.font_filter.clone())
                    .child(list)
                    .child(size_row)
                    .when_some(error.clone(), |v, message| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(gpui_kit::rgb(0xFF6B6B))
                                .child(message),
                        )
                    });
                (
                    "字体".into(),
                    format!("当前 {} · {} pt", state.face, state.size).into(),
                    body.into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Export {
                formats,
                encodings,
                rates,
                encoding,
                busy,
            } => {
                let busy = *busy;
                let mut list = div()
                    .id("host-dialog-formats")
                    .v_flex()
                    .gap_1()
                    .h(px(166.))
                    .overflow_y_scrollbar()
                    .rounded(px(workspace_theme::RADIUS_MD))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.inset)
                    .p(px(8.));
                for (index, format) in formats.iter().enumerate() {
                    let checked = format.checked;
                    let name = format.name.clone();
                    let description = format.description.clone();
                    list = list.child(
                        div()
                            .id(("export-format", index))
                            .flex_shrink_0()
                            .h_flex()
                            .gap_3()
                            .items_start()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(workspace_theme::RADIUS_SM))
                            .cursor_pointer()
                            .when(checked, |v| v.bg(p.raised))
                            .child(
                                div()
                                    .mt(px(2.))
                                    .size(px(15.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if checked { p.accent } else { p.border })
                                    .when(checked, |v| v.bg(p.accent))
                                    .child(div().size_full().when(checked, |v| {
                                        v.child(
                                            Icon::new(IconName::Check)
                                                .size(px(11.))
                                                .text_color(p.surface),
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap_1()
                                    .child(div().text_sm().child(name))
                                    .when(!description.is_empty(), |v| {
                                        v.child(
                                            div().text_xs().text_color(p.muted).child(description),
                                        )
                                    }),
                            )
                            .children([("上移", index.checked_sub(1)), ("下移", (index + 1 < formats.len()).then_some(index + 1))].into_iter().map(|(label, target)| {
                                Button::new((label, index)).label(label).small().ghost()
                                    .disabled(busy || target.is_none())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        cx.stop_propagation();
                                        if let (Some(to), Some(HostDialog::Export { formats, .. })) = (target, &mut view.host_dialog) {
                                            formats.swap(index, to);
                                            cx.notify();
                                        }
                                    }))
                            }))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if busy { return; }
                                if let Some(HostDialog::Export { formats, rates, .. }) =
                                    view.host_dialog.as_mut()
                                {
                                    rates.error = None;
                                    if let Some(format) = formats.get_mut(index) {
                                        format.checked = !format.checked;
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
                let options = encodings.clone();
                let encoding_weak = cx.weak_entity();
                let encoding_row = div()
                    .h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(64.)).text_xs().text_color(p.muted).child("编码"))
                    .child(
                        crate::page::select_trigger(cx, "export-encoding", encoding.clone(), busy)
                            .w(px(240.))
                            .dropdown_menu(move |mut menu, _, _| {
                                for name in options.iter() {
                                    let choice = name.clone();
                                    let target = encoding_weak.clone();
                                    menu = menu.item(PopupMenuItem::new(choice.clone()).on_click(
                                        move |_, _, cx| {
                                            let choice = choice.clone();
                                            let _ = target.update(cx, |view, cx| {
                                                if let Some(HostDialog::Export {
                                                    encoding, ..
                                                }) = view.host_dialog.as_mut()
                                                {
                                                    *encoding = choice;
                                                }
                                                cx.notify();
                                            });
                                        },
                                    ));
                                }
                                menu
                            }),
                    );
                let body = div()
                    .v_flex()
                    .gap_3()
                    .child(list)
                    .child(div().h_flex().gap_2().children([("全选", true), ("全不选", false)].into_iter().map(|(label, checked)| {
                        Button::new(label).label(label).small().outline().disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(HostDialog::Export { formats, rates, .. }) = &mut view.host_dialog {
                                    rates.error = None;
                                    for f in formats { f.checked = checked; }
                                    cx.notify();
                                }
                            }))
                    })))
                    .when(formats.iter().any(|f| f.checked && f.framerate), |body| {
                        let initial = &rates.initial;
                        let [input, output] = rates.inputs.get_or_insert_with(|| {
                            std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx).default_value(initial.clone())))
                        });
                        let video = rates.video;
                        let field = input.clone();
                        body.child(div().h_flex().items_center().gap_2().text_sm()
                            .child(div().w(px(64.)).child("输入帧率"))
                            .child(div().w(px(110.)).child(Input::new(input).disabled(busy)))
                            .child(Button::new("export-video-fps").small().outline().label("从视频获取")
                                .disabled(busy || video.is_none())
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    if let Some(fps) = video {
                                        field.update(cx, |state, cx| state.set_value(fps.to_string(), window, cx));
                                    }
                                })))
                            .child(Button::new("export-reverse").small().outline().label("反向转换")
                                .selected(rates.reverse).toggled(rates.reverse).disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(HostDialog::Export { rates, .. }) = &mut view.host_dialog {
                                        rates.reverse = !rates.reverse;
                                        cx.notify();
                                    }
                                }))))
                        .child(div().h_flex().items_center().gap_2().text_sm()
                            .child(div().w(px(64.)).child("输出帧率"))
                            .child(div().w(px(110.)).child(Input::new(output).disabled(busy || rates.variable)))
                            .children([("固定帧率", false), ("可变帧率", true)].into_iter().map(|(label, variable)| {
                                Button::new(label).small().outline().label(label)
                                    .selected(rates.variable == variable).toggled(rates.variable == variable)
                                    .disabled(busy || (variable && !rates.has_vfr))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(HostDialog::Export { rates, .. }) = &mut view.host_dialog {
                                            rates.variable = variable;
                                            cx.notify();
                                        }
                                    }))
                            })))
                    })
                    .child(encoding_row)
                    .when_some(rates.error.clone(), |v, message| v.child(div().text_xs().child(message)))
                    .when(busy, |v| {
                        v.child(div().text_xs().text_color(p.muted).child("正在导出…"))
                    });
                (
                    "导出字幕".into(),
                    "按列表顺序应用滤镜，留空则直接导出".into(),
                    body.into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Fonts { fonts, busy, diagnostics, summary } => {
                let busy = *busy;
                let mut list = div()
                    .id("host-dialog-font-files")
                    .v_flex()
                    .gap_1()
                    .h(px(230.))
                    .overflow_y_scrollbar()
                    .rounded(px(workspace_theme::RADIUS_MD))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.inset)
                    .p(px(8.));
                for message in diagnostics.iter() {
                    list = list.child(
                        div().flex_shrink_0().text_sm().whitespace_normal()
                            .text_color(p.warning).child(message.clone()),
                    );
                }
                for font in fonts.iter() {
                    let size = if font.size > 0 {
                        format!("{} KB", (font.size as f64 / 1024.).round() as i64)
                    } else {
                        String::new()
                    };
                    list = list.child(
                        div()
                            .h_flex()
                            .gap_3()
                            .items_center()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(workspace_theme::RADIUS_SM))
                            .child(
                                Icon::new(IconName::ALargeSmall)
                                    .size(px(14.))
                                    .text_color(p.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_sm()
                                    .child(font.name.clone()),
                            )
                            .child(div().text_xs().text_color(p.muted).child(size)),
                    );
                }
                let body = div()
                    .v_flex()
                    .gap_3()
                    .child(div().text_sm().whitespace_normal().child(if busy {
                        "正在复制…".to_owned()
                    } else {
                        summary.clone()
                    }))
                    .child(list);
                (
                    "字体收集".into(),
                    format!("找到 {} 个字体文件", fonts.len()).into(),
                    body.into_any_element(),
                    div().into_any_element(),
                )
            }
            HostDialog::Kanji(state) => (
                "汉字打轴".into(),
                "把源音节配给目标文字，生成卡拉 OK 标签".into(),
                kanji_panel::render(state, window, cx),
                div().into_any_element(),
            ),
        };

        self.host_dialog = Some(dialog);

        let footer = div()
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
                    .child(match &self.host_dialog {
                        Some(HostDialog::Log { entries }) => {
                            format!("{} 条记录", entries.len())
                        }
                        Some(HostDialog::Language { active, .. }) => {
                            format!("当前 {active}")
                        }
                        Some(HostDialog::Font { state, .. }) => {
                            format!("{} · {} pt", state.face, state.size)
                        }
                        Some(HostDialog::Export { formats, .. }) => {
                            let checked = formats.iter().filter(|format| format.checked).count();
                            format!("{checked} / {} 个滤镜", formats.len())
                        }
                        Some(HostDialog::Fonts { fonts, .. }) => {
                            format!("{} 个字体文件", fonts.len())
                        }
                        Some(HostDialog::Kanji(state)) => state.summary(),
                        _ => String::new(),
                    }),
            )
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Button::new("host-dialog-close")
                            .label(if matches!(self.host_dialog, Some(HostDialog::Kanji(_))) { "取消" } else { "关闭" })
                            .disabled(matches!(&self.host_dialog, Some(HostDialog::Kanji(state)) if state.busy()))
                            .ghost()
                            .rounded(px(999.))
                            .small()
                            .px(px(13.))
                            .py(px(3.))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.close_host_dialog(cx);
                                if view.host_dialog.is_none() { view.focus_handle.focus(window, cx); }
                            })),
                    )
                    .when(
                        matches!(self.host_dialog, Some(HostDialog::Font { .. })),
                        |v| {
                            v.child(
                                Button::new("host-dialog-apply-font")
                                    .label("应用字体")
                                    .primary()
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .on_click(cx.listener(|view, _, _, cx| view.apply_font(cx))),
                            )
                        },
                    )
                    .when(
                        matches!(self.host_dialog, Some(HostDialog::Export { .. })),
                        |v| {
                            v.child(
                                Button::new("host-dialog-export")
                                    .disabled(matches!(self.host_dialog, Some(HostDialog::Export { busy: true, .. })))
                                    .label("导出…")
                                    .primary()
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .on_click(cx.listener(|view, _, _, cx| view.export_script(cx))),
                            )
                        },
                    )
                    .when(
                        matches!(self.host_dialog, Some(HostDialog::Fonts { .. })),
                        |v| {
                            v.child(
                                Button::new("host-dialog-copy-fonts")
                                    .disabled(matches!(&self.host_dialog, Some(HostDialog::Fonts { busy, fonts, .. }) if *busy || fonts.is_empty()))
                                    .label("复制到文件夹…")
                                    .primary()
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .on_click(cx.listener(|view, _, _, cx| view.copy_fonts(cx))),
                            )
                        },
                    )
                    .when(
                        matches!(self.host_dialog, Some(HostDialog::Kanji(_))),
                        |v| {
                            v.child(
                                Button::new("host-dialog-kanji-apply")
                                    .label("应用已接受的行")
                                    .primary()
                                    .disabled(!matches!(&self.host_dialog, Some(HostDialog::Kanji(state)) if state.can_apply()))
                                    .rounded(px(999.))
                                    .small()
                                    .px(px(13.))
                                    .py(px(3.))
                                    .on_click(cx.listener(|view, _, _, cx| view.apply_kanji(cx))),
                            )
                        },
                    ),
            );

        let card = div()
            .id("host-dialog")
            .w(px(
                if matches!(self.host_dialog, Some(HostDialog::Kanji(_))) {
                    760.
                } else {
                    560.
                },
            ))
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
                    .id("host-dialog-body")
                    .max_h(window.viewport_size().height - px(220.))
                    .overflow_y_scrollbar()
                    .v_flex()
                    .gap_3()
                    .p(px(20.))
                    .child(body),
            )
            .child(footer);
        let _ = window;
        Some(card.into_any_element())
    }
}
