use super::*;

const WINDOW_BUTTON_WIDTH: f32 = 46.;

struct TitleBarDrag(bool);

impl Render for TitleBarDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const PANEL_GROUPS: &[(&str, &[Panel])] = &[
    ("工作区", &[Panel::Subtitles, Panel::Visual, Panel::Translation]),
    ("字幕工具", &[Panel::Styles, Panel::Styling, Panel::Timing, Panel::Processor,
        Panel::Resample, Panel::Search, Panel::Spelling, Panel::Paste]),
    ("项目与设置", &[Panel::Project, Panel::VideoSettings, Panel::Automation, Panel::Attachments,
        Panel::Files, Panel::Preferences, Panel::Hotkeys, Panel::Commands]),
];

impl Workspace {
    fn render_workspace_actions(&self, icons_only: bool, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .when(!icons_only, |button| button.label("打开"))
                    .accessibility_label("打开字幕").tooltip("打开字幕")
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
                    .when(!icons_only, |button| button.label("保存"))
                    .accessibility_label("保存字幕").tooltip("保存字幕")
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
                    .when(!icons_only, |button| button.label("视频"))
                    .accessibility_label("打开视频").tooltip("打开视频")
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
                        .when(!icons_only, |button| button.label("显示小窗"))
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
        let filename = self.snapshot.subtitle_filename().unwrap_or("未命名字幕");
        div()
            .h_flex()
            .h(px(42.))
            .when(cfg!(target_os = "macos"), |bar| bar.flex_1().min_w_0())
            .when(!cfg!(target_os = "macos"), |bar| bar.w_full().flex_shrink_0())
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
            .when(cfg!(target_os = "macos"), |bar| bar.child(self.render_workspace_actions(false, cx)))
    }

    fn open_navigation_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        if panel == Panel::Subtitles {
            self.activate_panel(panel, window, cx);
        } else if let Err(error) = focus_or_open_panel_window(cx, self.bridge.clone(), panel) {
            eprintln!("Could not open tool window: {error:#}");
            return;
        }
        cx.notify();
    }

    pub(super) fn compact_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.weak_entity();
        let refresh = weak.clone();
        let menu_label = if cfg!(target_os = "macos") { "导航菜单" } else { "主菜单" };
        div().h_flex().h_full().flex_shrink_0().items_center().occlude()
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .px_1()
            .child(Button::new("workspace-menu").ghost().size(px(32.)).p_0().rounded(px(6.))
                .accessibility_label(menu_label).tooltip(menu_label)
                .child(Icon::new(IconName::Menu).size(px(15.)))
                .dropdown_menu(move |mut menu, window, cx| {
                    if !cfg!(target_os = "macos") {
                        let sections = weak.upgrade().map(|view| view.read(cx).catalog.main_menus()).unwrap_or_default();
                        for section in sections {
                            let target = weak.clone();
                            menu = menu.submenu(section.label, window, cx, move |menu, window, cx| {
                                populate_menu(menu, section.items.clone(), target.clone(), window, cx)
                            });
                        }
                        menu = menu.separator();
                    }
                    for &(group, panels) in PANEL_GROUPS {
                        let target = weak.clone();
                        menu = menu.submenu(group, window, cx, move |mut menu, _, _| {
                            for &panel in panels {
                                let target = target.clone();
                                menu = menu.item(PopupMenuItem::new(panel.label()).on_click(move |_, window, cx| {
                                    let _ = target.update(cx, |view, cx| view.open_navigation_panel(panel, window, cx));
                                }));
                            }
                            menu
                        });
                    }
                    menu
                })
                .on_open_change(move |open, _, cx| {
                    if *open && !cfg!(target_os = "macos") {
                        let _ = refresh.update(cx, |view, cx| view.refresh_catalog(cx));
                    }
                }))
    }

    pub(super) fn render_legacy_menus(&self, window: &mut Window, sidebar_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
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
        // Reserve the caption buttons before budgeting for menus and actions.
        let available = window.viewport_size().width - px(sidebar_width + 3. * WINDOW_BUTTON_WIDTH);
        let actions = if self.video_popped { 720. } else { 620. };
        let icons_only = available < px(actions + 48.);
        // Text-only menus need less room than the former icon-and-label buttons.
        let dropdown = sidebar_width == 0. || available < px(actions + 480.);
        for section in (!dropdown).then(|| self.catalog.main_menus()).unwrap_or_default() {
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
        let row = div().h_flex().items_center().gap_2()
            .w_full().h_full().min_w_0().pr_2()
            .when(dropdown, |row| row.child(self.compact_menu(cx)))
            .when(!dropdown, |row| row.child(menus.occlude()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())))
            .child(div().h_flex().items_center().gap_2().ml_auto().flex_shrink_0().occlude()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.render_workspace_actions(icons_only, cx))
                .child(
                    Button::new("command-browser")
                        .rounded(gpui_kit::px(999.))
                        .small()
                        .px(gpui_kit::px(13.))
                        .py(gpui_kit::px(3.))
                        .icon(IconName::Search)
                        .when(!icons_only, |button| button.label("搜索命令"))
                        .accessibility_label("搜索命令").tooltip("搜索命令")
                        .ghost()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.active_panel = Panel::Commands;
                            view.refresh_catalog(cx);
                            cx.notify();
                        })),
                ));
        let is_linux = cfg!(target_os = "linux");
        let is_client_decorated = matches!(window.window_decorations(), gpui_kit::Decorations::Client { .. });
        let drag = window.use_state(cx, |_, _| TitleBarDrag(false));
        use gpui_kit::component::InteractiveElementExt as _;
        div()
            .id("title-bar")
            .h_flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(42.))
            .flex_shrink_0()
            .when(!dropdown, |bar| bar.pl_3())
            .bg(p.surface)
            .border_b_1()
            .border_color(p.divider)
            .when(is_linux, |bar| bar.on_double_click(|_, window, _| window.zoom_window()))
            .on_mouse_down_out(window.listener_for(&drag, |state, _, _, _| state.0 = false))
            .on_mouse_down(gpui_kit::MouseButton::Left, window.listener_for(&drag, |state, _, _, _| state.0 = true))
            .on_mouse_up(gpui_kit::MouseButton::Left, window.listener_for(&drag, |state, _, _, _| state.0 = false))
            .on_mouse_move(window.listener_for(&drag, |state, _, window, _| {
                if state.0 {
                    state.0 = false;
                    window.start_window_move();
                }
            }))
            .child(
                div()
                    .id("bar")
                    .h_flex()
                    .items_center()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .window_control_area(gpui_kit::WindowControlArea::Drag)
                    .when(is_linux && is_client_decorated, |bar| {
                        bar.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .on_mouse_down(gpui_kit::MouseButton::Right, |ev, window, _| {
                                    window.show_window_menu(ev.position);
                                }),
                        )
                    })
                    .child(row),
            )
            .child(self.render_window_controls(window, cx))
    }

    fn render_window_controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cfg!(target_os = "macos") {
            return div().id("window-controls");
        }
        #[cfg(target_os = "linux")]
        if !matches!(window.window_decorations(), gpui_kit::Decorations::Client { .. }) {
            return div().id("window-controls");
        }
        let p = Palette::current(cx);
        let hover_bg = Theme::global(cx).button_hover;
        let is_windows = cfg!(target_os = "windows");
        let is_linux = cfg!(target_os = "linux");
        let supported = window.window_controls();
        let control = |id: &'static str, icon: IconName, area: gpui_kit::WindowControlArea, close: bool| {
            let hover = if close { gpui_kit::rgb(0xe81123).into() } else { hover_bg };
            let active = if close { gpui_kit::rgb(0xc50f1f).into() } else { p.selected };
            let hover_fg = if close { gpui_kit::rgb(0xffffff).into() } else { p.text };
            div()
                .id(id)
                .flex()
                .w(px(WINDOW_BUTTON_WIDTH))
                .h_full()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .text_color(p.text)
                .hover(move |style| style.bg(hover).text_color(hover_fg))
                .active(move |style| style.bg(active).text_color(hover_fg))
                .when(is_windows, |button| button.window_control_area(area))
                .child(Icon::new(icon).size(px(14.)))
        };
        div()
            .id("window-controls")
            .h_flex()
            .h_full()
            .flex_shrink_0()
            .items_center()
            .when(supported.minimize, |controls| {
                let button = control("window-minimize", IconName::WindowMinimize, gpui_kit::WindowControlArea::Min, false);
                controls.child(button.when(is_linux, |button| {
                    button
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(|_, window, cx| {
                            cx.stop_propagation();
                            window.minimize_window();
                        })
                }))
            })
            .when(supported.maximize, |controls| {
                let icon = if window.is_maximized() {
                    IconName::WindowRestore
                } else {
                    IconName::WindowMaximize
                };
                let button = control("window-maximize", icon, gpui_kit::WindowControlArea::Max, false);
                controls.child(button.when(is_linux, |button| {
                    button
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(|_, window, cx| {
                            cx.stop_propagation();
                            window.zoom_window();
                        })
                }))
            })
            .child({
                let button = control("window-close", IconName::WindowClose, gpui_kit::WindowControlArea::Close, true);
                button.when(is_linux, |button| {
                    button
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            view.request_document_action(DocumentAction::Quit, cx);
                        }))
                })
            })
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

    pub(super) fn render_menu(&self, window: &mut Window, sidebar_width: f32, collapsed: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let toggle_label = if collapsed { "展开侧栏" } else { "折叠侧栏" };
        let expansion = ((sidebar_width - SIDEBAR_RAIL) / (SIDEBAR_WIDTH - SIDEBAR_RAIL)).clamp(0., 1.);
        let inset = (1. - expansion) * (SIDEBAR_RAIL - 56.) / 2.;
        let geometry = self.sidebar_rows.borrow();
        let mut row_index = 0usize;
        let indicator_top = self.sidebar_hover_row.and_then(|index| {
            Some(f32::from(geometry.get(index)?.origin.y - geometry.first()?.origin.y))
        });
        drop(geometry);
        let indicator_y = indicator_top.map(|top| gpui_kit::base::transition("sidebar-hover-y", top,
            gpui_kit::base::Transition::new(Duration::from_millis(240)), window, cx));
        let mut navigation = div()
            .id("workspace-navigation")
            .v_flex()
            .min_h_0()
            .flex_1()
            .gap_1()
            .px_3()
            .py_4()
            .overflow_y_scrollbar();
        for &(group, panels) in PANEL_GROUPS {
            navigation = navigation.when(expansion > 0., |nav| nav.child(
                div()
                    .mt(px(16. * expansion))
                    .mb(px(12. * expansion - 4.))
                    .px_2()
                    .opacity(expansion)
                    .whitespace_nowrap()
                    .text_size(px(crate::workspace_theme::WORKSPACE_DETAIL))
                    .text_color(p.muted)
                    .h(px(14. * expansion))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(group),
            ));
            for &panel in panels {
                let selected = panel == Panel::Subtitles;
                let content = div().h_flex().w_full().overflow_hidden().items_center().gap_2()
                    .child(div().ml(px(inset)).flex_shrink_0().child(Icon::new(panel.icon()).size(px(15.))))
                    .when(expansion > 0., |row| row.child(div().opacity(expansion)
                        .text_size(px(crate::workspace_theme::WORKSPACE_TEXT)).whitespace_nowrap().child(panel.label())));
                let button = Button::new(format!("panel-{}", panel.label()))
                    .rounded(gpui_kit::px(999.))
                    .small()
                    .px(gpui_kit::px(13.))
                    .py(gpui_kit::px(3.))
                    .custom(ButtonCustomVariant::new(cx).foreground(if selected { p.accent } else { p.text }))
                    .accessibility_label(panel.label())
                    .tooltip(panel.label())
                    .w_full()
                    .h(px(36.))
                    .px_2()
                    .child(content)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_navigation_panel(panel, window, cx);
                    }));
                let rows = self.sidebar_rows.clone();
                let index = row_index;
                row_index += 1;
                let mut row = div().id(("sidebar-row", index)).relative().w_full()
                    .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                        if *hovered {
                            view.sidebar_hover_row = (!selected).then_some(index);
                        } else if view.sidebar_hover_row == Some(index) {
                            view.sidebar_hover_row = None;
                        } else {
                            return;
                        }
                        cx.notify();
                    }))
                    .on_prepaint(move |bounds, window, _| {
                        let mut rows = rows.borrow_mut();
                        if rows.len() <= index { rows.resize(index + 1, Default::default()); }
                        if rows[index] != bounds {
                            rows[index] = bounds;
                            window.request_animation_frame();
                        }
                    });
                if let (0, Some(y)) = (index, indicator_y) {
                    row = row.child(div().absolute().left_0().w_full().h(px(36.))
                        .rounded_full().bg(p.selected).top(px(y)));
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
                    .when(expansion > 0., |header| header.child(div().absolute().opacity(expansion)
                        .left(px(12.)).w(px((sidebar_width - 60. - inset).max(0.)))
                        .overflow_hidden()
                        .v_flex().whitespace_nowrap()
                        .child(div().font_semibold().text_size(px(15.)).child("Neo Aegisub"))
                        .child(div().text_size(px(crate::workspace_theme::WORKSPACE_DETAIL)).text_color(p.muted).child("字幕工作台"))))
                    .child(
                        // Button::icon() renders nothing inside this header row,
                        // so the icon goes in as an explicit child like the nav
                        // rows do.
                        Button::new("toggle-sidebar")
                            .rounded(gpui_kit::px(999.))
                            .ml_auto()
                            .small()
                            .size(px(32.)).p_0()
                            .mr(px(inset))
                            .ghost()
                            .accessibility_label(toggle_label)
                            .tooltip(toggle_label)
                            .child(
                                Icon::new(if collapsed { IconName::PanelLeftOpen } else { IconName::PanelLeftClose })
                                .size(px(16.))
                                .text_color(p.muted),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sidebar_collapsed = Some(!collapsed);
                                cx.notify();
                            })),
                    ),
            )
            .child(navigation)
    }
}
