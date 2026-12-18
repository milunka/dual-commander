//! macOS: the main menu in the system menu bar at the top of the screen,
//! through GPUI's native menus.
//!
//! The menu is built from the same description as the in-window menu
//! (`App::menu_model`, laid out by `menu::macos_menus`). The application menu
//! holds About, Services, Hide, Hide Others, Show All and Quit, as in other Mac
//! apps. Clicks arrive as [`MenuCommand`] actions and go through
//! `App::menu_clicked`.
//!
//! The app's own items have no key equivalents: GPUI matches key bindings before
//! the window's key handler, so they would bypass the Total Commander key map
//! (`App::on_key`). The only key equivalents are the standard ones of the
//! application menu (⌘H, ⌥⌘H, ⌘Q).
//!
//! The module builds on every platform (so the other platforms type-check it);
//! only macOS installs the menu.

use crate::app::Action;
use crate::menu::{Menu, MenuItem};
use serde::{Deserialize, Serialize};

/// A click on a main menu item.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, gpui::private::schemars::JsonSchema, gpui::Action)]
#[action(namespace = dual_commander)]
pub struct MenuCommand {
    pub action: Action,
}

gpui::actions!(dual_commander, [HideApp, HideOthers, ShowAll, QuitApp]);

const APP_NAME: &str = "Dual Commander";

/// The menu bar: the application menu, then the main menus.
pub fn build(menus: Vec<Menu>) -> Vec<gpui::Menu> {
    let app_menu = gpui::Menu::new(APP_NAME).items([
        gpui::MenuItem::action(
            format!("About {APP_NAME}"),
            MenuCommand {
                action: Action::About,
            },
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::os_submenu("Services", gpui::SystemMenuType::Services),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(format!("Hide {APP_NAME}"), HideApp),
        gpui::MenuItem::action("Hide Others", HideOthers),
        gpui::MenuItem::action("Show All", ShowAll),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(format!("Quit {APP_NAME}"), QuitApp),
    ]);
    let mut out = vec![app_menu];
    for m in crate::menu::macos_menus(menus) {
        let items: Vec<gpui::MenuItem> = m
            .items
            .into_iter()
            .map(|it| match it {
                MenuItem::Separator => gpui::MenuItem::separator(),
                MenuItem::Item {
                    label, action, checked, ..
                } => gpui::MenuItem::action(label, MenuCommand { action }).checked(checked.unwrap_or(false)),
            })
            .collect();
        out.push(gpui::Menu::new(m.title).items(items));
    }
    out
}

/// The standard key equivalents of the application menu.
pub fn key_bindings() -> Vec<gpui::KeyBinding> {
    vec![
        gpui::KeyBinding::new("cmd-h", HideApp, None),
        gpui::KeyBinding::new("alt-cmd-h", HideOthers, None),
        gpui::KeyBinding::new("cmd-q", QuitApp, None),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_application_menu_comes_first() {
        let menus = vec![Menu {
            title: "Files",
            items: vec![
                MenuItem::Item {
                    label: "View".into(),
                    shortcut: "F3",
                    action: Action::View,
                    checked: None,
                },
                MenuItem::Item {
                    label: "Quit".into(),
                    shortcut: "Alt+F4",
                    action: Action::Quit,
                    checked: None,
                },
            ],
        }];
        let bar = build(menus);
        let names: Vec<String> = bar.iter().map(|m| m.name.to_string()).collect();
        assert_eq!(names, [APP_NAME, "Files"]);
        assert_eq!(bar[1].items.len(), 1, "Quit moved to the application menu");
    }

    #[test]
    fn menu_command_round_trips_as_json() {
        let cmd = MenuCommand {
            action: Action::Mkdir,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(json, "{\"action\":\"Mkdir\"}");
        let back: MenuCommand = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cmd);
    }
}
