use super::*;

/// Cursor frames invalidate this cheap wrapper, leaving the cached workspace
/// subtree intact until document, viewport, or control state changes.
struct WorkspaceSurface {
    workspace: Entity<Workspace>,
    cursor: Option<Entity<AudioCursor>>,
}

impl Render for WorkspaceSurface {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().relative().size_full()
            .child(self.workspace.clone().cached(gpui_kit::StyleRefinement::default().size_full()))
            .children(self.cursor.clone())
    }
}

/// Tool windows open at the size their page actually needs: a page with two
/// fields has no business being as tall as the preferences list.
fn panel_window_size(panel: Panel) -> gpui_kit::Size<gpui_kit::Pixels> {
    let (width, height) = match panel {
        Panel::Subtitles => (1420., 920.),
        Panel::Styles => (1100., 720.),
        Panel::Styling => (640., 520.),
        Panel::Project => (720., 620.),
        Panel::Visual => (1100., 780.),
        // 16:9 plus the header and transport rows, so the picture opens at its
        // natural shape instead of a cramped letterbox.
        Panel::Video => (980., 640.),
        Panel::Translation => (700., 600.),
        Panel::Timing => (700., 660.),
        Panel::Processor => (900., 600.),
        Panel::Resample => (680., 620.),
        Panel::Search => (560., 640.),
        Panel::Paste => (620., 620.),
        Panel::VideoSettings => (680., 620.),
        Panel::Attachments => (900., 600.),
        Panel::Preferences => (1000., 780.),
        Panel::Hotkeys => (980., 780.),
        Panel::Files => (980., 700.),
        Panel::Spelling => (600., 440.),
        Panel::Automation => (900., 600.),
        Panel::Commands => (900., 720.),
    };
    size(px(width), px(height))
}

pub(super) fn open_workspace(
    cx: &mut App,
    bridge: Bridge,
    detached: Option<Panel>,
) -> Result<gpui_kit::WindowHandle<gpui_kit::component::Root>> {
    let window_bounds = match detached {
        Some(panel) => WindowBounds::centered(panel_window_size(panel), cx),
        None => WindowBounds::centered(size(px(1420.), px(920.)), cx),
    };
    let title: gpui_kit::SharedString = match detached {
        Some(panel) => format!("Neo Aegisub · {}", panel.label()).into(),
        None => "Neo Aegisub".into(),
    };
    let mut options = if detached.is_none() {
        gpui_kit::component::TitleBar::window_options()
    } else {
        WindowOptions::default()
    };
    options.window_bounds = Some(window_bounds);
    options.titlebar.get_or_insert_with(Default::default).title = Some(title);
    #[cfg(target_os = "linux")]
    if detached.is_none() {
        options.window_decorations = Some(gpui_kit::WindowDecorations::Client);
    }
    cx.open_window(
        options,
        move |window, cx| {
            if detached.is_some() {
                if let Some(parent) = MAIN_WINDOW.with(|main| *main.borrow()) {
                    // Defer until the caller's window update has returned: opening
                    // from the sidebar otherwise borrows the parent twice.
                    window.defer(cx, move |child, cx| {
                        if let Err(error) = parent
                            .update(cx, |_, parent, _| tool_window::attach(child, parent))
                            .and_then(|result| result)
                        {
                            eprintln!("Could not attach tool window to workspace: {error:#}");
                        }
                    });
                }
            } else {
                MAIN_WINDOW.with(|main| main.borrow_mut().replace(window.window_handle()));
            }
            cx.activate(true);
            window.activate_window();
            let poll_wake = bridge.poll_wake.clone();
            let workspace = cx.new(|cx| {
                let mut view = Workspace::new(bridge.clone(), poll_wake.clone(), window, cx);
                if let Some(panel) = detached {
                    view.detached = Some(panel);
                    // Go through the normal activation path so the panel asks the
                    // host for its state; assigning active_panel directly left the
                    // detached window stuck on disabled, uninitialised controls.
                    view.activate_panel(panel, window, cx);
                }
                view
            });
            if let Some(panel) = detached {
                PANEL_VIEWS.with(|views| {
                    views.borrow_mut().insert(panel, workspace.downgrade());
                });
            }
            if detached.is_none() {
                MAIN_VIEW.with(|main| main.borrow_mut().replace(workspace.downgrade()));
            }
            // The wx frame used to ask this itself, but by the time the GPUI
            // window is gone the host has no client to talk to and falls back to
            // a native modal. Ask here instead, while the card can still render.
            let close_target = workspace.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let Some(view) = close_target.upgrade() else {
                    return true;
                };
                // A closing tool window hands back whatever it borrowed: the
                // popped-out preview belongs to the subtitle window again.
                let popped = view.update(cx, |view, _| view.detached == Some(Panel::Video));
                if popped {
                    if let Some(main) = MAIN_VIEW.with(|main| main.borrow().clone()) {
                        let _ = main.update(cx, |main, cx| {
                            if main.video_popped {
                                main.video_popped = false;
                                // Frames stopped while the picture lived in the
                                // other window; ask for the current one again.
                                main.video_view.serial = -1;
                                main.refresh_video_frame(cx);
                                cx.notify();
                            }
                        });
                    }
                }
                view.update(cx, |view, cx| {
                    if view.detached.is_some() || !view.has_unsaved_changes() {
                        view.cancel_script_dialog(cx);
                        return true;
                    }
                    view.request_document_action(DocumentAction::Quit, cx);
                    false
                })
            });
            if detached.is_none() {
                let menu_target = workspace.downgrade();
                cx.on_action(move |action: &RunCommand, cx| {
                    let name = action.name.clone();
                    if let Some(view) = menu_target.upgrade() {
                        let _ = view.update(cx, |view, cx| {
                            view.invoke(json!({"op":"command", "name":name}), cx)
                        });
                    }
                });
            }
            workspace.update(cx, |view, cx| {
                view.refresh_catalog(cx);
                view.refresh_document(cx);
            });
            let weak = workspace.downgrade();
            let cursor = workspace.read(cx).audio.cursor();
            let surface = cx.new(|_| WorkspaceSurface { workspace, cursor });
            if detached.is_some() {
                poll_wake.wake();
                return cx.new(|cx| Root::new(surface, window, cx));
            }
            let poll_bridge = bridge.clone();
            cx.spawn(async move |cx| {
                let mut failing_since: Option<Instant> = None;
                let mut playing = false;
                let mut synced_once = false;
                loop {
                    if weak.upgrade().is_none() {
                        break;
                    }
                    let poll_started = Instant::now();
                    if !synced_once {
                        match poll_bridge.snapshot().await {
                            Ok(snapshot) => {
                                failing_since = None;
                                synced_once = true;
                                playing = snapshot.playing || snapshot.audio.playing;
                                if let Some(view) = weak.upgrade() {
                                    let _ = view.update(cx, |view, cx| {
                                        if view.status.starts_with("Neo Aegisub 连接中断") {
                                            view.status = "已重新连接 Neo Aegisub".into();
                                        }
                                        view.apply_snapshot(snapshot, cx);
                                    });
                                }
                            }
                            Err(error) => {
                                let since = *failing_since.get_or_insert_with(Instant::now);
                                set_status(&weak, cx, format!("Neo Aegisub 连接中断：{error}"));
                                if since.elapsed() >= Duration::from_secs(15) {
                                    cx.update(|app| app.quit());
                                    break;
                                }
                            }
                        }
                    } else {
                        match poll_bridge.playback().await {
                            Ok(playback) => {
                                failing_since = None;
                                playing = playback.playing || playback.audio_playing;
                                let mut needs_snapshot = false;
                                if let Some(view) = weak.upgrade() {
                                    let _ = view.update(cx, |view, cx| {
                                        if view.status.starts_with("Neo Aegisub 连接中断") {
                                            view.status = "已重新连接 Neo Aegisub".into();
                                            cx.notify();
                                        }
                                        view.apply_playback(playback, cx);
                                        let sig_changed = view.last_state_sig
                                            != Some(playback.state_signature())
                                            || playback.pending_events;
                                        needs_snapshot =
                                            sig_changed && !view.audio.is_dragging_or_pending();
                                    });
                                }
                                if needs_snapshot {
                                    if let Ok(snapshot) = poll_bridge.snapshot().await {
                                        playing = snapshot.playing || snapshot.audio.playing;
                                        if let Some(view) = weak.upgrade() {
                                            let _ = view.update(cx, |view, cx| {
                                                view.apply_snapshot(snapshot, cx);
                                            });
                                        }
                                    }
                                }
                                sync_tool_windows(&weak, playback, cx);
                            }
                            Err(error) => {
                                let since = *failing_since.get_or_insert_with(Instant::now);
                                set_status(&weak, cx, format!("Neo Aegisub 连接中断：{error}"));
                                // A host that stalls while loading audio must not take
                                // the window down with it; only a bridge that stays
                                // unreachable this long ends the session.
                                if since.elapsed() >= Duration::from_secs(15) {
                                    cx.update(|app| app.quit());
                                    break;
                                }
                            }
                        }
                    }
                    let wait_for = Duration::from_millis(if playing { 16 } else { 350 })
                        .saturating_sub(poll_started.elapsed());
                    futures_lite::future::or(
                        cx.background_executor().timer(wait_for),
                        poll_wake.wait(),
                    )
                    .await;
                }
            })
            .detach();
            cx.new(|cx| Root::new(surface, window, cx))
        },
    )
}

fn sync_tool_windows(
    main: &gpui_kit::WeakEntity<Workspace>,
    playback: PlaybackSnapshot,
    cx: &mut gpui_kit::AsyncApp,
) {
    let Some(main) = main.upgrade() else { return };
    let signature = Some(playback.state_signature());
    PANEL_VIEWS.with(|views| {
        for panel in views.borrow().values().filter_map(|weak| weak.upgrade()) {
            let _ = panel.update(cx, |view, cx| {
                let source = main.read(cx);
                if view.last_state_sig != signature && source.last_state_sig == signature
                    && !view.audio.is_dragging_or_pending()
                {
                    view.apply_snapshot(source.snapshot.clone(), cx);
                }
                view.apply_playback(playback, cx);
            });
        }
    });
}

/// Tool windows share the main workspace's polling loop.
fn open_panel_window(
    cx: &mut App,
    bridge: Bridge,
    panel: Panel,
) -> Result<gpui_kit::WindowHandle<gpui_kit::component::Root>> {
    open_workspace(cx, bridge, Some(panel))
}

thread_local! {
    /// Native ownership is attached after the opener's window update returns.
    static MAIN_WINDOW: std::cell::RefCell<Option<gpui_kit::AnyWindowHandle>> =
        const { std::cell::RefCell::new(None) };
    /// One window per tool: clicking the same sidebar row twice should raise the
    /// window that is already open instead of stacking duplicates.
    static PANEL_WINDOWS: std::cell::RefCell<
        std::collections::HashMap<Panel, gpui_kit::WindowHandle<gpui_kit::component::Root>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// The workspace inside each tool window, so a command can configure the
    /// page (find vs. select mode, video sub-page) after raising the window.
    pub(super) static PANEL_VIEWS: std::cell::RefCell<
        std::collections::HashMap<Panel, gpui_kit::WeakEntity<Workspace>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// The subtitle workspace, so a tool window closing can hand back state it
    /// borrowed from it (a popped-out preview docks back into this window).
    pub(super) static MAIN_VIEW: std::cell::RefCell<Option<gpui_kit::WeakEntity<Workspace>>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn focus_or_open_panel_window(
    cx: &mut App,
    bridge: Bridge,
    panel: Panel,
) -> Result<gpui_kit::WindowHandle<gpui_kit::component::Root>> {
    if let Some(handle) = PANEL_WINDOWS.with(|windows| windows.borrow().get(&panel).copied()) {
        // A closed window leaves a dead handle behind; drop it and reopen.
        if handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
        {
            return Ok(handle);
        }
        PANEL_WINDOWS.with(|windows| windows.borrow_mut().remove(&panel));
    }
    let handle = open_panel_window(cx, bridge, panel)?;
    PANEL_WINDOWS.with(|windows| windows.borrow_mut().insert(panel, handle));
    Ok(handle)
}
