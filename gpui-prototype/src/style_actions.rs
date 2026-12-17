use super::*;
use anyhow::Context as _;

impl Workspace {
    pub(super) fn refresh_library(&mut self, cx: &mut Context<Self>) {
        self.library_request(
            json!({"action":"list", "catalog":self.document.library.catalog}),
            cx,
        );
    }

    pub(super) fn library_request(&mut self, mut payload: Value, cx: &mut Context<Self>) {
        if self.document.library_loading {
            return;
        }
        if !self.document.style_form.dirty.is_empty() && payload["action"] != "edit" {
            self.status = "请先应用或放弃当前样式的修改".into();
            cx.notify();
            return;
        }
        payload["op"] = json!("style_library");
        self.document.library_loading = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = bridge.call(payload.clone()).await.and_then(|value| {
                serde_json::from_value::<LibraryDetails>(value).context("invalid style library")
            });
            let _ = weak.update(cx, |view, cx| {
                view.document.library_loading = false;
                match result {
                    Ok(mut details) => {
                        if matches!(
                            payload["action"].as_str(),
                            Some("import_preview" | "import")
                        ) {
                            view.document.import_path =
                                payload["path"].as_str().unwrap_or_default().into();
                            view.document.import_styles =
                                std::mem::take(&mut details.import_styles);
                            view.document.selected_import.clear();
                        }
                        if payload["action"] == "edit" {
                            view.document.style_form.acknowledge(&payload["fields"], cx);
                            if let Some(name) = payload["fields"]["name"].as_str() {
                                view.document.library_style = name.into();
                            }
                        }
                        if payload["action"] == "duplicate" {
                            if let Some(name) = payload["fields"]["name"].as_str() {
                                view.document.library_style = name.into();
                            }
                        }
                        if details.catalog != view.document.library.catalog {
                            view.document.selected_library.clear();
                            view.document.editing_library = false;
                        }
                        view.document.selected_library.retain(|name| {
                            details
                                .styles
                                .iter()
                                .any(|style| style.get("name") == Some(name))
                        });
                        if view.document.editing_library
                            && !details.styles.iter().any(|style| {
                                style.get("name") == Some(&view.document.library_style)
                            })
                        {
                            view.document.editing_library = false;
                        }
                        view.document.library = details;
                        view.status = "样式库已同步".into();
                        view.refresh_document(cx);
                    }
                    Err(error) => view.status = format!("样式库操作失败：{error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn pick_style_import(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            if let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("字幕样式", &["ass", "ssa", "srt"])
                .pick_file()
                .await
            {
                let _ = weak.update(cx, |view, cx| {
                    view.library_request(
                        json!({"action":"import_preview", "path":file.path().to_string_lossy()}),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    pub(super) fn new_style(&mut self, cx: &mut Context<Self>) {
        if !self.document.style_form.dirty.is_empty() {
            self.status = "请先应用或放弃当前样式的修改".into();
            cx.notify();
            return;
        }
        let mut name = "新样式".to_string();
        let mut suffix = 2;
        while self
            .document
            .details
            .styles
            .iter()
            .any(|style| style.get("name") == Some(&name))
        {
            name = format!("新样式 {suffix}");
            suffix += 1;
        }
        self.document.editing_library = false;
        self.invoke(
            json!({"op":"style", "action":"create", "source":"", "fields":{"name":name}}),
            cx,
        );
    }

    pub(super) fn commit_style(&mut self, cx: &mut Context<Self>) {
        if self.document.editing_library {
            self.library_request(json!({"action":"edit", "catalog":self.document.library.catalog, "source":self.document.library_style, "fields":self.document.style_form.patch(cx)}), cx);
            return;
        }
        self.invoke(json!({"op":"style", "action":"edit", "source":self.document.style, "fields":self.document.style_form.patch(cx)}), cx);
    }

    pub(super) fn duplicate_style(&mut self, cx: &mut Context<Self>) {
        if !self.document.style_form.dirty.is_empty() {
            self.status = "请先应用或放弃当前样式的修改".into();
            cx.notify();
            return;
        }
        if self.document.editing_library {
            let base = format!("{} 副本", self.document.library_style);
            let mut name = base.clone();
            let mut suffix = 2;
            while self
                .document
                .library
                .styles
                .iter()
                .any(|style| style.get("name") == Some(&name))
            {
                name = format!("{base} {suffix}");
                suffix += 1;
            }
            self.library_request(json!({"action":"duplicate", "catalog":self.document.library.catalog, "source":self.document.library_style, "fields":{"name":name}}), cx);
            return;
        }
        let base = format!("{} 副本", self.document.style);
        let mut name = base.clone();
        let mut suffix = 2;
        while self.document.details.styles.iter().any(|style| {
            style
                .get("name")
                .is_some_and(|existing| existing.eq_ignore_ascii_case(&name))
        }) {
            name = format!("{base} {suffix}");
            suffix += 1;
        }
        self.invoke(json!({"op":"style", "action":"create", "source":self.document.style, "fields":{"name":name}}), cx);
    }

    /// Asks the host to render the style being edited with its subtitles
    /// provider. The request is debounced because every keystroke in the font
    /// or size field changes the signature.
    pub(super) fn refresh_style_preview(&mut self, cx: &mut Context<Self>) {
        const PREVIEW_WIDTH: u32 = 900;
        const PREVIEW_HEIGHT: u32 = 150;
        if self.document.preview_pending {
            return;
        }
        let fields = self.document.style_form.values(cx);
        let key = format!("{PREVIEW_WIDTH}x{PREVIEW_HEIGHT}{}", json!(fields));
        if key == self.document.preview_key {
            return;
        }
        self.document.preview_pending = true;
        let bridge = self.bridge.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            let Some(view) = weak.upgrade() else {
                return;
            };
            let current = view.read_with(cx, |view, cx| {
                format!(
                    "{PREVIEW_WIDTH}x{PREVIEW_HEIGHT}{}",
                    json!(view.document.style_form.values(cx))
                )
            });
            if current != key {
                // Still typing: let the next render queue the newest values.
                let _ = view.update(cx, |view, cx| {
                    view.document.preview_pending = false;
                    cx.notify();
                });
                return;
            }
            let reply = bridge
                .call(json!({
                    "op": "style_preview",
                    "fields": fields,
                    "width": PREVIEW_WIDTH.to_string(),
                    "height": PREVIEW_HEIGHT.to_string(),
                }))
                .await;
            let encoded = match reply.and_then(|value| {
                serde_json::from_value::<StylePreviewReply>(value)
                    .map_err(|error| anyhow::anyhow!(error.to_string()))
            }) {
                Ok(reply) => {
                    if let Some(error) = reply.error {
                        let _ = view.update(cx, |view, cx| {
                            view.document.preview_pending = false;
                            view.status = format!("样式预览失败：{error}");
                            cx.notify();
                        });
                        return;
                    }
                    reply.image
                }
                Err(error) => {
                    let _ = view.update(cx, |view, cx| {
                        view.document.preview_pending = false;
                        view.status = format!("样式预览失败：{error}");
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(encoded) = encoded else {
                let _ = view.update(cx, |view, cx| {
                    view.document.preview_pending = false;
                    cx.notify();
                });
                return;
            };
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let bytes = base64::Engine::decode(
                        &base64::engine::general_purpose::STANDARD,
                        encoded,
                    )?;
                    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
                        .with_guessed_format()?;
                    let rgba =
                        image::DynamicImage::from_decoder(reader.into_decoder()?)?.into_rgba8();
                    let (width, height) = rgba.dimensions();
                    let mut bgra = rgba.into_raw();
                    for pixel in bgra.chunks_exact_mut(4) {
                        pixel.swap(0, 2);
                    }
                    let image = image::RgbaImage::from_raw(width, height, bgra)
                        .context("style preview dimensions do not match its pixel data")?;
                    Ok::<_, anyhow::Error>(std::sync::Arc::new(gpui_kit::RenderImage::new(vec![
                        VideoImageFrame::new(image),
                    ])))
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.document.preview_pending = false;
                match decoded {
                    Ok(image) => {
                        view.document.preview_image = Some(image);
                        view.document.preview_key = key;
                    }
                    Err(error) => view.status = format!("样式预览解码失败：{error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
