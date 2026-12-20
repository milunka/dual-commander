//! Dual Commander — a fast, cross-platform, dual-pane file manager with
//! Total Commander keyboard shortcuts, built on GPUI.
//!
//! The application is a library so that integration tests (`tests/`) can use
//! the file listing, panel, file-operation, search and rename modules
//! directly; `main.rs` only parses the command line and calls [`run`].

pub mod app;
mod app_ui;
pub mod config;
pub mod dialogs;
mod dialogs_ui;
pub mod drives;
pub mod icon;
pub mod keys;
pub mod lister;
pub mod listing;
#[cfg(target_os = "macos")]
mod macos_fs;
mod menu;
pub mod multirename;
mod native_menu;
pub mod notify;
pub mod ops;
pub mod os_clipboard;
pub mod panel;
pub mod search;
pub mod text_field;
pub mod theme;
pub mod util;
pub mod viewer;
pub mod widgets;

pub use app::App;
pub use app_ui::run;
