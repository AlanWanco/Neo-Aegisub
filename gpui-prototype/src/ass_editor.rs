use super::*;
use gpui_kit::{
    HighlightStyle, UnderlineStyle,
    component::input::{Rope, TextDecoration, TextDecorationCollection},
};

#[derive(Deserialize)]
struct Analysis {
    spans: Option<Vec<(usize, usize, u8)>>,
    tip: Option<[String; 3]>,
}

pub(super) struct AssEditor {
    decorations: TextDecorationCollection,
    _observer: Subscription,
    text: Rope,
    cursor: Option<usize>,
    template: bool,
    syntax: bool,
    inline_spelling: bool,
    generation: u64,
    styled: bool,
    invalidated: bool,
    tip: Option<[String; 3]>,
    dark: bool,
    colors: BTreeMap<String, u32>,
    underline: bool,
}

impl AssEditor {
    pub(super) fn new(editor: &Entity<EditorState>, cx: &mut Context<Workspace>) -> Self {
        let decorations = editor.update(cx, |state, cx| {
            state.create_decorations_collection(vec![], cx)
        });
        let observer = cx.observe(editor, |view, editor, cx| {
            let state = editor.read(cx);
            if state.text() != &view.ass.text
                || view.ass.cursor.is_some_and(|p| p != state.cursor())
            {
                cx.notify();
            }
        });
        Self {
            decorations,
            _observer: observer,
            text: Rope::default(),
            cursor: None,
            template: false,
            syntax: false,
            inline_spelling: false,
            generation: 0,
            styled: false,
            tip: None,
            dark: false,
            colors: BTreeMap::new(),
            underline: false,
            invalidated: false,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.invalidated = true;
        self.tip = None;
        self.generation += 1;
    }

    pub(super) fn hint(&self, p: &Palette) -> Option<gpui_kit::Div> {
        let [before, parameter, after] = self.tip.as_ref()?;
        Some(
            div()
                .h_flex()
                .items_center()
                .flex_shrink_0()
                .overflow_hidden()
                .text_sm()
                .text_color(p.muted)
                .px_1()
                .child(before.clone())
                .child(
                    div()
                        .bg(p.selected)
                        .text_color(p.selected_text)
                        .rounded_sm()
                        .px_1()
                        .child(parameter.clone()),
                )
                .child(after.clone()),
        )
    }

    // libaegisub/ass/dialogue_parser.h SyntaxStyle. Offsets are UTF-8 bytes on both sides.
    fn style(&self, kind: u8) -> HighlightStyle {
        let (name, light, dark) = match kind {
            1 => ("Comment", 0x667085, 0x9ca8bc),
            2 => ("Drawing Command", 0x8343ad, 0xd7a0ff),
            3 | 5 => ("Drawing X", 0x984516, 0xffb383),
            4 | 6 => ("Drawing Y", 0x08715c, 0x78d8be),
            7 => ("Brackets", 0x304ac4, 0x9aaaff),
            8 => ("Slashes", 0x994580, 0xeda5dc),
            9 => ("Tags", 0x0958ad, 0x71c5ff),
            10 => ("Error", 0xa01725, 0xffb0ae),
            11 => ("Parameters", 0x06735b, 0x79d8b8),
            12 => ("Line Break", 0xa34a00, 0xffb778),
            13 => ("Karaoke Template", 0x7533aa, 0xd4a0fa),
            14 => ("Karaoke Variable", 0x973281, 0xf69edc),
            32 => {
                return HighlightStyle {
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(gpui_kit::rgb(0xe45353).into()),
                        wavy: true,
                    }),
                    ..Default::default()
                };
            }
            _ => return HighlightStyle::default(),
        };
        let color = |key: &str, fallback| {
            self.colors
                .get(key)
                .map(|c| gpui_kit::rgba(*c).into())
                .unwrap_or_else(|| gpui_kit::rgb(fallback).into())
        };
        HighlightStyle {
            color: Some(color(
                &format!("Colour/Subtitle/Syntax/{name}"),
                if self.dark { dark } else { light },
            )),
            background_color: (kind == 10).then(|| {
                color(
                    "Colour/Subtitle/Syntax/Background/Error",
                    if self.dark { 0x632b38 } else { 0xffdddd },
                )
            }),
            underline: (self.underline && matches!(kind, 5 | 6)).then_some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            ..Default::default()
        }
    }
}

impl Workspace {
    pub(super) fn refresh_ass_editor(
        &mut self,
        template: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let editor = self.editor.read(cx);
        let prefs = &self.snapshot.appearance;
        let dark = Theme::global(cx).is_dark();
        let cursor = (prefs.call_tips && editor.focus_handle(cx).is_focused(window))
            .then(|| editor.cursor());
        let ass = &mut self.ass;
        let changed = ass.invalidated
            || ass.text != *editor.text()
            || ass.template != template
            || ass.syntax != prefs.syntax
            || ass.inline_spelling != prefs.inline_spelling
            || ass.dark != dark
            || ass.colors != prefs.colors
            || ass.underline != prefs.underline_endpoints;
        if !changed && ass.cursor == cursor {
            return;
        }
        if changed {
            ass.invalidated = false;
            ass.text = editor.text().clone();
            ass.syntax = prefs.syntax;
            ass.inline_spelling = prefs.inline_spelling;
            ass.template = template;
            ass.dark = dark;
            ass.colors.clone_from(&prefs.colors);
            ass.underline = prefs.underline_endpoints;
            ass.styled = false;
            if !(ass.syntax || ass.inline_spelling) || ass.text.len() == 0 {
                ass.decorations.set(vec![], cx);
            }
        }
        ass.cursor = cursor;
        ass.generation += 1;
        let generation = ass.generation;
        let highlight = (ass.syntax || ass.inline_spelling) && !ass.styled;
        if changed || cursor.is_none() {
            ass.tip = None;
        }
        if ass.text.len() == 0 || (!highlight && cursor.is_none()) {
            return;
        }
        let bridge = self.bridge.clone();
        let text = ass.text.clone();
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_millis(20)).await;
            if !weak.read_with(cx, |view, _| view.ass.generation == generation).unwrap_or(false) { return; }
            let mut request = json!({"op":"spelling", "action":"analyze", "text":text.to_string(), "template":template, "highlight":highlight});
            if let Some(pos) = cursor { request["cursor"] = json!(pos); }
            let result = bridge.call(request).await.and_then(|v| Ok(serde_json::from_value::<Analysis>(v)?));
            let _ = weak.update(cx, |view, cx| {
                let ass = &mut view.ass;
                if ass.generation != generation || view.editor.read(cx).text() != &text { return; }
                match result {
                    Ok(reply) => {
                        if let Some(spans) = reply.spans {
                            let styles = spans.into_iter()
                                .filter(|&(_, _, kind)| ass.syntax || kind == 32)
                                .map(|(start, end, kind)| TextDecoration::new(start..end, ass.style(kind)))
                                .collect();
                            ass.decorations.set(styles, cx);
                            ass.styled = true;
                        }
                        if ass.tip != reply.tip { ass.tip = reply.tip; cx.notify(); }
                    }
                    Err(err) => {
                        ass.tip = None;
                        view.status = format!("字幕语法分析失败：{err}");
                        cx.notify();
                    }
                }
            });
        }).detach();
    }
}
