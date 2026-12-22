use gpui_kit::base::{Disableable, ElementExt, Selectable, Slider as BaseSlider, SliderIndicator, SliderTrack};
use gpui_kit::component::Sizable;
use gpui_kit::component::{
    StyledExt, Theme,
    button::{Button, ButtonVariants},
    slider::{SliderEvent, SliderState},
};
use gpui_kit::{
    AnimationExt, Bounds, Context, Entity, IntoElement, Subscription, canvas, div, fill, point,
    prelude::*, px, size,
};
use serde_json::json;

use crate::{Snapshot, Workspace, format_time, workspace_theme::Palette};
use gpui_kit::assets::IconName;

/// Stiff and critically damped: the bar reaches its hovered thickness in about
/// a tenth of a second with no overshoot, so the bar reads as one motion with
/// the pointer arriving rather than as a flicker.
const SCRUB_SPRING: gpui_kit::SpringConfig = gpui_kit::SpringConfig::new(650., 40., 1.);

pub(super) fn rate_button(id: &'static str, rate: f64, cx: &mut Context<Workspace>) -> impl IntoElement + use<> {
    let next = [50, 100, 150, 200].into_iter().find(|&step| step as f64 > rate * 100.).unwrap_or(50);
    div().h_flex().p_0p5().rounded_full().bg(Theme::global(cx).muted).child(
        Button::new(id).small().ghost().rounded_full().px(px(9.)).py(px(3.))
            .label(format!("{rate}×"))
            .tooltip("点击切换播放倍速（0.5×、1×、1.5×、2×）")
            .on_click(cx.listener(move |view, _, _, cx| {
                view.invoke(json!({"op":"command", "name":format!("video/playback/rate/{next}")}), cx);
            })),
    )
}

impl Workspace {
    pub(super) fn skip_video(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.snapshot.video {
            let target = self.snapshot.video_time + if forward { 5000 } else { -5000 };
            self.invoke(json!({"op":"seek", "time_ms":target.max(0)}), cx);
        }
    }
}

pub struct VideoTimeline {
    pub slider: Entity<SliderState>,
    pub dragging: bool,
    pub seeking: bool,
    pub pending_frame: Option<i64>,
    pub resume_after_drag: bool,
    pub hovering_scrubber: bool,
    pub five_second_arrows: bool,
    controls_width: std::rc::Rc<std::cell::Cell<f32>>,
    _events: Subscription,
}

impl VideoTimeline {
    pub fn new(cx: &mut Context<Workspace>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.000001));
        let events = cx.subscribe(&slider, |view, _, event: &SliderEvent, cx| {
            let value = match event {
                SliderEvent::Change(value) => {
                    // Scrubbing over a running decoder would trade the preview
                    // frame for the playback frame it keeps producing, so the
                    // preview only follows the pointer while playback is paused.
                    if !view.timeline.dragging && view.snapshot.playing {
                        view.timeline.resume_after_drag = true;
                        view.invoke(json!({"op":"command", "name":"video/stop"}), cx);
                    }
                    view.timeline.dragging = true;
                    value.start()
                }
                SliderEvent::Release(value) => {
                    view.timeline.dragging = false;
                    value.start()
                }
            };
            view.timeline.pending_frame =
                Some((value * (view.snapshot.frame_count - 1).max(0) as f32).round() as i64);
            view.flush_video_seek(cx);
        });
        Self {
            slider,
            dragging: false,
            seeking: false,
            pending_frame: None,
            resume_after_drag: false,
            hovering_scrubber: false,
            five_second_arrows: false,
            controls_width: Default::default(),
            _events: events,
        }
    }

    /// The scrub bar straddles the border between the frame readout and the
    /// transport row: the band takes no height of its own at the top of the
    /// controls block, and its 16 px hit strip overflows equally above and
    /// below, so the track sits on the seam instead of reading as a row.
    ///
    /// Thickening is a spring, so the bar grows out of the seam under the
    /// pointer and settles back instead of snapping between two sizes. The
    /// slider only handles the drag; the bar itself is painted here so its
    /// thickness can be animated without the indicator's own layout.
    pub fn scrubber(
        &self,
        snapshot: &Snapshot,
        cx: &mut Context<Workspace>,
    ) -> impl IntoElement + use<> {
        let p = Palette::current(cx);
        let slider = self.slider.clone();
        let accent = p.accent;
        let groove = p.border;
        let end = self.slider.read(cx).percentage().end;
        let enabled = snapshot.video;
        let thick = self.hovering_scrubber || self.dragging;
        let target = if thick { 1. } else { 0. };
        let keyframes = snapshot.video_keyframes.clone();
        let last_frame = (snapshot.frame_count - 1).max(1);
        let keyframe_ink = p.grip;
        div()
            .id("video-scrubber")
            .w_full()
            .h(px(0.))
            .flex()
            .items_center()
            .child(
                div()
                    .id("video-scrubber-hit")
                    .relative()
                    .w_full()
                    .h(px(16.))
                    .flex()
                    .items_center()
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        if view.timeline.hovering_scrubber != *hovered {
                            view.timeline.hovering_scrubber = *hovered;
                            cx.notify();
                        }
                    }))
                    // `BaseSlider` converts a pointer position to a value
                    // through `SliderState::bounds`, and only `SliderIndicator`
                    // records those bounds at prepaint. Without it the bounds
                    // stay zero, every click divides by zero and the seek snaps
                    // to frame 0 with an invisible (NaN) fill, so the indicator
                    // stays here as the invisible value-mapping surface even
                    // though the track and knob are painted below by hand.
                    .child(
                        SliderIndicator::new(&slider)
                            .absolute()
                            .left(px(5.))
                            .right(px(5.))
                            .top_0()
                            .bottom_0(),
                    )
                    .child(
                        BaseSlider::new(&slider)
                            .disabled(!enabled)
                            .w_full()
                            .h(px(16.))
                            .px(px(5.))
                            .flex()
                            .items_center()
                            .child(
                                SliderTrack::new(&slider)
                                    .disabled(!enabled)
                                    .w_full()
                                    .h(px(16.)),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(5.))
                            .right(px(5.))
                            .top_0()
                            .bottom_0()
                            .with_spring(
                                gpui_kit::ElementId::from("video-scrubber-thickness"),
                                gpui_kit::SpringAnimation::new(SCRUB_SPRING).to(target),
                                move |layer, at| {
                                    // The bottom edge stays on the seam and the
                                    // bar grows upward, so thickening reads as
                                    // the line lifting rather than swelling both
                                    // ways into the readout and transport rows.
                                    const BASE: f32 = 9.5;
                                    let track = 3. + 3. * at;
                                    layer
                                        .child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top(px(BASE - track))
                                                .h(px(track))
                                                .rounded_full()
                                                .bg(groove)
                                                .child(
                                                    // Square where it meets the
                                                    // playhead: only the bar's
                                                    // outer ends carry the
                                                    // rounding, so the fill stops
                                                    // flat against the needle
                                                    // instead of bulging into it.
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .top_0()
                                                        .h_full()
                                                        .w(gpui_kit::relative(end))
                                                        .rounded_tl(px(track / 2.))
                                                        .rounded_bl(px(track / 2.))
                                                        // At the very end the fill
                                                        // *is* the bar's right end,
                                                        // so it takes the rounding
                                                        // back rather than leaving a
                                                        // square tip.
                                                        .when(end > 0.995, |d| {
                                                            d.rounded_tr(px(track / 2.))
                                                                .rounded_br(px(track / 2.))
                                                        })
                                                        .bg(accent),
                                                ),
                                        )
                                        .child({
                                            let keyframes = keyframes.clone();
                                            canvas(
                                                |_, _, _| (),
                                                move |bounds, _, window, _| {
                                                    let width = f32::from(bounds.size.width);
                                                    let mut previous_x = None;
                                                    for &frame in keyframes.iter() {
                                                        let x = (frame as f32 / last_frame as f32
                                                            * width)
                                                            .round();
                                                        // Dense lists need only one tick per pixel.
                                                        if previous_x == Some(x) {
                                                            continue;
                                                        }
                                                        previous_x = Some(x);
                                                        window.paint_quad(fill(
                                                            Bounds::new(
                                                                bounds.origin
                                                                    + point(px(x), px(2.)),
                                                                size(px(1.), px(7.5)),
                                                            ),
                                                            keyframe_ink,
                                                        ));
                                                    }
                                                },
                                            )
                                            .absolute()
                                            .size_full()
                                        })
                                        .child(
                                            // A playhead tick, not a dot: a short
                                            // vertical stroke that stands proud of
                                            // the bar. It shares the fill's colour
                                            // so the two read as one needle.
                                            div()
                                                .absolute()
                                                .left(gpui_kit::relative(end))
                                                .top(px(3.))
                                                .ml(px(-1.))
                                                .w(px(2.))
                                                .h(px(10.))
                                                .rounded_full()
                                                .bg(accent),
                                        )
                                },
                            ),
                    ),
            )
    }

    pub fn render(&self, snapshot: &Snapshot, cx: &mut Context<Workspace>) -> impl IntoElement {
        let p = Palette::current(cx);
        let width = self.controls_width.clone();
        let space = ((width.get() - 620.) / 160.).clamp(0., 1.);
        let compact = width.get() < 590.;
        let padding = px(5. + 8. * space);
        let chip_padding = px(if compact { 4. } else { 6. + 6. * space });
        let mut controls = div().id("video-transport").h_flex().w_full().flex_wrap()
            .gap(px(1. + 3. * space)).items_center()
            .on_prepaint(move |bounds, window, _| {
                let measured = f32::from(bounds.size.width);
                if width.replace(measured) != measured { window.request_animation_frame(); }
            })
            .child(
                Button::new("video-loop-playback")
                    .small().ghost().px(px(5. + 3. * space))
                    .child(gpui_kit::component::Icon::new(IconName::Repeat).size(px(15.)))
                    .accessibility_label("循环播放")
                    .tooltip("循环播放；播放当前行时循环该行，手动暂停不重播")
                    .selected(snapshot.appearance.loop_playback)
                    .on_click(cx.listener(|view, _, _, cx| {
                        let value = if view.snapshot.appearance.loop_playback { "0" } else { "1" };
                        view.preferences_request(json!({"action":"apply", "fields":{"Video/Loop Playback":value}}), cx);
                    })),
            )
            .child(
                Button::new("play-video").rounded(gpui_kit::px(999.)).small().px(padding).py(gpui_kit::px(3.))
                    .icon(if snapshot.playing { IconName::Pause } else { IconName::Play })
                    .label(if snapshot.playing { "暂停" } else { "播放" })
                    .primary()

                    .disabled(!snapshot.video)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":if view.snapshot.playing { "video/stop" } else { "video/play" }}), cx);
                    })),
            )
            .child(div().w(px(1.)).h(px(16.)).mx(px(2. + 6. * space)).bg(p.divider));
        for (id, label, icon, command) in [
            (
                "previous-keyframe",
                "上一关键帧（右键后退 5 秒）",
                IconName::SkipBack,
                "video/frame/prev/keyframe",
            ),
            (
                "previous-frame",
                "上一帧",
                IconName::ChevronLeft,
                "video/frame/prev",
            ),
            (
                "next-frame",
                "下一帧",
                IconName::ChevronRight,
                "video/frame/next",
            ),
            (
                "next-keyframe",
                "下一关键帧（右键前进 5 秒）",
                IconName::SkipForward,
                "video/frame/next/keyframe",
            ),
            (
                "line-start-frame",
                "句首",
                IconName::ArrowLeft,
                "video/jump/start",
            ),
            (
                "line-end-frame",
                "句尾",
                IconName::ArrowRight,
                "video/jump/end",
            ),
        ] {
            let enabled = snapshot.video;
            let button = Button::new(id)
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(padding)
                    .py(gpui_kit::px(3.))
                    .when(!id.starts_with("line-"), |button| {
                        button.child(gpui_kit::component::Icon::new(icon).size(gpui_kit::px(15.)))
                    })
                    .when(id.starts_with("line-"), |button| {
                        button.when(!compact, |button| button.icon(icon)).label(label)
                    })
                    .accessibility_label(label)
                    .tooltip(label)
                    .ghost()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |view, event: &gpui_kit::ClickEvent, _, cx| {
                        if matches!(event, gpui_kit::ClickEvent::Mouse(mouse) if mouse.up.button != gpui_kit::MouseButton::Left) {
                            return;
                        }
                        view.invoke(json!({"op":"command", "name":command}), cx)
                    }));
            controls = if enabled && id.ends_with("-keyframe") {
                controls.child(div().child(button).on_mouse_down(
                    gpui_kit::MouseButton::Right,
                    cx.listener(move |view, _, window, cx| {
                        view.claim_key_focus(crate::KeyFocus::Video, window, cx);
                        view.skip_video(id == "next-keyframe", cx);
                        cx.stop_propagation();
                    }),
                ))
            } else {
                controls.child(button)
            };
        }
        controls = controls.child(div().flex_1()).child(
            crate::page::toggle_chip(
                cx,
                "video-show-keyframes",
                "显示关键帧",
                snapshot.video_show_keyframes,
                false,
            )
            .px(chip_padding)
            .on_click(cx.listener(|view, _, _, cx| {
                let value = if view.snapshot.video_show_keyframes { "0" } else { "1" };
                view.preferences_request(
                    json!({"action":"apply", "fields":{"Video/Slider/Show Keyframes":value}}),
                    cx,
                );
            }))
        ).child(
            crate::page::toggle_chip(cx, "video-arrow-step",
                if self.five_second_arrows { "左右键 5 秒" } else { "左右键 1 帧" },
                self.five_second_arrows, false)
                .px(chip_padding)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.timeline.five_second_arrows = !view.timeline.five_second_arrows;
                    view.claim_key_focus(crate::KeyFocus::Video, window, cx);
                    cx.notify();
                })),
        ).child(
            crate::page::toggle_chip(
                cx,
                "video-seek-double-click",
                "双击跳转",
                snapshot.appearance.seek_on_double_click,
                false,
            )
            .px(chip_padding)
            .on_click(cx.listener(|view, _, _, cx| {
                let value = if view.snapshot.appearance.seek_on_double_click {
                    "0"
                } else {
                    "1"
                };
                view.preferences_request(
                    json!({"action":"apply", "fields":{"Video/Seek On Double Click":value}}),
                    cx,
                );
            })),
        );
        let mut on_screen = String::new();
        if snapshot.video {
            use std::fmt::Write;
            for line in snapshot.lines.iter().filter(|line| {
                !line.comment && line.start <= snapshot.video_time && snapshot.video_time < line.end
            }) {
                if !on_screen.is_empty() {
                    on_screen.push(',');
                }
                let _ = write!(on_screen, "{}", line.row + 1);
            }
        }
        if on_screen.is_empty() {
            on_screen.push('—');
        }
        div()
            .id("video-playback-controls")
            .v_flex()
            .flex_shrink_0()
            .min_h(px(74.))
            .rounded_b(px(crate::workspace_theme::RADIUS_LG - 1.))
            .bg(p.surface)
            // The divider belongs to the readout above: the transport block
            // must not paint over the seek bar that rides on this edge.
            .when(snapshot.video, |block| {
                block.child(self.scrubber(snapshot, cx))
            })
            .child(
                div()
                    .v_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .child(
                        div().h_flex().flex_wrap().items_center().gap_3().child(
                            div()
                                .font_family(Theme::global(cx).mono_font_family.clone())
                                .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                                .text_color(p.muted)
                                .child(format!(
                                    "{} / {} · 帧 {} / {} · {:.2}× · 字幕 #{on_screen}",
                                    format_time(snapshot.video_time),
                                    format_time(snapshot.video_duration),
                                    snapshot.frame,
                                    (snapshot.frame_count - 1).max(0),
                                    snapshot.playback_rate
                                )),
                        ),
                    )
                    .child(controls),
            )
    }
}
