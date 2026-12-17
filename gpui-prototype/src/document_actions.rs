use super::*;

impl Workspace {
    /// Classify dropped files the same way the open dialogs do, so dragging a
    /// subtitle, video, audio or timecode file onto the window opens it.
    pub(super) fn open_dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let mut opened = Vec::new();
        for path in paths.paths() {
            let Some(kind) = dropped_kind(path) else {
                continue;
            };
            // Only one subtitle can be the active document; media files add to it.
            if kind == "subtitle" && opened.iter().any(|(kind, _)| *kind == "subtitle") {
                continue;
            }
            opened.push((kind, path.to_string_lossy().to_string()));
        }
        if opened.is_empty() {
            self.status = "拖入的文件类型不受支持：可用字幕、视频、音频或时间码".into();
            cx.notify();
            return;
        }
        for (kind, path) in opened {
            let label = match kind {
                "subtitle" => "字幕",
                "video" => "视频",
                "audio" => "音频",
                _ => "时间码",
            };
            self.status = format!("已拖入{label}：{path}");
            self.invoke(json!({"op":"open", "kind":kind, "path":path}), cx);
        }
        cx.notify();
    }

    /// Read an old `config.json` and apply every option this build knows about.
    pub(super) fn import_config_file(&mut self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("导入旧版配置")
                .add_filter("Neo Aegisub 配置文件", &["json"])
                .pick_file()
                .await;
            let Some(file) = picked else {
                return;
            };
            let path = file.path().to_string_lossy().to_string();
            let result = bridge
                .call(json!({"op":"preferences","action":"import","path":path}))
                .await;
            let _ = weak.update(cx, |view, cx| match result {
                Ok(value) => {
                    let imported = value["imported"].as_i64().unwrap_or(0);
                    let skipped = value["skipped"].as_i64().unwrap_or(0);
                    view.status = if skipped > 0 {
                        format!(
                            "已导入 {imported} 项设置，{skipped} 项当前版本不适用；重启后全部生效"
                        )
                    } else {
                        format!("已导入 {imported} 项设置；重启后全部生效")
                    };
                    view.preferences_request(json!({"action":"state"}), cx);
                }
                Err(error) => {
                    view.status = format!("导入配置失败：{error}");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn pick_file(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let dialog = rfd::AsyncFileDialog::new();
            let dialog = match kind {
                "subtitle" => dialog.add_filter("字幕文件", &["ass", "ssa", "srt", "vtt"]),
                "timecodes" => dialog.add_filter("时间码文件", &["txt"]),
                "keyframes" => dialog.add_filter("关键帧文件", &["txt", "log", "stats", "pass"]),
                "audio" => dialog.add_filter(
                    "音频文件",
                    &["wav", "flac", "mp3", "ogg", "m4a", "mp4", "mkv"],
                ),
                _ => dialog.add_filter("视频文件", &["mp4", "mkv", "mov", "avi", "webm"]),
            };
            if let Some(file) = dialog.pick_file().await {
                let _ = weak.update(cx, |view, cx| {
                    view.invoke(
                        json!({"op":"open", "kind":kind, "path":file.path().to_string_lossy()}),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.snapshot.modified || self.editor_dirty_line >= 0
    }

    pub(super) fn request_document_action(&mut self, action: DocumentAction, cx: &mut Context<Self>) {
        if !self.has_unsaved_changes() {
            self.finish_document_action(action, cx);
            return;
        }
        if self.notices.iter().any(|notice| notice.action.is_some()) {
            return;
        }
        let name = std::path::Path::new(&self.snapshot.file)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "无标题".to_owned());
        self.notices.push(Notice {
            title: "未保存的更改".to_owned(),
            body: format!("{name} 有未保存的修改。"),
            action: Some(action),
            suppress: String::new(),
            kind: "unsaved".to_owned(),
            choices: Vec::new(),
        });
        cx.notify();
    }

    fn finish_document_action(&mut self, action: DocumentAction, cx: &mut Context<Self>) {
        let name = match action {
            DocumentAction::Quit => return cx.quit(),
            DocumentAction::New => "subtitle/new",
            DocumentAction::Close => "subtitle/close",
        };
        self.submit(json!({"op":"command", "name":name}), None, cx);
    }

    pub(super) fn save_document(&mut self, save_as: bool, action: Option<DocumentAction>, cx: &mut Context<Self>) {
        if !save_as && self.snapshot.can_save {
            self.submit(json!({"op":"command", "name":"subtitle/save"}), action, cx);
            return;
        }
        let filename = std::path::Path::new(&self.snapshot.file)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("untitled");
        let filename = format!("{filename}.ass");
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            if let Some(file) = rfd::AsyncFileDialog::new()
                .set_file_name(filename)
                .add_filter("ASS 字幕", &["ass"])
                .save_file()
                .await
            {
                let _ = weak.update(cx, |view, cx| {
                    view.submit(
                        json!({"op":"save_as", "path":file.path().to_string_lossy(), "overwrite":true}),
                        action,
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    pub(super) fn save_media_file(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let stem = std::path::Path::new(&self.snapshot.file)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("untitled");
        let (extension, label, title) = match kind {
            "audio_clip" => ("wav", "WAV 音频", "导出所选字幕范围的音频"),
            "keyframes" => ("key.txt", "关键帧文本", "保存关键帧"),
            _ => ("timecodes.txt", "VFR 时间码", "保存时间码"),
        };
        let filename = format!("{stem}.{extension}");
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            if let Some(file) = rfd::AsyncFileDialog::new().set_title(title).set_file_name(filename).add_filter(label, &[if kind == "audio_clip" {"wav"} else {"txt"}]).save_file().await {
                let _ = weak.update(cx, |view, cx| {
                    view.invoke(json!({"op":"save_media","kind":kind,"path":file.path().to_string_lossy(),"overwrite":true}), cx);
                });
            }
        }).detach();
    }

    /// 新建窗口：同一份文档的第二个窗口，各自持有自己的桥接连接。
    pub(super) fn open_new_window(&mut self, cx: &mut Context<Self>) {
        // Cascade the new window: offset it and shrink it a little, otherwise every
        // window ends up centered on exactly the same spot.
        let cascade = cx.windows().len() as f32;
        let bounds = cx.primary_display().map(|display| {
            let screen = display.bounds();
            let step = px(32.) * cascade;
            let width = (screen.size.width - step * 2. - px(64.))
                .min(px(1420.))
                .max(px(880.));
            let height = (screen.size.height - step * 2. - px(64.))
                .min(px(920.))
                .max(px(560.));
            gpui_kit::Bounds {
                origin: gpui_kit::point(
                    screen.origin.x + (screen.size.width - width) / 2. + step,
                    screen.origin.y + (screen.size.height - height) / 2. + step,
                ),
                size: size(width, height),
            }
        });
        if let Err(error) = open_workspace(cx, self.bridge.clone(), bounds, None) {
            eprintln!("Could not open another GPUI window: {error:#}");
            self.status = format!("无法打开新窗口：{error}");
            cx.notify();
        }
    }

    // Only the result of this request may continue a save/discard action.
    pub(super) fn submit(&mut self, payload: Value, action: Option<DocumentAction>, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        let draft = if payload["op"] == "edit" || payload["op"] == "notice_discard" {
            self.pending_edits.fetch_add(1, Ordering::Relaxed);
            None
        } else {
            self.pending_draft(cx)
        };
        let generation = self.pending_edits.load(Ordering::Relaxed);
        cx.spawn(async move |_, cx| {
            if let Some(draft) = draft {
                if let Err(error) = bridge.call(draft).await {
                    set_status(&weak, cx, format!("字幕提交失败：{error}"));
                    return;
                }
            }
            let succeeded = invoke_weak(&bridge, &weak, cx, payload.clone()).await;
            if let Some(view) = weak.upgrade() {
                let _ = view.update(cx, |view, cx| {
                    if succeeded {
                        if let Some(action) = action {
                            if generation == view.pending_edits.load(Ordering::Relaxed) && !view.snapshot.modified {
                                if payload["op"] == "notice_discard" {
                                    view.editor_dirty_line = -1;
                                }
                                if !view.has_unsaved_changes() {
                                    view.finish_document_action(action, cx);
                                    return;
                                }
                            }
                        }
                        match payload["op"].as_str() {
                            Some("script_info") => view
                                .document
                                .script_form
                                .acknowledge(&payload["fields"], cx),
                            Some("style") => {
                                view.document.style_form.acknowledge(&payload["fields"], cx);
                                if let Some(name) = payload["fields"]["name"].as_str() {
                                    view.document.style = name.into();
                                }
                            }
                            Some("styling") => {
                                view.styling.pending_value = None;
                                view.styling.line_id = -1;
                                view.styling.focus_pending = true;
                            }
                            Some("open")
                                if payload["kind"] == "subtitle"
                                    && view.active_panel == Panel::Files =>
                            {
                                view.active_panel = Panel::Subtitles;
                            }
                            Some("save_media") => {
                                view.status = format!(
                                    "已保存：{}",
                                    payload["path"].as_str().unwrap_or_default()
                                )
                            }
                            Some("line_fields") => view.properties_dirty = false,
                            Some("command") => {
                                if payload["name"] == "video/frame/save" {
                                    view.status = "截图已保存为 PNG".into();
                                }
                                view.pending_text_selection = Some(view.snapshot.text_selection);
                                cx.notify();
                            }
                            _ => {}
                        }
                    }
                    if matches!(payload["op"].as_str(), Some("preferences" | "open" | "save"))
                        || (payload["op"] == "command"
                            && payload["name"]
                                .as_str()
                                .is_some_and(command_changes_catalog_without_revision))
                    {
                        view.refresh_catalog(cx);
                    }
                    if view.active_panel == Panel::Attachments {
                        view.attachment_request(json!({"action":"state"}), cx);
                    }
                    if view.active_panel == Panel::Processor {
                        view.processor_request("state", cx);
                    }
                    if view.active_panel == Panel::Spelling {
                        view.spelling_request(json!({"action":"state"}), cx);
                    }
                });
            }
        })
        .detach();
    }
}
