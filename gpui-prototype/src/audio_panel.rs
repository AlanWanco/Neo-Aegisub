use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, ElementExt, Selectable};
use gpui_kit::component::Sizable;
use gpui_kit::component::{
    Icon, StyledExt, Theme,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{
    Bounds, ContentMask, Context, Entity, IntoElement, MouseButton, ObjectFit, Pixels, Render,
    RenderImage, Styled, StyledImage, Window, canvas, div, fill, img, point, prelude::*, px,
    relative, rgb, size,
};
use image::{Frame, RgbaImage};
use serde::Deserialize;
use serde_json::json;

/// The four choices of Audio/Inactive Lines Display Mode, in host order.
const INACTIVE_LINE_MODES: [&str; 4] = ["不显示", "前一条", "前一条与后一条", "全部"];
/// The same choices squeezed onto the chip that opens the menu.
const INACTIVE_LINE_SHORT: [&str; 4] = ["无", "前一条", "前后", "全部"];

use crate::{Workspace, format_time};

#[derive(Clone, Debug, Deserialize)]
pub struct Syllable {
    pub text: String,
    pub start: i64,
    pub duration: i64,
    pub tag: String,
    pub characters: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AudioState {
    #[serde(default)]
    pub loaded: bool,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default)]
    pub render_revision: u64,
    #[serde(default)]
    pub snap_distance: i64,
    #[serde(default)]
    pub drag_sensitivity: i64,
    #[serde(default = "default_drag_timing")]
    pub drag_timing: bool,
    #[serde(default)]
    pub lock_scroll: bool,
    #[serde(default)]
    pub auto_focus: bool,
    #[serde(default)]
    pub cursor_time: bool,
    #[serde(default)]
    pub subtitle_text: bool,
    #[serde(default)]
    pub boundary_width: i64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub decoded_samples: i64,
    #[serde(default)]
    pub playing: bool,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub start: i64,
    #[serde(default)]
    pub end: i64,
    #[serde(default)]
    pub rate: f64,
    #[serde(default)]
    pub volume: i64,
    #[serde(default)]
    pub gain: i64,
    #[serde(default)]
    pub linked: bool,
    #[serde(default)]
    pub autocommit: bool,
    #[serde(default)]
    pub autonext: bool,
    #[serde(default)]
    pub autoscroll: bool,
    #[serde(default)]
    pub snap: bool,
    #[serde(default)]
    pub spectrum: bool,
    /// How many neighbouring lines the waveform draws around the active one;
    /// matches the four choices of Audio/Inactive Lines Display Mode.
    #[serde(default)]
    pub inactive_mode: i64,
    #[serde(default)]
    pub medusa: bool,
    #[serde(default)]
    pub karaoke: bool,
    #[serde(default)]
    pub pending_splits: bool,
    #[serde(default)]
    pub syllables: Vec<Syllable>,
    #[serde(default)]
    pub markers: Vec<AudioMarker>,
    #[serde(default)]
    pub ranges: Vec<AudioRange>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AudioRange {
    pub row: Option<usize>,
    pub start: i64,
    pub end: i64,
    pub selected: bool,
}

/// One vertical line on the audio display. The host sends the pen each marker
/// provider uses, so seconds ticks (dotted, dim) stay distinguishable from
/// keyframes, the play cursor and inactive line boundaries.
#[derive(Clone, Debug, Deserialize)]
pub struct AudioMarker {
    pub time: i64,
    #[serde(default)]
    pub colour: String,
    #[serde(default = "default_marker_width")]
    pub width: i32,
    #[serde(default)]
    pub dotted: bool,
}

fn default_marker_width() -> i32 {
    2
}

fn default_drag_timing() -> bool {
    true
}

impl AudioMarker {
    fn hsla(&self, fallback: gpui_kit::Hsla) -> gpui_kit::Hsla {
        let hex = self.colour.strip_prefix('#').unwrap_or(&self.colour);
        let digits = if hex.len() == 6 || hex.len() == 8 {
            u32::from_str_radix(hex, 16).ok()
        } else {
            None
        };
        match digits {
            Some(digits) if hex.len() == 6 => gpui_kit::rgba((digits << 8) | 0xff).into(),
            Some(digits) => gpui_kit::rgba(digits).into(),
            None => fallback,
        }
    }
}

#[derive(Deserialize)]
pub struct AudioImage {
    #[serde(flatten)]
    pub state: AudioState,
    #[serde(default)]
    pub view_start: f64,
    #[serde(default)]
    pub decode_until: i64,
    pub width: u32,
    pub height: u32,
    pub pixel_format: String,
    pub byte_length: usize,
}

/// Widest and tallest slice the host is asked to render, in pixels.
pub const TILE_MAX_WIDTH: i64 = 2048;
pub const TILE_MAX_HEIGHT: i64 = 512;

impl AudioImage {
    /// Checks the header against the binary contract and returns how many raw
    /// BGRA8 bytes follow the header line. A missing or inconsistent length is
    /// an error, never a silent zero.
    pub fn body_length(&self) -> Result<usize> {
        if self.pixel_format != "bgra8" {
            bail!("unsupported audio pixel format {}", self.pixel_format);
        }
        if i64::from(self.width) > TILE_MAX_WIDTH || i64::from(self.height) > TILE_MAX_HEIGHT {
            bail!(
                "audio image {}x{} exceeds {}x{}",
                self.width,
                self.height,
                TILE_MAX_WIDTH,
                TILE_MAX_HEIGHT
            );
        }
        let expected = self.width as usize * self.height as usize * 4;
        if self.byte_length != expected {
            bail!(
                "audio image byte length {} does not match {}x{}",
                self.byte_length,
                self.width,
                self.height
            );
        }
        Ok(expected)
    }

    /// Wraps the raw BGRA8 pixels as a GPUI render image without copying them.
    /// A zero-sized reply means there is no audio yet and yields `None`.
    pub fn into_render_image(self, pixels: Vec<u8>) -> Result<Option<Arc<RenderImage>>> {
        if pixels.is_empty() {
            return Ok(None);
        }
        let image = RgbaImage::from_raw(self.width, self.height, pixels)
            .context("audio pixels do not match their dimensions")?;
        Ok(Some(Arc::new(RenderImage::new([Frame::new(image)]))))
    }
}

/// A horizontal pan in progress. The ruler above the waveform and the
/// scrollbar below it move the same view window: `shaft` is zero for the
/// ruler, whose pixels map straight onto time, and is the thumb travel in
/// pixels for the scrollbar, whose pixels map onto the scrollable remainder.
#[derive(Clone, Copy)]
pub struct PanDrag {
    origin_x: f32,
    origin_start: i64,
    shaft: f32,
}

/// Identity of one cached waveform bitmap: every input the host's render
/// depends on, plus the slice of absolute time it covers. Slices sit on a fixed
/// time grid, so panning reuses them instead of invalidating the whole view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TileKey {
    pub epoch: u64,
    pub revision: u64,
    pub mode: &'static str,
    pub gain: i64,
    /// Length of the slice in milliseconds: the grid step.
    pub span: i64,
    /// Slice number, so `index * span` is where it starts.
    pub index: i64,
    /// Pixel height the host rendered the slice at. A bitmap taller or shorter
    /// than the track would be scaled by its own aspect ratio, so the track
    /// height is part of the identity instead of a fixed constant.
    pub height: i64,
    /// Raster width in pixels. A slice is rendered at the width it is drawn at,
    /// so a zoom that changes the on-screen width gets its own bitmap instead of
    /// a stretched neighbour.
    pub width: i64,
}

impl TileKey {
    pub fn start(&self) -> i64 {
        self.index.saturating_mul(self.span)
    }
}

/// One decoded slice, placed where the host actually started it. The render
/// rounds its start to its own pixel grid, which is a fraction of a pixel at
/// view scale but would leave a seam between neighbours if ignored.
pub struct AudioTile {
    pub key: TileKey,
    pub image: Arc<RenderImage>,
    pub start: i64,
    decode_until: i64,
}

/// Slices kept decoded at once. A tile is about a quarter of the viewport, so
/// this holds several screens of scrolling in both directions while staying in
/// the tens of megabytes of RGBA at worst.
pub const TILE_CACHE_LIMIT: usize = 48;
/// Rendering is serial on the host. Keep only one old viewport request ahead
/// of the newest viewport and leave playback/gesture requests room to run.
pub const TILE_INFLIGHT_LIMIT: usize = 1;

/// Interpolate between host samples, but stop extrapolating after a stalled
/// bridge. Repeated positions must not restart the clock on coarse backends.
struct PlaybackClock {
    epoch: u64,
    position: i64,
    duration: i64,
    rate: f64,
    playing: bool,
    anchored: Instant,
}

impl PlaybackClock {
    fn new(now: Instant) -> Self {
        Self {
            epoch: 0,
            position: 0,
            duration: 0,
            rate: 1.,
            playing: false,
            anchored: now,
        }
    }

    fn sync(&mut self, state: &AudioState, now: Instant) {
        let playing = state.loaded && state.playing;
        if self.epoch != state.epoch
            || self.playing != playing
            || self.position != state.position
            || self.rate != state.rate
        {
            self.anchored = now;
        }
        self.epoch = state.epoch;
        self.position = state.position;
        self.duration = state.duration;
        self.rate = state.rate;
        self.playing = playing;
    }

    fn position_at(&self, now: Instant) -> i64 {
        let elapsed = if self.playing {
            (now.saturating_duration_since(self.anchored)
                .min(Duration::from_millis(250))
                .as_secs_f64()
                * self.rate
                * 1000.)
                .round() as i64
        } else {
            0
        };
        self.position
            .saturating_add(elapsed)
            .clamp(0, self.duration.max(0))
    }
}

/// Pending mouse-down gesture queued while a previous audio RPC is in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioDragDown {
    pub ms: i64,
    pub right: bool,
    pub control: bool,
    pub alt: bool,
    pub snap_inverted: bool,
}

/// Local preview state mirroring `AudioTimingControllerDialogue` so clicks and
/// drags update the audio boundary on the very first frame without waiting for
/// the bridge round-trip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptimisticDrag {
    /// Dragging one boundary while the opposite boundary remains anchored.
    Anchor { anchor: i64 },
    /// Left-clicked away from both markers with `Audio/Drag Timing` enabled:
    /// the click jumps the start marker, and dragging creates a fresh range
    /// anchored at `down_ms`.
    StartThenFresh { down_ms: i64 },
    /// Alt-drag shifts both boundaries together by `ms - origin_ms`.
    Shift {
        origin_ms: i64,
        origin_start: i64,
        origin_end: i64,
        duration: i64,
    },
}

impl OptimisticDrag {
    pub fn begin(
        down: AudioDragDown,
        current_start: i64,
        current_end: i64,
        sensitivity: i64,
        duration: i64,
        drag_timing: bool,
        karaoke: bool,
    ) -> Option<(Self, (i64, i64))> {
        if karaoke {
            return None;
        }
        let duration = duration.max(0);
        let ms = down.ms.clamp(0, duration);
        if down.right {
            return Some((
                Self::Anchor {
                    anchor: current_start,
                },
                (current_start.min(ms), current_start.max(ms)),
            ));
        }
        if down.alt {
            return Some((
                Self::Shift {
                    origin_ms: ms,
                    origin_start: current_start,
                    origin_end: current_end,
                    duration,
                },
                (current_start, current_end),
            ));
        }
        let dist_l = (current_start - ms).abs();
        let dist_r = (current_end - ms).abs();
        if dist_l > sensitivity && dist_r > sensitivity {
            let preview = (ms.min(current_end), ms.max(current_end));
            let drag = if drag_timing {
                Self::StartThenFresh { down_ms: ms }
            } else {
                Self::Anchor {
                    anchor: current_end,
                }
            };
            return Some((drag, preview));
        }
        if dist_l <= dist_r {
            Some((
                Self::Anchor {
                    anchor: current_end,
                },
                (ms.min(current_end), ms.max(current_end)),
            ))
        } else {
            Some((
                Self::Anchor {
                    anchor: current_start,
                },
                (current_start, current_end),
            ))
        }
    }

    pub fn moved(self, ms: i64) -> (i64, i64) {
        match self {
            Self::Anchor { anchor } => (anchor.min(ms), anchor.max(ms)),
            Self::StartThenFresh { down_ms } => (down_ms.min(ms), down_ms.max(ms)),
            Self::Shift {
                origin_ms,
                origin_start,
                origin_end,
                duration,
            } => {
                let delta = ms - origin_ms;
                let start = (origin_start + delta).clamp(0, duration.max(0));
                let end = (origin_end + delta).clamp(0, duration.max(0));
                (start.min(end), start.max(end))
            }
        }
    }
}

// Reserve space only for handles that actually intersect the viewport.
fn cue_slot(start: f32, end: f32, width: f32) -> Option<(f32, f32, bool)> {
    if end <= 0. || start >= width || end <= start {
        return None;
    }
    let left = if start >= 0. { start + 8. } else { 0. };
    let right = if end <= width { end - 8. } else { width };
    (right - left >= 22.).then_some((left, right, start < 0. && end <= width))
}

#[derive(Default)]
struct CueMotion {
    target: Option<f32>,
    offset: f32,
    since: Option<Instant>,
}

impl CueMotion {
    fn position(&mut self, x: f32, now: Instant, immediate: bool) -> f32 {
        let old = self.target.replace(x).unwrap_or(x);
        let remaining = self.since.map_or(0., |start| {
            (1. - now.duration_since(start).as_secs_f32() / 0.15)
                .max(0.)
                .powi(3)
        });
        let current = old + self.offset * remaining;
        if immediate || (current - x).abs() < 0.5 {
            self.since = None;
            return x;
        }
        if old != x {
            self.offset = (current - x).clamp(-32., 32.);
            self.since = Some(now);
            return x + self.offset;
        }
        current
    }
}

struct WaveCue {
    id: i64,
    times: (i64, i64),
    label: Entity<CueLabel>,
    motion: CueMotion,
}

// The cursor ticks during playback and hover. Reuse the label's painted text
// until its content, clipping bounds or alignment changes.
struct CueLabel {
    style: gpui_kit::SharedString,
    actor: gpui_kit::SharedString,
    text: gpui_kit::SharedString,
    active: bool,
    available: f32,
    align_end: bool,
}

impl Render for CueLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let available = self.available;
        let has_actor = !self.actor.is_empty() && available >= 56.;
        let has_style = !self.style.is_empty() && available >= if has_actor { 104. } else { 56. };
        let actor_max = (available - 8.) * if has_style { 0.25 } else { 0.45 };
        let style_max = (available - 8.) * if has_actor { 0.36 } else { 0.45 };
        let metadata = |value: &gpui_kit::SharedString, limit| {
            div()
                .flex_shrink_0()
                .max_w(px(limit))
                .truncate()
                .text_color(rgb(if self.active { 0xaed5ff } else { 0xe5c78b }))
                .child(value.clone())
        };
        div()
            .w(px(available))
            .h_flex()
            .when(self.align_end, |row| row.justify_end())
            .child(
                div()
                    .max_w(px(available))
                    .min_w_0()
                    .h_flex()
                    .gap(px(4.))
                    .px(px(4.))
                    .overflow_hidden()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgb(if self.active { 0xffffff } else { 0xffe8b2 }))
                    .bg(gpui_kit::rgba(0x101519cc))
                    .rounded(px(3.))
                    .children(has_style.then(|| metadata(&self.style, style_max)))
                    .children(has_actor.then(|| metadata(&self.actor, actor_max)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(self.align_end, |text| text.text_ellipsis_start())
                            .child(self.text.clone()),
                    ),
            )
    }
}

/// Mounted beside the cached workspace, so playback cursor ticks, hover pointer
/// movement, and active boundary drags never invalidate the workspace subtree.
/// Bounds are measured by the waveform canvas in window coordinates.
pub struct AudioCursor {
    clock: PlaybackClock,
    bounds: Rc<RefCell<Bounds<Pixels>>>,
    visible: bool,
    loaded: bool,
    view_start: i64,
    span: i64,
    duration: i64,
    ink: gpui_kit::Hsla,
    start_color: gpui_kit::Hsla,
    end_color: gpui_kit::Hsla,
    boundary_width: f32,
    selection: Option<(i64, i64)>,
    drag_preview: Option<(i64, i64)>,
    dragging: bool,
    hover_x: Option<Pixels>,
    cursor_time: bool,
    cues: Vec<WaveCue>,
    cue_viewport: Option<(i64, i64, Pixels)>,
}

impl Render for AudioCursor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            return div().into_any_element();
        }
        let active_play = self.clock.playing;
        if active_play {
            window.request_animation_frame();
        }
        let position = self.clock.position_at(Instant::now());
        let bounds = self.bounds.clone();
        let loaded = self.loaded;
        let view_start = self.view_start;
        let span = self.span.max(1);
        let ink = self.ink;
        let start_color = self.start_color;
        let end_color = self.end_color;
        let boundary_width = self.boundary_width.max(1.);
        let selection = self.drag_preview.or(self.selection);
        let dragging = self.dragging;
        let hover_x = self.hover_x;
        let overlay_canvas = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let region = *bounds.borrow();
                let width = f32::from(region.size.width);
                let height = f32::from(region.size.height);
                if width <= 0. || height <= 0. {
                    return;
                }
                window.with_content_mask(Some(ContentMask { bounds: region }), |window| {
                    if loaded {
                        if let Some((sel_start, sel_end)) = selection {
                            if sel_end >= sel_start
                                && sel_end >= view_start
                                && sel_start <= view_start + span
                            {
                                let x_start = (sel_start - view_start) as f32 / span as f32 * width;
                                let x_end = (sel_end - view_start) as f32 / span as f32 * width;
                                let fill_left = x_start.clamp(0., width);
                                let fill_right = x_end.clamp(0., width);
                                if fill_right > fill_left {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(region.left() + px(fill_left), region.top()),
                                            size(px(fill_right - fill_left), region.size.height),
                                        ),
                                        gpui_kit::rgba(0x65b8ff3d),
                                    ));
                                }
                                let border_ink = gpui_kit::rgba(0x101418cc);
                                // Start boundary line and grab handle.
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(region.left() + px(x_start), region.top()),
                                        size(px(boundary_width), region.size.height),
                                    ),
                                    start_color,
                                ));
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            region.left() + px(x_start - 3.),
                                            region.top() + px(2.),
                                        ),
                                        size(px(9.), px(11.)),
                                    ),
                                    border_ink,
                                ));
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            region.left() + px(x_start - 2.),
                                            region.top() + px(3.),
                                        ),
                                        size(px(7.), px(9.)),
                                    ),
                                    start_color,
                                ));
                                // End boundary line and grab handle.
                                let end_line_x = (x_end - boundary_width).max(x_start);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(region.left() + px(end_line_x), region.top()),
                                        size(px(boundary_width), region.size.height),
                                    ),
                                    end_color,
                                ));
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            region.left() + px(x_end - 6.),
                                            region.top() + px(2.),
                                        ),
                                        size(px(9.), px(11.)),
                                    ),
                                    border_ink,
                                ));
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            region.left() + px(x_end - 5.),
                                            region.top() + px(3.),
                                        ),
                                        size(px(7.), px(9.)),
                                    ),
                                    end_color,
                                ));
                            }
                        }
                        if !dragging {
                            if let Some(hover_x) = hover_x {
                                let x = f32::from(hover_x - region.left()).clamp(0., width);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            region.left() + px(x.min((width - 1.).max(0.))),
                                            region.top(),
                                        ),
                                        size(px(1.), region.size.height),
                                    ),
                                    rgb(0xffffff),
                                ));
                            }
                        }
                    }
                    if active_play {
                        let fraction = ((position - view_start) as f32 / span as f32).clamp(0., 1.);
                        let x = (width * fraction).min((width - 2.).max(0.));
                        window.paint_quad(fill(
                            Bounds::new(
                                point(region.left() + px(x), region.top()),
                                size(px(2.), region.size.height),
                            ),
                            ink,
                        ));
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        let region = *self.bounds.borrow();
        let width = f32::from(region.size.width);
        let x = |ms: i64| (ms - view_start) as f32 / span as f32 * width;
        let now = Instant::now();
        let mut subtitles = div()
            .absolute()
            .left(region.left())
            .top(region.top() + px(3.))
            .w(region.size.width)
            .h(px(16.))
            .overflow_hidden();
        let mut has_subtitle = false;
        let viewport = (view_start, span, region.size.width);
        let moved = self.cue_viewport.replace(viewport) != Some(viewport);
        // Paint the active cue last so overlapping neighbours cannot hide it.
        for (index, cue) in self.cues.iter_mut().enumerate().rev() {
            let active = index == 0;
            let (start, end) = if active {
                selection.unwrap_or(cue.times)
            } else {
                cue.times
            };
            let Some((left, right, align_end)) = cue_slot(x(start), x(end), width) else {
                cue.motion = CueMotion::default();
                continue;
            };
            if region.size.height < px(20.) {
                break;
            }
            let available = right - left;
            let label = cue.label.read(cx);
            let flipped = label.align_end != align_end;
            if flipped || label.available != available {
                cue.label.update(cx, |label, cx| {
                    label.available = available;
                    label.align_end = align_end;
                    if flipped {
                        cx.notify();
                    }
                });
            }
            // Only interpolate a cue change within a stationary viewport.
            let pos = cue
                .motion
                .position(left, now, moved || dragging || align_end || flipped);
            if cue.motion.since.is_some() {
                window.request_animation_frame();
            }
            has_subtitle = true;
            subtitles = subtitles.child(
                div()
                    .absolute()
                    .left(px(left))
                    .w(px(available))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        cue.label.clone().cached(
                            gpui_kit::StyleRefinement::default()
                                .absolute()
                                .left(px(pos - left))
                                .w(px(available))
                                .h(px(16.)),
                        ),
                    ),
            );
        }
        let time_badge = if self.loaded && !self.dragging && self.cursor_time {
            self.hover_x.and_then(|hover_x| {
                let region = *self.bounds.borrow();
                let width = f32::from(region.size.width);
                if width <= 0. || region.size.height <= px(0.) {
                    return None;
                }
                let x = f32::from(hover_x - region.left()).clamp(0., width);
                let ms = (self.view_start + (span as f32 * (x / width)).round() as i64)
                    .clamp(0, self.duration.max(0));
                let text = format_time(ms);
                let label_width = (text.len() as f32 * 7. + 8.).min(width);
                Some(
                    div()
                        .absolute()
                        .top(if has_subtitle && region.size.height >= px(40.) {
                            region.bottom() - px(19.)
                        } else {
                            region.top() + px(2.)
                        })
                        .left(
                            region.left()
                                + px(
                                    (x - label_width / 2.).clamp(0., (width - label_width).max(0.))
                                ),
                        )
                        .w(px(label_width))
                        .text_center()
                        .whitespace_nowrap()
                        .font_family(Theme::global(cx).mono_font_family.clone())
                        .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                        .text_color(rgb(0xffffff))
                        .bg(gpui_kit::rgba(0x101519e6))
                        .rounded(px(3.))
                        .child(text),
                )
            })
        } else {
            None
        };
        div()
            .absolute()
            .inset_0()
            .child(overlay_canvas)
            .children(has_subtitle.then_some(subtitles))
            .children(time_badge)
            .into_any_element()
    }
}

const DEFAULT_SPAN: i64 = 12_000;
const ZOOM_STEP: f64 = 1.05;

fn zoom_label(span: i64) -> String {
    let percent = DEFAULT_SPAN as f64 * 100. / span as f64;
    let digits = if percent < 10. { 2 } else { 1 };
    let text = format!("{percent:.digits$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn zoom_span(text: &str) -> Option<i64> {
    let text = text.trim();
    let percent = text
        .strip_suffix('%')
        .unwrap_or(text)
        .trim()
        .parse::<f64>()
        .ok()?;
    (percent.is_finite() && percent > 0.)
        .then(|| (DEFAULT_SPAN as f64 * 100. / percent).round() as i64)
}

pub struct AudioPanel {
    toggle_scroll: gpui_kit::ScrollHandle,
    adjustments_open: bool,
    adjustments_height: Rc<std::cell::Cell<f32>>,
    zoom_editor: Option<(Entity<InputState>, gpui_kit::Subscription)>,
    pub mode: &'static str,
    pub view_start: i64,
    pub span: i64,
    pub gain: i64,
    /// Waveform bitmaps, each covering a fixed slice of absolute time. Panning
    /// reuses the ones already decoded instead of asking the host to redraw the
    /// whole view: one tile is a fraction of the viewport and a fraction of the
    /// cost, so a long recording scrolls without a full render per step.
    pub tiles: Vec<AudioTile>,
    /// Tiles whose render is already in flight, so a burst of mouse moves does
    /// not queue the same slice twice.
    pub tile_inflight: Vec<TileKey>,
    /// Last viewport acknowledged by the host, independent of cached bitmaps.
    pub marker_view: Option<(u64, i64, i64)>,
    pub marker_loading: bool,
    pub bounds: Rc<RefCell<Bounds<Pixels>>>,
    cursor: Option<Entity<AudioCursor>>,
    pub gesture: Option<u64>,
    /// Local pointer button is currently pressed inside the audio graph.
    pub pointer_down: bool,
    /// A `down` / `drag` / `up` bridge request is currently in flight.
    pub drag_inflight: bool,
    /// Latest mouse-down waiting for the in-flight gesture RPC to settle so
    /// rapid clicks are never dropped.
    pub queued_down: Option<AudioDragDown>,
    /// Latest drag timestamp waiting to be flushed to the host.
    pub pending_ms: Option<i64>,
    pub finish_drag: bool,
    pub drag_button: Option<MouseButton>,
    pub drag_moved: bool,
    pub drag_origin_x: Pixels,
    pub snap_inverted: bool,
    pub optimistic: Option<OptimisticDrag>,
    pub drag_preview: Option<(i64, i64)>,
    pub pan_drag: Option<PanDrag>,
    hover_x: Option<Pixels>,
}

impl AudioPanel {
    pub fn new() -> Self {
        Self {
            mode: "waveform",
            view_start: 0,
            span: DEFAULT_SPAN,
            toggle_scroll: gpui_kit::ScrollHandle::new(),
            adjustments_open: false,
            adjustments_height: Rc::new(std::cell::Cell::new(0.)),
            zoom_editor: None,
            gain: 800,
            tiles: Vec::new(),
            tile_inflight: Vec::new(),
            marker_view: None,
            marker_loading: false,
            bounds: Rc::new(RefCell::new(Bounds::default())),
            cursor: None,
            gesture: None,
            pointer_down: false,
            drag_inflight: false,
            queued_down: None,
            pending_ms: None,
            finish_drag: false,
            drag_button: None,
            drag_moved: false,
            drag_origin_x: px(0.),
            snap_inverted: false,
            optimistic: None,
            drag_preview: None,
            pan_drag: None,
            hover_x: None,
        }
    }

    pub fn with_cursor(cx: &mut Context<Workspace>) -> Self {
        let mut panel = Self::new();
        let bounds = panel.bounds.clone();
        panel.cursor = Some(cx.new(|_| AudioCursor {
            clock: PlaybackClock::new(Instant::now()),
            bounds,
            visible: false,
            loaded: false,
            view_start: panel.view_start,
            span: panel.span,
            duration: 0,
            ink: rgb(0xffffff).into(),
            start_color: rgb(0x7ec2ff).into(),
            end_color: rgb(0x7ec2ff).into(),
            boundary_width: 2.,
            selection: None,
            drag_preview: None,
            dragging: false,
            hover_x: None,
            cursor_time: false,
            cues: Vec::new(),
            cue_viewport: None,
        }));
        panel
    }

    pub fn cursor(&self) -> Option<Entity<AudioCursor>> {
        self.cursor.clone()
    }

    pub fn is_dragging_or_pending(&self) -> bool {
        self.pointer_down || self.drag_inflight || self.queued_down.is_some()
    }

    /// Current effective selection range, preferring the optimistic drag
    /// preview so rapid back-to-back clicks chain smoothly before host replies.
    pub fn effective_selection(&self, state: &AudioState) -> (i64, i64) {
        self.drag_preview.unwrap_or((state.start, state.end))
    }

    pub fn set_cursor_visible(&self, visible: bool, cx: &mut Context<Workspace>) {
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                if cursor.visible != visible {
                    cursor.visible = visible;
                    cx.notify();
                }
            });
        }
    }

    pub fn set_hover_x(&mut self, hover_x: Option<Pixels>, cx: &mut Context<Workspace>) {
        if self.hover_x == hover_x {
            return;
        }
        self.hover_x = hover_x;
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                if cursor.hover_x != hover_x {
                    cursor.hover_x = hover_x;
                    cx.notify();
                }
            });
        }
    }

    pub fn set_drag_overlay(
        &mut self,
        dragging: bool,
        preview: Option<(i64, i64)>,
        cx: &mut Context<Workspace>,
    ) {
        self.drag_preview = preview;
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                if cursor.dragging != dragging || cursor.drag_preview != preview {
                    cursor.dragging = dragging;
                    cursor.drag_preview = preview;
                    cx.notify();
                }
            });
        }
    }

    pub fn clear_drag_state(&mut self, cx: &mut Context<Workspace>) {
        self.pointer_down = false;
        self.drag_inflight = false;
        self.queued_down = None;
        self.pending_ms = None;
        self.finish_drag = false;
        self.drag_button = None;
        self.drag_moved = false;
        self.gesture = None;
        self.optimistic = None;
        self.set_drag_overlay(false, None, cx);
    }

    pub fn sync_viewport(&self, cx: &mut Context<Workspace>) {
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                if cursor.view_start != self.view_start || cursor.span != self.span {
                    cursor.view_start = self.view_start;
                    cursor.span = self.span;
                    cx.notify();
                }
            });
        }
    }

    pub fn sync_playback(&self, state: &AudioState, cx: &mut Context<Workspace>) {
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                let was_playing = cursor.clock.playing;
                let selection = if state.loaded {
                    Some((state.start, state.end))
                } else {
                    None
                };
                cursor.clock.sync(state, Instant::now());
                let changed = was_playing != cursor.clock.playing
                    || cursor.loaded != state.loaded
                    || cursor.duration != state.duration
                    || cursor.selection != selection
                    || cursor.cursor_time != state.cursor_time
                    || cursor.view_start != self.view_start
                    || cursor.span != self.span;
                if changed {
                    cursor.loaded = state.loaded;
                    cursor.duration = state.duration;
                    cursor.selection = selection;
                    cursor.cursor_time = state.cursor_time;
                    cursor.view_start = self.view_start;
                    cursor.span = self.span;
                    cx.notify();
                }
            });
        }
    }

    fn sync_overlay(
        &self,
        state: &AudioState,
        line: Option<&crate::Line>,
        lines: &[crate::Line],
        appearance: &crate::Appearance,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(cursor) = &self.cursor {
            cursor.update(cx, |cursor, cx| {
                let ink =
                    appearance.color("Colour/Audio Display/Play Cursor", rgb(0xffffff).into());
                let start_color = appearance.color(
                    "Colour/Audio Display/Line boundary Start",
                    rgb(0x7ec2ff).into(),
                );
                let end_color = appearance.color(
                    "Colour/Audio Display/Line boundary End",
                    rgb(0x7ec2ff).into(),
                );
                let boundary_width = state.boundary_width.max(1) as f32;
                let selection = if state.loaded {
                    Some((state.start, state.end))
                } else {
                    None
                };
                let mut count = 0;
                let mut text_changed = false;
                if let Some(active) = line.filter(|_| state.loaded && state.subtitle_text) {
                    let neighbours = state.ranges.iter().filter_map(|range| {
                        if range.selected
                            || range.end <= self.view_start
                            || range.start >= self.view_start + self.span
                        {
                            return None;
                        }
                        Some((lines.get(range.row?)?, (range.start, range.end)))
                    });
                    for (line, times) in
                        std::iter::once((active, (state.start, state.end))).chain(neighbours)
                    {
                        if let Some(cue) = cursor.cues.get_mut(count).filter(|c| c.id == line.id) {
                            if cue.times != times {
                                cue.times = times;
                                text_changed = true;
                            }
                            let label = cue.label.read(cx);
                            if label.text.as_ref() != line.text.as_str()
                                || label.style.as_ref() != line.style.trim()
                                || label.actor.as_ref() != line.actor.trim()
                            {
                                cue.label.update(cx, |label, cx| {
                                    if label.text.as_ref() != line.text.as_str() {
                                        label.text = line.text.clone().into();
                                    }
                                    if label.style.as_ref() != line.style.trim() {
                                        label.style = line.style.trim().to_owned().into();
                                    }
                                    if label.actor.as_ref() != line.actor.trim() {
                                        label.actor = line.actor.trim().to_owned().into();
                                    }
                                    cx.notify();
                                });
                                text_changed = true;
                            }
                        } else {
                            let mut cue = WaveCue {
                                id: line.id,
                                times,
                                label: cx.new(|_| CueLabel {
                                    style: line.style.trim().to_owned().into(),
                                    actor: line.actor.trim().to_owned().into(),
                                    text: line.text.clone().into(),
                                    active: count == 0,
                                    available: 0.,
                                    align_end: false,
                                }),
                                motion: CueMotion::default(),
                            };
                            if let Some(slot) = cursor.cues.get_mut(count) {
                                if count == 0 {
                                    cue.motion = std::mem::take(&mut slot.motion);
                                }
                                *slot = cue;
                            } else {
                                cursor.cues.push(cue);
                            }
                            text_changed = true;
                        }
                        count += 1;
                    }
                }
                text_changed |= cursor.cues.len() != count;
                cursor.cues.truncate(count);
                if cursor.view_start != self.view_start
                    || cursor.span != self.span
                    || cursor.loaded != state.loaded
                    || cursor.duration != state.duration
                    || cursor.ink != ink
                    || cursor.start_color != start_color
                    || cursor.end_color != end_color
                    || (cursor.boundary_width - boundary_width).abs() > f32::EPSILON
                    || cursor.selection != selection
                    || cursor.cursor_time != state.cursor_time
                    || text_changed
                {
                    cursor.view_start = self.view_start;
                    cursor.span = self.span;
                    cursor.loaded = state.loaded;
                    cursor.duration = state.duration;
                    cursor.ink = ink;
                    cursor.start_color = start_color;
                    cursor.end_color = end_color;
                    cursor.boundary_width = boundary_width;
                    cursor.selection = selection;
                    cursor.cursor_time = state.cursor_time;
                    cx.notify();
                }
            });
        }
    }
    /// Length of one slice: a quarter of the viewport, snapped to a 1-2-5 step
    /// so the grid stays put across small zoom changes instead of sliding with
    /// every wheel tick and throwing the cache away.
    pub fn tile_span(&self) -> i64 {
        let quarter = (self.span / 4).max(50);
        let mut scale = 1;
        while scale * 10 <= quarter {
            scale *= 10;
        }
        for step in [1, 2, 5] {
            if step * scale >= quarter {
                return step * scale;
            }
        }
        scale * 10
    }

    pub fn tile_key(
        &self,
        index: i64,
        epoch: u64,
        revision: u64,
        height: i64,
        width: i64,
    ) -> TileKey {
        TileKey {
            epoch,
            revision,
            mode: self.mode,
            gain: self.gain,
            span: self.tile_span(),
            index,
            height,
            width,
        }
    }

    /// Slices the view shows, plus one either side so a small pan is already
    /// decoded by the time the gesture starts. Clamped to the media: a slice
    /// before zero or past the end would only render silence.
    pub fn wanted_tiles(
        &self,
        epoch: u64,
        revision: u64,
        duration: i64,
        height: i64,
        track_width: f32,
    ) -> Vec<TileKey> {
        let span = self.tile_span();
        // The last slice starts before the final sample, not at the end.
        let media_last = (duration.max(1) - 1).div_euclid(span).max(0);
        let first = (self.view_start.div_euclid(span) - 1).max(0);
        let last = ((self.view_start + self.span).div_euclid(span) + 1)
            .min(media_last)
            .max(first);
        let width = raster_width(track_width, span, self.span);
        (first..=last)
            .map(|index| self.tile_key(index, epoch, revision, height, width))
            .collect()
    }

    pub fn needs_tile(&self, key: &TileKey, decoded_samples: i64) -> bool {
        self.tiles
            .iter()
            .find(|tile| tile.key == *key)
            .is_none_or(|tile| tile.decode_until > 0 && decoded_samples >= tile.decode_until)
    }

    /// Keeps a freshly rendered slice and, once the cache is over its limit,
    /// drops the least useful bitmaps first: stale generations, then the slices
    /// furthest from what is on screen.
    pub fn store_tile(
        &mut self,
        key: TileKey,
        start: i64,
        decode_until: i64,
        image: Arc<RenderImage>,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(slot) = self.tiles.iter_mut().find(|tile| tile.key == key) {
            let old = std::mem::replace(&mut slot.image, image);
            slot.start = start;
            slot.decode_until = decode_until;
            cx.drop_image(old, None);
            return;
        }
        self.tiles.push(AudioTile {
            key,
            image,
            start,
            decode_until,
        });
        let center = self.view_start + self.span / 2;
        while self.tiles.len() > TILE_CACHE_LIMIT {
            let worst = self
                .tiles
                .iter()
                .enumerate()
                .max_by_key(|(_, tile)| {
                    let cached = &tile.key;
                    let stale = cached.epoch != key.epoch
                        || cached.revision != key.revision
                        || cached.mode != key.mode
                        || cached.gain != key.gain
                        || cached.span != key.span
                        || cached.height != key.height
                        || cached.width != key.width;
                    let distance = (tile.start + cached.span / 2 - center).abs();
                    (stale, distance)
                })
                .map(|(index, _)| index);
            let Some(index) = worst else { break };
            let dropped = self.tiles.remove(index);
            cx.drop_image(dropped.image, None);
        }
    }

    /// Drops every cached slice, for when the audio itself is replaced.
    pub fn clear_tiles(&mut self, cx: &mut Context<Workspace>) {
        for tile in self.tiles.drain(..) {
            cx.drop_image(tile.image, None);
        }
        self.tile_inflight.clear();
    }

    pub fn time_at(&self, x: Pixels, state: &AudioState) -> i64 {
        let bounds = *self.bounds.borrow();
        let fraction =
            (f32::from(x - bounds.left()) / f32::from(bounds.size.width).max(1.)).clamp(0., 1.);
        (self.view_start + (self.span as f32 * fraction).round() as i64)
            .clamp(0, state.duration.max(0))
    }

    fn zoom_at(&mut self, span: i64, fraction: f64, duration: i64) {
        let span = span.clamp(250, 600000);
        if span == self.span {
            return;
        }
        let anchor = self.view_start as f64 + self.span as f64 * fraction;
        self.view_start =
            ((anchor - span as f64 * fraction).round() as i64).clamp(0, (duration - span).max(0));
        self.span = span;
    }

    fn zoom_steps(&mut self, steps: f64, fraction: f64, duration: i64) {
        let span = (self.span as f64 * ZOOM_STEP.powf(-steps)).round() as i64;
        self.zoom_at(span, fraction, duration);
    }

    fn scroll_wheel(
        &mut self,
        delta: gpui_kit::ScrollDelta,
        control: bool,
        fraction: f64,
        duration: i64,
    ) {
        let (x, y) = match delta {
            gpui_kit::ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
            gpui_kit::ScrollDelta::Lines(delta) => (delta.x * 40., delta.y * 40.),
        };
        if !control {
            // Horizontal gestures never zoom, matching the native audio display.
            if x.abs() <= y.abs() {
                // Windows multiplies each notch by the system scroll line count.
                let steps = (f64::from(y) / 40.).clamp(-1., 1.);
                self.zoom_steps(steps, fraction, duration);
            }
        } else {
            let delta = if x.abs() > y.abs() { x } else { y };
            let width = f32::from(self.bounds.borrow().size.width).max(1.);
            let shift = (f64::from(delta) / f64::from(width) * self.span as f64).round() as i64;
            self.view_start = (self.view_start - shift).clamp(0, (duration - self.span).max(0));
        }
    }

    pub(super) fn follow_selection(&mut self, state: &AudioState) {
        if !state.loaded || !state.autoscroll {
            return;
        }
        let margin = self.span / 20;
        // For cues wider than the viewport, keep the start boundary accessible.
        let visible_length = (state.end - state.start).clamp(0, self.span - 2 * margin);
        if state.start >= self.view_start
            && state.start + visible_length <= self.view_start + self.span - margin
        {
            return;
        }
        self.view_start = (state.start - (self.span - visible_length) / 2)
            .clamp(0, (state.duration - self.span).max(0));
    }

    pub fn follow_time(&mut self, state: &AudioState, time_ms: i64) -> bool {
        if !state.loaded {
            return false;
        }
        let edge = self.span / 20;
        let start = self.view_start;
        if time_ms < start + edge {
            self.view_start = time_ms - edge;
        } else if time_ms > start + self.span - edge {
            self.view_start = time_ms - self.span + edge;
        }
        self.view_start = self
            .view_start
            .clamp(0, (state.duration - self.span).max(0));
        self.view_start != start
    }

    pub fn follow_playback(&mut self, state: &AudioState) -> bool {
        if !state.playing || !state.lock_scroll {
            return false;
        }
        self.follow_time(state, state.position)
    }

    /// Moves the view window from a cursor position while a pan is active.
    /// The ruler and the scrollbar differ only in how many milliseconds one
    /// pixel of travel is worth.
    fn pan_to(&mut self, x: f32, width: f32, duration: i64) {
        let Some(drag) = self.pan_drag else {
            return;
        };
        let delta = if drag.shaft > 1. {
            (x - drag.origin_x) / drag.shaft * (duration - self.span).max(0) as f32
        } else {
            -(x - drag.origin_x) / width.max(1.) * self.span as f32
        };
        self.view_start =
            (drag.origin_start + delta.round() as i64).clamp(0, (duration - self.span).max(0));
    }

    fn zoom_control(&self, loaded: bool, cx: &mut Context<Workspace>) -> impl IntoElement {
        let slot = div().w(px(72.)).flex_shrink_0();
        if let Some((input, _)) = &self.zoom_editor {
            return slot.child(
                div()
                    .id("audio-zoom-edit")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(input).small().aria_label("波形时间轴缩放百分比")),
            );
        }
        slot.child(
            Button::new("audio-zoom-percent")
                .small()
                .w_full()
                .label(format!("{}%", zoom_label(self.span)))
                .tooltip("点击输入时间轴缩放比例（2%–4800%），100% 显示 12 秒")
                .disabled(!loaded)
                .on_click(cx.listener(|view, _, window, cx| {
                    let initial = zoom_label(view.audio.span);
                    let input =
                        cx.new(|cx| InputState::new(window, cx).default_value(initial.clone()));
                    let events = cx.subscribe_in(
                        &input,
                        window,
                        move |view, input, event: &InputEvent, window, cx| {
                            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                                return;
                            }
                            let text = input.read(cx).value();
                            view.audio.zoom_editor = None;
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                view.claim_key_focus(crate::KeyFocus::Audio, window, cx);
                            }
                            if view.snapshot.audio.loaded
                                && text.as_ref() != initial
                                && let Some(span) = zoom_span(&text)
                            {
                                view.audio.zoom_at(span, 0.5, view.snapshot.audio.duration);
                                view.audio.sync_viewport(cx);
                                view.refresh_audio(cx);
                            }
                            cx.notify();
                        },
                    );
                    input.update(cx, |state, cx| {
                        state.focus(window, cx);
                        state.select_all(window, cx);
                    });
                    view.audio.zoom_editor = Some((input, events));
                    cx.notify();
                })),
        )
    }

    pub fn render_compact(
        &self,
        snapshot: &crate::Snapshot,
        height: f32,
        focused: bool,
        line: Option<&crate::Line>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> impl IntoElement {
        let progress = gpui_kit::base::transition(
            "audio-adjustments",
            if self.adjustments_open { 1. } else { 0. },
            gpui_kit::base::Transition::new(Duration::from_millis(220)), window, cx,
        );
        let state = &snapshot.audio;
        let video = snapshot.video;
        let appearance = &snapshot.appearance;
        let step = |id: &'static str, icon| {
            Button::new(id)
                .rounded(px(999.))
                .small()
                .px(px(7.))
                .py(px(3.))
                .child(Icon::new(icon).size(px(15.)))
        };
        let transport = div()
            .h_flex()
            .gap_1()
            .flex_shrink_0()
            .child(
                Button::new("audio-play-line")
                    .child(Icon::new(IconName::Play).size(px(15.)))
                    .rounded(px(999.))
                    .small()
                    .px(px(9.))
                    .py(px(3.))
                    .accessibility_label("播放当前条音频")
                    .tooltip("播放当前条音频")
                    .disabled(!state.loaded)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"audio/play/line"}), cx);
                    })),
            )
            .child(
                Button::new("audio-pause")
                    .child(Icon::new(IconName::Pause).size(px(15.)))
                    .rounded(px(999.))
                    .small()
                    .px(px(9.))
                    .py(px(3.))
                    .accessibility_label("暂停音频播放")
                    .tooltip("暂停播放；播放按钮从当前条起点重播")
                    .disabled(!state.playing)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"audio/stop"}), cx);
                    })),
            );
        let mode_seg = crate::page::segmented(
            cx,
            [
                ("waveform", "波形", self.mode == "waveform", false),
                ("spectrum", "频谱", self.mode == "spectrum", false),
            ]
            .into_iter()
            .map(|(id, label, selected, disabled)| {
                (format!("audio-mode-{id}"), label, selected, disabled)
            })
            .collect(),
            |view, index, _, cx| {
                let mode = if index == 0 { "waveform" } else { "spectrum" };
                view.audio.mode = mode;
                if view.snapshot.audio.spectrum != (mode == "spectrum") {
                    view.invoke(json!({"op":"command", "name":"audio/opt/spectrum"}), cx);
                }
                view.refresh_audio(cx);
                cx.notify();
            },
        );
        let mut controls = div().h_flex().flex_shrink_0().gap_1p5().items_center();
        for (id, label, command, active, tip) in [
            (
                "audio-auto-commit",
                "自动",
                "audio/opt/autocommit",
                state.autocommit,
                "自动提交：改动时间后立即写入字幕",
            ),
            (
                "audio-auto-next",
                "前进",
                "audio/opt/autonext",
                state.autonext,
                "提交后前进：提交一行后自动选中下一行",
            ),
            (
                "audio-auto-scroll",
                "跟随",
                "audio/opt/autoscroll",
                state.autoscroll,
                "跟随当前句：波形随播放自动滚动",
            ),
        ] {
            let chip =
                crate::page::toggle_chip(cx, id, label, active, false).on_click(cx.listener(
                    move |view, _, _, cx| view.invoke(json!({"op":"command", "name":command}), cx),
                ));
            controls = controls.child(crate::page::with_tooltip(chip, tip));
        }
        controls = controls.child(crate::page::with_tooltip(
            crate::page::toggle_chip(cx, "audio-snap", "吸附", state.snap, false).on_click(
                cx.listener(|view, _, _, cx| {
                    view.audio_action_fast(
                        json!({"op":"audio_action", "action":"snap", "enabled":!view.snapshot.audio.snap}),
                        cx,
                    )
                }),
            ),
            "吸附：拖动边界时贴到关键帧和音频峰值",
        ));
        // "OK" read as an acknowledgement button; it is the karaoke timing mode.
        controls = controls.child(crate::page::with_tooltip(
            crate::page::toggle_chip(
                cx,
                "audio-karaoke-mode",
                "卡拉OK",
                state.karaoke,
                !state.loaded,
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.invoke(json!({"op":"command", "name":"audio/karaoke"}), cx)
            })),
            "卡拉 OK 模式：按音节切分时间",
        ));
        controls = controls.child(crate::page::with_tooltip(
            crate::page::toggle_chip(cx, "audio-medusa", "美杜莎", state.medusa, false).on_click(
                cx.listener(|view, _, _, cx| {
                    // Medusa mode swaps the global timing hotkeys for the
                    // audio-editing ones; the app command owns that option.
                    view.invoke(
                        json!({"op":"command", "name":"app/toggle/global_hotkeys"}),
                        cx,
                    )
                }),
            ),
            "美杜莎模式：把全局时间热键换成音频编辑热键",
        ));
        let scroll = self.toggle_scroll.clone();
        let surface = crate::workspace_theme::Palette::current(cx).surface;
        let toggles = div().relative().flex_1().min_w_0().h(px(30.))
            .child(div().id("audio-toggle-scroll").size_full().h_flex().overflow_x_scroll()
                .track_scroll(&scroll).child(controls))
            .child(canvas(|_, _, _| (), move |bounds, _, window, _| {
                let offset = -scroll.offset().x;
                let remaining = scroll.max_offset().x - offset;
                for (left, hidden) in [(true, offset), (false, remaining)] {
                    if hidden <= px(0.) { continue; }
                    let width = hidden.min(px(18.)).min(bounds.size.width / 2.);
                    let x = if left { bounds.left() } else { bounds.right() - width };
                    let fade = gpui_kit::linear_gradient(
                        if left { 90. } else { 270. },
                        gpui_kit::linear_color_stop(surface, 0.),
                        gpui_kit::linear_color_stop(surface.opacity(0.), 1.),
                    );
                    window.paint_quad(fill(Bounds::new(point(x, bounds.top()), size(width, bounds.size.height)), fade));
                }
            }).absolute().inset_0().size_full());
        let mut controls = div().h_flex().w_full().gap_1p5().items_center().flex_shrink_0()
            .child(div().h_flex().flex_shrink_0().gap_1().child(transport).child(mode_seg))
            .child(toggles)
            .child(Button::new("audio-hotkeys")
                .child(Icon::new(IconName::Keyboard).size(px(15.)))
                .rounded(px(999.))
                .small()
                .px(px(9.))
                .py(px(3.))
                .accessibility_label("音频快捷键设置")
                .tooltip("打开快捷键设置并筛选音频相关绑定")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.open_tool(crate::Panel::Hotkeys, cx, |view, cx| {
                        view.hotkeys.pending_search = Some("audio".into());
                        cx.notify();
                    });
                })),
        );
        // Display range around the active line: it used to exist only as
        // Audio/Inactive Lines Display Mode in the preferences page, so the
        // waveform itself offered no control over what it draws around the
        // line being timed.
        let inactive = usize::try_from(state.inactive_mode.clamp(0, 3)).unwrap_or(0);
        controls = controls.child({
            let weak = cx.weak_entity();
            Button::new("audio-inactive-lines")
                .rounded(gpui_kit::px(999.))
                .small()
                .px(gpui_kit::px(11.))
                .py(gpui_kit::px(3.))
                .disabled(!state.loaded)
                .tooltip("在波形上显示当前字幕前一条、后一条或全部字幕的范围")
                .accessibility_label(format!("前后范围：{}", INACTIVE_LINE_SHORT[inactive]))
                .child(Icon::new(IconName::Rows3).size(px(15.)))
                .child(INACTIVE_LINE_SHORT[inactive])
                .child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(14.))
                        .text_color(Theme::global(cx).muted_foreground),
                )
                .dropdown_menu(move |mut menu, _, _| {
                    for (index, label) in INACTIVE_LINE_MODES.iter().enumerate() {
                        let weak = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(*label)
                                .checked(index == inactive)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.invoke(
                                            json!({
                                                "op": "preferences",
                                                "action": "apply",
                                                "fields": {"Audio/Inactive Lines Display Mode": index.to_string()},
                                            }),
                                            cx,
                                        );
                                    });
                                }),
                        );
                    }
                    menu
                })
        });
        let bounds = self.bounds.clone();
        let workspace = cx.weak_entity();
        // The rendered waveform image is drawn for a dark display, so keep the
        // dark track once audio exists and follow the theme while it is empty.
        let graph_bg: gpui_kit::Hsla = if state.loaded {
            rgb(0x101519).into()
        } else {
            Theme::global(cx).muted
        };
        let mut graph = div()
            .id("audio-graph")
            .relative()
            .w_full()
            .h(px(height))
            .min_h(px(28.))
            .rounded(gpui_kit::px(crate::workspace_theme::RADIUS_MD))
            .bg(graph_bg)
            .overflow_hidden()
            .child(
                canvas(
                    move |region, _, cx| {
                        let previous = bounds.replace(region);
                        if previous.size != region.size {
                            cx.defer(move |cx| {
                                let _ = workspace.update(cx, |view, cx| {
                                    view.refresh_audio(cx);
                                    cx.notify();
                                });
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let width = f32::from(self.bounds.borrow().size.width).max(1.);
        self.sync_overlay(state, line, &snapshot.lines, appearance, cx);
        // The container's measured height is what the host was asked to render
        // for, so slices are matched against it rather than against the height
        // the layout requested: flex compression can make the two differ, and
        // using the requested one would leave the track permanently blank.
        let measured_height = f32::from(self.bounds.borrow().size.height);
        // Every cached slice is drawn over the time range it was rendered for,
        // so panning and zooming stay in step with the gesture instead of
        // freezing on the previous render until a new whole view lands. Slices
        // are independent, so a missing one costs a quarter of the view for a
        // few milliseconds rather than a blank waveform.
        let (epoch, revision) = (state.epoch, state.render_revision);
        let tile_span = self.tile_span();
        let track_height = track_pixels(if measured_height > 0.5 {
            measured_height
        } else {
            height
        });
        let container_height = if measured_height > 0.5 {
            measured_height
        } else {
            height
        };
        let (tiles, mode, gain, view_span) = (&self.tiles, self.mode, self.gain, self.span);
        let mut drawn = false;
        // Exact slices first; a slice rendered for another height is only a
        // stand-in while a resize settles, so it never hides a matching one.
        for exact in [true, false] {
            if drawn {
                break;
            }
            for tile in tiles {
                let key = tile.key;
                if key.epoch != epoch
                    || key.revision != revision
                    || key.mode != mode
                    || key.gain != gain
                    || key.span != tile_span
                    || (key.height == track_height
                        && key.width == raster_width(width, key.span, view_span))
                        != exact
                {
                    continue;
                }
                if tile.start + key.span <= self.view_start
                    || tile.start >= self.view_start + view_span
                {
                    continue;
                }
                drawn = true;
                // The slice lands on the container's own rect: 1:1 when the host
                // could render at its height, and scaled when the track is
                // squeezed below the host's smallest renderable height or while a
                // resize has not landed yet, so the whole frequency range stays
                // visible instead of being clipped or blanked.
                let layer_height = if exact && key.height as f32 <= container_height {
                    key.height as f32
                } else {
                    container_height
                };
                graph = graph.child(audio_image_layer(
                    tile.image.clone(),
                    tile.start,
                    key.span,
                    self.view_start,
                    view_span,
                    width,
                    layer_height,
                ));
            }
        }
        if !drawn {
            graph = graph.child(
                div()
                    .p_4()
                    .text_color(Theme::global(cx).muted_foreground)
                    .child(if state.loaded {
                        "正在生成音频画面…"
                    } else {
                        "载入音频后显示波形；视频有音轨时可从视频载入"
                    }),
            );
        }
        // Markers first: the selection borders and grab handles have to stay on
        // top of them, otherwise the pale lines cross the red and blue handles
        // and nothing reads as draggable.
        let inactive_line = appearance.color(
            "Colour/Audio Display/Line Boundary Inactive Line",
            gpui_kit::rgba(0xe5c78bff).into(),
        );
        for range in &state.ranges {
            if range.end <= self.view_start || range.start >= self.view_start + self.span {
                continue;
            }
            let left = ((range.start - self.view_start) as f32 / self.span as f32).clamp(0., 1.);
            let right = ((range.end - self.view_start) as f32 / self.span as f32).clamp(0., 1.);
            // The bands sit behind the green waveform, so their alpha has to
            // read against the brightest part of the image: anything under ~18%
            // disappears into the peaks, leaving only the edge borders visible.
            let fill = if range.selected {
                gpui_kit::rgba(0x65b8ff3d)
            } else {
                gpui_kit::rgba(0xe5c78b3d)
            };
            let mut band = div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(width * left))
                .w(px(width * (right - left)))
                .bg(fill)
                .border_color(inactive_line);
            if range.start >= self.view_start {
                band = band.border_l(px(state.boundary_width.max(1) as f32));
            }
            if range.end <= self.view_start + self.span {
                band = band.border_r(px(state.boundary_width.max(1) as f32));
            }
            graph = graph.child(band);
        }
        for marker in &state.markers {
            if marker.time < self.view_start || marker.time > self.view_start + self.span {
                continue;
            }
            let left = (marker.time - self.view_start) as f32 / self.span as f32 * width;
            let mut line = div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(left))
                .w(px(marker.width.max(1) as f32))
                .bg(marker.hsla(inactive_line));
            if marker.dotted {
                line = line.opacity(0.55);
            }
            graph = graph.child(line);
        }
        // Active selection band/handles and the hover crosshair live on
        // `AudioCursor` above the cached workspace, so moving the mouse or
        // dragging boundaries never invalidates `Workspace::render`.
        let graph = graph
            .on_scroll_wheel(
                cx.listener(|view, event: &gpui_kit::ScrollWheelEvent, window, cx| {
                    if !view.snapshot.audio.loaded || view.audio.pointer_down {
                        return;
                    }
                    let bounds = *view.audio.bounds.borrow();
                    let fraction = (f64::from(f32::from(event.position.x - bounds.left()))
                        / f64::from(f32::from(bounds.size.width).max(1.)))
                    .clamp(0., 1.);
                    if view.audio.zoom_editor.is_some() {
                        view.audio.zoom_editor = None;
                        view.claim_key_focus(crate::KeyFocus::Audio, window, cx);
                    }
                    view.audio.scroll_wheel(
                        event.delta,
                        event.modifiers.control,
                        fraction,
                        view.snapshot.audio.duration,
                    );
                    view.audio.sync_viewport(cx);
                    view.refresh_audio(cx);
                    cx.notify();
                }),
            )
            .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                if *hovered && view.snapshot.audio.loaded && view.snapshot.audio.auto_focus {
                    view.claim_key_focus(crate::KeyFocus::Audio, window, cx);
                }
                if !*hovered {
                    view.audio.set_hover_x(None, cx);
                }
            }))
            .on_any_mouse_down(
                cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                    if !view.snapshot.audio.loaded
                        || !matches!(event.button, MouseButton::Left | MouseButton::Right)
                    {
                        return;
                    }
                    let focus_changed = view.key_focus != crate::KeyFocus::Audio;
                    view.key_focus = crate::KeyFocus::Audio;
                    view.last_media_focus = crate::MediaFocus::Audio;
                    if focus_changed && view.subtitle_follow_playback {
                        view.follow_subtitle_playback(true, cx);
                    }
                    view.focus_handle.focus(window, cx);
                    view.audio.set_hover_x(None, cx);
                    view.audio.drag_button = Some(event.button);
                    view.audio.drag_origin_x = event.position.x;
                    let ms = view.audio.time_at(event.position.x, &view.snapshot.audio);
                    view.begin_audio_drag(
                        AudioDragDown {
                            ms,
                            right: event.button == MouseButton::Right,
                            control: event.modifiers.control || event.modifiers.platform,
                            alt: event.modifiers.alt,
                            snap_inverted: event.modifiers.shift,
                        },
                        cx,
                    );
                    if focus_changed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    if !view.snapshot.audio.loaded {
                        return;
                    }
                    if !view.audio.pointer_down {
                        view.audio.set_hover_x(Some(event.position.x), cx);
                        return;
                    }
                    if event.pressed_button != view.audio.drag_button {
                        if let Some(button) = view.audio.drag_button {
                            view.end_audio_drag(
                                button,
                                event.position.x,
                                event.modifiers.shift,
                                cx,
                            );
                        }
                        return;
                    }
                    view.move_audio_drag(event.position.x, event.modifiers.shift, cx);
                }),
            )
            .capture_any_mouse_up(cx.listener(|view, event: &gpui_kit::MouseUpEvent, _, cx| {
                view.end_audio_drag(event.button, event.position.x, event.modifiers.shift, cx);
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, event: &gpui_kit::MouseUpEvent, _, cx| {
                    view.end_audio_drag(
                        MouseButton::Left,
                        event.position.x,
                        event.modifiers.shift,
                        cx,
                    );
                }),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|view, event: &gpui_kit::MouseUpEvent, _, cx| {
                    view.end_audio_drag(
                        MouseButton::Right,
                        event.position.x,
                        event.modifiers.shift,
                        cx,
                    );
                }),
            );
        let mut karaoke = div().v_flex().gap_2().flex_shrink_0();
        if state.karaoke {
            let mut syllables = div().flex().flex_wrap().gap_2();
            for (index, syllable) in state.syllables.iter().enumerate() {
                let mut cell = div()
                    .v_flex()
                    .p_2()
                    .border_1()
                    .border_color(Theme::global(cx).border)
                    .gap_1()
                    .child(div().text_sm().child(syllable.text.clone()))
                    .child(div().text_xs().child(format!(
                        "{} · {} ms · {}",
                        format_time(syllable.start),
                        syllable.duration,
                        syllable.tag
                    )));
                let mut splits = div().h_flex().gap_1();
                for character in 1..syllable.characters {
                    splits = splits.child(Button::new(format!("split-{index}-{character}")).icon(IconName::Scissors).rounded(gpui_kit::px(999.)).small().px(gpui_kit::px(13.)).py(gpui_kit::px(3.)).label(format!("{character}｜"))
                        .on_click(cx.listener(move |view, _, _, cx| view.invoke(json!({"op":"audio_action", "action":"karaoke_split", "syllable":index, "character":character}), cx))));
                }
                if index > 0 {
                    splits = splits.child(Button::new(format!("merge-{index}")).icon(IconName::Plus).rounded(gpui_kit::px(999.)).small().px(gpui_kit::px(13.)).py(gpui_kit::px(3.)).label("合并前一节")
                        .on_click(cx.listener(move |view, _, _, cx| view.invoke(json!({"op":"audio_action", "action":"karaoke_merge", "syllable":index}), cx))));
                }
                cell = cell.child(splits);
                syllables = syllables.child(cell);
            }
            let mut actions = div()
                .h_flex()
                .gap_2()
                .child(
                    Button::new("accept-karaoke-splits")
                        .icon(IconName::Scissors)
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(13.))
                        .py(gpui_kit::px(3.))
                        .label("应用音节拆分")
                        .primary()
                        .disabled(!state.pending_splits)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.invoke(json!({"op":"audio_action", "action":"karaoke_accept"}), cx)
                        })),
                )
                .child(
                    Button::new("cancel-karaoke-splits")
                        .icon(IconName::Undo2)
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(13.))
                        .py(gpui_kit::px(3.))
                        .label("还原音节")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.invoke(json!({"op":"audio_action", "action":"karaoke_cancel"}), cx)
                        })),
                );
            for (id, tag) in [
                ("karaoke-k", "\\k"),
                ("karaoke-kf", "\\kf"),
                ("karaoke-ko", "\\ko"),
            ] {
                actions = actions.child(
                    Button::new(id)
                        .icon(IconName::Asterisk)
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(13.))
                        .py(gpui_kit::px(3.))
                        .label(tag)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.invoke(
                                json!({"op":"audio_action", "action":"karaoke_tag", "tag":tag}),
                                cx,
                            )
                        })),
                );
            }
            karaoke = karaoke.child(actions).child(syllables);
        }
        let load_audio = if video {
            Button::new("audio-load-preview")
                .icon(IconName::Video)
                .rounded(gpui_kit::px(999.))
                .small()
                .px(gpui_kit::px(13.))
                .py(gpui_kit::px(3.))
                .label("从视频载入")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.invoke(json!({"op":"command", "name":"audio/open/video"}), cx)
                }))
        } else {
            Button::new("open-audio")
                .icon(IconName::FolderOpen)
                .rounded(gpui_kit::px(999.))
                .small()
                .px(gpui_kit::px(13.))
                .py(gpui_kit::px(3.))
                .label("打开音频")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.invoke(json!({"op":"command", "name":"audio/open"}), cx)
                }))
        };
        let hint = if state.loaded {
            format!(
                "{} → {} · {}",
                format_time(state.start),
                format_time(state.end),
                format_time(state.duration)
            )
        } else {
            // The strip is only 40px tall in the workspace; a permanent sentence
            // here costs a whole line of waveform.
            String::new()
        };
        let title_row = div()
            .h_flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(Icon::new(IconName::AudioLines).size(px(14.)))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                    .font_semibold()
                    .child("音频波形"),
            )
            .child(crate::page::with_tooltip(
                crate::page::toggle_chip(cx, "audio-subtitle-text", "显示字幕", state.subtitle_text, false)
                    .flex_shrink_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        let value = if view.snapshot.audio.subtitle_text { "0" } else { "1" };
                        view.invoke(json!({"op":"preferences", "action":"apply",
                            "fields":{"Audio/Display/Draw/Subtitle Text":value}}), cx);
                    })),
                "在波形上显示或隐藏字幕的样式、角色和正文",
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                    .text_color(Theme::global(cx).muted_foreground)
                    .when(!cfg!(target_os = "macos") || !snapshot.show_toolbar, |label| {
                        label.children(snapshot.subtitle_filename().map(str::to_owned))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                    .text_color(Theme::global(cx).muted_foreground)
                    .child(hint),
            );
        // The wx audio display lets you drag its ruler to scroll sideways and
        // gives you a scrollbar whose thumb is the visible window. Both are
        // pure view panning here: they move `view_start` and never the cursor.
        let (ruler, hints, scrollbar) = if state.loaded {
            let p = Theme::global(cx);
            let palette = crate::workspace_theme::Palette::new(p.is_dark());
            let duration = state.duration.max(1);
            // The ruler is chrome that pans the view, so it follows the UI
            // theme. The graph below it stays dark either way: the rendered
            // waveform image is drawn for a dark display by every scheme.
            let (ruler_bg, ink): (gpui_kit::Hsla, gpui_kit::Hsla) = if p.is_dark() {
                (graph_bg, gpui_kit::rgba(0xc6d0dcff).into())
            } else {
                (palette.inset, palette.muted)
            };
            let step = ruler_step(self.span, width);
            let mut ruler = div()
                .id("audio-ruler")
                .relative()
                .w_full()
                .h(px(20.))
                .flex_shrink_0()
                .overflow_hidden()
                .bg(ruler_bg)
                .rounded_t(gpui_kit::px(crate::workspace_theme::RADIUS_MD))
                .cursor_pointer()
                .on_any_mouse_down(cx.listener(
                    |view, event: &gpui_kit::MouseDownEvent, window, cx| {
                        if !view.snapshot.audio.loaded || event.button != MouseButton::Left {
                            return;
                        }
                        view.claim_key_focus(crate::KeyFocus::Audio, window, cx);
                        view.audio.pan_drag = Some(PanDrag {
                            origin_x: f32::from(event.position.x),
                            origin_start: view.audio.view_start,
                            shaft: 0.,
                        });
                    },
                ))
                .on_mouse_move(
                    cx.listener(|view, event: &gpui_kit::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left)
                            || view.audio.pan_drag.is_none()
                        {
                            return;
                        }
                        let width = f32::from(view.audio.bounds.borrow().size.width).max(1.);
                        view.audio.pan_to(
                            f32::from(event.position.x),
                            width,
                            view.snapshot.audio.duration,
                        );
                        // Slices are fetched while the drag runs: each one is
                        // cheap and lands in its own stretch of time, so the
                        // waveform fills in behind the pointer instead of
                        // waiting for the gesture to end.
                        view.audio.sync_viewport(cx);
                        view.refresh_audio(cx);
                        cx.notify();
                    }),
                )
                .capture_any_mouse_up(cx.listener(|view, _: &gpui_kit::MouseUpEvent, _, cx| {
                    if view.audio.pan_drag.take().is_some() {
                        view.refresh_audio(cx);
                    }
                }))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(1.))
                        .bg(p.border),
                );
            let mut mark = (self.view_start / step) * step;
            while mark <= self.view_start + self.span {
                if mark >= self.view_start {
                    let fraction = (mark - self.view_start) as f32 / self.span.max(1) as f32;
                    ruler = ruler
                        .child(
                            div()
                                .absolute()
                                .top(px(14.))
                                .left(relative(fraction))
                                .w(px(1.5))
                                .h(px(5.))
                                .bg(ink.opacity(0.55)),
                        );
                    // Leave room for a full h:mm:ss.cc label after the tick.
                    if width * (1. - fraction) >= 3. + 6. * crate::workspace_theme::WORKSPACE_DETAIL {
                        ruler = ruler.child(
                            div()
                                .absolute()
                                .top(px(1.))
                                .left(relative(fraction + 3. / width))
                                .whitespace_nowrap()
                                .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                                .text_color(ink.opacity(0.85))
                                .child(format_time(mark)),
                        );
                    }
                }
                mark += step;
            }
            let (thumb_left, thumb_width) =
                thumb_fractions(width, self.span, duration, self.view_start);
            let mut scrollbar = div()
                .id("audio-scrollbar")
                .relative()
                .w_full()
                .h(px(16.))
                .flex_shrink_0()
                .cursor_pointer()
                .on_any_mouse_down(
                    cx.listener(|view, event: &gpui_kit::MouseDownEvent, _, cx| {
                        if !view.snapshot.audio.loaded || event.button != MouseButton::Left {
                            return;
                        }
                        let duration = view.snapshot.audio.duration.max(1);
                        let span = view.audio.span;
                        if duration <= span {
                            return;
                        }
                        let bounds = *view.audio.bounds.borrow();
                        let width = f32::from(bounds.size.width).max(1.);
                        let thumb = (width * span as f32 / duration as f32).max(28.).min(width);
                        let shaft = (width - thumb).max(1.);
                        let target = (f32::from(event.position.x - bounds.left()) - thumb / 2.)
                            .clamp(0., shaft);
                        let start = (target / shaft * (duration - span) as f32).round() as i64;
                        view.audio.view_start = start;
                        view.audio.pan_drag = Some(PanDrag {
                            origin_x: f32::from(event.position.x),
                            origin_start: start,
                            shaft,
                        });
                        view.audio.sync_viewport(cx);
                        view.refresh_audio(cx);
                        cx.notify();
                    }),
                )
                .on_mouse_move(
                    cx.listener(|view, event: &gpui_kit::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left)
                            || view.audio.pan_drag.is_none()
                        {
                            return;
                        }
                        let width = f32::from(view.audio.bounds.borrow().size.width).max(1.);
                        view.audio.pan_to(
                            f32::from(event.position.x),
                            width,
                            view.snapshot.audio.duration,
                        );
                        // Slices are fetched while the drag runs: each one is
                        // cheap and lands in its own stretch of time, so the
                        // waveform fills in behind the thumb instead of waiting
                        // for the gesture to end.
                        view.audio.sync_viewport(cx);
                        view.refresh_audio(cx);
                        cx.notify();
                    }),
                )
                .capture_any_mouse_up(cx.listener(|view, _: &gpui_kit::MouseUpEvent, _, cx| {
                    if view.audio.pan_drag.take().is_some() {
                        view.refresh_audio(cx);
                    }
                }))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(5.))
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(ink.opacity(0.16)),
                );
            // The line hints used to ride inside the scrollbar lane, where the
            // thumb covered them and the strip read as one control. They get a
            // band of their own above it: the active line in its boundary
            // colour, and the lines either side of it in the same light yellow
            // the waveform paints around the active one.
            let (previous, next) = neighbour_ranges(
                &state.ranges,
                (state.start, state.end),
                (self.view_start, self.view_start + self.span),
            );
            let mut hints = div()
                .relative()
                .w_full()
                .h(px(10.))
                .flex_shrink_0()
                .overflow_hidden();
            let neighbour = appearance
                .color(
                    "Colour/Audio Display/Line Boundary Inactive Line",
                    gpui_kit::rgba(0xe5c78bff).into(),
                )
                .opacity(0.75);
            for (start, end) in [previous, next].into_iter().flatten() {
                hints = hints.child(hint_pill(
                    start.max(0) as f32 / duration as f32,
                    end.max(0) as f32 / duration as f32,
                    neighbour,
                ));
            }
            if state.end > state.start {
                hints = hints.child(hint_pill(
                    state.start.max(0) as f32 / duration as f32,
                    state.end.max(0) as f32 / duration as f32,
                    appearance
                        .color(
                            "Colour/Audio Display/Line boundary Start",
                            rgb(0x7ec2ff).into(),
                        )
                        .opacity(0.45),
                ));
            }
            scrollbar = scrollbar.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .h(px(8.))
                    .left(relative(thumb_left))
                    .w(relative(thumb_width))
                    .rounded(px(4.))
                    .bg(crate::workspace_theme::Palette::new(p.is_dark()).grip),
            );
            (
                ruler.into_any_element(),
                hints.into_any_element(),
                scrollbar.into_any_element(),
            )
        } else {
            (
                div().into_any_element(),
                div().into_any_element(),
                div().into_any_element(),
            )
        };
        let palette = crate::workspace_theme::Palette::new(Theme::global(cx).is_dark());
        let mut panel = div()
            .v_flex()
            .w_full()
            .min_w_0()
            .min_h_0()
            .gap_3()
            // The waveform strip is a card like every other workspace pane, so the
            // workspace reads as one set of surfaces instead of a bare canvas.
            .rounded(gpui_kit::px(crate::workspace_theme::RADIUS_LG))
            .border_1()
            .border_color(if focused {
                palette.accent
            } else {
                palette.border
            })
            .bg(palette.surface)
            .shadow(crate::page::card_shadow(Theme::global(cx).is_dark()))
            // Clicking anywhere in the strip claims the audio shortcut context.
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.claim_key_focus(crate::KeyFocus::Audio, window, cx)
                }),
            )
            .p_3()
            .child(title_row.when(!state.loaded, |row| row.child(load_audio)))
            .child(ruler)
            // The hint strip and the scrollbar hug the waveform the way the wx
            // timeline does, so the group reads as one control rather than
            // three separate rows.
            .child(
                div()
                    .v_flex()
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .child(graph)
                    .child(hints)
                    .child(scrollbar),
            );
        let toggle_label = if self.adjustments_open { "收起音频调节" } else { "展开音频调节" };
        controls = controls.child(
            step("audio-adjustments-toggle", if self.adjustments_open { IconName::ChevronUp } else { IconName::ChevronDown })
                .ml_auto()
                .accessibility_label(toggle_label)
                .tooltip(toggle_label)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.audio.adjustments_open = !view.audio.adjustments_open;
                    cx.notify();
                })),
        );
        let mut toolbar = div().v_flex().w_full().flex_shrink_0().child(controls);
        if progress > 0. {
            let rates = crate::video_timeline::rate_button("audio-rate-cycle", state.rate, cx);
            let p = Theme::global(cx);
            let divider = || div().w(px(1.)).h(px(18.)).mx_1().bg(p.border);
            let sound = div()
                .h_flex()
                .gap_1()
                .items_center()
                .child(divider())
                .child(rates)
                .child(divider())
                .child(
                    step("audio-volume-down", IconName::Minus)
                        .accessibility_label("音量 −")
                        .tooltip("音量 −10%")
                        .disabled(!state.loaded || state.linked)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let volume = (view.snapshot.audio.volume - 10).clamp(0, 1000);
                            view.audio_action_fast(
                                json!({"op":"audio_action", "action":"volume", "value":volume}),
                                cx,
                            );
                        })),
                )
                .child(crate::page::with_tooltip(
                    div()
                        .id("audio-volume-value")
                        .h_flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                        .text_color(p.muted_foreground)
                        .child(Icon::new(IconName::Volume2).size(px(15.)))
                        .child(format!("{}%", state.volume)),
                    if state.linked {
                        "播放音量：跟随波形增益"
                    } else {
                        "播放音量"
                    },
                ))
                .child(
                    step("audio-volume-up", IconName::Plus)
                        .accessibility_label("音量 +")
                        .tooltip("音量 +10%")
                        .disabled(!state.loaded || state.linked)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let volume = (view.snapshot.audio.volume + 10).clamp(0, 1000);
                            view.audio_action_fast(
                                json!({"op":"audio_action", "action":"volume", "value":volume}),
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("audio-volume-link")
                        .rounded(px(999.))
                        .small()
                        .w(px(32.))
                        .h(px(28.))
                        .icon(if state.linked {
                            IconName::Link
                        } else {
                            IconName::Unlink
                        })
                        .accessibility_label("音量与波形增益联动")
                        .tooltip("音量与波形增益联动：开启后播放音量跟随增益，关闭后可独立调节")
                        .outline()
                        .selected(state.linked)
                        .toggled(state.linked)
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.invoke(
                                json!({"op":"command", "name":"audio/opt/vertical_link"}),
                                cx,
                            );
                        })),
                );
            let gain_controls = div()
                .h_flex()
                .gap_1()
                .items_center()
                .child(
                    step("audio-gain-down", IconName::Minus)
                        .accessibility_label("降低波形增益")
                        .tooltip("降低波形增益（÷2）")
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let gain = (view.snapshot.audio.gain / 2).max(10);
                            view.audio_action_fast(
                                json!({"op":"audio_action", "action":"gain", "value":gain}),
                                cx,
                            );
                        })),
                )
                .child(crate::page::with_tooltip(
                    div()
                        .id("audio-gain-value")
                        .h_flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(crate::workspace_theme::WORKSPACE_TEXT))
                        .text_color(Theme::global(cx).muted_foreground)
                        .child(Icon::new(IconName::AudioLines).size(px(15.)))
                        .child(format!("{}%", self.gain)),
                    if state.linked {
                        "波形显示增益：同时调整播放音量"
                    } else {
                        "波形显示增益：只改变画面幅度，不改变播放音量"
                    },
                ))
                .child(
                    step("audio-gain-up", IconName::Plus)
                        .accessibility_label("提高波形增益")
                        .tooltip("提高波形增益（×2）")
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let gain = (view.snapshot.audio.gain * 2).min(1000);
                            view.audio_action_fast(
                                json!({"op":"audio_action", "action":"gain", "value":gain}),
                                cx,
                            );
                        })),
                );
            let zoom_controls = div()
                .h_flex()
                .gap_1()
                .items_center()
                .child(divider())
                .child(
                    Button::new("audio-fit-line")
                        .child(Icon::new(IconName::Locate).size(px(15.)))
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(9.))
                        .py(gpui_kit::px(3.))
                        .accessibility_label("定位当前句")
                        .tooltip("缩放到当前句的时间范围；在波形上滚轮缩放，以鼠标位置为中心")
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.audio.view_start = (view.snapshot.audio.start - 1000).max(0);
                            view.audio.span = (view.snapshot.audio.end - view.snapshot.audio.start
                                + 2000)
                                .clamp(1000, 600000);
                            view.audio.sync_viewport(cx);
                            view.refresh_audio(cx);
                            cx.notify();
                        })),
                )
                .child(
                    step("audio-zoom-out", IconName::Minus)
                        .accessibility_label("缩小波形")
                        .tooltip("缩小波形时间轴")
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.audio
                                .zoom_steps(-1., 0.5, view.snapshot.audio.duration);
                            view.audio.sync_viewport(cx);
                            view.refresh_audio(cx);
                            cx.notify();
                        })),
                )
                .child(self.zoom_control(state.loaded, cx))
                .child(
                    step("audio-zoom-in", IconName::Plus)
                        .accessibility_label("放大波形")
                        .tooltip("放大波形时间轴")
                        .disabled(!state.loaded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.audio.zoom_steps(1., 0.5, view.snapshot.audio.duration);
                            view.audio.sync_viewport(cx);
                            view.refresh_audio(cx);
                            cx.notify();
                        })),
                );
            // Measure the wrapped rows at their natural height inside the animated clip.
            let height = self.adjustments_height.clone();
            toolbar = toolbar.child(
                div().v_flex().w_full().flex_shrink_0().overflow_hidden()
                    .h(px(progress * height.get())).opacity(progress)
                    .child(div().id("audio-adjustments-row").h_flex().w_full().flex_shrink_0().flex_wrap().items_center()
                        .pt_2().gap_1()
                        .child(gain_controls).child(zoom_controls).child(sound)
                        .on_prepaint(move |bounds, window, _| {
                            let measured = f32::from(bounds.size.height);
                            if height.replace(measured) != measured {
                                window.request_animation_frame();
                            }
                        })),
            );
        }
        panel = panel.child(toolbar);
        if state.karaoke { panel = panel.child(karaoke); }
        panel.into_any_element()
    }
}

/// Pixel height the host renders a slice at: the track's own height, inside the
/// width the render request accepts. A bitmap rendered at a different height
/// than the track is scaled by its aspect ratio, which made the spectrum look
/// taller as the track got wider.
pub fn track_pixels(height: f32) -> i64 {
    (height.round() as i64).clamp(64, 512)
}

/// Pixels a slice of `slice_span` ms is rendered at so it lands at its on-screen
/// width in a `track_width` px track showing `view_span` ms.
pub fn raster_width(track_width: f32, slice_span: i64, view_span: i64) -> i64 {
    let pixels = (track_width * slice_span as f32 / view_span.max(1) as f32).round() as i64;
    pixels.clamp(16, TILE_MAX_WIDTH)
}

/// Places one waveform bitmap over the time range it was rendered for.
fn audio_image_layer(
    image: Arc<RenderImage>,
    start: i64,
    span: i64,
    view_start: i64,
    view_span: i64,
    width: f32,
    height: f32,
) -> impl IntoElement {
    let left = (start - view_start) as f32 / view_span.max(1) as f32;
    let image_width = span.max(1) as f32 / view_span.max(1) as f32;
    // Both axes are pinned to the track instead of leaving either one to the
    // bitmap's intrinsic size: an auto height follows the rendered width, so
    // the spectrum grew taller whenever the track got wider.
    img(image)
        .absolute()
        .top_0()
        .h(px(height))
        .left(px(width * left))
        .w(px(width * image_width))
        .object_fit(ObjectFit::Fill)
}

/// Spacing between ruler labels: the smallest step that still leaves room for
/// a `0:00:01.00` label at the current zoom.
fn ruler_step(span: i64, width: f32) -> i64 {
    const STEPS: [i64; 14] = [
        50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000,
        600_000,
    ];
    let span = span.max(1);
    STEPS
        .iter()
        .copied()
        .find(|step| *step as f32 / span as f32 * width.max(1.) >= 76.)
        .unwrap_or_else(|| *STEPS.last().unwrap())
}

/// Scrollbar thumb as `(left, width)` fractions of the track for a view window
/// of `span` inside `duration`. The thumb keeps a minimum grab width, so the
/// shaft it can travel along is what maps onto the unscrolled remainder.
fn thumb_fractions(width: f32, span: i64, duration: i64, view_start: i64) -> (f32, f32) {
    let track = width.max(1.);
    let span = span.max(1);
    let duration = duration.max(1);
    if duration <= span {
        return (0., 1.);
    }
    let thumb = (track * span as f32 / duration as f32).max(28.).min(track);
    let shaft = (track - thumb).max(0.);
    let left = view_start.clamp(0, duration - span) as f32 / (duration - span) as f32 * shaft;
    (left / track, thumb / track)
}

/// One line's span in the strip above the audio scrollbar, positioned by
/// fraction of the whole duration so it lines up with the waveform.
fn hint_pill(from: f32, to: f32, ink: gpui_kit::Hsla) -> impl IntoElement {
    div()
        .absolute()
        .top(px(2.))
        .h(px(6.))
        .left(relative(from.clamp(0., 1.)))
        .w(relative((to - from).clamp(0., 1.).max(0.002)))
        .rounded(px(3.))
        .bg(ink)
}

/// The lines immediately before and after the active one, limited to what the
/// hint strip draws: selected lines already carry a blue band in the waveform,
/// and a line entirely off screen has no place on the strip.
fn neighbour_ranges(
    ranges: &[AudioRange],
    (active_start, active_end): (i64, i64),
    (view_start, view_end): (i64, i64),
) -> (Option<(i64, i64)>, Option<(i64, i64)>) {
    let mut previous: Option<(i64, i64)> = None;
    let mut next: Option<(i64, i64)> = None;
    for range in ranges {
        if range.selected || range.end <= view_start || range.start >= view_end {
            continue;
        }
        if range.end <= active_start && previous.is_none_or(|(_, end)| range.end > end) {
            previous = Some((range.start, range.end));
        }
        if range.start >= active_end && next.is_none_or(|(start, _)| range.start < start) {
            next = Some((range.start, range.end));
        }
    }
    (previous, next)
}

#[cfg(test)]
mod tests {
    use super::{
        AudioDragDown, AudioPanel, AudioRange, AudioState, OptimisticDrag, PanDrag, PlaybackClock,
        neighbour_ranges, thumb_fractions,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn playback_clock_interpolates_repeated_samples_and_bounds_bridge_stalls() {
        let now = Instant::now();
        let mut clock = PlaybackClock::new(now);
        let state = AudioState {
            loaded: true,
            playing: true,
            epoch: 1,
            position: 1000,
            duration: 2000,
            rate: 1.,
            ..Default::default()
        };
        clock.sync(&state, now);
        assert_eq!(clock.position_at(now + Duration::from_millis(16)), 1016);
        clock.sync(&state, now + Duration::from_millis(20));
        assert_eq!(clock.position_at(now + Duration::from_millis(40)), 1040);
        assert_eq!(clock.position_at(now + Duration::from_secs(1)), 1250);
        for rate in [0.5, 2.] {
            clock.sync(
                &AudioState {
                    rate,
                    ..state.clone()
                },
                now,
            );
            assert_eq!(
                clock.position_at(now + Duration::from_millis(40)),
                1000 + (40. * rate) as i64
            );
        }
        clock.sync(
            &AudioState {
                position: 1990,
                ..state
            },
            now,
        );
        assert_eq!(clock.position_at(now + Duration::from_millis(40)), 2000);
    }

    #[test]
    fn playback_clock_reanchors_on_seek_stop_and_audio_replacement() {
        let now = Instant::now();
        let later = now + Duration::from_millis(50);
        let mut clock = PlaybackClock::new(now);
        let mut state = AudioState {
            loaded: true,
            playing: true,
            epoch: 1,
            position: 1000,
            duration: 5000,
            rate: 1.,
            ..Default::default()
        };
        clock.sync(&state, now);
        state.position = 500;
        clock.sync(&state, later);
        assert_eq!(clock.position_at(later + Duration::from_millis(10)), 510);
        state.playing = false;
        clock.sync(&state, later);
        assert_eq!(clock.position_at(later + Duration::from_secs(1)), 500);
        state.playing = true;
        clock.sync(&state, now);
        state.epoch = 2;
        clock.sync(&state, later);
        assert_eq!(clock.position_at(later + Duration::from_millis(10)), 510);
        state.loaded = false;
        clock.sync(&state, later);
        assert!(!clock.playing);
    }

    #[test]
    fn control_wheel_pans_both_axes_and_plain_wheel_zooms_vertically() {
        use gpui_kit::{Bounds, ScrollDelta, point, px, size};
        let mut panel = AudioPanel::new();
        *panel.bounds.borrow_mut() = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(100.)));
        panel.scroll_wheel(
            ScrollDelta::Pixels(point(px(0.), px(-100.))),
            true,
            0.5,
            60000,
        );
        assert_eq!((panel.view_start, panel.span), (1200, 12000));
        panel.scroll_wheel(ScrollDelta::Lines(point(-1., 0.)), true, 0.5, 60000);
        assert_eq!((panel.view_start, panel.span), (1680, 12000));
        panel.scroll_wheel(ScrollDelta::Lines(point(1., 0.)), false, 0.5, 60000);
        assert_eq!((panel.view_start, panel.span), (1680, 12000));
        panel.scroll_wheel(ScrollDelta::Lines(point(0., 1.)), false, 0.5, 60000);
        assert_eq!(panel.view_start + panel.span / 2, 7680);
        assert!((11400..12000).contains(&panel.span));
        panel.scroll_wheel(ScrollDelta::Lines(point(1000., 0.)), true, 0.5, 60000);
        assert_eq!(panel.view_start, 0);
        panel.scroll_wheel(ScrollDelta::Lines(point(-1000., 0.)), true, 0.5, 60000);
        assert_eq!(panel.view_start + panel.span, 60000);
    }

    #[test]
    fn selection_follow_waits_for_the_edge_and_leaves_room_for_more_cues() {
        let mut panel = AudioPanel::new();
        panel.span = 12000;
        panel.view_start = 10000;
        let mut select = |start, end, autoscroll| {
            panel.follow_selection(&AudioState {
                loaded: true,
                duration: 60000,
                start,
                end,
                autoscroll,
                ..Default::default()
            });
            panel.view_start
        };
        assert_eq!(select(13000, 15500, true), 10000);
        assert_eq!(select(18000, 21400, true), 10000);
        assert_eq!(select(20000, 22000, true), 15000);
        assert_eq!(select(22000, 24000, true), 15000);
        assert_eq!(select(1000, 2000, false), 15000);
        assert_eq!(select(1000, 2000, true), 0);
        assert_eq!(select(31000, 51000, true), 30400);
        assert_eq!(select(57500, 59900, true), 48000);
    }

    #[test]
    fn playback_follow_keeps_margin_and_respects_toggle_stop_and_media_end() {
        let mut panel = AudioPanel::new();
        let mut state = AudioState {
            loaded: true,
            playing: true,
            lock_scroll: true,
            duration: 60000,
            position: 11000,
            ..Default::default()
        };
        assert!(!panel.follow_playback(&state));
        state.position = 11800;
        assert!(panel.follow_playback(&state));
        assert_eq!(panel.view_start, 400);
        state.position = 100;
        assert!(panel.follow_playback(&state));
        assert_eq!(panel.view_start, 0);
        state.position = 20000;
        state.lock_scroll = false;
        assert!(!panel.follow_playback(&state));
        state.lock_scroll = true;
        state.playing = false;
        assert!(!panel.follow_playback(&state));
        state.playing = true;
        state.position = 59999;
        assert!(panel.follow_playback(&state));
        assert_eq!(panel.view_start, 48000);
        // Synced video playback scrolls the waveform even when lock_scroll is off.
        state.lock_scroll = false;
        state.playing = false;
        assert!(panel.follow_time(&state, 10000));
        assert_eq!(panel.view_start, 9400);
    }

    #[test]
    fn multi_line_wheel_keeps_pointer_and_reverses_in_one_step() {
        use gpui_kit::{ScrollDelta, point};
        let mut panel = AudioPanel::new();
        panel.view_start = 6000;
        for lines in [1., 3., 120.] {
            panel.scroll_wheel(ScrollDelta::Lines(point(0., lines)), false, 0.75, 60000);
            assert_eq!(super::zoom_label(panel.span), "105");
            assert!((panel.view_start + panel.span * 3 / 4 - 15000).abs() <= 1);
            panel.scroll_wheel(ScrollDelta::Lines(point(0., -lines)), false, 0.75, 60000);
            assert_eq!((panel.view_start, panel.span), (6000, 12000));
        }
    }

    #[test]
    fn typed_zoom_converts_percent_to_visible_time() {
        for (label, span) in [("2", 600000), ("62.5", 19200), ("200", 6000), ("4800", 250)] {
            assert_eq!(super::zoom_span(&format!(" {label}% ")), Some(span));
            assert_eq!(super::zoom_label(span), label);
        }
        for bad in ["", "0", "-1", "NaN", "inf", "12%%"] {
            assert_eq!(super::zoom_span(bad), None);
        }
    }
    #[test]
    fn zoom_preserves_time_under_pointer() {
        let mut panel = AudioPanel::new();
        panel.view_start = 10000;
        panel.zoom_at(6000, 0.75, 60000);
        assert_eq!((panel.view_start, panel.span), (14500, 6000));
        panel.zoom_at(12000, 0.75, 60000);
        assert_eq!((panel.view_start, panel.span), (10000, 12000));
    }

    #[test]
    fn zoom_stays_within_media_bounds() {
        let mut panel = AudioPanel::new();
        panel.zoom_at(24000, 0.75, 60000);
        assert_eq!(panel.view_start, 0);
        panel.view_start = 48000;
        panel.span = 12000;
        panel.zoom_at(24000, 0.25, 60000);
        assert_eq!(panel.view_start, 36000);
        panel.zoom_at(60000, 0.5, 18000);
        assert_eq!(panel.view_start, 0);
    }

    #[test]
    fn zoom_limits_do_not_shift_time_at_same_scale() {
        let mut panel = AudioPanel::new();
        panel.view_start = 10000;
        panel.zoom_at(1, 0.75, 900000);
        assert_eq!(panel.span, 250);
        let start = panel.view_start;
        panel.zoom_at(1, 0.25, 900000);
        assert_eq!(panel.view_start, start);
        panel.zoom_at(i64::MAX, 0.5, 900000);
        assert_eq!(panel.span, 600000);
    }

    #[test]
    fn ruler_drag_scrolls_opposite_the_pointer_and_clamps() {
        let mut panel = AudioPanel::new();
        panel.view_start = 5000;
        panel.span = 10_000;
        panel.pan_drag = Some(PanDrag {
            origin_x: 100.,
            origin_start: 5000,
            shaft: 0.,
        });
        // Dragging 200 px left over a 1000 px view moves the window 2 s later.
        panel.pan_to(-100., 1000., 60_000);
        assert_eq!(panel.view_start, 7000);
        panel.pan_to(-5000., 1000., 60_000);
        assert_eq!(
            panel.view_start, 50_000,
            "the window stops at duration - span"
        );
        panel.pan_to(9000., 1000., 60_000);
        assert_eq!(panel.view_start, 0, "it never scrolls before zero");
    }

    #[test]
    fn thumb_wraps_the_visible_window_and_keeps_a_grab_width() {
        // 12 s of 120 s in a 1200 px track: a 120 px thumb on a 1080 px shaft.
        assert_eq!(thumb_fractions(1200., 12_000, 120_000, 0), (0., 0.1));
        let (left, width) = thumb_fractions(1200., 12_000, 120_000, 54_000);
        assert!((left - 0.45).abs() < 1e-4, "{left}");
        assert!((width - 0.1).abs() < 1e-4, "{width}");
        // Fully zoomed out: the thumb covers the whole track.
        assert_eq!(thumb_fractions(1200., 120_000, 120_000, 0), (0., 1.));
        // A very wide view keeps the 28 px minimum grab width.
        let (_, width) = thumb_fractions(800., 6_000, 600_000, 0);
        assert!((width - 28. / 800.).abs() < 1e-5, "{width}");
    }

    #[test]
    fn tile_span_snaps_to_a_stable_grid() {
        // A quarter of the viewport, rounded up to a 1-2-5 step, so a few zoom
        // ticks in a row keep the same grid instead of invalidating the cache.
        let mut panel = AudioPanel::new();
        panel.span = 12_000;
        assert_eq!(panel.tile_span(), 5_000);
        panel.span = 10_000;
        assert_eq!(panel.tile_span(), 5_000, "same grid one zoom step away");
        panel.span = 600_000;
        assert_eq!(panel.tile_span(), 200_000);
        panel.span = 250;
        assert_eq!(panel.tile_span(), 100);
    }

    #[test]
    fn wanted_tiles_cover_the_view_with_one_spare_each_side() {
        let mut panel = AudioPanel::new();
        panel.span = 12_000;
        let keys = panel.wanted_tiles(3, 7, 60_000, 200, 1200.);
        let indices: Vec<i64> = keys.iter().map(|key| key.index).collect();
        assert_eq!(indices, vec![0, 1, 2, 3], "0..10 s, 10..15 s, 15..20 s");
        assert!(keys.iter().all(|key| key.span == 5_000 && key.epoch == 3));

        // In the middle of a recording the grid stays absolute, so the slices
        // already decoded are the ones next to the view, not a new grid.
        panel.view_start = 31_000;
        let indices: Vec<i64> = panel
            .wanted_tiles(3, 7, 600_000, 200, 1200.)
            .iter()
            .map(|key| key.index)
            .collect();
        assert_eq!(indices, vec![5, 6, 7, 8, 9]);

        // At the end of the media the request stops at the last slice that
        // holds samples instead of rendering silence past it: a 2 s view is a
        // 500 ms grid, so 18..20 s is slices 36..39 plus one either side.
        panel.view_start = 18_000;
        panel.span = 2_000;
        let indices: Vec<i64> = panel
            .wanted_tiles(3, 7, 20_000, 200, 1200.)
            .iter()
            .map(|key| key.index)
            .collect();
        assert_eq!(indices, vec![35, 36, 37, 38, 39]);
    }

    #[test]
    fn a_taller_track_is_a_different_slice() {
        // The bitmap is rendered at the track's height. Reusing a slice from a
        // shorter track would scale it by its own aspect ratio, which is how
        // the spectrum came to look taller as the track got wider.
        let panel = AudioPanel::new();
        let short = panel.wanted_tiles(3, 7, 60_000, 64, 1200.);
        let tall = panel.wanted_tiles(3, 7, 60_000, 240, 1200.);
        assert_eq!(short.len(), tall.len());
        assert!(short.iter().zip(&tall).all(|(a, b)| a != b));
        assert!(tall.iter().all(|key| key.height == 240));
    }

    #[test]
    fn waveform_cue_tracks_visible_handles() {
        assert_eq!(super::cue_slot(10., 80., 100.), Some((18., 72., false)));
        assert_eq!(super::cue_slot(10., 120., 100.), Some((18., 100., false)));
        assert_eq!(super::cue_slot(-10., 80., 100.), Some((0., 72., true)));
        assert_eq!(super::cue_slot(-10., 120., 100.), Some((0., 100., false)));
        assert_eq!(super::cue_slot(-50., -20., 100.), None);
        assert_eq!(super::cue_slot(0., 100., 100.), Some((8., 92., false)));
    }

    #[test]
    fn scrolling_cancels_in_flight_cue_motion() {
        let mut motion = super::CueMotion::default();
        let now = std::time::Instant::now();
        let at = |ms| now + std::time::Duration::from_millis(ms);
        motion.position(100., now, false);
        assert_eq!(motion.position(120., now, false), 100.);
        for (ms, x) in [(8, 110.), (16, 80.), (24, 90.)] {
            assert_eq!(motion.position(x, at(ms), true), x);
            assert!(motion.since.is_none());
        }
        assert_eq!(motion.position(90., at(32), false), 90.);
    }

    #[test]
    fn cue_motion_settles_and_dragging_is_immediate() {
        let mut motion = super::CueMotion::default();
        let now = std::time::Instant::now();
        let at = |ms| now + std::time::Duration::from_millis(ms);
        assert_eq!(motion.position(10., now, false), 10.);
        assert_eq!(motion.position(30., now, false), 10.);
        assert_eq!(motion.position(30., at(75), false), 27.5);
        assert_eq!(motion.position(30., at(150), false), 30.);
        assert_eq!(motion.position(80., at(160), true), 80.);
    }

    fn range(start: i64, end: i64, selected: bool) -> AudioRange {
        AudioRange {
            row: None,
            start,
            end,
            selected,
        }
    }

    #[test]
    fn neighbour_ranges_picks_the_lines_either_side_of_the_active_one() {
        let view = (0, 60_000);
        let ranges = [
            range(0, 2000, false),
            range(9000, 11_000, false),
            range(20_000, 22_000, false),
        ];
        assert_eq!(
            neighbour_ranges(&ranges, (4000, 6000), view),
            (Some((0, 2000)), Some((9000, 11_000)))
        );
        // Only the previous line is on offer when the mode draws just that one.
        assert_eq!(
            neighbour_ranges(&ranges[..1], (4000, 6000), view),
            (Some((0, 2000)), None)
        );
        // Nothing ends before a line that starts the file, and nothing follows
        // the last line in the view.
        assert_eq!(
            neighbour_ranges(&ranges, (0, 1000), view),
            (None, Some((9000, 11_000)))
        );
        assert_eq!(
            neighbour_ranges(&ranges, (20_000, 22_000), view),
            (Some((9000, 11_000)), None)
        );
    }

    #[test]
    fn neighbour_ranges_takes_the_nearest_line_and_skips_what_it_cannot_draw() {
        let view = (0, 30_000);
        let ranges = [
            range(0, 1000, false),
            range(1500, 3500, false),
            // Selected: the waveform already bands it in blue.
            range(3700, 3900, true),
            range(7000, 7500, false),
            range(9000, 11_000, false),
            // Past the right edge of the view.
            range(40_000, 41_000, false),
        ];
        assert_eq!(
            neighbour_ranges(&ranges, (4000, 6000), view),
            (Some((1500, 3500)), Some((7000, 7500)))
        );
    }

    #[test]
    fn optimistic_drag_matches_dialogue_timing_clicks_and_drags() {
        let down = |ms, right, alt| AudioDragDown {
            ms,
            right,
            control: false,
            alt,
            snap_inverted: false,
        };
        // Right-click moves end boundary immediately and swaps if before start.
        let (drag, preview) = OptimisticDrag::begin(
            down(2500, true, false),
            1000,
            3000,
            100,
            10_000,
            true,
            false,
        )
        .unwrap();
        assert_eq!(preview, (1000, 2500));
        assert_eq!(drag.moved(500), (500, 1000));

        // Left-click far from both markers jumps start, then fresh range when drag_timing=true.
        let (drag, preview) = OptimisticDrag::begin(
            down(500, false, false),
            1000,
            3000,
            100,
            10_000,
            true,
            false,
        )
        .unwrap();
        assert_eq!(preview, (500, 3000));
        assert_eq!(drag.moved(1800), (500, 1800));

        // Same click with drag_timing=false keeps end anchored during drag.
        let (drag, preview) = OptimisticDrag::begin(
            down(500, false, false),
            1000,
            3000,
            100,
            10_000,
            false,
            false,
        )
        .unwrap();
        assert_eq!(preview, (500, 3000));
        assert_eq!(drag.moved(1800), (1800, 3000));

        // Left-click within sensitivity of right marker grabs it without jumping on down.
        let (drag, preview) = OptimisticDrag::begin(
            down(2960, false, false),
            1000,
            3000,
            100,
            10_000,
            true,
            false,
        )
        .unwrap();
        assert_eq!(preview, (1000, 3000));
        assert_eq!(drag.moved(3400), (1000, 3400));

        // Alt-drag shifts both boundaries clamped to [0, duration].
        let (drag, preview) =
            OptimisticDrag::begin(down(2000, false, true), 1000, 3000, 100, 4000, true, false)
                .unwrap();
        assert_eq!(preview, (1000, 3000));
        assert_eq!(drag.moved(3500), (2500, 4000));
        assert_eq!(drag.moved(500), (0, 1500));

        // Karaoke mode defers boundary preview to host syllable dividers.
        assert!(
            OptimisticDrag::begin(
                down(1500, false, false),
                1000,
                3000,
                100,
                10_000,
                true,
                true
            )
            .is_none()
        );
    }

    #[test]
    fn rapid_left_then_right_click_chains_preview_before_host_replies() {
        let mut panel = AudioPanel::new();
        let state = AudioState {
            loaded: true,
            start: 1000,
            end: 3000,
            duration: 10_000,
            drag_timing: true,
            ..Default::default()
        };
        let (s1, e1) = panel.effective_selection(&state);
        let (_, p1) = OptimisticDrag::begin(
            AudioDragDown {
                ms: 1200,
                right: false,
                control: false,
                alt: false,
                snap_inverted: false,
            },
            s1,
            e1,
            100,
            state.duration,
            state.drag_timing,
            state.karaoke,
        )
        .unwrap();
        panel.drag_preview = Some(p1);
        assert_eq!(panel.effective_selection(&state), (1200, 3000));

        // Right-click arrives before left-click RPC completes: chains from (1200, 3000).
        let (s2, e2) = panel.effective_selection(&state);
        let (_, p2) = OptimisticDrag::begin(
            AudioDragDown {
                ms: 2400,
                right: true,
                control: false,
                alt: false,
                snap_inverted: false,
            },
            s2,
            e2,
            100,
            state.duration,
            state.drag_timing,
            state.karaoke,
        )
        .unwrap();
        panel.drag_preview = Some(p2);
        assert_eq!(panel.effective_selection(&state), (1200, 2400));
    }
}
