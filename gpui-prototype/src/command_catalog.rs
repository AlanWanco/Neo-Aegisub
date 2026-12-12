use std::{collections::BTreeMap, sync::Arc};

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{Context, ParentElement, Styled, Window};
use serde::Deserialize;
use serde_json::json;

use crate::Workspace;

#[derive(Clone, Debug, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub label: String,
    pub help: String,
    pub enabled: bool,
    pub active: bool,
    pub shortcut: String,
    pub surface: String,
}

impl CommandInfo {
    pub fn can_invoke(&self) -> bool {
        self.enabled && self.surface != "wx-control" && self.surface != "internal"
    }

    pub fn surface_label(&self) -> &'static str {
        match self.surface.as_str() {
            "native" => "GPUI 交互",
            "dialog" => "GPUI 面板",
            "wx-control" => "需旧版控件",
            "internal" => "内部入口",
            "automation" => "Lua Automation",
            _ => "共享项目操作",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MenuEntry {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub submenu: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub special: String,
    #[serde(default)]
    pub recent: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Hotkey {
    pub command: String,
    pub context: String,
    pub key: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Catalog {
    pub commands: Vec<CommandInfo>,
    pub menus: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub bindings: Vec<Hotkey>,
    #[serde(default)]
    pub always_hotkeys: bool,
}

impl Catalog {
    pub fn command(&self, name: &str) -> Option<&CommandInfo> {
        self.commands.iter().find(|item| item.name == name)
    }

    pub fn shortcut(&self, context: &str, key: &str) -> Option<&CommandInfo> {
        let matching: Vec<_> = self
            .bindings
            .iter()
            .filter(|binding| binding.key == key)
            .collect();
        let command = if self.always_hotkeys {
            matching.iter().find(|binding| binding.context == "Always")
        } else {
            None
        }
        .or_else(|| {
            matching
                .iter()
                .rev()
                .find(|binding| binding.context == context)
        })
        .or_else(|| {
            matching
                .iter()
                .rev()
                .find(|binding| binding.context == "Default")
        })?;
        self.command(&command.command)
            .filter(|command| command.can_invoke())
    }

    /// First key bound to `command` in `context`, falling back to the global
    /// contexts the way the host resolves a keystroke.
    pub fn keys(&self, context: &str, command: &str) -> Option<&str> {
        self.bindings
            .iter()
            .find(|binding| binding.command == command && binding.context == context)
            .or_else(|| {
                self.bindings
                    .iter()
                    .find(|binding| binding.command == command && binding.context == "Always")
            })
            .or_else(|| {
                self.bindings
                    .iter()
                    .find(|binding| binding.command == command && binding.context == "Default")
            })
            .map(|binding| binding.key.as_str())
    }

    pub fn menu(&self, name: &str) -> Vec<MenuEntry> {
        self.menus
            .get(name)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    pub fn main_menus(&self) -> Vec<ResolvedMenuSection> {
        let mut sections = Vec::new();
        for entry in self.menu("main") {
            if entry.special == "window" || entry.submenu == "main/window" {
                continue;
            }
            let items = if entry.special == "automation" {
                self.resolve_automation()
            } else if !entry.submenu.is_empty() {
                self.resolve_menu(&entry.submenu)
            } else if !entry.recent.is_empty() {
                self.resolve_recent(&entry.recent)
            } else {
                continue;
            };
            if items.is_empty() {
                continue;
            }
            let label = if entry.text.is_empty() && !entry.recent.is_empty() {
                recent_menu_label(&entry.recent).to_owned()
            } else {
                menu_label(&entry.text)
            };
            sections.push(ResolvedMenuSection { label, items });
        }
        sections
    }

    pub fn resolve_menu(&self, name: &str) -> Vec<ResolvedMenuItem> {
        let entries = self.menu(name);
        self.resolve_entries(&entries)
    }

    pub fn resolve_entries(&self, entries: &[MenuEntry]) -> Vec<ResolvedMenuItem> {
        let mut items = Vec::new();
        for entry in entries {
            if !entry.command.is_empty() {
                let Some(command) = self.command(&entry.command) else {
                    continue;
                };
                if command.surface == "internal" {
                    continue;
                }
                let mut label = if entry.text.is_empty() {
                    command.label.clone()
                } else {
                    menu_label(&entry.text)
                };
                if command.surface == "dialog" || command.surface == "wx-control" {
                    label.push_str(&format!(" · {}", command.surface_label()));
                }
                items.push(ResolvedMenuItem::Command {
                    name: command.name.clone(),
                    label,
                    enabled: command.can_invoke(),
                    checked: command.active,
                    truncate: command.name.starts_with("recent/"),
                });
            } else if !entry.submenu.is_empty() {
                let children = self.resolve_menu(&entry.submenu);
                if !children.is_empty() {
                    items.push(ResolvedMenuItem::Submenu {
                        label: menu_label(&entry.text),
                        items: children,
                    });
                }
            } else if !entry.recent.is_empty() {
                let label = if entry.text.is_empty() {
                    recent_menu_label(&entry.recent).to_owned()
                } else {
                    menu_label(&entry.text)
                };
                items.push(ResolvedMenuItem::Submenu {
                    label,
                    items: self.resolve_recent(&entry.recent),
                });
            } else if entry.special == "automation" {
                let children = self.resolve_automation();
                if !children.is_empty() {
                    items.push(ResolvedMenuItem::Submenu {
                        label: menu_label(&entry.text),
                        items: children,
                    });
                }
            } else if !items.is_empty() && !matches!(items.last(), Some(ResolvedMenuItem::Separator))
            {
                items.push(ResolvedMenuItem::Separator);
            }
        }
        while matches!(items.last(), Some(ResolvedMenuItem::Separator)) {
            items.pop();
        }
        items
    }

    fn resolve_recent(&self, kind: &str) -> Vec<ResolvedMenuItem> {
        let prefix = format!("recent/{}/", kind.to_ascii_lowercase());
        let mut matching: Vec<&CommandInfo> = self
            .commands
            .iter()
            .filter(|command| command.enabled && command.name.starts_with(&prefix))
            .collect();
        matching.sort_by(|left, right| {
            recent_index(&left.name, &prefix)
                .cmp(&recent_index(&right.name, &prefix))
                .then_with(|| left.name.cmp(&right.name))
        });
        if matching.is_empty() {
            return vec![ResolvedMenuItem::DisabledLabel("暂无最近记录".to_owned())];
        }
        matching
            .into_iter()
            .map(|command| ResolvedMenuItem::Command {
                name: command.name.clone(),
                label: command.label.clone(),
                enabled: command.can_invoke(),
                checked: command.active,
                truncate: true,
            })
            .collect()
    }

    fn resolve_automation(&self) -> Vec<ResolvedMenuItem> {
        let mut items = Vec::new();
        for name in ["am/manager", "am/reload", "am/reload/autoload"] {
            if let Some(command) = self.command(name) {
                if command.surface == "internal" {
                    continue;
                }
                items.push(ResolvedMenuItem::Command {
                    name: command.name.clone(),
                    label: command.label.clone(),
                    enabled: command.can_invoke(),
                    checked: command.active,
                    truncate: false,
                });
            }
        }
        let mut macros: Vec<&CommandInfo> = self
            .commands
            .iter()
            .filter(|command| command.name.starts_with("automation/lua/"))
            .collect();
        macros.sort_by(|left, right| {
            left.label
                .to_lowercase()
                .cmp(&right.label.to_lowercase())
                .then_with(|| left.name.cmp(&right.name))
        });
        if !macros.is_empty() {
            if !items.is_empty() {
                items.push(ResolvedMenuItem::Separator);
            }
            for command in macros {
                items.push(ResolvedMenuItem::Command {
                    name: command.name.clone(),
                    label: command.label.clone(),
                    enabled: command.can_invoke(),
                    checked: command.active,
                    truncate: false,
                });
            }
        }
        if items.is_empty() {
            items.push(ResolvedMenuItem::DisabledLabel("暂无自动化脚本".to_owned()));
        }
        items
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMenuSection {
    pub label: String,
    pub items: Vec<ResolvedMenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedMenuItem {
    Command {
        name: String,
        label: String,
        enabled: bool,
        checked: bool,
        truncate: bool,
    },
    DisabledLabel(String),
    Submenu {
        label: String,
        items: Vec<ResolvedMenuItem>,
    },
    Separator,
}

pub fn menu_label(text: &str) -> String {
    let label = text.split('\t').next().unwrap_or(text).replace('&', "");
    let label = label.trim();
    match label {
        "File" => "文件",
        "Edit" => "编辑",
        "View" => "视图",
        "Subtitle" => "字幕",
        "Timing" => "时间",
        "Video" => "视频",
        "Audio" => "音频",
        "Automation" => "自动化",
        "Help" => "帮助",
        _ => label,
    }
    .to_owned()
}

fn recent_menu_label(kind: &str) -> &'static str {
    match kind.to_ascii_lowercase().as_str() {
        "subtitle" => "最近打开的项目",
        "video" => "最近打开的视频",
        "audio" => "最近打开的音频",
        "timecodes" => "最近打开的时间码",
        "keyframes" => "最近打开的关键帧",
        _ => "最近打开",
    }
}

fn recent_index(name: &str, prefix: &str) -> usize {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.parse::<usize>().ok())
        .unwrap_or(usize::MAX)
}

pub fn populate_menu(
    mut menu: PopupMenu,
    items: Vec<ResolvedMenuItem>,
    workspace: gpui_kit::WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for item in items {
        match item {
            ResolvedMenuItem::Command {
                name,
                label,
                enabled,
                checked,
                truncate,
            } => {
                let weak = workspace.clone();
                // Recent entries are file names of arbitrary length; a plain
                // label would push the popup past its max width, so they get a
                // shrinkable cell that ends in an ellipsis instead.
                let base = if truncate {
                    let text = label.clone();
                    PopupMenuItem::element(move |_, _| {
                        gpui_kit::div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(text.clone())
                    })
                } else {
                    PopupMenuItem::new(label)
                };
                menu = menu.item(
                    base.disabled(!enabled)
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.invoke(json!({"op":"command", "name":name}), cx);
                            });
                        }),
                );
            }
            ResolvedMenuItem::DisabledLabel(label) => {
                menu = menu.item(PopupMenuItem::new(label).disabled(true));
            }
            ResolvedMenuItem::Submenu { label, items } => {
                let weak = workspace.clone();
                menu = menu.submenu(label, window, cx, move |menu, window, cx| {
                    populate_menu(menu, items.clone(), weak.clone(), window, cx)
                });
            }
            ResolvedMenuItem::Separator => {
                menu = menu.separator();
            }
        }
    }
    menu.scrollable(true).max_h(gpui_kit::px(580.))
}
/// the same selection and enablement as the legacy grid menu.
pub fn subtitle_context_menu(
    menu: PopupMenu,
    id: i64,
    workspace: gpui_kit::WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Ok((bridge, draft, select)) = workspace.update(cx, |view, cx| {
        view.key_focus = crate::KeyFocus::Grid;
        view.grid_drag_anchor = None;
        view.follow_suppressed = true;
        let select = (!view.snapshot.selected.contains(&id))
            .then(|| json!({"op":"select", "id":id, "ids":[id]}));
        (view.bridge.clone(), view.pending_draft(cx), select)
    }) else {
        return menu;
    };
    cx.spawn_in(window, async move |menu, cx| {
        let result: anyhow::Result<_> = async {
            if let Some(draft) = draft {
                bridge.call(draft).await?;
            }
            if let Some(select) = select {
                bridge.call(select).await?;
            }
            let snapshot = bridge.snapshot().await?;
            let catalog: Catalog =
                serde_json::from_value(bridge.call(json!({"op":"catalog"})).await?)?;
            Ok((snapshot, Arc::new(catalog)))
        }
        .await;
        let _ = menu.update_in(cx, |menu, window, cx| match result {
            Ok((snapshot, catalog)) => {
                let _ = workspace.update(cx, |view, cx| {
                    view.apply_snapshot(snapshot, cx);
                    view.catalog = catalog.clone();
                    view.sync_display_mode(cx);
                });
                menu.rebuild(window, cx, |menu, window, cx| {
                    populate_menu(
                        menu,
                        catalog.resolve_menu("grid_context"),
                        workspace,
                        window,
                        cx,
                    )
                });
            }
            Err(error) => {
                menu.rebuild(window, cx, |menu, _, _| menu.label("菜单读取失败"));
                let _ = workspace.update(cx, |view, cx| {
                    view.status = format!("菜单读取失败：{error}");
                    cx.notify();
                });
            }
        });
    })
    .detach();
    menu.label("读取菜单…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str, label: &str, enabled: bool) -> CommandInfo {
        CommandInfo {
            name: name.to_owned(),
            label: label.to_owned(),
            help: String::new(),
            enabled,
            active: false,
            shortcut: String::new(),
            surface: "native".to_owned(),
        }
    }

    #[test]
    fn recent_items_sort_numerically_and_keep_ampersands() {
        let mut commands = Vec::new();
        for index in [10, 2, 0, 11, 1] {
            commands.push(command(
                &format!("recent/subtitle/{index}"),
                &format!("ep{index:02}_A&B.ass"),
                true,
            ));
        }
        commands.push(command("recent/subtitle/12", "disabled.ass", false));

        let mut menus = BTreeMap::new();
        menus.insert("main/file".to_owned(), json!([{ "recent": "Subtitle" }]));
        let catalog = Catalog {
            commands,
            menus,
            bindings: Vec::new(),
            always_hotkeys: false,
        };

        let resolved = catalog.resolve_menu("main/file");
        assert_eq!(
            resolved,
            vec![ResolvedMenuItem::Submenu {
                label: "最近打开的项目".to_owned(),
                items: vec![
                    ResolvedMenuItem::Command {
                        name: "recent/subtitle/0".to_owned(),
                        label: "ep00_A&B.ass".to_owned(),
                        enabled: true,
                        checked: false,
                        truncate: true,
                    },
                    ResolvedMenuItem::Command {
                        name: "recent/subtitle/1".to_owned(),
                        label: "ep01_A&B.ass".to_owned(),
                        enabled: true,
                        checked: false,
                        truncate: true,
                    },
                    ResolvedMenuItem::Command {
                        name: "recent/subtitle/2".to_owned(),
                        label: "ep02_A&B.ass".to_owned(),
                        enabled: true,
                        checked: false,
                        truncate: true,
                    },
                    ResolvedMenuItem::Command {
                        name: "recent/subtitle/10".to_owned(),
                        label: "ep10_A&B.ass".to_owned(),
                        enabled: true,
                        checked: false,
                        truncate: true,
                    },
                    ResolvedMenuItem::Command {
                        name: "recent/subtitle/11".to_owned(),
                        label: "ep11_A&B.ass".to_owned(),
                        enabled: true,
                        checked: false,
                        truncate: true,
                    },
                ],
            }]
        );
    }

    #[test]
    fn empty_recent_renders_disabled_placeholder_and_custom_title() {
        let mut menus = BTreeMap::new();
        menus.insert(
            "main/file".to_owned(),
            json!([
                { "recent": "Subtitle" },
                { "recent": "Video", "text": "Open &Recent Video" }
            ]),
        );
        let catalog = Catalog {
            commands: Vec::new(),
            menus,
            bindings: Vec::new(),
            always_hotkeys: false,
        };

        let resolved = catalog.resolve_menu("main/file");
        assert_eq!(
            resolved,
            vec![
                ResolvedMenuItem::Submenu {
                    label: "最近打开的项目".to_owned(),
                    items: vec![ResolvedMenuItem::DisabledLabel("暂无最近记录".to_owned())],
                },
                ResolvedMenuItem::Submenu {
                    label: "Open Recent Video".to_owned(),
                    items: vec![ResolvedMenuItem::DisabledLabel("暂无最近记录".to_owned())],
                },
            ]
        );
    }

    #[test]
    fn main_menus_align_disabled_automation_and_filter_internal() {
        let mut internal = command("app/launch/gpui", "Launch GPUI", true);
        internal.surface = "internal".to_owned();
        let mut checked = command("app/display/full", "Full", true);
        checked.active = true;
        let mut macro_b = command("automation/lua/b", "Beta", true);
        macro_b.surface = "automation".to_owned();
        let mut macro_a = command("automation/lua/a", "Alpha", true);
        macro_a.surface = "automation".to_owned();

        let mut menus = BTreeMap::new();
        menus.insert(
            "main".to_owned(),
            json!([
                { "submenu": "main/view", "text": "Vie&w" },
                { "special": "automation", "text": "A&utomation" },
                { "submenu": "main/window", "text": "Window" }
            ]),
        );
        menus.insert(
            "main/view".to_owned(),
            json!([
                {},
                { "command": "app/launch/gpui" },
                { "command": "video/close" },
                {},
                {},
                { "command": "app/display/full" },
                {}
            ]),
        );
        let catalog = Catalog {
            commands: vec![
                internal,
                command("video/close", "Close Video", false),
                checked,
                command("am/reload", "Reload", true),
                command("am/manager", "Manager", true),
                macro_b,
                macro_a,
            ],
            menus,
            bindings: Vec::new(),
            always_hotkeys: false,
        };

        let sections = catalog.main_menus();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].label, "视图");
        assert_eq!(
            sections[0].items,
            vec![
                ResolvedMenuItem::Command {
                    name: "video/close".to_owned(),
                    label: "Close Video".to_owned(),
                    enabled: false,
                    checked: false,
                    truncate: false,
                },
                ResolvedMenuItem::Separator,
                ResolvedMenuItem::Command {
                    name: "app/display/full".to_owned(),
                    label: "Full".to_owned(),
                    enabled: true,
                    checked: true,
                    truncate: false,
                },
            ]
        );
        assert_eq!(sections[1].label, "自动化");
        assert_eq!(
            sections[1].items,
            vec![
                ResolvedMenuItem::Command {
                    name: "am/manager".to_owned(),
                    label: "Manager".to_owned(),
                    enabled: true,
                    checked: false,
                    truncate: false,
                },
                ResolvedMenuItem::Command {
                    name: "am/reload".to_owned(),
                    label: "Reload".to_owned(),
                    enabled: true,
                    checked: false,
                    truncate: false,
                },
                ResolvedMenuItem::Separator,
                ResolvedMenuItem::Command {
                    name: "automation/lua/a".to_owned(),
                    label: "Alpha".to_owned(),
                    enabled: true,
                    checked: false,
                    truncate: false,
                },
                ResolvedMenuItem::Command {
                    name: "automation/lua/b".to_owned(),
                    label: "Beta".to_owned(),
                    enabled: true,
                    checked: false,
                    truncate: false,
                },
            ]
        );
    }
}
