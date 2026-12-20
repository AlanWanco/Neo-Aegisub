use super::*;

impl Workspace {
    fn render_workspace_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let enabled = |name: &str| {
            self.catalog
                .command(name)
                .is_some_and(|command| command.can_invoke())
        };
        div().h_flex().items_center().gap_2().flex_shrink_0().occlude()
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("open-subtitles")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .icon(IconName::FolderOpen)
                    .label("打开")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.pick_file("subtitle", cx))),
            )
            .child(
                Button::new("save-subtitles")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .icon(IconName::Save)
                    .label("保存")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"subtitle/save"}), cx)
                    })),
            )
            .child(div().w(px(1.)).h(px(20.)).mx_1().bg(p.divider))
            .child(
                Button::new("undo")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::Undo2).size(px(15.)))
                    .accessibility_label("撤销")
                    .tooltip("撤销")
                    .ghost()
                    .disabled(!enabled("edit/undo"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"edit/undo"}), cx)
                    })),
            )
            .child(
                Button::new("redo")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .child(Icon::new(IconName::Redo2).size(px(15.)))
                    .accessibility_label("重做")
                    .tooltip("重做")
                    .ghost()
                    .disabled(!enabled("edit/redo"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.invoke(json!({"op":"command", "name":"edit/redo"}), cx)
                    })),
            )
            .child(div().w(px(1.)).h(px(20.)).mx_1().bg(p.divider))
            .child(
                Button::new("open-video")
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .icon(IconName::Play)
                    .label("视频")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.pick_file("video", cx))),
            )
            .when(self.video_popped, |bar| {
                bar.child(
                    Button::new("raise-video-window")
                        .small()
                        .ghost()
                        .rounded_full()
                        .icon(Panel::Video.icon())
                        .label("显示小窗")
                        .tooltip("恢复并置前当前项目的视频窗口")
                        .on_click(cx.listener(|view, _, _, cx| view.show_video_window(cx))),
                )
            })
            .child(
                div()
                    .ml_2()
                    .h_flex()
                    .gap_1()
                    .items_center()
                    .text_size(px(11.))
                    .text_color(if self.snapshot.modified {
                        p.warning
                    } else {
                        p.success
                    })
                    .child(
                        Icon::new(if self.snapshot.modified {
                            IconName::Asterisk
                        } else {
                            IconName::CircleCheck
                        })
                        .size(px(12.)),
                    )
                    .child(if self.snapshot.modified {
                        "未保存"
                    } else {
                        "已保存"
                    }),
            )
    }

    pub(super) fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let filename = std::path::Path::new(&self.snapshot.file)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("未命名字幕");
        div()
            .h_flex()
            .h(px(42.))
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .items_center()
            .bg(p.surface)
            .border_b_1()
            .border_color(p.divider)
            .child(
                div()
                    .h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(16.))
                            .font_semibold()
                            .child(self.active_panel.label()),
                    )
                    .child(
                        div()
                            .h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .text_size(px(11.))
                            .text_color(p.muted)
                            .child(Icon::new(IconName::FileText).size(px(12.)).flex_shrink_0())
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(filename.to_owned()),
                            ),
                    ),
            )
            .when(cfg!(target_os = "macos"), |bar| bar.child(self.render_workspace_actions(cx)))
    }

    pub(super) fn render_legacy_menus(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let active = self.menu_open.or(self.menu_hovered);
        let geometry = self.menu_rows.borrow();
        let target = geometry.first().zip(geometry.get(active.unwrap_or(self.menu_last)))
            .map(|(first, selected)| (f32::from(selected.origin.x - first.origin.x), f32::from(selected.size.width)));
        drop(geometry);
        let motion = gpui_kit::base::Spring::new(Duration::from_millis(280)).with_damping(0.85);
        let left = gpui_kit::base::spring("legacy-menu-indicator-x", target.map_or(0., |b| b.0), motion, window, cx);
        let width = gpui_kit::base::spring("legacy-menu-indicator-width", target.map_or(0., |b| b.1), motion, window, cx);
        let opacity = gpui_kit::base::transition("legacy-menu-indicator-opacity",
            if active.is_some() { 1_f32 } else { 0_f32 },
            gpui_kit::base::Transition::new(Duration::from_millis(100)), window, cx);
        let mut index = 0usize;
        let mut menus = div().h_flex().items_center().gap_1().flex_shrink_0();
        for section in self.catalog.main_menus() {
            let weak = cx.weak_entity();
            let refresh_weak = weak.clone();
            let label = section.label;
            let items = section.items;
            let rows = self.menu_rows.clone();
            let menu_index = index;
            index += 1;
            let mut wrapper = div().id(format!("legacy-menu-hit-{menu_index}"))
                .relative().flex_shrink_0()
                .on_prepaint(move |bounds, window, _| {
                    let mut rows = rows.borrow_mut();
                    if rows.len() <= menu_index { rows.resize(menu_index + 1, Default::default()); }
                    if rows[menu_index] != bounds {
                        rows[menu_index] = bounds;
                        window.request_animation_frame();
                    }
                })
                .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                    if *hovered {
                        view.menu_hovered = Some(menu_index);
                        view.menu_last = menu_index;
                    } else if view.menu_hovered == Some(menu_index) {
                        view.menu_hovered = None;
                    }
                    cx.notify();
                }));
            if menu_index == 0 && target.is_some() {
                wrapper = wrapper.child(div().absolute().top_0().h_full()
                    .left(px(left)).w(px(width.max(0.))).rounded_full()
                    .bg(p.selected).opacity(opacity.clamp(0., 1.)));
            }
            menus = menus.child(wrapper.child(
                Button::new(format!("legacy-menu-{label}"))
                    .icon(IconName::Menu)
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(7.))
                    .py(gpui_kit::px(3.))
                    .label(label)
                    .ghost()
                    .dropdown_menu(move |menu, window, cx| {
                        populate_menu(
                            menu,
                            items.clone(),
                            weak.clone(),
                            window,
                            cx,
                        )
                    })
                    .on_open_change(move |open, _, cx| {
                        let _ = refresh_weak.update(cx, |view, cx| {
                            if *open {
                                view.menu_open = Some(menu_index);
                                view.menu_last = menu_index;
                                view.refresh_catalog(cx);
                            } else if view.menu_open == Some(menu_index) {
                                view.menu_open = None;
                            }
                            cx.notify();
                        });
                    }),
            ));
        }
        let row = div().h_flex().flex_wrap().items_center().gap_2()
            .w_full().min_w_0().pr_2().py_1().min_h(px(38.))
            .child(menus.occlude()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation()))
            .child(div().h_flex().items_center().gap_2().ml_auto().flex_shrink_0().occlude()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_workspace_actions(cx))
                .child(
                    Button::new("command-browser")
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(13.))
                        .py(gpui_kit::px(3.))
                        .icon(IconName::Search)
                        .label("搜索命令")
                        .ghost()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.active_panel = Panel::Commands;
                            view.refresh_catalog(cx);
                            cx.notify();
                        })),
                ));
        gpui_kit::component::TitleBar::new()
            .h_auto().min_h(px(38.)).bg(p.surface).border_color(p.divider)
            .on_close_window(cx.listener(|view, _, _, cx| {
                view.request_document_action(DocumentAction::Quit, cx);
            }))
            .child(row)
    }

    pub(super) fn render_commands(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.command_search.read(cx).value().to_lowercase();
        let commands: Vec<_> = self
            .catalog
            .commands
            .iter()
            .filter(|command| {
                command.surface != "internal"
                    && (query.is_empty()
                        || format!("{} {} {}", command.name, command.label, command.help)
                            .to_lowercase()
                            .contains(&query))
            })
            .cloned()
            .collect();
        let count = commands.len();
        let weak = cx.weak_entity();
        page::page(cx, "commands-panel")
            .child(page::toolbar([
                Input::new(&self.command_search)
                    .id("command-search")
                    .w(px(320.))
                    .into_any_element(),
                Button::new("refresh-command-catalog").icon(IconName::RefreshCw).rounded(gpui_kit::px(999.)).small().px(gpui_kit::px(13.)).py(gpui_kit::px(3.))
                    .label("刷新状态")
                    .ghost()
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_catalog(cx)))
                    .into_any_element(),
                page::badge(cx, format!("{count} 项命令")).into_any_element(),
            ]))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(crate::workspace_theme::RADIUS_LG))
                    .border_1()
                    .border_color(crate::workspace_theme::Palette::current(cx).border)
                    .bg(crate::workspace_theme::Palette::current(cx).surface)
                    .shadow(page::card_shadow(Theme::global(cx).is_dark()))
                    .child(uniform_list("legacy-command-list", count, cx.processor(move |_, range: Range<usize>, _, cx| {
                range.map(|index| {
                    let command = commands[index].clone();
                    let name = command.name.clone();
                    let weak = weak.clone();
                    div().w_full().h(px(68.)).px_2().border_b_1().border_color(Theme::global(cx).border).h_flex().gap_3().items_center()
                        .child(div().flex_1().min_w_0()
                            .child(div().text_sm().child(format!("{}{}", if command.active { "✓ " } else { "" }, command.label)))
                            .child(div().text_xs().text_color(Theme::global(cx).muted_foreground).child(format!("{} · {}", command.name, command.help))))
                        .child(div().w(px(120.)).flex_shrink_0().text_xs().child(command.surface_label()))
                        .child(div().w(px(100.)).flex_shrink_0().text_xs().child(command.shortcut.clone()))
                        .child(Button::new(format!("invoke-{name}")).icon(IconName::Play).rounded(gpui_kit::px(999.)).small().px(gpui_kit::px(13.)).py(gpui_kit::px(3.)).label("执行").disabled(!command.can_invoke()).on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| view.invoke(json!({"op":"command", "name":name}), cx));
                        }))
                }).collect()
            })).size_full()),
            )
    }

    pub(super) fn activate_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        if self.active_panel == Panel::Visual && panel != Panel::Visual {
            // Leaving the page mid-drag must not leave the tool holding a
            // button it will never see released.
            self.visual.dragging = false;
            self.visual.queue.clear();
            self.queue_visual(json!({"action":"cancel"}), cx);
        }
        self.active_panel = panel;
        if panel == Panel::Visual {
            // The overlay still holds the picture from the last visit, and
            // nothing else asks for a new one unless the layout moved.
            self.queue_visual(json!({"action":"draw"}), cx);
        }
        if panel == Panel::Commands {
            self.refresh_catalog(cx);
        }
        if panel == Panel::Styles || panel == Panel::Project {
            self.refresh_document(cx);
        }
        if panel == Panel::Styles {
            self.refresh_library(cx);
        }
        if panel == Panel::VideoSettings {
            self.video_settings_request("state", cx);
        }
        if panel == Panel::Preferences {
            self.preferences_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Hotkeys {
            self.hotkey_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Paste {
            self.paste_request(false, cx);
        }
        if panel == Panel::Files {
            self.file_tools_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Attachments {
            self.attachment_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Spelling {
            self.spelling_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Search {
            self.find_panel.focus_pending = true;
            self.search_request("state", cx);
        }
        if panel == Panel::Processor {
            self.processor_request("state", cx);
        }
        if panel == Panel::Resample {
            self.resample_request("state", cx);
        }
        if panel == Panel::Automation {
            self.automation_request(json!({"action":"state"}), cx);
        }
        if panel == Panel::Timing {
            self.shift_times_request("state", cx);
        }
        if panel == Panel::Translation {
            self.translation_action("start", cx);
        }
        if panel == Panel::Styling {
            self.styling.line_id = -1;
            self.styling.focus_pending = true;
            self.refresh_document(cx);
            self.styling_action("start", None, cx);
        }
        cx.notify();
    }

    pub(super) fn render_menu(&self, window: &mut Window, sidebar_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let compact = self
            .sidebar_collapsed
            .unwrap_or(f32::from(window.viewport_size().width) < 1150.);
        let toggle_label = if compact {
            "展开侧栏"
        } else {
            "折叠侧栏"
        };
        let label_opacity = ((sidebar_width - 80.) / 84.).clamp(0., 1.);
        let geometry = self.sidebar_rows.borrow();
        let mut row_index = 0usize;
        let selected_index = [Panel::Subtitles, Panel::Visual, Panel::Translation,
            Panel::Styles, Panel::Styling, Panel::Timing, Panel::Processor,
            Panel::Resample, Panel::Search, Panel::Spelling, Panel::Paste,
            Panel::Project, Panel::VideoSettings, Panel::Automation, Panel::Attachments,
            Panel::Files, Panel::Preferences, Panel::Hotkeys, Panel::Commands]
            .iter().position(|panel| *panel == self.sidebar_selected).unwrap_or(0);
        let indicator_top = geometry.first().zip(geometry.get(selected_index))
            .map(|(first, selected)| selected.origin.y - first.origin.y);
        drop(geometry);
        let indicator_y = gpui_kit::base::spring("sidebar-selection-y",
            indicator_top.map_or(0., f32::from),
            gpui_kit::base::Spring::new(Duration::from_millis(280)).with_damping(0.85), window, cx);
        let mut navigation = div()
            .id("workspace-navigation")
            .v_flex()
            .min_h_0()
            .flex_1()
            .gap_1()
            .px_3()
            .py_4()
            .overflow_y_scrollbar();
        for (group, panels) in [
            (
                "工作区",
                vec![Panel::Subtitles, Panel::Visual, Panel::Translation],
            ),
            (
                "字幕工具",
                vec![
                    Panel::Styles,
                    Panel::Styling,
                    Panel::Timing,
                    Panel::Processor,
                    Panel::Resample,
                    Panel::Search,
                    Panel::Spelling,
                    Panel::Paste,
                ],
            ),
            (
                "项目与设置",
                vec![
                    Panel::Project,
                    Panel::VideoSettings,
                    Panel::Automation,
                    Panel::Attachments,
                    Panel::Files,
                    Panel::Preferences,
                    Panel::Hotkeys,
                    Panel::Commands,
                ],
            ),
        ] {
            navigation = navigation.child(
                div()
                    .mt_4()
                    .mb_2()
                    .px_2()
                    .text_size(px(11.))
                    .text_color(p.muted)
                    .h(px(14.))
                    .overflow_hidden()
                    .opacity(label_opacity)
                    .child(group),
            );
            for panel in panels {
                let selected = self.sidebar_selected == panel;
                let content = div()
                    .relative()
                    .w_full()
                    .h_full()
                    .overflow_hidden()
                    .child(div().absolute().top_0().bottom_0().w(px(16.))
                        .left(gpui_kit::relative((1. - label_opacity) * 0.5))
                        .ml(px(-8. * (1. - label_opacity)))
                        .h_flex().items_center().justify_center()
                        .child(Icon::new(panel.icon()).size(px(15.))))
                    .child(div().absolute().left(px(24.)).top_0().bottom_0().w(px(104.))
                        .h_flex().items_center().opacity(label_opacity)
                        .text_size(px(13.)).whitespace_nowrap().child(panel.label()));
                let button = Button::new(format!("panel-{}", panel.label()))
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .ghost()
                    .when(selected && indicator_top.is_none(), |button| button.bg(p.selected))
                    .when(selected, |button| button.text_color(p.accent))
                    .accessibility_label(panel.label())
                    .tooltip(panel.label())
                    .w_full()
                    .h(px(36.))
                    .px_2()
                    .child(content)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        // The workspace window keeps the subtitle editor; every
                        // tool is its own window, so a tool never replaces the
                        // editing context the user is working in.
                        if panel == Panel::Subtitles {
                            view.activate_panel(panel, window, cx);
                            view.sidebar_selected = panel;
                        } else {
                            match focus_or_open_panel_window(cx, view.bridge.clone(), panel) {
                                Ok(_) => { view.sidebar_selected = panel; cx.notify(); }
                                Err(error) => eprintln!("Could not open tool window: {error:#}"),
                            }
                        }
                    }));
                let rows = self.sidebar_rows.clone();
                let index = row_index;
                row_index += 1;
                let mut row = div().relative().w_full().on_prepaint(move |bounds, window, _| {
                    let mut rows = rows.borrow_mut();
                    if rows.len() <= index { rows.resize(index + 1, Default::default()); }
                    if rows[index] != bounds {
                        rows[index] = bounds;
                        window.request_animation_frame();
                    }
                });
                if index == 0 && indicator_top.is_some() {
                    row = row.child(div().absolute().left_0().w_full().h(px(36.))
                        .rounded_full().bg(p.selected).top(px(indicator_y)));
                }
                let row = row.child(button);
                navigation = navigation.child(row);
            }
        }
        div()
            .v_flex()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .w(px(sidebar_width))
            .flex_shrink_0()
            .bg(p.canvas)
            .border_r_1()
            .border_color(p.divider)
            .when(cfg!(target_os = "macos") && !window.is_fullscreen(), |sidebar| {
                sidebar.child(div().id("traffic-light-strip").flex_shrink_0()
                    .child(gpui_kit::component::TitleBar::new()
                        .pl_0().bg(p.canvas).border_b_0()))
            })
            .child(
                div()
                    .relative()
                    .h_flex()
                    .h(px(if cfg!(target_os = "macos") { 48. } else { 64. }))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(div().absolute().left(px(12.)).w(px(104.))
                        .overflow_hidden().opacity(label_opacity)
                        .v_flex().whitespace_nowrap()
                        .child(div().font_semibold().text_size(px(15.)).child("Neo Aegisub"))
                        .child(div().text_size(px(11.)).text_color(p.muted).child("字幕工作台")))
                    .child(
                        // Button::icon() renders nothing inside this header row,
                        // so the icon goes in as an explicit child like the nav
                        // rows do.
                        Button::new("toggle-sidebar")
                            .rounded(gpui_kit::px(999.))
                            .ml_auto()
                            .when(compact && cfg!(target_os = "macos"), |button| button.mr_auto())
                            .small()
                            .px(gpui_kit::px(11.))
                            .py(gpui_kit::px(3.))
                            .ghost()
                            .accessibility_label(toggle_label)
                            .tooltip(toggle_label)
                            .child(
                                Icon::new(if compact {
                                    IconName::PanelLeftOpen
                                } else {
                                    IconName::PanelLeftClose
                                })
                                .size(px(16.))
                                .text_color(p.muted),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sidebar_collapsed = Some(!compact);
                                cx.notify();
                            })),
                    ),
            )
            .child(navigation)
    }
}
