// Release builds are GUI-only: without this Windows opens a console window for
// the front-end that the host launches in the background.
#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod ass_editor;
mod audio_interaction;
mod bridge;
mod document_actions;
mod editor_dialogs;
mod host_dialogs;
mod style_actions;
mod subtitle_editor;
mod tool_requests;
mod video_playback;
mod workspace_commands;
mod workspace_layout;
mod workspace_navigation;
mod workspace_sync;
mod workspace_windows;
use bridge::{Bridge, MAX_VIDEO_FRAME_BYTES};
use workspace_windows::{MAIN_VIEW, PANEL_VIEWS, focus_or_open_panel_window, open_workspace};
mod attachment_panel;
mod file_panel;
mod spelling_panel;
use file_panel::{FilePage, FilePanel, FileState};
use spelling_panel::{SpellState, SpellingPanel};
mod audio_panel;
use attachment_panel::{AttachmentPanel, AttachmentState};
mod automation_panel;
use automation_panel::{AutomationPanel, AutomationState};
mod colour_picker;
mod command_catalog;

use audio_panel::{
    AudioCursor, AudioDragDown, AudioImage, AudioPanel, AudioState, OptimisticDrag,
    TILE_INFLIGHT_LIMIT,
};
mod document_panels;
mod hotkey_panel;
mod paste_panel;
mod preferences_panel;
use hotkey_panel::{HotkeyPanel, HotkeyState};
use preferences_panel::{PreferenceState, PreferencesPanel};
mod resample_panel;
use paste_panel::{PastePanel, PasteReply};
mod search_panel;
use search_panel::{SearchPanel, SearchReply};
mod styling_panel;
use resample_panel::{ResamplePanel, ResampleState};
mod page;
mod timing_panel;
mod timing_processor_panel;
use timing_panel::{ShiftState, TimingPanel};
use timing_processor_panel::{ProcessorState, TimingProcessorPanel};
mod translation_panel;
use styling_panel::StylingPanel;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod mpv_surface;
mod subtitle_overlay;
mod video_settings_panel;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use mpv_surface::MpvSurface;
mod video_timeline;
use translation_panel::{TranslationPanel, TranslationState};
use video_settings_panel::{VideoPage, VideoSettings, VideoSettingsPanel};
mod kanji_panel;
mod script_dialog;
mod visual_panel;
mod workspace_theme;
mod theme_reveal;
mod tool_window;
#[cfg(target_os = "windows")]
mod windows_taskbar;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable;
use image::Frame as VideoImageFrame;
use script_dialog::{ScriptDialogRequest, ScriptDialogState};
use visual_panel::{ViewTool, VisualPanel, VisualReply};
use workspace_theme::Palette;

const SIDEBAR_RAIL: f32 = if cfg!(target_os = "macos") { 80. } else { 60. };
const SIDEBAR_WIDTH: f32 = 164.;


use video_timeline::VideoTimeline;

use document_panels::{DocumentDetails, DocumentPanels, LibraryDetails};

use command_catalog::{Catalog, ResolvedMenuItem, populate_menu, subtitle_context_menu};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    task::{Poll, Waker},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow};
use async_net::TcpStream;
use futures_lite::io::{AsyncReadExt, AsyncWriteExt};
use gpui_kit::{
    App, AppContext, Context, Entity, ExternalPaths, Focusable, IntoElement, Render, Subscription,
    Window, WindowBounds, WindowOptions, canvas, div, prelude::*, px, size, uniform_list,
};
use gpui_kit::{
    base::{Disableable, ElementExt, Selectable},
    component::{
        Icon, Root, StyledExt, Theme, ThemeMode, WindowExt,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
        input::{Editor, EditorState, Input, InputEvent, InputState},
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        scroll::ScrollableElement,
    },
    platform::application,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, PartialEq)]
struct RunCommand {
    name: String,
}

// Native menu bars cannot carry a closure, so the menu item identifies the
// catalog command and the app-level handler forwards it to the workspace.
impl gpui_kit::Action for RunCommand {
    fn boxed_clone(&self) -> Box<dyn gpui_kit::Action> {
        Box::new(self.clone())
    }

    fn partial_eq(&self, other: &dyn gpui_kit::Action) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }

    fn name(&self) -> &'static str {
        "aegisub::RunCommand"
    }

    fn name_for_type() -> &'static str
    where
        Self: Sized,
    {
        "aegisub::RunCommand"
    }

    fn build(value: Value) -> Result<Box<dyn gpui_kit::Action>>
    where
        Self: Sized,
    {
        Ok(Box::new(Self {
            name: value
                .get("name")
                .and_then(|name| name.as_str())
                .unwrap_or_default()
                .to_owned(),
        }))
    }
}

#[derive(Clone, PartialEq)]
struct DisabledMenuCommand;

// AppKit validates NSMenuItems against registered GPUI actions; binding disabled
// items to an unregistered action keeps them greyed out in the native menu bar.
impl gpui_kit::Action for DisabledMenuCommand {
    fn boxed_clone(&self) -> Box<dyn gpui_kit::Action> {
        Box::new(Self)
    }

    fn partial_eq(&self, other: &dyn gpui_kit::Action) -> bool {
        other.as_any().is::<Self>()
    }

    fn name(&self) -> &'static str {
        "aegisub::DisabledMenuCommand"
    }

    fn name_for_type() -> &'static str
    where
        Self: Sized,
    {
        "aegisub::DisabledMenuCommand"
    }

    fn build(_: Value) -> Result<Box<dyn gpui_kit::Action>>
    where
        Self: Sized,
    {
        Ok(Box::new(Self))
    }
}

fn dropped_kind(path: &std::path::Path) -> Option<&'static str> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "ass" | "ssa" | "srt" | "vtt" | "sub" => Some("subtitle"),
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "mpg" | "mpeg" | "ts" => Some("video"),
        "wav" | "flac" | "mp3" | "ogg" | "m4a" | "aac" | "opus" | "wma" => Some("audio"),
        "txt" | "log" | "pass" | "stats" => Some("timecodes"),
        _ => None,
    }
}

fn native_menu_items(items: &[ResolvedMenuItem]) -> Vec<gpui_kit::MenuItem> {
    items
        .iter()
        .map(|item| match item {
            ResolvedMenuItem::Command {
                name,
                label,
                enabled,
                checked,
                ..
            } => {
                if *enabled {
                    gpui_kit::MenuItem::action(label.clone(), RunCommand { name: name.clone() })
                        .checked(*checked)
                } else {
                    gpui_kit::MenuItem::action(label.clone(), DisabledMenuCommand)
                        .checked(*checked)
                        .disabled(true)
                }
            }
            ResolvedMenuItem::DisabledLabel(label) => {
                gpui_kit::MenuItem::action(label.clone(), DisabledMenuCommand).disabled(true)
            }
            ResolvedMenuItem::Submenu { label, items } => gpui_kit::MenuItem::submenu(
                gpui_kit::Menu::new(label.clone()).items(native_menu_items(items)),
            ),
            ResolvedMenuItem::Separator => gpui_kit::MenuItem::separator(),
        })
        .collect()
}

/// macOS puts the menu bar in the system bar rather than inside the window.
fn install_native_menus(catalog: &Catalog, cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut menus = vec![gpui_kit::Menu::new("Neo Aegisub").items(vec![
        gpui_kit::MenuItem::action(
            "关于 Neo Aegisub",
            RunCommand {
                name: "app/about".into(),
            },
        ),
        gpui_kit::MenuItem::separator(),
        gpui_kit::MenuItem::action(
            "新建窗口",
            RunCommand {
                name: "app/new_window".into(),
            },
        ),
        gpui_kit::MenuItem::separator(),
        gpui_kit::MenuItem::action(
            "退出 Neo Aegisub",
            RunCommand {
                name: "app/exit".into(),
            },
        ),
    ])];
    for section in catalog.main_menus() {
        menus.push(
            gpui_kit::Menu::new(section.label).items(native_menu_items(&section.items)),
        );
    }
    cx.set_menus(menus);
}

#[derive(Clone, Debug, Deserialize)]
struct Line {
    id: i64,
    row: i64,
    start: i64,
    end: i64,
    #[serde(default)]
    start_frame: i64,
    #[serde(default)]
    end_frame: i64,
    layer: i64,
    comment: bool,
    style: String,
    actor: String,
    #[serde(default)]
    effect: String,
    #[serde(default)]
    margin: [i64; 3],
    text: String,
    #[serde(default)]
    characters: Option<usize>,
    #[serde(default)]
    display_text: String,
}

impl Line {
    fn timing(&self, live: Option<(i64, i64, i64)>) -> (i64, i64) {
        match live {
            Some((id, start, end)) if id == self.id => (start, end),
            _ => (self.start, self.end),
        }
    }
}

/// Space between subtitle list columns. Rows and the header both use it, so a
/// column boundary lands on the same x in both.
const COLUMN_GAP: f32 = 12.;

/// The subtitle text column never shrinks below this, so adding optional
/// columns squeezes the text last instead of making it disappear.
const MIN_TEXT_COLUMN: f32 = 140.;

/// One column of the subtitle list. The text column is implicit and always
/// last, so it keeps absorbing whatever width the fixed columns leave over.
/// Which part of the workspace owns the keyboard, so shortcuts stay
/// context-sensitive the way Aegisub's hotkey contexts are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyFocus {
    Grid,
    Audio,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaFocus {
    Video,
    Audio,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, Deserialize)]
enum SubtitleColumn {
    IdLayer,
    Time,
    StyleActor,
    Cps,
    Layer,
    Effect,
    Actor,
    Comment,
}

impl SubtitleColumn {
    fn label(self) -> &'static str {
        match self {
            Self::IdLayer => "行 / 层",
            Self::Time => "开始 → 结束",
            Self::StyleActor => "样式 / 角色",
            Self::Cps => "字/秒",
            Self::Layer => "图层",
            Self::Effect => "效果",
            Self::Actor => "演员",
            Self::Comment => "类型",
        }
    }

    fn default_width(self, secondary: f32) -> f32 {
        match self {
            Self::IdLayer => (secondary * 4.2).clamp(46., 70.),
            Self::Time => (secondary * 15.5).clamp(170., 245.),
            Self::StyleActor => (secondary * 12.6).clamp(150., 235.),
            Self::Cps => (secondary * 3.8).clamp(46., 70.),
            Self::Layer => 52.,
            Self::Effect => (secondary * 9.).clamp(90., 160.),
            Self::Actor => (secondary * 7.5).clamp(80., 140.),
            Self::Comment => 56.,
        }
    }

    /// Floor used when the columns have to be squeezed to fit the panel.
    fn min_width(self) -> f32 {
        match self {
            Self::IdLayer => 44.,
            Self::Time => 172.,
            Self::StyleActor => 104.,
            Self::Cps => 40.,
            Self::Layer => 32.,
            Self::Effect => 52.,
            Self::Actor => 52.,
            Self::Comment => 40.,
        }
    }

    /// Columns the user can add from the header menu.
    fn optional() -> [Self; 5] {
        [Self::Cps, Self::Layer, Self::Effect, Self::Actor, Self::Comment]
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Appearance {
    #[serde(default)]
    colors: BTreeMap<String, u32>,
    #[serde(default)]
    default_colors: Vec<String>,
    #[serde(default)]
    grid_font: String,
    #[serde(default)]
    grid_size: i64,
    #[serde(default)]
    cps_warning: i64,
    #[serde(default)]
    cps_error: i64,
    #[serde(default)]
    edit_font: String,
    #[serde(default)]
    edit_size: i64,
    #[serde(default)]
    soft_line_break: bool,
    #[serde(default)]
    syntax: bool,
    #[serde(default)]
    inline_spelling: bool,
    #[serde(default)]
    call_tips: bool,
    #[serde(default)]
    underline_endpoints: bool,
    #[serde(default)]
    highlight_visible: bool,
    #[serde(default)]
    focus_grid: bool,
    #[serde(default)]
    grid_widths: String,
    #[serde(default)]
    seek_on_double_click: bool,
    #[serde(default)]
    loop_playback: bool,
}

impl Appearance {
    fn color(&self, name: &str, fallback: gpui_kit::Hsla) -> gpui_kit::Hsla {
        if self.default_colors.iter().any(|key| key == name) {
            return fallback;
        }
        self.colors
            .get(name)
            .map(|color| gpui_kit::rgba(*color).into())
            .unwrap_or(fallback)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StateSignature {
    video: bool,
    video_epoch: u64,
    timecodes: bool,
    audio_epoch: u64,
    audio_render_revision: u64,
    revision: u64,
    details_revision: u64,
    selection_revision: u64,
    option_revision: u64,
    events_revision: u64,
    modified: bool,
    dark: bool,
}

#[derive(Clone, Copy, Debug, Deserialize)]
struct PlaybackSnapshot {
    #[serde(default)]
    video: bool,
    #[serde(default)]
    playing: bool,
    #[serde(default)]
    frame: i64,
    #[serde(default)]
    video_epoch: u64,
    #[serde(default)]
    timecodes: bool,
    #[serde(default)]
    video_time: i64,
    #[serde(default)]
    playback_rate: f64,
    #[serde(default)]
    audio_playing: bool,
    #[serde(default)]
    audio_position: i64,
    #[serde(default)]
    audio_epoch: u64,
    #[serde(default)]
    audio_render_revision: u64,
    #[serde(default)]
    audio_decoded_samples: i64,
    #[serde(default)]
    audio_start: i64,
    #[serde(default)]
    audio_end: i64,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    details_revision: u64,
    #[serde(default)]
    selection_revision: u64,
    #[serde(default)]
    option_revision: u64,
    #[serde(default)]
    events_revision: u64,
    #[serde(default)]
    pending_events: bool,
    #[serde(default)]
    modified: bool,
    #[serde(default = "default_true")]
    dark: bool,
}

impl PlaybackSnapshot {
    fn state_signature(&self) -> StateSignature {
        StateSignature {
            video: self.video,
            video_epoch: self.video_epoch,
            timecodes: self.timecodes,
            audio_epoch: self.audio_epoch,
            audio_render_revision: self.audio_render_revision,
            revision: self.revision,
            details_revision: self.details_revision,
            selection_revision: self.selection_revision,
            option_revision: self.option_revision,
            events_revision: self.events_revision,
            modified: self.modified,
            dark: self.dark,
        }
    }
}

#[derive(Default)]
enum RefreshState {
    #[default]
    Idle,
    Loading,
    Queued,
}

impl RefreshState {
    fn request(&mut self) -> bool {
        if matches!(self, Self::Idle) {
            *self = Self::Loading;
            true
        } else {
            *self = Self::Queued;
            false
        }
    }

    fn finish(&mut self) -> bool {
        matches!(std::mem::take(self), Self::Queued)
    }
}

#[derive(Clone, Default)]
struct PollWake {
    state: Arc<Mutex<(bool, Option<Waker>)>>,
}

impl PollWake {
    fn wake(&self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0 = true;
            guard.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn wait(&self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.0 {
                guard.0 = false;
                Poll::Ready(())
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

/// Progress of a long host task (indexing, exporting, ...). The host used to
/// draw this with a wx dialog; while the GPUI front end is attached it reports
/// the state here instead and we draw the card.
#[derive(Clone, Debug, Default, Deserialize)]
struct Progress {
    #[serde(default)]
    title: String,
    #[serde(default)]
    message: String,
    /// 0..1, or negative while the task cannot estimate its own progress.
    #[serde(default)]
    fraction: f64,
    #[serde(default)]
    cancellable: bool,
}

#[derive(Clone, Debug)]
enum DocumentAction {
    Open(Value),
    Quit,
    New,
    Close,
}

/// A warning the host could not show itself because it has no wx window.
#[derive(Clone, Debug, Deserialize)]
struct Notice {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    /// Preference that silences this warning; empty for one-off notices.
    #[serde(default)]
    suppress: String,
    #[serde(skip)]
    action: Option<DocumentAction>,
    /// Host-selected button row; "unsaved" asks the user to resolve edits.
    #[serde(default)]
    kind: String,
    /// Answers for a question notice; the host gets the index back.
    #[serde(default)]
    choices: Vec<String>,
}

/// Shared host data presented by the GPUI dialogs.
struct LogEntry {
    section: String,
    message: String,
    severity: String,
}

impl LogEntry {
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.message.to_lowercase().contains(query)
            || self.section.to_lowercase().contains(query)
    }
}

struct LanguageItem {
    code: String,
    name: String,
}

struct FontState {
    face: String,
    size: i64,
    bold: bool,
    italic: bool,
    underline: bool,
}

const FORK_RELEASES_URL: &str = "https://github.com/AlanWanco/Neo-Aegisub/releases";

#[derive(Default, Deserialize)]
struct UpdateState {
    enabled: bool,
    checking: bool,
    current_version: String,
    source: String,
    message: String,
    releases: Vec<UpdateRelease>,
}

#[derive(Deserialize)]
struct UpdateRelease {
    name: String,
    url: String,
    description: String,
}

enum HostDialog {
    Updates(UpdateState),
    About {
        version: String,
        long_version: String,
        build_time: String,
        credit: String,
        official: bool,
    },
    Log {
        entries: Vec<LogEntry>,
    },
    Language {
        items: Vec<LanguageItem>,
        active: String,
        restart: bool,
        note: Option<String>,
    },
    Font {
        faces: Vec<String>,
        state: FontState,
        error: Option<String>,
    },
    Export {
        formats: Vec<ExportFormat>,
        rates: host_dialogs::ExportRates,
        encodings: Vec<String>,
        encoding: String,
        busy: bool,
    },
    Fonts {
        fonts: Vec<FontEntry>,
        diagnostics: Vec<String>,
        summary: String,
        busy: bool,
    },
    Kanji(kanji_panel::KanjiState),
}

#[derive(Clone, Debug)]
struct ExportFormat {
    name: String,
    framerate: bool,
    description: String,
    checked: bool,
}

#[derive(Clone, Debug)]
struct FontEntry {
    name: String,
    size: i64,
}

/// One subtitle bitmap from the host, for the layer above mpv.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[derive(Clone, Debug, Deserialize)]
struct SubtitleBitmap {
    #[serde(default)]
    serial: i64,
    /// Nothing visible: the layer draws nothing.
    #[serde(default)]
    empty: bool,
    /// This serial is the one the caller already holds.
    #[serde(default)]
    unchanged: bool,
    #[serde(default)]
    x: i32,
    #[serde(default)]
    y: i32,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    video_width: u32,
    #[serde(default)]
    video_height: u32,
    #[serde(default)]
    byte_length: i64,
    /// The visible lines animate, so the bitmap changes every frame.
    #[serde(default)]
    animated: bool,
    /// Milliseconds until the visible lines may change.
    #[serde(default = "default_next_change")]
    next_change: i64,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn default_next_change() -> i64 {
    500
}

/// The override colour dialog. The host owns the per-line override tags; this
/// only picks the colour and hands it back.
struct ColorDialog {
    title: &'static str,
    hint: &'static str,
    /// The colour the picker still has to receive; it can only be set while a
    /// window is at hand, which is render time.
    pending: Option<gpui_kit::Hsla>,
    error: Option<String>,
    loading: bool,
    /// Recently applied colours, newest first. The host keeps the list in the
    /// same option the wx picker uses, so both dialogs share one history.
    recent: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct LineStyle {
    name: String,
    outline: u32,
    primary: u32,
}

impl LineStyle {
    fn edge_band(&self, top: bool) -> impl IntoElement + use<> {
        let colors = [self.outline, self.primary];
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            let radius = bounds.size.height / 2.;
            let half = bounds.size.width / 2.;
            let thickness = px(3.);
            let y = if top { bounds.top() } else { bounds.bottom() - thickness };
            // Reveal a horizontal slice of the capsule so only the outer edge curves.
            for (x, color) in [bounds.left(), bounds.left() + half].into_iter().zip(colors) {
                let clip = gpui_kit::Bounds::new(gpui_kit::point(x, y), size(half, thickness));
                window.with_content_mask(Some(gpui_kit::ContentMask { bounds: clip }), |window| {
                    let ink = gpui_kit::Hsla::from(gpui_kit::rgb(color)).opacity(0.45);
                    window.paint_quad(gpui_kit::fill(bounds, ink).corner_radii(radius));
                });
            }
        }).absolute().inset_0().size_full()
    }

    fn swatch(&self, height: f32) -> gpui_kit::Div {
        let radius = px(height / 2.);
        div().h_flex().h(px(height)).flex_shrink_0()
            .child(div().flex_1().h_full().rounded_l(radius).bg(gpui_kit::rgb(self.outline)))
            .child(div().flex_1().h_full().rounded_r(radius).bg(gpui_kit::rgb(self.primary)))
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Snapshot {
    #[serde(default)]
    file: String,
    #[serde(default)]
    modified: bool,
    #[serde(default)]
    can_save: bool,
    #[serde(default = "default_true")]
    dark: bool,
    #[serde(default = "default_true")]
    show_toolbar: bool,
    #[serde(default)]
    appearance: Appearance,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    details_revision: u64,
    #[serde(default)]
    selection_revision: u64,
    #[serde(default)]
    option_revision: u64,
    #[serde(default)]
    events_revision: u64,
    #[serde(default)]
    video: bool,
    #[serde(default)]
    video_path: String,
    /// The subtitle renderer the host loaded, e.g. `CSRI/VSFilterMod`. mpv can
    /// only draw with its own libass, so a CSRI renderer's subtitles ride in a
    /// native layer above mpv's window: see `Workspace::csri_renderer`.
    #[serde(default)]
    subtitles_provider: String,
    #[serde(default)]
    timecodes: bool,
    #[serde(default)]
    playing: bool,
    #[serde(default)]
    audio: AudioState,
    #[serde(default)]
    frame: i64,
    #[serde(default)]
    frame_count: i64,
    #[serde(default)]
    video_keyframes: Arc<[i64]>,
    #[serde(default)]
    video_show_keyframes: bool,
    #[serde(default)]
    video_audio_sync: bool,
    #[serde(default)]
    video_follow_playback: bool,
    #[serde(default)]
    video_time: i64,
    #[serde(default)]
    video_duration: i64,
    #[serde(default)]
    playback_rate: f64,
    #[serde(default)]
    aspect: f64,
    #[serde(default)]
    video_epoch: u64,
    #[serde(default)]
    video_overscan: bool,
    #[serde(default)]
    visual_autohide: bool,
    fps: Option<f64>,
    #[serde(default = "no_active_line")]
    active: i64,
    #[serde(default)]
    selected: Vec<i64>,
    #[serde(default)]
    styles: Arc<[LineStyle]>,
    #[serde(default)]
    text_selection: [usize; 2],
    #[serde(default)]
    lines: Arc<[Line]>,
    #[serde(default)]
    notices: Vec<Notice>,
    #[serde(default)]
    progress: Option<Progress>,
    /// Commands the host wants this front end to run, because it owns their UI.
    #[serde(default)]
    commands: Vec<String>,
    /// The dialog the host is waiting on; repeated in every snapshot until answered.
    #[serde(default)]
    script_dialog: Option<ScriptDialogRequest>,
}

impl Snapshot {
    fn state_signature(&self) -> StateSignature {
        StateSignature {
            video: self.video,
            video_epoch: self.video_epoch,
            timecodes: self.timecodes,
            audio_epoch: self.audio.epoch,
            audio_render_revision: self.audio.render_revision,
            revision: self.revision,
            details_revision: self.details_revision,
            selection_revision: self.selection_revision,
            option_revision: self.option_revision,
            events_revision: self.events_revision,
            modified: self.modified,
            dark: self.dark,
        }
    }
}

/// Status bar hints per hotkey context: (context, label, [(command, text)]).
const SHORTCUT_HINTS: &[(&str, &str, &[(&str, &str)])] = &[
    (
        "Subtitle Grid",
        "字幕列表",
        &[
            ("video/frame/prev", "上一帧"),
            ("video/frame/next", "下一帧"),
            ("subtitle/select/all", "全选"),
        ],
    ),
    (
        "Subtitle Edit Box",
        "文本编辑",
        &[
            ("grid/line/next/create", "提交"),
            ("edit/color/primary", "主色"),
            ("edit/color/secondary", "次色"),
            ("edit/color/outline", "描边色"),
        ],
    ),
    (
        "Audio",
        "音频",
        &[
            ("audio/commit", "提交"),
            ("audio/play/selection", "播放选区"),
            ("audio/play/selection/before", "听前文"),
            ("audio/play/selection/after", "听后文"),
            ("time/prev", "上一句"),
            ("time/next", "下一句"),
        ],
    ),
    (
        "Video",
        "视频",
        &[
            ("video/frame/prev", "上一帧"),
            ("video/frame/next", "下一帧"),
            ("video/tool/drag", "拖动"),
            ("video/tool/clip", "裁剪"),
        ],
    ),
];

fn pretty_key(key: &str) -> String {
    let mut out = key.to_owned();
    if cfg!(target_os = "macos") {
        out = out.replace("Ctrl-", "⌘").replace("Alt-", "⌥");
    }
    out = out
        .replace("KP_Enter", "小键盘 ⏎")
        .replace("Enter", "⏎")
        .replace("Space", "空格")
        .replace("Left", "←")
        .replace("Right", "→")
        .replace("Up", "↑")
        .replace("Down", "↓");
    out
}

impl Workspace {
    fn choose_line_style(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.property_inputs["style"].update(cx, |state, cx| {
            state.set_value(name, window, cx);
        });
        self.properties_dirty = true;
        self.commit_properties(cx);
        cx.notify();
    }

    fn scroll_line_style(
        &mut self,
        event: &gpui_kit::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_line < 0
            || self.snapshot.styles.is_empty()
            || !self.notices.is_empty()
            || self.snapshot.progress.is_some()
            || self.host_dialog.is_some()
            || self.color_dialog.is_some()
            || self.script_dialog.is_some()
            || gpui_kit::base::GlobalState::is_in_deferred_context(cx)
        {
            self.style_scroll = None;
            return;
        }
        let (x, y) = match event.delta {
            gpui_kit::ScrollDelta::Lines(d) => (d.x, d.y),
            gpui_kit::ScrollDelta::Pixels(d) => (f32::from(d.x), f32::from(d.y)),
        };
        if y.abs() <= x.abs() {
            return;
        }
        cx.stop_propagation();
        if matches!(event.delta, gpui_kit::ScrollDelta::Pixels(_)) {
            let now = Instant::now();
            let total = match self.style_scroll {
                Some((last, value))
                    if now.duration_since(last) < Duration::from_millis(200)
                        && value.signum() == y.signum() =>
                {
                    value + y
                }
                _ => y,
            };
            if total.abs() < 32. {
                self.style_scroll = Some((now, total));
                return;
            }
        }
        self.style_scroll = None;
        let styles = &self.snapshot.styles;
        let current = self.property_inputs["style"].read(cx).value();
        let next = match styles.iter().position(|s| s.name == current.as_ref()) {
            Some(index) if y > 0. => index.checked_sub(1),
            Some(index) => Some(index + 1),
            None => Some(0),
        };
        if let Some(style) = next.and_then(|index| styles.get(index)) {
            self.choose_line_style(style.name.clone(), window, cx);
        }
    }
}

/// Style, actor, layer and effect sit under the edit box, where Aegisub puts
/// them: they describe the line being typed, not its timing.
fn line_field_row(
    cx: &mut Context<Workspace>,
    view: &Workspace,
    p: &crate::workspace_theme::Palette,
) -> gpui_kit::Div {
    let mut row = div().h_flex().items_center().gap_2().w_full().min_w_0();
    // The time fields only ever hold "0:00:00.00", so they keep a fixed width
    // (label + box) and the free space goes to the actor field instead.
    for (key, label, grow, basis) in [
        ("style", "样式", 0., 184.),
        ("actor", "角色", 1.0, 90.),
        ("start", "始", 0., 118.),
        ("end", "终", 0., 118.),
    ] {
        row = row.child(
            div()
                .h_flex()
                .items_center()
                .gap_1p5()
                .flex_basis(gpui_kit::px(basis))
                .flex_grow(grow)
                .flex_shrink(if key == "style" || grow > 0. { 1. } else { 0. })
                .min_w_0()
                // The label rides beside the field, not above it: a stacked label
                // cost a whole text line per row and doubled the panel height.
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(if key == "style" {
                    // Style names come from the script, so a text box only ever
                    // produced typos: pick one of the styles that exist.
                    let options = view.snapshot.styles.clone();
                    let current = view.property_inputs[key].read(cx).value().to_string();
                    let weak = cx.weak_entity();
                    let disabled = view.selected_line < 0;
                    let index = options.iter().position(|style| style.name == current);
                    let previous = index.and_then(|i| i.checked_sub(1)).and_then(|i| options.get(i));
                    let next = options.get(index.map_or(0, |i| i + 1));
                    let above = previous.map(|s| s.edge_band(true));
                    let below = next.map(|s| s.edge_band(false));
                    let arrow = |icon, available| {
                        Icon::new(icon)
                            .size(px(12.))
                            .text_color(if available { p.muted } else { p.muted.opacity(0.3) })
                    };
                    let indicator = div()
                        .v_flex()
                        .flex_shrink_0()
                        .items_center()
                        .w(px(14.))
                        .child(arrow(IconName::ChevronUp, !disabled && previous.is_some()))
                        .child(arrow(IconName::ChevronDown, !disabled && next.is_some()));
                    let select = page::select_trigger_with_indicator(
                        "editor-style-select", current, disabled, indicator,
                    )
                        .h(px(32.))
                        .accessibility_label("样式")
                        .dropdown_menu(move |mut menu, _, _| {
                            for i in 0..options.len() {
                                let styles = options.clone();
                                let choice = options[i].name.clone();
                                let target = weak.clone();
                                menu = menu.item(PopupMenuItem::element(move |_, cx| {
                                    let style = &styles[i];
                                    div().h_flex().flex_1().min_w_0().items_center().gap_2()
                                        .child(div().flex_1().min_w_0().truncate().child(style.name.clone()))
                                        .child(div().flex_shrink_0().rounded_full().border_1()
                                            .border_color(Palette::current(cx).text.opacity(0.32))
                                            .child(style.swatch(4.).opacity(0.65).w(px(48.))))
                                }).on_click(
                                    move |_, window, cx| {
                                        let _ = target.update(cx, |view, cx| {
                                            view.choose_line_style(choice.clone(), window, cx);
                                        });
                                    },
                                ));
                            }
                            menu.min_w(px(160.)).scrollable(true)
                        });
                    div()
                        .h_flex()
                        .items_center()
                        .gap_1p5()
                        .w_full()
                        .min_w_0()
                        .child(
                            div()
                                .id("editor-style-wheel")
                                .flex_1()
                                .min_w_0()
                                .relative()
                                .on_scroll_wheel(cx.listener(Workspace::scroll_line_style))
                                .child(select)
                                .when(!disabled, |field| field.children(above).children(below)),
                        )
                        .child(
                            Button::new("editor-style-manager")
                                .ghost()
                                .small()
                                .rounded_full()
                                .w(px(32.))
                                .h(px(32.))
                                .p_0()
                                .flex_shrink_0()
                                .child(Icon::new(Panel::Styles.icon()).size(px(15.)))
                                .accessibility_label("样式管理器")
                                .tooltip("打开样式管理器")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.invoke(json!({"op": "command", "name": "tool/style/manager"}), cx);
                                })),
                        )
                        .into_any_element()
                } else {
                    Input::new(&view.property_inputs[key])
                        .id(format!("editor-{key}"))
                        .aria_label(label)
                        .h(px(32.))
                        .w_full()
                        .into_any_element()
                })),
        );
    }
    // No apply button here: the panel's own button commits the same fields, and
    // two checkmarks for one action is just a second way to be wrong.
    row
}

/// Karaoke timing tags: `\k`, `\kf`, `\ko` in either case.
fn has_karaoke_tag(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .windows(2)
        .any(|pair| pair[0] == b'\\' && (pair[1] == b'k' || pair[1] == b'K'))
}

/// Tags that make a line move, animate, fade or draw: `\t`, `\move`, `\pos`,
/// `\clip`, `\fad`, `\org` and the `\p` drawing mode.
fn has_effect_tag(text: &str) -> bool {
    const TAGS: [&str; 9] = [
        "\\t(", "\\t (", "\\move(", "\\pos(", "\\clip(", "\\iclip(", "\\fad(", "\\fade(", "\\org(",
    ];
    TAGS.iter().any(|tag| text.contains(tag)) || text.contains("\\p1") || text.contains("\\p2")
}

/// A 16px rounded chip holding one 11px icon.
fn tag_text_badge(text: &'static str, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .h(px(16.))
        .px(px(3.))
        .rounded(px(3.))
        .h_flex()
        .items_center()
        .bg(color.opacity(0.16))
        .child(
            div()
                .text_size(px(workspace_theme::WORKSPACE_DETAIL))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(color)
                .child(text),
        )
}

fn tag_badge(icon: gpui_kit::assets::IconName, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .h_flex()
        .items_center()
        .justify_center()
        .w(px(16.))
        .h(px(16.))
        .flex_shrink_0()
        .rounded(px(3.))
        .bg(color.opacity(0.16))
        .child(Icon::new(icon).size(px(11.)).text_color(color))
}
/// A packed RGB triple for mpv's `background-color`, which carries no alpha.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn rgb_hex(color: gpui_kit::Hsla) -> u32 {
    let rgb = color.to_rgb();
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u32;
    channel(rgb.r) << 16 | channel(rgb.g) << 8 | channel(rgb.b)
}

/// The rect a fitted picture covers inside `area`: the video's aspect at the
/// largest scale that fits, centred. Both renderers paint into this one rect
/// (the host frame draws the image there, mpv's window is placed there), so
/// handing the preview from one renderer to the other cannot move it.
fn fitted_picture(
    area: gpui_kit::Bounds<gpui_kit::Pixels>,
    aspect: f32,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    let width = f32::from(area.size.width).max(1.);
    let height = f32::from(area.size.height).max(1.);
    let aspect = if aspect.is_finite() && aspect > 0. {
        aspect
    } else {
        16. / 9.
    };
    let (w, h) = if width / height > aspect {
        (height * aspect, height)
    } else {
        (width, width / aspect)
    };
    gpui_kit::Bounds {
        origin: gpui_kit::point(
            area.origin.x + px((width - w) / 2.),
            area.origin.y + px((height - h) / 2.),
        ),
        size: size(px(w), px(h)),
    }
}

/// Convert the bottom-aligned, full-width picture to fit-relative zoom and viewport pan.
fn bottom_width_transform(
    area: gpui_kit::Bounds<gpui_kit::Pixels>,
    aspect: f32,
) -> (f32, (f32, f32)) {
    let fitted = fitted_picture(area, aspect);
    let zoom = f32::from(area.size.width).max(1.) / f32::from(fitted.size.width);
    let height = f32::from(area.size.height).max(1.);
    let offset = (height - f32::from(fitted.size.height) * zoom) / (2. * height);
    (zoom, (0., offset))
}

fn transformed_picture(
    area: gpui_kit::Bounds<gpui_kit::Pixels>,
    aspect: f32,
    zoom: f32,
    pan: (f32, f32),
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    let fitted = fitted_picture(area, aspect);
    let width = f32::from(fitted.size.width);
    let height = f32::from(fitted.size.height);
    gpui_kit::Bounds {
        origin: gpui_kit::point(
            fitted.origin.x + px(width * (1. - zoom) / 2. + f32::from(area.size.width) * pan.0),
            fitted.origin.y + px(height * (1. - zoom) / 2. + f32::from(area.size.height) * pan.1),
        ),
        size: size(px(width * zoom), px(height * zoom)),
    }
}

fn ass_offset(text: &str, pos: usize) -> usize {
    let prefix = &text[..pos];
    if !prefix.contains(['\r', '\n']) {
        return pos;
    }
    escape_line_breaks(prefix.to_owned(), false).len()
}

fn escape_line_breaks(text: String, soft: bool) -> String {
    let br = if soft { "\\n" } else { "\\N" };
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace(['\r', '\n'], br)
    } else if text.contains('\n') {
        text.replace('\n', br)
    } else {
        text
    }
}

/// Whether a row survives the search box. Shared by the list and by the
/// selection follower, which has to translate the active line's id into the
/// same index the filtered list is showing.
fn matches_subtitle_filter(line: &Line, lower_filter: &str) -> bool {
    lower_filter.is_empty()
        || line.text.to_lowercase().contains(lower_filter)
        || line.actor.to_lowercase().contains(lower_filter)
        || line.style.to_lowercase().contains(lower_filter)
}

fn hotkey_key(key: &str) -> String {
    match key {
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "enter" => "Enter".into(),
        "escape" => "Escape".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "insert" => "Insert".into(),
        "minus" => "-".into(),
        "equal" => "=".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "slash" => "/".into(),
        "backslash" => "\\".into(),
        "semicolon" => ";".into(),
        "quote" => "'".into(),
        "leftbracket" => "[".into(),
        "rightbracket" => "]".into(),
        "grave" => "`".into(),
        _ => key.to_uppercase(),
    }
}

/// Aegisub spells keypad keys `KP_*`, but gpui reports the character the key
/// types, so a keypad 1 and a main-row 1 are the same keystroke. Binding a
/// keypad key therefore records the plain name; looking one up still has to try
/// the keypad spelling, or every existing `KP_*` binding stays dead.
fn keypad_name(key: &str) -> Option<&'static str> {
    Some(match key {
        "0" => "KP_0",
        "1" => "KP_1",
        "2" => "KP_2",
        "3" => "KP_3",
        "4" => "KP_4",
        "5" => "KP_5",
        "6" => "KP_6",
        "7" => "KP_7",
        "8" => "KP_8",
        "9" => "KP_9",
        "." => "KP_Decimal",
        "+" => "KP_Add",
        "-" => "KP_Subtract",
        "*" => "KP_Multiply",
        "/" => "KP_Divide",
        "enter" => "KP_Enter",
        _ => return None,
    })
}

fn default_true() -> bool {
    true
}

fn no_active_line() -> i64 {
    -1
}

#[derive(serde::Deserialize)]
struct StylePreviewReply {
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// The newest video frame, held as a GPU texture, plus the picture's own zoom
/// and pan. The host opens no video window: it sends frames as raw BGRA through
/// `video_frame` and the workspace paints them.
struct VideoView {
    image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    /// Host serial of `image`; sent back so an unchanged frame carries no pixels.
    serial: i64,
    /// Frame number `image` shows, -1 when there is none.
    frame: i64,
    inflight: bool,
    /// Retries left while the host has not yet produced the frame being shown.
    retries: u8,
    /// Content zoom: 1 fits the whole frame in the picture area.
    zoom: f32,
    /// Native pixel size of the current frame, used to report source-relative zoom.
    source_size: Option<(u32, u32)>,
    /// Pan as a fraction of the picture area, so it survives resizing.
    pan: (f32, f32),
    /// Pointer position, pan, and pressed button at the start of a drag.
    pan_drag: Option<(gpui_kit::MouseButton, f32, f32, (f32, f32))>,
    /// Last pointer position inside the picture area, in window pixels.
    pointer: Option<(f32, f32)>,
    /// Painted size of the picture area, read by the pan gesture.
    bounds: std::rc::Rc<std::cell::RefCell<gpui_kit::Bounds<gpui_kit::Pixels>>>,
    screenshot_bounds: std::rc::Rc<std::cell::Cell<gpui_kit::Bounds<gpui_kit::Pixels>>>,
    screenshot_hold: Option<gpui_kit::Task<()>>,
}

impl Default for VideoView {
    fn default() -> Self {
        Self {
            image: None,
            serial: -1,
            frame: -1,
            inflight: false,
            retries: 0,
            zoom: 1.,
            source_size: None,
            pan: (0., 0.),
            pan_drag: None,
            pointer: None,
            bounds: Default::default(),
            screenshot_bounds: Default::default(),
            screenshot_hold: None,
        }
    }
}

/// Header of a raw preview `video_frame` reply. The pixels follow as `width * height * 4`
/// raw BGRA8 bytes, top row first; an empty body means no new frame.
#[derive(Deserialize)]
struct VideoFrameHead {
    serial: i64,
    frame: i64,
    width: u32,
    height: u32,
    pixel_format: String,
    #[serde(default)]
    unchanged: bool,
}


#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Panel {
    Subtitles,
    Styles,
    Project,
    Visual,
    Video,
    Translation,
    Styling,
    Timing,
    Automation,
    Resample,
    Processor,
    Search,
    Paste,
    VideoSettings,
    Attachments,
    Preferences,
    Hotkeys,
    Files,
    Spelling,
    Commands,
}

impl Panel {
    fn label(self) -> &'static str {
        match self {
            Self::Subtitles => "字幕编辑",
            Self::Visual => "视觉排版",
            Self::Video => "视频",
            Self::Translation => "翻译助手",
            Self::Styles => "样式管理",
            Self::Styling => "匹配样式",
            Self::Timing => "时间平移",
            Self::Processor => "时间后处理",
            Self::Resample => "重采样",
            Self::Search => "查找替换",
            Self::Spelling => "拼写检查",
            Self::Paste => "覆盖粘贴",
            Self::Project => "脚本属性",
            Self::VideoSettings => "视频设置",
            Self::Automation => "自动化脚本",
            Self::Attachments => "附件管理",
            Self::Files => "文件与恢复",
            Self::Preferences => "偏好设置",
            Self::Hotkeys => "快捷键",
            Self::Commands => "全部命令",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Subtitles => IconName::Captions,
            Self::Visual => IconName::Frame,
            Self::Video => IconName::Maximize,
            Self::Translation => IconName::Languages,
            Self::Styles => IconName::Palette,
            Self::Styling => IconName::CaseSensitive,
            Self::Timing => IconName::Clock3,
            Self::Processor => IconName::Settings2,
            Self::Resample => IconName::Maximize,
            Self::Search => IconName::Search,
            Self::Spelling => IconName::SpellCheck,
            Self::Paste => IconName::Copy,
            Self::Project => IconName::FileText,
            Self::VideoSettings => IconName::Play,
            Self::Automation => IconName::SquareTerminal,
            Self::Attachments => IconName::Paperclip,
            Self::Files => IconName::FolderOpen,
            Self::Preferences => IconName::Settings,
            Self::Hotkeys => IconName::Keyboard,
            Self::Commands => IconName::Menu,
        }
    }
}

#[derive(Clone, Copy)]
enum WorkspaceResizeDrag {
    SubtitleEditor {
        start_y: gpui_kit::Pixels,
        start_height: f32,
    },
    /// Height of the compact waveform strip.
    AudioPanel {
        start_y: gpui_kit::Pixels,
        start_height: f32,
    },
    /// Height of the video preview region in stacked (portrait) layouts.
    VideoPanel {
        start_y: gpui_kit::Pixels,
        start_height: f32,
    },
    /// Width of one fixed column of the subtitle list.
    SubtitleColumn {
        column: SubtitleColumn,
        start_x: gpui_kit::Pixels,
        start_width: f32,
    },
    /// Width of the line inspector beside the text editor.
    PropertiesRail {
        start_x: gpui_kit::Pixels,
        start_width: f32,
    },
    /// Horizontal divider in the video workspace or the wide audio workspace.
    ColumnSplit {
        subtitle_editor: bool,
        start_x: gpui_kit::Pixels,
        start_width: f32,
    },
    /// Height of the font preview at the top of the style editor.
    StylePreview {
        start_y: gpui_kit::Pixels,
        start_height: f32,
    },
}

struct Workspace {
    bridge: Bridge,
    focus_handle: gpui_kit::FocusHandle,
    snapshot: Snapshot,
    video_epoch: u64,
    list_scroll_handle: gpui_kit::UniformListScrollHandle,
    /// Row where a press-and-drag selection started, while the button is held.
    grid_drag_anchor: Option<i64>,
    /// Row the drag painted last, so a move inside one row selects nothing new.
    grid_drag_row: i64,
    /// Set when a pointer gesture picked rows, so the resulting snapshot leaves
    /// the list where the user put it instead of pinning the row to the top.
    follow_suppressed: bool,
    /// Automatically scroll and highlight the subtitle row matching playback.
    subtitle_follow_playback: bool,
    /// Keep video frame and audio waveform synchronized during playback/seeking.
    video_audio_sync: bool,
    /// Most recently focused/playing media source when video and audio are decoupled.
    last_media_focus: MediaFocus,
    /// Last observed audio playback position, kept after audio stops so focus
    /// switching can still highlight the last heard cue.
    last_audio_position: Option<i64>,
    /// Subtitle line id most recently scrolled into view by playback follow.
    last_followed_line_id: Option<i64>,
    /// Single-flight state for syncing host video frames during audio playback.
    audio_video_sync_inflight: bool,
    audio_video_sync_pending: Option<i64>,
    audio_video_sync_last_ms: Option<i64>,
    subtitle_filter_cache: Option<(String, Arc<Vec<usize>>)>,
    autocommit_timing: Option<(i64, i64, i64)>,
    subtitle_editor_height: f32,
    /// Fixed columns shown before the subtitle text column.
    subtitle_columns: Vec<SubtitleColumn>,
    /// User-adjusted widths; anything missing falls back to the default.
    subtitle_column_widths: Vec<(SubtitleColumn, f32)>,
    subtitle_widths_loaded: bool,
    /// Measured width of the subtitle list, used to squeeze the columns.
    subtitle_grid_width: f32,
    layout_drag: Option<WorkspaceResizeDrag>,
    audio_panel_height: f32,
    /// Height of the video preview region when stacked above the subtitle card;
    /// `None` uses the default aspect-ratio height.
    video_panel_height: Option<f32>,
    horizontal_video: bool,
    manual_video_transform: bool,
    /// Width of the left column; `None` splits the body evenly.
    column_split: Option<f32>,
    /// Width of the editor in the wide audio workspace.
    subtitle_split: Option<f32>,
    /// Height of the font preview at the top of the style editor.
    style_preview_height: f32,
    /// Width the user dragged the line inspector to; `None` keeps the default.
    properties_rail_width: Option<f32>,
    time_in_frames: bool,
    show_original: bool,
    editor_original: String,
    editor: Entity<EditorState>,
    ass: ass_editor::AssEditor,
    search: Entity<InputState>,
    line_jump: Entity<InputState>,
    command_search: Entity<InputState>,
    catalog: Arc<Catalog>,
    catalog_refresh: RefreshState,
    document_refresh: RefreshState,
    document: DocumentPanels,
    audio: AudioPanel,
    timeline: VideoTimeline,
    visual: VisualPanel,
    video_view: VideoView,
    translation: TranslationPanel,
    styling: StylingPanel,
    timing: TimingPanel,
    automation: AutomationPanel,
    resample: ResamplePanel,
    processor: TimingProcessorPanel,
    find_panel: SearchPanel,
    paste: PastePanel,
    video_settings: VideoSettingsPanel,
    attachments: AttachmentPanel,
    preferences: PreferencesPanel,
    hotkeys: HotkeyPanel,
    files: FilePanel,
    spelling: SpellingPanel,
    property_inputs: BTreeMap<&'static str, Entity<InputState>>,
    properties_dirty: bool,
    style_scroll: Option<(Instant, f32)>,
    /// 边距/图层/效果 这一排低频字段是否展开。
    properties_more: bool,
    /// 视图菜单里的容器开关：字幕区始终在，音频条和视频预览各自可选。
    show_audio: bool,
    show_video: bool,
    /// The picture lives in its own window; the embedded card is hidden until
    /// that window closes again.
    video_popped: bool,
    title_dirty: bool,
    /// The file whose native libmpv surface could not be created. mpv is the
    /// renderer on macOS and Windows; this only stops it retrying one bad file.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    native_video_failed: Option<String>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    mpv_surface: Option<MpvSurface>,
    /// Whether mpv draws over the workspace preview.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    native_visible: bool,
    /// A subtitle file request to the host is in flight.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    native_subs_inflight: bool,
    /// The renderer's own subtitles drawn over mpv's picture.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    subtitle_layer: Option<subtitle_overlay::SubtitleLayer>,
    /// One CSRI crop serves both the native window and the workspace.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    subtitle_layer_image: Option<Arc<subtitle_overlay::Image>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    subtitle_layer_texture: Option<Arc<gpui_kit::RenderImage>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    subtitle_layer_poll: Option<gpui_kit::Task<()>>,
    properties_line_id: i64,
    _property_events: Vec<Subscription>,
    _command_search_events: Subscription,
    pending_edits: Arc<AtomicU64>,
    catalog_debounce_seq: Arc<AtomicU64>,
    poll_wake: PollWake,
    last_state_sig: Option<StateSignature>,
    editor_line_id: i64,
    editor_dirty_line: i64,
    pending_text_selection: Option<[usize; 2]>,
    active_panel: Panel,
    /// Set when this window exists only to show one tool, opened from the sidebar.
    detached: Option<Panel>,
    key_focus: KeyFocus,
    sidebar_collapsed: Option<bool>,
    sidebar_hover_row: Option<usize>,
    sidebar_rows: std::rc::Rc<std::cell::RefCell<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    theme_reveal: theme_reveal::ThemeReveal,
    menu_hovered: Option<usize>,
    menu_open: Option<usize>,
    menu_last: usize,
    menu_rows: std::rc::Rc<std::cell::RefCell<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    selected_line: i64,
    status: String,
    notices: Vec<Notice>,
    color_dialog: Option<ColorDialog>,
    color_picker: Entity<ColorPickerState>,
    _color_events: Vec<Subscription>,
    host_dialog: Option<HostDialog>,
    script_dialog: Option<ScriptDialogState>,
    script_dialog_replied: i64,
    font_filter: Entity<InputState>,
    log_filter: Entity<InputState>,
    _host_dialog_events: Vec<Subscription>,
    _editor_events: Subscription,
    _search_events: Subscription,
    _line_jump_events: Subscription,
}

impl Workspace {
    fn clear_audio_image(&mut self, cx: &mut Context<Self>) {
        self.audio.clear_tiles(cx);
    }

    fn new(bridge: Bridge, poll_wake: PollWake, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let color_picker = cx.new(|cx| ColorPickerState::new(window, cx));
        let font_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("")
                .placeholder("筛选字体")
        });
        let log_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("")
                .placeholder("筛选日志")
        });
        let mut host_dialog_events = Vec::new();
        for input in [&font_filter, &log_filter] {
            host_dialog_events.push(cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        let color_events =
            vec![
                cx.subscribe(&color_picker, |view, _, _: &ColorPickerEvent, cx| {
                    if let Some(dialog) = view.color_dialog.as_mut() {
                        dialog.error = None;
                    }
                    cx.notify();
                }),
            ];
        let editor = cx.new(|cx| EditorState::new(window, cx)
            .line_number(false).folding(false).indent_guides(false).searchable(false)
            .auto_close(false).smart_indent(false).soft_wrap(true).submit_on_enter(true));
        let ass = ass_editor::AssEditor::new(&editor, cx);
        let editor_for_events = editor.clone();
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("")
                .placeholder("筛选文本、角色或样式")
        });
        let line_jump = cx.new(|cx| InputState::new(window, cx).placeholder("行号"));
        let line_jump_events = cx.subscribe_in(
            &line_jump,
            window,
            |view, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let value = input.read(cx).value();
                    if let Err(message) = view.jump_to_line(value.trim(), window, cx) {
                        view.status = message;
                        input.update(cx, |state, cx| state.select_all(window, cx));
                    }
                    cx.notify();
                }
            },
        );
        let search_events = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let command_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令名称、说明或 ID"));
        let command_search_events =
            cx.subscribe(&command_search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let mut property_inputs = BTreeMap::new();
        let mut property_events = Vec::new();
        for key in [
            "start",
            "end",
            "layer",
            "style",
            "actor",
            "effect",
            "margin_left",
            "margin_right",
            "margin_vertical",
        ] {
            let input = cx.new(|cx| InputState::new(window, cx));
            property_events.push(cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.properties_dirty = true;
                    cx.notify();
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.commit_properties(cx);
                }
            }));
            property_inputs.insert(key, input);
        }
        let document = DocumentPanels::new(window, cx);
        let timeline = VideoTimeline::new(cx);
        let translation = TranslationPanel::new(window, cx);
        let styling = StylingPanel::new(window, cx);
        let timing = TimingPanel::new(window, cx);
        let resample = ResamplePanel::new(window, cx);
        let processor = TimingProcessorPanel::new(window, cx);
        let find_panel = SearchPanel::new(window, cx);
        let video_settings = VideoSettingsPanel::new(window, cx);
        let preferences = PreferencesPanel::new(window, cx);
        let hotkeys = HotkeyPanel::new(window, cx);
        let files = FilePanel::new(window, cx);
        let spelling = SpellingPanel::new(window, cx);
        let pending_edits = Arc::new(AtomicU64::new(0));
        let editor_events = cx.subscribe(&editor, {
            let weak = cx.weak_entity();
            let bridge = bridge.clone();
            let pending_edits = pending_edits.clone();
            move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                    cx.notify();
                    return;
                }
                if let InputEvent::PressEnter { shift, .. } = event {
                    // Enter commits the edit box and steps to the next line,
                    // creating one at the end of the script (Aegisub's default
                    // binding for the Subtitle Edit Box context).
                    if *shift {
                        return;
                    }
                    // invoke flushes a real draft before advancing, even for a multi-selection.
                    this.invoke(json!({"op":"command", "name":"grid/line/next/create"}), cx);
                    return;
                }
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let line_id = this.selected_line;
                let selected_ids = this.snapshot.selected.clone();
                this.editor_dirty_line = line_id;
                let epoch = pending_edits.fetch_add(1, Ordering::Relaxed) + 1;
                let editor = editor_for_events.clone();
                let pending_edits = pending_edits.clone();
                let bridge = bridge.clone();
                let weak = weak.clone();
                cx.spawn(async move |_, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(450))
                        .await;
                    if pending_edits.load(Ordering::Relaxed) != epoch || line_id < 0 {
                        return;
                    }
                    let Some(view) = weak.upgrade() else {
                        return;
                    };
                    let current_line = view.read_with(cx, |view, _| view.selected_line);
                    if current_line != line_id {
                        return;
                    }
                    let soft =
                        view.read_with(cx, |view, _| view.snapshot.appearance.soft_line_break);
                    let text = escape_line_breaks(
                        editor.read_with(cx, |state, _| state.value().to_string()),
                        soft,
                    );
                    match bridge
                        .call(json!({"op":"edit", "id":line_id, "ids":selected_ids, "text":text}))
                        .await
                    {
                        Ok(_) => {
                            if let Ok(snapshot) = bridge.snapshot().await {
                                if let Some(view) = weak.upgrade() {
                                    let _ = view
                                        .update(cx, |view, cx| view.apply_snapshot(snapshot, cx));
                                }
                            }
                        }
                        Err(error) => {
                            if let Some(view) = weak.upgrade() {
                                let _ = view.update(cx, |view, cx| {
                                    view.status = format!("提交失败：{error}");
                                    cx.notify();
                                });
                            }
                        }
                    }
                })
                .detach();
            }
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Self {
            bridge,
            focus_handle,
            snapshot: Snapshot {
                file: String::new(),
                notices: Vec::new(),
                progress: None,
                script_dialog: None,
                commands: Vec::new(),
                modified: false,
                can_save: false,
                dark: true,
                show_toolbar: true,
                appearance: Appearance::default(),
                revision: 0,
                details_revision: 0,
                selection_revision: 0,
                option_revision: 0,
                events_revision: 0,
                video: false,
                video_path: String::new(),
                subtitles_provider: String::new(),
                timecodes: false,
                playing: false,
                audio: AudioState::default(),
                styles: Arc::default(),
                frame: 0,
                frame_count: 0,
                video_keyframes: Arc::default(),
                video_show_keyframes: false,
                video_audio_sync: false,
                video_follow_playback: false,
                video_time: 0,
                video_duration: 0,
                playback_rate: 1.,
                aspect: 1.,
                video_epoch: 0,
                video_overscan: false,
                visual_autohide: false,
                fps: None,
                active: -1,
                selected: vec![],
                text_selection: [0, 0],
                lines: Arc::default(),
            },
            video_epoch: 0,
            list_scroll_handle: gpui_kit::UniformListScrollHandle::new(),
            grid_drag_anchor: None,
            grid_drag_row: -1,
            follow_suppressed: false,
            subtitle_follow_playback: false,
            video_audio_sync: false,
            last_media_focus: MediaFocus::Video,
            last_audio_position: None,
            last_followed_line_id: None,
            audio_video_sync_inflight: false,
            audio_video_sync_pending: None,
            audio_video_sync_last_ms: None,
            subtitle_filter_cache: None,
            autocommit_timing: None,
            subtitle_editor_height: 252.,
            subtitle_columns: vec![
                SubtitleColumn::IdLayer,
                SubtitleColumn::Time,
                SubtitleColumn::StyleActor,
                SubtitleColumn::Cps,
            ],
            subtitle_column_widths: Vec::new(),
            subtitle_widths_loaded: false,
            subtitle_grid_width: 0.,
            layout_drag: None,
            audio_panel_height: 80.,
            video_panel_height: None,
            horizontal_video: false,
            manual_video_transform: false,
            column_split: None,
            subtitle_split: None,
            style_preview_height: 132.,
            properties_rail_width: None,
            time_in_frames: false,
            show_original: false,
            editor_original: String::new(),
            editor,
            ass,
            search,
            line_jump,
            command_search,
            catalog: Arc::new(Catalog::default()),
            catalog_refresh: RefreshState::Idle,
            document_refresh: RefreshState::Idle,
            document,
            audio: AudioPanel::with_cursor(cx),
            timeline,
            visual: VisualPanel::new(),
            video_view: VideoView::default(),
            translation,
            styling,
            timing,
            automation: AutomationPanel::default(),
            resample,
            processor,
            find_panel,
            paste: PastePanel::default(),
            video_settings,
            attachments: AttachmentPanel::default(),
            preferences,
            hotkeys,
            files,
            spelling,
            property_inputs,
            properties_dirty: false,
            style_scroll: None,
            properties_more: false,
            show_audio: true,
            show_video: true,
            video_popped: false,
            title_dirty: false,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native_video_failed: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            mpv_surface: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native_visible: false,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native_subs_inflight: false,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            subtitle_layer: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            subtitle_layer_image: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            subtitle_layer_texture: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            subtitle_layer_poll: None,
            properties_line_id: -1,
            _property_events: property_events,
            _command_search_events: command_search_events,
            pending_edits,
            catalog_debounce_seq: Arc::new(AtomicU64::new(0)),
            poll_wake,
            last_state_sig: None,
            editor_line_id: -1,
            editor_dirty_line: -1,
            pending_text_selection: None,
            active_panel: Panel::Subtitles,
            detached: None,
            key_focus: KeyFocus::Grid,
            sidebar_collapsed: None,
            sidebar_hover_row: None,
            sidebar_rows: Default::default(),
            theme_reveal: Default::default(),
            menu_hovered: None,
            menu_open: None,
            menu_last: 0,
            menu_rows: Default::default(),
            selected_line: -1,
            status: "已连接当前 Neo Aegisub 文档".into(),
            notices: Vec::new(),
            color_dialog: None,
            color_picker,
            _color_events: color_events,
            host_dialog: None,
            script_dialog: None,
            script_dialog_replied: 0,
            font_filter,
            log_filter,
            _host_dialog_events: host_dialog_events,
            _editor_events: editor_events,
            _search_events: search_events,
            _line_jump_events: line_jump_events,
        }
    }

}

// Header and body ticks share geometry so each column boundary stays aligned.
fn column_rule(colour: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .absolute()
        .top(px(8.))
        .bottom(px(8.))
        .right_0()
        .w(px(1.))
        .bg(colour)
}

fn subtitle_cell(
    column: SubtitleColumn,
    width: f32,
    line: &Line,
    (start, end): (i64, i64),
    secondary_size: f32,
    time_font: gpui_kit::SharedString,
    muted: gpui_kit::Hsla,
    accent: gpui_kit::Hsla,
    divider: gpui_kit::Hsla,
    frame_rate: Option<f64>,
    cps_colors: &[(f64, gpui_kit::Hsla); 2],
) -> gpui_kit::AnyElement {
    let cell = || {
        div()
            .w(px(width))
            .h_full()
            .flex()
            .items_center()
            .relative()
            .flex_shrink_0()
            // Fixed-width columns overflowed into the next one when the grid
            // font grew; clip instead of letting the time run under the style.
            .overflow_hidden()
            .mr(px(COLUMN_GAP))
            .text_size(px(secondary_size))
            .child(column_rule(divider))
    };
    match column {
        SubtitleColumn::IdLayer => cell()
            .text_color(muted)
            .child(format!("{:03} / {}", line.row + 1, line.layer))
            .into_any_element(),
        SubtitleColumn::Time => {
            // Same numbers the start/end fields show once 按帧显示 is on.
            let range = match frame_rate {
                Some(fps) => format!(
                    "{} → {}",
                    (start as f64 * fps / 1000.).round() as i64,
                    (end as f64 * fps / 1000.).round() as i64
                ),
                None => format!("{} → {}", format_time(start), format_time(end)),
            };
            cell()
                .font_family(time_font)
                .text_color(muted)
                .child(range)
                .into_any_element()
        }
        SubtitleColumn::StyleActor => {
            // Style and actor share one line now: the stacked pair doubled the
            // row height for two short labels. Style keeps the accent colour and
            // the actor truncates first.
            let mut row = cell()
                .h_flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(width * 0.6))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(accent)
                        .child(line.style.clone()),
                );
            if !line.actor.is_empty() {
                row = row.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(muted)
                        .child(line.actor.clone()),
                );
            }
            row.into_any_element()
        }
        SubtitleColumn::Cps => {
            let Some(count) = line.characters.filter(|_| end > start) else {
                return cell().text_color(muted).child("—").into_any_element();
            };
            let speed = count as f64 * 1000. / (end - start) as f64;
            let color = cps_colors.iter().find_map(|&(threshold, color)| {
                (threshold > 0. && speed >= threshold).then_some(color)
            }).unwrap_or(muted);
            cell()
                .font_family(time_font)
                .text_color(color)
                .child(format!("{speed:.1}"))
                .into_any_element()
        }
        SubtitleColumn::Layer => cell()
            .text_color(muted)
            .child(line.layer.to_string())
            .into_any_element(),
        SubtitleColumn::Effect => cell()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(muted)
            .child(line.effect.clone())
            .into_any_element(),
        SubtitleColumn::Actor => cell()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(muted)
            .child(line.actor.clone())
            .into_any_element(),
        SubtitleColumn::Comment => cell()
            .text_color(if line.comment { accent } else { muted })
            .child(if line.comment { "注释" } else { "对白" })
            .into_any_element(),
    }
}

/// Parses `#RRGGBB`, `#RRGGBBAA` or the same without the hash.
fn font_flag_button(
    cx: &mut Context<Workspace>,
    id: &'static str,
    label: &'static str,
    checked: bool,
    toggle: fn(&mut FontState),
) -> gpui_kit::AnyElement {
    Button::new(id)
        .label(label)
        .rounded(px(999.))
        .small()
        .px(px(13.))
        .py(px(3.))
        .when(checked, |button| button.primary())
        .when(!checked, |button| button.ghost())
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Some(HostDialog::Font { state, .. }) = view.host_dialog.as_mut() {
                toggle(state);
            }
            cx.notify();
        }))
        .into_any_element()
}

fn format_time(ms: i64) -> String {
    let total = ms.max(0);
    format!(
        "{}:{:02}:{:02}.{:02}",
        total / 3600000,
        (total / 60000) % 60,
        (total / 1000) % 60,
        (total % 1000) / 10
    )
}

fn parse_time(value: &str) -> Result<i64> {
    let parts: Vec<_> = value.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return Err(anyhow!("请输入 时:分:秒.百分秒"));
    }
    let seconds: Vec<_> = parts[parts.len() - 1].split('.').collect();
    if seconds.len() > 2 {
        return Err(anyhow!("无效的时间码"));
    }
    let sec = seconds[0].parse::<i64>()?;
    let min = parts[parts.len() - 2].parse::<i64>()?;
    let hour = if parts.len() == 3 {
        parts[0].parse::<i64>()?
    } else {
        0
    };
    let fraction = seconds.get(1).copied().unwrap_or("");
    if hour < 0
        || min < 0
        || sec < 0
        || min >= 60
        || sec >= 60
        || fraction.len() > 3
        || !fraction.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(anyhow!("无效的时间码"));
    }
    let ms = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i64>()? * 10_i64.pow(3 - fraction.len() as u32)
    };
    hour.checked_mul(3600000)
        .and_then(|total| total.checked_add(min * 60000 + sec * 1000 + ms))
        .filter(|total| *total <= i32::MAX as i64 - 10)
        .ok_or_else(|| anyhow!("时间码超出范围"))
}

fn is_fast_audio_command(name: &str) -> bool {
    matches!(
        name,
        "audio/play/selection"
            | "audio/play/line"
            | "audio/play/current"
            | "audio/play/toggle"
            | "audio/play/selection/before"
            | "audio/play/selection/after"
            | "audio/play/selection/begin"
            | "audio/play/selection/end"
            | "audio/play/to_end"
            | "audio/stop"
    )
}

fn command_changes_catalog_without_revision(name: &str) -> bool {
    name.starts_with("audio/opt/")
        || name == "audio/karaoke"
        || name.starts_with("audio/view/")
        || name.starts_with("audio/open")
        || name == "audio/close"
        || name.starts_with("keyframe/")
        || name.starts_with("timecode/")
        || name.starts_with("video/open")
        || name == "video/close"
        || name.starts_with("video/aspect/")
        || name.starts_with("video/playback/rate/")
        || name.starts_with("recent/")
        || name.starts_with("subtitle/save")
        || name.starts_with("subtitle/open")
        || name == "subtitle/close"
        || name == "subtitle/new"
        || name.starts_with("am/reload")
        || name.starts_with("app/toggle/")
        || name.starts_with("app/theme/")
        || name.starts_with("video/tool/")
        || name == "video/show_overscan"
        || name == "app/language"
        || name.starts_with("subtitle/grid/")
        || name.starts_with("grid/tags/")
        || name == "grid/tag/cycle_hiding"
}

fn set_status(
    weak: &gpui_kit::WeakEntity<Workspace>,
    cx: &mut gpui_kit::AsyncApp,
    message: String,
) {
    if let Some(view) = weak.upgrade() {
        let _ = view.update(cx, |view, cx| {
            view.status = message;
            cx.notify();
        });
    }
}

async fn invoke_weak(
    bridge: &Bridge,
    weak: &gpui_kit::WeakEntity<Workspace>,
    cx: &mut gpui_kit::AsyncApp,
    payload: Value,
) -> bool {
    match bridge.call(payload).await {
        Ok(_) => match bridge.snapshot().await {
            Ok(snapshot) => {
                if let Some(view) = weak.upgrade() {
                    let _ = view.update(cx, |view, cx| {
                        view.status = "已同步当前项目".into();
                        view.apply_snapshot(snapshot, cx);
                    });
                }
                true
            }
            Err(error) => {
                set_status(weak, cx, format!("同步失败：{error}"));
                false
            }
        },
        Err(error) => {
            set_status(weak, cx, format!("操作失败：{error}"));
            false
        }
    }
}

struct HostExecutable(std::path::PathBuf);
impl gpui_kit::Global for HostExecutable {}

fn run(endpoint: String, token: String, host: HostExecutable) -> Result<()> {
    application()
        .with_assets(workspace_theme::StudioAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            cx.set_global(crate::page::SegmentBounds::default());
            cx.set_global(host);
            Theme::change(ThemeMode::Dark, None, cx);
            workspace_theme::apply(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bridge = Bridge::new(endpoint, token);
            if let Err(error) = open_workspace(cx, bridge, None) {
                eprintln!("Could not create GPUI window: {error:#}");
                cx.quit();
            }
            cx.activate(true);
        });
    Ok(())
}

fn main() -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        windows_taskbar::set_process_identity()?;
        if windows_taskbar::launch_host_if_needed()? {
            return Ok(());
        }
    }

    let mut endpoint = None;
    let mut token = None;
    let mut host = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--bridge") => endpoint = args.next().and_then(|s| s.into_string().ok()),
            Some("--token") => token = args.next().and_then(|s| s.into_string().ok()),
            Some("--host") => host = args.next().map(|s| HostExecutable(s.into())),
            _ => {}
        }
    }
    let endpoint =
        endpoint.context("missing --bridge endpoint; launch this prototype from Neo Aegisub")?;
    let token = token.context("missing --token; launch this prototype from Neo Aegisub")?;
    run(endpoint, token, host.context("missing --host executable")?)
}

#[cfg(test)]
#[test]
fn overlapping_refreshes_schedule_one_follow_up() {
    let mut refresh = RefreshState::default();
    assert!(refresh.request());
    assert!(!refresh.request());
    assert!(!refresh.request());
    assert!(refresh.finish());
    assert!(refresh.request());
    assert!(!refresh.finish());
    assert!(refresh.request());
}

#[cfg(test)]
mod draft_tests {
    use super::{ass_offset, escape_line_breaks};

    #[test]
    fn caret_after_multiline_paste_is_a_valid_ass_byte_offset() {
        let text = "甲\r\n乙\n丙";
        assert_eq!(ass_offset(text, "甲\r\n乙\n".len()), r"甲\N乙\N".len());
    }

    #[test]
    fn pasted_line_breaks_survive_ass_serialization() {
        let text = "甲\r\n乙\n丙\r丁\\N戊";
        assert_eq!(escape_line_breaks(text.into(), false), r"甲\N乙\N丙\N丁\N戊");
        assert_eq!(escape_line_breaks(text.into(), true), r"甲\n乙\n丙\n丁\N戊");
    }
}

#[cfg(test)]
mod drop_tests {
    use super::dropped_kind;
    use std::path::Path;

    #[test]
    fn classifies_dropped_files_like_the_open_dialogs() {
        assert_eq!(dropped_kind(Path::new("/tmp/a.ASS")), Some("subtitle"));
        assert_eq!(dropped_kind(Path::new("/tmp/a.srt")), Some("subtitle"));
        assert_eq!(dropped_kind(Path::new("/tmp/a.mkv")), Some("video"));
        assert_eq!(dropped_kind(Path::new("/tmp/a.flac")), Some("audio"));
        assert_eq!(dropped_kind(Path::new("/tmp/a.txt")), Some("timecodes"));
        assert_eq!(dropped_kind(Path::new("/tmp/a.png")), None);
        assert_eq!(dropped_kind(Path::new("/tmp/no-extension")), None);
    }
}

#[cfg(test)]
mod picture_tests {
    use super::{fitted_picture, transformed_picture};
    use gpui_kit::{Bounds, Pixels, point, px, size};

    fn area(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(width), px(height)),
        }
    }

    fn measure(bounds: Bounds<Pixels>) -> (f32, f32, f32, f32) {
        (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        )
    }

    #[test]
    fn fits_a_wide_area_by_height() {
        let (x, y, w, h) = measure(fitted_picture(area(1000., 600.), 4. / 3.));
        assert_eq!((x, y, w, h), (100., 0., 800., 600.));
    }

    #[test]
    fn fits_a_tall_area_by_width() {
        let (x, y, w, h) = measure(fitted_picture(area(400., 600.), 16. / 9.));
        assert_eq!((x, y, w), (0., 187.5, 400.));
        assert!((h - 225.).abs() < 0.01);
    }

    #[test]
    fn keeps_the_whole_area_when_the_aspect_matches() {
        let (x, y, w, h) = measure(fitted_picture(area(640., 360.), 16. / 9.));
        assert_eq!((x, y), (0., 0.));
        assert!((w - 640.).abs() < 0.01 && (h - 360.).abs() < 0.01);
    }

    #[test]
    fn falls_back_to_sixteen_by_nine_for_an_unusable_aspect() {
        for aspect in [0., -1.7, f32::NAN, f32::INFINITY] {
            let (_, _, w, h) = measure(fitted_picture(area(640., 360.), aspect));
            assert!(
                (w - 640.).abs() < 0.01 && (h - 360.).abs() < 0.01,
                "{aspect}"
            );
        }
    }

    #[test]
    fn stays_finite_in_an_empty_area() {
        let (x, y, w, h) = measure(fitted_picture(area(0., 0.), 16. / 9.));
        assert!(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite());
        assert!(w >= 1. && h > 0.);
    }

    #[test]
    fn bottom_alignment_survives_resizing_and_crops_only_the_top() {
        for (width, height) in [(1280., 240.), (1280., 720.), (640., 600.), (960., 320.)] {
            let mut bounds = area(width, height);
            bounds.origin = point(px(25.), px(50.));
            let aspect = 16. / 9.;
            let (zoom, pan) = super::bottom_width_transform(bounds, aspect);
            let (x, y, w, h) = measure(transformed_picture(bounds, aspect, zoom, pan));
            assert!((x - 25.).abs() < 0.01 && (w - width).abs() < 0.01);
            assert!((y + h - 50. - height).abs() < 0.01);
            assert!((h - width / aspect).abs() < 0.01);
        }
    }

    #[test]
    fn zoom_and_pan_transform_the_letterboxed_picture() {
        let picture = transformed_picture(area(1000., 600.), 4. / 3., 2., (0.1, -0.125));
        assert_eq!(measure(picture), (-200., -375., 1600., 1200.));
    }
}
