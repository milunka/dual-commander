//! End-to-end tests of the Total Commander keyboard behaviour.
//!
//! The real `App` runs in a headless GPUI test window (`TestAppContext`). Keys
//! go through GPUI's own dispatch (`Window::dispatch_keystroke`): the key-down
//! handler (`App::on_key`) first, then, for keys it did not use, the typed text
//! through the input handler the window registers while painting. Mouse events
//! are real window events hit-testing the painted frame. So key routing, text
//! input, dialogs, the command line and background operations are all exercised.

use super::*;
use crate::config::TabState;
use crate::dialogs::{InputDialog, OptionsDialog};
use crate::lister::ListerView;
use crate::menu::{Menu, MenuItem};
use crate::native_menu::MenuCommand;
use gpui::{
    point, px, size, ClipboardItem, Entity, ExternalPaths, FileDropEvent, MouseButton, TestAppContext,
    VisualTestContext, WindowHandle,
};
use std::fs;
use std::ops::Deref;
use std::time::{Duration, Instant};

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers::CTRL;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;

fn ctrl_shift() -> Modifiers {
    Modifiers {
        ctrl: true,
        shift: true,
        ..Modifiers::NONE
    }
}

fn alt_shift() -> Modifiers {
    Modifiers {
        alt: true,
        shift: true,
        ..Modifiers::NONE
    }
}

struct H {
    cx: VisualTestContext,
    view: Entity<App>,
    window: WindowHandle<App>,
    _tmp: tempfile::TempDir,
    left: PathBuf,
    right: PathBuf,
}

/// Read access to the app between events (`h.app().active`).
struct AppGuard<'a> {
    r: gpui::AppRef<'a>,
    e: &'a Entity<App>,
}

impl Deref for AppGuard<'_> {
    type Target = App;
    fn deref(&self) -> &App {
        self.e.read(&self.r)
    }
}

/// Left panel: alpha.txt (5 B), beta.txt, gamma.rs, docs/readme.md (6 B). Right panel: empty.
fn harness() -> H {
    let tmp = tempfile::tempdir().unwrap();
    let left = tmp.path().join("left");
    let right = tmp.path().join("right");
    for (rel, c) in [
        ("alpha.txt", "aaaaa"),
        ("beta.txt", "bb"),
        ("gamma.rs", "fn main() {}"),
        ("docs/readme.md", "# docs"),
    ] {
        let p = left.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }
    fs::create_dir_all(&right).unwrap();
    let mut st = Persisted::default();
    st.left.tabs = vec![TabState {
        path: left.clone(),
        ..Default::default()
    }];
    st.right.tabs = vec![TabState {
        path: right.clone(),
        ..Default::default()
    }];
    // Never touch the user's real trash from tests.
    st.settings.delete_to_trash = false;
    let mut tcx = TestAppContext::single();
    let window = tcx.open_window(size(px(1280.0), px(800.0)), move |window, cx| {
        let mut app = App::with_state(st, &[], Notifier::noop());
        app.attach(window, cx);
        app
    });
    let view = window.root(&mut tcx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), &tcx);
    let mut h = H {
        cx,
        view,
        window,
        _tmp: tmp,
        left,
        right,
    };
    h.frame();
    h.frame();
    h
}

impl H {
    fn app(&self) -> AppGuard<'_> {
        AppGuard {
            r: self.cx.app.borrow(),
            e: &self.view,
        }
    }

    /// Change the app directly (then redraw).
    fn update<R>(&mut self, f: impl FnOnce(&mut App, &mut gpui::Context<App>) -> R) -> R {
        let view = self.view.clone();
        let r = self.cx.update(|_, cx| view.update(cx, f));
        self.frame();
        r
    }

    /// Let background results in and redraw (what the timer and notifier do).
    fn frame(&mut self) {
        let view = self.view.clone();
        self.cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.poll();
                cx.notify();
            })
        });
        self.cx.run_until_parked();
    }

    /// Key press, with the text it types (as the platform reports it).
    fn key_text(&mut self, key: Key, m: Modifiers, text: Option<&str>) {
        let ks = crate::keys::keystroke(key, m, text);
        self.cx.dispatch_keystroke(self.window.into(), ks);
        self.frame();
    }

    fn press(&mut self, key: Key, m: Modifiers) {
        self.key_text(key, m, None);
    }

    /// A key press without the extra poll of `frame` (no timer tick happens in
    /// between): what the window shows right after the key.
    fn press_only(&mut self, key: Key, m: Modifiers) {
        let ks = crate::keys::keystroke(key, m, None);
        self.cx.dispatch_keystroke(self.window.into(), ks);
        self.cx.run_until_parked();
    }

    /// Type text key by key (each key types its character).
    fn type_text(&mut self, s: &str) {
        for ch in s.chars() {
            let name = if ch == ' ' {
                "space".to_string()
            } else {
                ch.to_lowercase().to_string()
            };
            let mods = if ch.is_uppercase() { SHIFT } else { NONE };
            let ks = gpui::Keystroke {
                modifiers: mods.to_gpui(),
                key: name,
                key_char: Some(ch.to_string()),
            };
            self.cx.dispatch_keystroke(self.window.into(), ks);
        }
        self.frame();
    }

    fn names(&self, side: usize) -> Vec<String> {
        self.app().panels[side]
            .tab()
            .entries
            .iter()
            .map(|e| e.name.clone())
            .collect()
    }

    fn selected(&self, side: usize) -> Vec<String> {
        self.app().panels[side]
            .tab()
            .entries
            .iter()
            .filter(|e| e.selected)
            .map(|e| e.name.clone())
            .collect()
    }

    fn cursor_name(&self) -> String {
        self.app()
            .tab()
            .cursor_entry()
            .map(|e| e.name.clone())
            .unwrap_or_default()
    }

    fn dir(&self, side: usize) -> PathBuf {
        self.app().panels[side].tab().loc.fs_dir()
    }

    fn cmd(&self) -> String {
        self.app().cmd.clone()
    }

    fn has_dialog(&self) -> bool {
        self.app().dialog.is_some()
    }

    /// Put the cursor of the active panel on `name`.
    fn goto(&mut self, name: &str) {
        let name = name.to_string();
        self.update(move |app, _| {
            let t = app.tab_mut();
            let i = t
                .entries
                .iter()
                .position(|e| e.name == name)
                .unwrap_or_else(|| panic!("{name} not listed"));
            t.set_cursor(i);
        });
    }

    /// The open input dialog (a copy).
    fn input(&self) -> InputDialog {
        match &self.app().dialog {
            Some(Dialog::Input(d)) => d.clone(),
            _ => panic!("expected an input dialog"),
        }
    }

    /// Replace the value of the open input dialog and confirm it with Enter.
    fn answer_input(&mut self, value: &str) {
        let value = value.to_string();
        self.update(move |app, _| match &mut app.dialog {
            Some(Dialog::Input(d)) => d.value.set(value),
            _ => panic!("expected an input dialog"),
        });
        self.press(Key::Enter, NONE);
    }

    fn wait(&mut self, what: &str, cond: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !cond(&self.app()) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }

    fn wait_ops(&mut self) {
        self.wait("file operations", |a| a.ops.is_empty());
        self.frame();
    }

    fn row_h(&self) -> f32 {
        crate::widgets::row_height(self.app().settings.font_size)
    }

    /// Screen position of entry `i` in a panel (full view, unscrolled).
    fn row_pos(&self, side: usize, i: usize) -> Point<Pixels> {
        let r = self.app().list_rects[side];
        point(r.origin.x + px(60.0), r.origin.y + px((i as f32 + 0.5) * self.row_h()))
    }

    fn mouse_down(&mut self, p: Point<Pixels>, button: MouseButton) {
        self.cx.simulate_mouse_move(p, None, gpui::Modifiers::default());
        self.cx.simulate_mouse_down(p, button, gpui::Modifiers::default());
        self.frame();
    }

    fn click(&mut self, p: Point<Pixels>) {
        self.mouse_down(p, MouseButton::Left);
        self.cx
            .simulate_mouse_up(p, MouseButton::Left, gpui::Modifiers::default());
        self.frame();
    }

    fn clipboard(&self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|c| c.text())
    }

    /// Paths shown by the open Lister windows.
    fn listers(&self) -> Vec<PathBuf> {
        let r = self.cx.app.borrow();
        let handles = self.view.read(&r).listers.clone();
        handles
            .iter()
            .filter_map(|w| w.read(&r).ok().map(|v| v.viewer.path.clone()))
            .collect()
    }

    fn lister_windows(&self) -> Vec<WindowHandle<ListerView>> {
        self.app().listers.clone()
    }
}

// ------------------------------------------------------------------ navigation

#[test]
fn tab_switches_the_active_panel() {
    let mut h = harness();
    assert_eq!(h.app().active, 0);
    h.press(Key::Tab, NONE);
    assert_eq!(h.app().active, 1);
    h.press(Key::Tab, SHIFT);
    assert_eq!(h.app().active, 0);
}

#[test]
fn cursor_keys_move_the_cursor() {
    let mut h = harness();
    assert_eq!(h.cursor_name(), "..");
    h.press(Key::ArrowDown, NONE);
    assert_eq!(h.cursor_name(), "docs");
    h.press(Key::End, NONE);
    assert_eq!(h.cursor_name(), "gamma.rs");
    h.press(Key::ArrowDown, NONE);
    assert_eq!(h.cursor_name(), "gamma.rs", "stays on the last entry");
    h.press(Key::Home, NONE);
    assert_eq!(h.cursor_name(), "..");
    h.press(Key::PageDown, NONE);
    assert_eq!(h.cursor_name(), "gamma.rs");
    h.press(Key::PageUp, NONE);
    assert_eq!(h.cursor_name(), "..");
}

#[test]
fn enter_opens_directory_and_backspace_returns() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::Enter, NONE);
    assert_eq!(h.dir(0), h.left.join("docs"));
    assert_eq!(h.names(0), ["..", "readme.md"]);
    h.press(Key::Backspace, NONE);
    assert_eq!(h.dir(0), h.left);
    assert_eq!(h.cursor_name(), "docs", "cursor returns to the directory we came from");
}

#[test]
fn ctrl_pgdn_opens_and_ctrl_pgup_goes_up() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::PageDown, CTRL);
    assert_eq!(h.dir(0), h.left.join("docs"));
    h.press(Key::PageUp, CTRL);
    assert_eq!(h.dir(0), h.left);
}

#[test]
fn enter_on_dotdot_goes_up() {
    let mut h = harness();
    h.press(Key::Home, NONE);
    h.press(Key::Enter, NONE);
    assert_eq!(h.dir(0), h._tmp.path());
    assert_eq!(h.cursor_name(), "left");
}

#[test]
fn ctrl_backslash_jumps_to_root() {
    let mut h = harness();
    h.press(Key::Backslash, CTRL);
    assert!(h.dir(0).parent().is_none(), "{:?} is not a root", h.dir(0));
}

#[test]
fn alt_left_right_walk_the_history() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::Enter, NONE);
    h.press(Key::ArrowLeft, ALT);
    assert_eq!(h.dir(0), h.left);
    h.press(Key::ArrowRight, ALT);
    assert_eq!(h.dir(0), h.left.join("docs"));
    h.press(Key::ArrowDown, ALT);
    match &h.app().dialog {
        Some(Dialog::Chooser(c)) => {
            assert_eq!(c.kind, ChooserKind::History);
            assert!(c.items.iter().any(|i| i.label.ends_with("docs")));
        }
        _ => panic!("Alt+Down opens the directory history"),
    }
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
}

#[test]
fn ctrl_left_right_show_directories_in_the_other_panel() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::ArrowRight, CTRL);
    assert_eq!(
        h.dir(1),
        h.left.join("docs"),
        "Ctrl+Right shows the dir under cursor in the right panel"
    );
    h.press(Key::ArrowLeft, CTRL);
    assert_eq!(
        h.dir(0),
        h.left.join("docs"),
        "Ctrl+Left on the left panel shows the right panel's dir"
    );
}

#[test]
fn ctrl_u_swaps_panels() {
    let mut h = harness();
    h.press(Key::U, CTRL);
    assert_eq!(h.dir(0), h.right);
    assert_eq!(h.dir(1), h.left);
}

#[test]
fn cd_on_the_command_line_changes_directory() {
    let mut h = harness();
    h.type_text("cd docs");
    assert_eq!(h.cmd(), "cd docs");
    h.press(Key::Enter, NONE);
    assert_eq!(h.dir(0), h.left.join("docs"));
    assert!(h.cmd().is_empty());
    assert_eq!(h.app().cmd_history.first().map(String::as_str), Some("cd docs"));
    h.type_text("cd ..");
    h.press(Key::Enter, NONE);
    assert_eq!(h.dir(0), h.left);
}

#[test]
fn ctrl_d_hotlist_add_and_jump() {
    let mut h = harness();
    h.press(Key::D, CTRL);
    h.press(Key::Enter, NONE); // "+ Add current directory"
    assert_eq!(h.app().hotlist, [h.left.clone()]);
    h.goto("docs");
    h.press(Key::Enter, NONE);
    h.press(Key::D, CTRL);
    h.press(Key::Enter, NONE); // first bookmark
    assert_eq!(h.dir(0), h.left);
}

#[test]
fn hotlist_numbers_choose_a_bookmark() {
    let mut h = harness();
    let right = h.right.clone();
    h.update(move |a, _| a.hotlist.push(right));
    h.press(Key::D, CTRL);
    h.key_text(Key::Num1, NONE, Some("1"));
    assert!(!h.has_dialog());
    assert_eq!(h.dir(0), h.right);
}

#[test]
fn alt_f1_opens_the_drive_list() {
    let mut h = harness();
    h.press(Key::F1, ALT);
    match &h.app().dialog {
        Some(Dialog::Chooser(c)) => {
            assert_eq!(c.kind, ChooserKind::Drive);
            assert_eq!(c.side, 0);
            assert!(!c.items.is_empty());
        }
        _ => panic!("Alt+F1 opens the drive list"),
    }
    h.press(Key::Escape, NONE);
    h.press(Key::F2, ALT);
    assert!(matches!(&h.app().dialog, Some(Dialog::Chooser(c)) if c.side == 1));
}

// ------------------------------------------------------------------ selection

#[test]
fn insert_selects_and_moves_down() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    assert_eq!(h.selected(0), ["alpha.txt"]);
    assert_eq!(h.cursor_name(), "beta.txt");
    h.press(Key::ArrowUp, NONE);
    h.press(Key::Insert, NONE);
    assert!(h.selected(0).is_empty(), "Insert toggles");
}

#[test]
fn space_selects_and_computes_directory_size() {
    let mut h = harness();
    h.goto("docs");
    h.key_text(Key::Space, NONE, Some(" "));
    assert_eq!(h.selected(0), ["docs"]);
    assert_eq!(h.cursor_name(), "alpha.txt");
    assert!(h.cmd().is_empty(), "the space is not typed");
    h.wait("directory size", |a| {
        a.panels[0]
            .tab()
            .entries
            .iter()
            .any(|e| e.name == "docs" && e.dir_size == Some(6))
    });
}

#[test]
fn shift_arrows_select_while_moving() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::ArrowDown, SHIFT);
    h.press(Key::ArrowDown, SHIFT);
    assert_eq!(h.selected(0), ["alpha.txt", "beta.txt"]);
    assert_eq!(h.cursor_name(), "gamma.rs");
    h.press(Key::Home, NONE);
    h.press(Key::End, SHIFT);
    assert_eq!(h.selected(0), ["docs", "alpha.txt", "beta.txt", "gamma.rs"]);
}

#[test]
fn numpad_plus_selects_a_group() {
    let mut h = harness();
    h.key_text(Key::KpPlus, NONE, Some("+"));
    assert!(matches!(h.input().kind, InputKind::SelectGroup { select: true, .. }));
    assert!(h.cmd().is_empty(), "the '+' must not reach the command line");
    h.answer_input("*.txt");
    assert!(!h.has_dialog());
    assert_eq!(h.selected(0), ["alpha.txt", "beta.txt"]);
    assert_eq!(h.app().last_select_mask, "*.txt");
}

#[test]
fn numpad_minus_unselects_a_group() {
    let mut h = harness();
    h.press(Key::A, CTRL);
    h.key_text(Key::KpMinus, NONE, Some("-"));
    assert!(matches!(h.input().kind, InputKind::SelectGroup { select: false, .. }));
    h.answer_input("*.txt");
    assert_eq!(h.selected(0), ["docs", "gamma.rs"]);
}

#[test]
fn main_keyboard_plus_minus_and_star_go_to_the_command_line() {
    let mut h = harness();
    // '+' typed on the main keyboard (Shift+= on a US layout).
    h.key_text(Key::Plus, SHIFT, Some("+"));
    h.key_text(Key::Minus, NONE, Some("-"));
    h.key_text(Key::Star, SHIFT, Some("*"));
    assert!(!h.has_dialog());
    assert!(h.selected(0).is_empty());
    assert_eq!(h.cmd(), "+-*");
}

#[test]
fn numpad_star_inverts_the_selection() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    h.key_text(Key::KpMultiply, NONE, Some("*"));
    assert_eq!(h.selected(0), ["beta.txt", "gamma.rs"], "files only, like Num*");
    assert!(h.cmd().is_empty());
}

#[test]
fn numpad_slash_restores_the_selection() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    h.press(Key::Insert, NONE);
    // A file operation saves the selection (and clears it when it finishes).
    h.press(Key::F5, NONE);
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(h.selected(0).is_empty());
    h.key_text(Key::KpDivide, NONE, Some("/"));
    assert_eq!(h.selected(0), ["alpha.txt", "beta.txt"]);
    assert!(h.cmd().is_empty());
}

#[test]
fn ctrl_a_and_ctrl_minus_select_and_unselect_all() {
    let mut h = harness();
    h.press(Key::A, CTRL);
    assert_eq!(h.selected(0), ["docs", "alpha.txt", "beta.txt", "gamma.rs"]);
    h.key_text(Key::KpMinus, CTRL, None);
    assert!(h.selected(0).is_empty());
    h.key_text(Key::KpPlus, CTRL, None);
    assert_eq!(h.selected(0).len(), 4, "Ctrl+Num+ selects all");
}

#[test]
fn alt_plus_selects_the_same_extension() {
    let mut h = harness();
    h.goto("beta.txt");
    h.key_text(Key::KpPlus, ALT, None);
    assert_eq!(h.selected(0), ["alpha.txt", "beta.txt"]);
    h.key_text(Key::KpMinus, ALT, None);
    assert!(h.selected(0).is_empty());
}

#[test]
fn shift_f2_compares_directories() {
    let mut h = harness();
    let src = h.left.join("beta.txt");
    let dst = h.right.join("beta.txt");
    fs::copy(&src, &dst).unwrap();
    let mtime = fs::metadata(&src).unwrap().modified().unwrap();
    fs::File::options()
        .write(true)
        .open(&dst)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    h.press(Key::R, CTRL);
    h.press(Key::Tab, NONE);
    h.press(Key::R, CTRL);
    h.press(Key::F2, SHIFT);
    assert_eq!(
        h.selected(0),
        ["alpha.txt", "gamma.rs"],
        "files missing on the other side"
    );
    assert!(h.selected(1).is_empty());
}

// ------------------------------------------------------------------ command line & quick search

#[test]
fn typed_text_goes_to_the_command_line() {
    let mut h = harness();
    h.key_text(Key::L, NONE, Some("l"));
    h.key_text(Key::S, NONE, Some("s"));
    assert_eq!(h.cmd(), "ls");
    h.key_text(Key::Space, NONE, Some(" "));
    assert_eq!(h.cmd(), "ls ", "Space types a space once the command line is not empty");
    assert!(h.selected(0).is_empty());
    h.press(Key::Backspace, NONE);
    assert_eq!(h.cmd(), "ls");
    assert_eq!(h.dir(0), h.left, "Backspace edits the command line instead of going up");
    h.press(Key::Escape, NONE);
    assert!(h.cmd().is_empty());
}

#[test]
fn non_ascii_text_goes_to_the_command_line() {
    let mut h = harness();
    h.type_text("čšž");
    assert_eq!(h.cmd(), "čšž");
}

#[test]
fn command_line_caret_editing() {
    let mut h = harness();
    h.type_text("ac");
    h.press(Key::ArrowLeft, NONE);
    h.type_text("b");
    assert_eq!(h.cmd(), "abc");
    h.press(Key::Home, NONE);
    h.press(Key::Delete, NONE);
    assert_eq!(h.cmd(), "bc");
}

#[test]
fn ctrl_enter_and_ctrl_p_fill_the_command_line() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Enter, CTRL);
    assert_eq!(h.cmd(), "alpha.txt ");
    h.press(Key::Escape, NONE);
    h.press(Key::Enter, ctrl_shift());
    assert_eq!(
        h.cmd(),
        format!("{} ", util::quote_arg(&h.left.join("alpha.txt").to_string_lossy()))
    );
    h.press(Key::Escape, NONE);
    h.press(Key::P, CTRL);
    assert_eq!(h.cmd(), format!("{}{}", h.left.display(), std::path::MAIN_SEPARATOR));
}

#[test]
fn alt_f8_and_ctrl_e_recall_commands() {
    let mut h = harness();
    h.type_text("cd docs");
    h.press(Key::Enter, NONE);
    h.press(Key::E, CTRL);
    assert_eq!(h.cmd(), "cd docs");
    h.press(Key::Escape, NONE);
    h.press(Key::F8, ALT);
    assert!(matches!(&h.app().dialog, Some(Dialog::Chooser(c)) if c.kind == ChooserKind::CmdHistory));
    h.press(Key::Enter, NONE);
    assert_eq!(h.cmd(), "cd docs");
}

#[test]
fn alt_letters_start_quick_search() {
    let mut h = harness();
    h.key_text(Key::G, ALT, Some("g"));
    assert_eq!(h.cursor_name(), "gamma.rs");
    assert!(h.cmd().is_empty());
    h.key_text(Key::B, ALT, Some("b"));
    assert!(h.app().quick.is_some());
    h.press(Key::Escape, NONE);
    assert!(h.app().quick.is_none());
    h.key_text(Key::B, ALT, Some("b"));
    assert_eq!(h.cursor_name(), "beta.txt");
    h.press(Key::ArrowDown, NONE);
    assert_eq!(
        h.cursor_name(),
        "beta.txt",
        "Down jumps to the next match (there is none)"
    );
    h.press(Key::Backspace, NONE);
    assert!(
        h.app().quick.is_none(),
        "deleting the last character closes quick search"
    );
}

#[test]
fn quick_search_with_plain_letters_when_configured() {
    let mut h = harness();
    h.update(|a, _| a.settings.quick_search_letters = true);
    h.type_text("b");
    assert_eq!(h.cursor_name(), "beta.txt");
    assert!(h.cmd().is_empty());
    h.type_text("e");
    assert_eq!(h.app().quick.as_ref().map(|q| q.text.clone()), Some("be".into()));
}

#[test]
fn quick_search_enter_opens_the_match() {
    let mut h = harness();
    h.key_text(Key::D, ALT, Some("d"));
    h.press(Key::Enter, NONE);
    assert_eq!(h.dir(0), h.left.join("docs"));
}

#[test]
fn ctrl_s_quick_filter() {
    let mut h = harness();
    h.press(Key::S, CTRL);
    h.type_text("ta");
    assert_eq!(h.names(0), ["..", "beta.txt"]);
    h.press(Key::Enter, NONE);
    assert!(h.app().quick.is_none());
    assert_eq!(h.names(0), ["..", "beta.txt"], "the filter stays after Enter");
    h.press(Key::Escape, NONE);
    assert_eq!(h.names(0).len(), 5, "Esc removes the filter");
}

// ------------------------------------------------------------------ view, sort, tabs

#[test]
fn ctrl_f3_to_f7_sort() {
    let mut h = harness();
    h.press(Key::F3, CTRL);
    assert!(h.app().tab().sort_desc, "Ctrl+F3 on name-sorted list reverses");
    h.press(Key::F6, CTRL);
    assert_eq!(h.app().tab().sort, SortMode::Size);
    assert_eq!(&h.names(0)[2..], ["gamma.rs", "alpha.txt", "beta.txt"]);
    h.press(Key::F4, CTRL);
    assert_eq!(h.app().tab().sort, SortMode::Ext);
    h.press(Key::F5, CTRL);
    assert_eq!(h.app().tab().sort, SortMode::Date);
    h.press(Key::F7, CTRL);
    assert_eq!(h.app().tab().sort, SortMode::Unsorted);
}

#[test]
fn ctrl_f1_f2_switch_brief_and_full_view() {
    let mut h = harness();
    h.press(Key::F1, CTRL);
    assert_eq!(h.app().tab().view, ViewMode::Brief);
    h.press(Key::ArrowRight, NONE);
    assert_eq!(h.cursor_name(), "gamma.rs", "Right moves one column in brief view");
    h.press(Key::F2, CTRL);
    assert_eq!(h.app().tab().view, ViewMode::Full);
}

#[test]
fn ctrl_f12_custom_mask_and_ctrl_f10_show_all() {
    let mut h = harness();
    h.press(Key::F12, CTRL);
    h.answer_input("*.rs");
    assert_eq!(h.names(0), ["..", "docs", "gamma.rs"]);
    h.press(Key::F10, CTRL);
    assert_eq!(h.names(0).len(), 5);
}

#[cfg(unix)]
#[test]
fn ctrl_h_toggles_hidden_files() {
    let mut h = harness();
    fs::write(h.left.join(".dotfile"), "x").unwrap();
    h.press(Key::R, CTRL);
    assert!(!h.names(0).contains(&".dotfile".to_string()));
    h.press(Key::H, CTRL);
    assert!(h.names(0).contains(&".dotfile".to_string()));
    h.press(Key::H, CTRL);
    assert!(!h.names(0).contains(&".dotfile".to_string()));
}

#[test]
fn ctrl_t_w_tab_manage_folder_tabs() {
    let mut h = harness();
    h.press(Key::T, CTRL);
    assert_eq!(h.app().panels[0].tabs.len(), 2);
    assert_eq!(h.app().panels[0].active, 1);
    h.press(Key::Tab, CTRL);
    assert_eq!(h.app().panels[0].active, 0);
    h.press(Key::Tab, ctrl_shift());
    assert_eq!(h.app().panels[0].active, 1);
    h.press(Key::W, CTRL);
    assert_eq!(h.app().panels[0].tabs.len(), 1);
    h.press(Key::W, CTRL);
    assert_eq!(h.app().panels[0].tabs.len(), 1, "the last tab cannot be closed");
}

#[test]
fn ctrl_up_opens_directory_in_new_tab() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::ArrowUp, CTRL);
    assert_eq!(h.app().panels[0].tabs.len(), 2);
    assert_eq!(h.dir(0), h.left.join("docs"));
    h.press(Key::ArrowUp, ctrl_shift());
    assert_eq!(
        h.app().panels[1].tabs.len(),
        2,
        "Ctrl+Shift+Up opens it in the other panel"
    );
}

#[test]
fn ctrl_b_branch_view_lists_files_of_subdirectories() {
    let mut h = harness();
    h.press(Key::B, CTRL);
    assert!(matches!(h.app().tab().loc, Location::List { .. }));
    let sep = std::path::MAIN_SEPARATOR;
    assert!(h.names(0).contains(&format!("docs{sep}readme.md")));
    h.press(Key::Backspace, NONE);
    assert_eq!(h.dir(0), h.left);
    assert!(h.app().tab().loc.is_fs());
}

// ------------------------------------------------------------------ file operations

#[test]
fn f5_copies_to_the_other_panel() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F5, NONE);
    assert!(matches!(h.input().kind, InputKind::CopyTo { is_move: false, .. }));
    let expected = format!("{}{}", h.right.display(), std::path::MAIN_SEPARATOR);
    assert_eq!(h.input().value.text, expected, "target defaults to the other panel");
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert_eq!(fs::read_to_string(h.right.join("alpha.txt")).unwrap(), "aaaaa");
    assert!(h.left.join("alpha.txt").exists());
    assert!(
        h.names(1).contains(&"alpha.txt".to_string()),
        "target panel is refreshed"
    );
}

#[test]
fn app_nap_is_held_off_while_a_file_operation_runs() {
    let mut h = harness();
    assert!(h.app().nap_guard.is_none(), "nothing runs yet");
    fs::write(h.right.join("alpha.txt"), "old").unwrap();
    h.goto("alpha.txt");
    h.press(Key::F5, NONE);
    h.press(Key::Enter, NONE);
    // The copy waits for the overwrite question: it is still running.
    h.wait("the overwrite question", |a| {
        a.ops
            .first()
            .is_some_and(|o| o.progress.lock().unwrap().question.is_some())
    });
    assert!(h.app().busy());
    assert!(
        h.app().nap_guard.is_some(),
        "macOS must not nap the app while it copies"
    );
    h.press(Key::Escape, NONE);
    h.wait_ops();
    assert!(h.app().nap_guard.is_none(), "released when the operation ends");
    assert_eq!(fs::read_to_string(h.right.join("alpha.txt")).unwrap(), "old");
}

#[test]
fn typing_into_a_dialog_replaces_the_selected_value() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F7, NONE);
    assert_eq!(
        h.input().value.selected_text(),
        "alpha.txt",
        "the proposed name is selected"
    );
    h.type_text("Nový");
    assert_eq!(h.input().value.text, "Nový", "typing replaces the selection");
    h.press(Key::Backspace, NONE);
    h.press(Key::ArrowLeft, NONE);
    h.type_text("_");
    assert_eq!(h.input().value.text, "No_v");
    assert!(h.cmd().is_empty(), "nothing reaches the command line");
    h.press(Key::Enter, NONE);
    assert!(h.left.join("No_v").is_dir());
}

#[test]
fn f5_copies_all_selected_files_and_clears_selection() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    h.press(Key::Insert, NONE);
    h.press(Key::F5, NONE);
    assert!(h.input().label.contains("2 file(s)"));
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(h.right.join("alpha.txt").exists() && h.right.join("beta.txt").exists());
    assert!(h.selected(0).is_empty());
}

#[test]
fn f6_moves_to_the_other_panel() {
    let mut h = harness();
    h.goto("beta.txt");
    h.press(Key::F6, NONE);
    assert!(matches!(h.input().kind, InputKind::CopyTo { is_move: true, .. }));
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(h.right.join("beta.txt").exists());
    assert!(!h.left.join("beta.txt").exists());
    assert!(!h.names(0).contains(&"beta.txt".to_string()));
}

#[test]
fn shift_f5_copies_within_the_same_directory() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F5, SHIFT);
    assert_eq!(h.input().value.text, "alpha.txt");
    assert_eq!(
        h.input().value.selected_text(),
        "alpha",
        "the name without extension is selected"
    );
    h.answer_input("alpha copy.txt");
    h.wait_ops();
    assert_eq!(fs::read_to_string(h.left.join("alpha copy.txt")).unwrap(), "aaaaa");
}

#[test]
fn f7_creates_a_directory_and_focuses_it() {
    let mut h = harness();
    h.press(Key::F7, NONE);
    assert!(matches!(h.input().kind, InputKind::Mkdir));
    h.answer_input("new/inner");
    assert!(h.left.join("new/inner").is_dir());
    assert_eq!(h.cursor_name(), "new");
}

#[test]
fn escape_cancels_a_dialog() {
    let mut h = harness();
    h.press(Key::F7, NONE);
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
    assert_eq!(h.names(0).len(), 5);
}

#[test]
fn shift_f8_deletes_after_confirmation() {
    let mut h = harness();
    h.goto("gamma.rs");
    h.press(Key::F8, SHIFT);
    match &h.app().dialog {
        Some(Dialog::Confirm {
            action: ConfirmAction::Delete { paths, trash },
            ..
        }) => {
            assert_eq!(paths, &[h.left.join("gamma.rs")]);
            assert!(!trash);
        }
        _ => panic!("Shift+F8 asks for confirmation"),
    }
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(!h.left.join("gamma.rs").exists());
}

#[test]
fn delete_key_and_escape_keep_the_file() {
    let mut h = harness();
    h.goto("gamma.rs");
    h.press(Key::Delete, NONE);
    assert!(matches!(h.app().dialog, Some(Dialog::Confirm { .. })));
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
    assert!(h.left.join("gamma.rs").exists());
}

#[test]
fn shift_delete_deletes_permanently() {
    let mut h = harness();
    h.goto("gamma.rs");
    h.press(Key::Delete, SHIFT);
    assert!(matches!(
        h.app().dialog,
        Some(Dialog::Confirm {
            action: ConfirmAction::Delete { trash: false, .. },
            ..
        })
    ));
    h.key_text(Key::Y, NONE, Some("y"));
    h.wait_ops();
    assert!(!h.left.join("gamma.rs").exists());
}

#[test]
fn shift_f6_renames_in_place() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F6, SHIFT);
    assert_eq!(
        h.app().rename.as_ref().map(|r| r.field.text.clone()),
        Some("alpha.txt".into())
    );
    // The name without the extension is selected, so typing replaces just that.
    h.type_text("omega");
    h.press(Key::Enter, NONE);
    assert!(h.app().rename.is_none());
    assert!(h.left.join("omega.txt").exists());
    assert!(!h.left.join("alpha.txt").exists());
    assert_eq!(h.cursor_name(), "omega.txt");
}

#[test]
fn shift_f6_escape_cancels_rename() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F6, SHIFT);
    h.type_text("nope");
    h.press(Key::Escape, NONE);
    assert!(h.app().rename.is_none());
    assert!(h.left.join("alpha.txt").exists());
    assert!(h.cmd().is_empty());
}

#[test]
fn clicking_elsewhere_cancels_the_inline_rename() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F6, SHIFT);
    let p = h.row_pos(1, 0);
    h.click(p);
    assert!(h.app().rename.is_none());
    assert!(h.left.join("alpha.txt").exists());
}

#[test]
fn clipboard_copy_and_paste_files() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::C, CTRL);
    assert!(
        h.app().clipboard.as_ref().is_some_and(|c| !c.cut),
        "Ctrl+C copies files"
    );
    h.press(Key::Tab, NONE);
    h.press(Key::V, CTRL);
    h.wait_ops();
    assert!(h.right.join("alpha.txt").exists());
    assert!(h.left.join("alpha.txt").exists());
}

#[test]
fn ctrl_c_puts_real_files_on_the_system_clipboard() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::C, CTRL);
    let files = h.update(|app, _| app.os_clipboard.files());
    assert_eq!(
        files,
        Some(vec![h.left.join("alpha.txt")]),
        "other apps can paste the file"
    );
    assert_eq!(h.clipboard(), None, "no paths as text: the file list replaces them");
}

#[test]
fn ctrl_c_puts_all_selected_files_on_the_system_clipboard() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    h.press(Key::Insert, NONE);
    h.press(Key::C, CTRL);
    let files = h
        .update(|app, _| app.os_clipboard.files())
        .expect("files on the clipboard");
    assert!(crate::os_clipboard::same_files(
        &files,
        &[h.left.join("alpha.txt"), h.left.join("beta.txt")]
    ));
}

#[test]
fn ctrl_v_pastes_files_copied_in_another_application() {
    let mut h = harness();
    let outside = h._tmp.path().join("outside.txt");
    fs::write(&outside, "from finder").unwrap();
    h.update(|app, _| app.os_clipboard.set_files(std::slice::from_ref(&outside)))
        .unwrap();
    h.press(Key::Tab, NONE);
    h.press(Key::V, CTRL);
    h.wait_ops();
    assert_eq!(fs::read_to_string(h.right.join("outside.txt")).unwrap(), "from finder");
    assert!(outside.exists(), "pasting copies, never moves, foreign files");
}

#[test]
fn ctrl_v_with_foreign_files_ignores_our_older_copy() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::C, CTRL);
    let outside = h._tmp.path().join("other.txt");
    fs::write(&outside, "x").unwrap();
    h.update(|app, _| app.os_clipboard.set_files(std::slice::from_ref(&outside)))
        .unwrap();
    h.press(Key::Tab, NONE);
    h.press(Key::V, CTRL);
    h.wait_ops();
    assert!(h.right.join("other.txt").exists());
    assert!(!h.right.join("alpha.txt").exists());
    assert!(h.app().clipboard.is_none(), "the stale copy is forgotten");
}

#[test]
fn ctrl_x_keeps_paths_as_text_and_files_off_the_system_clipboard() {
    let mut h = harness();
    h.goto("beta.txt");
    h.press(Key::X, CTRL);
    assert_eq!(h.update(|app, _| app.os_clipboard.files()), None);
    assert_eq!(
        h.clipboard(),
        Some(h.left.join("beta.txt").to_string_lossy().into_owned())
    );
}

#[test]
fn ctrl_x_after_ctrl_c_still_moves() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::C, CTRL);
    h.goto("beta.txt");
    h.press(Key::X, CTRL);
    h.press(Key::Tab, NONE);
    h.press(Key::V, CTRL);
    h.wait_ops();
    assert!(h.right.join("beta.txt").exists());
    assert!(!h.left.join("beta.txt").exists(), "moved, not copied");
    assert!(!h.right.join("alpha.txt").exists());
}

#[test]
fn ctrl_v_with_files_refuses_a_non_directory_panel() {
    let mut h = harness();
    let outside = h._tmp.path().join("z.txt");
    fs::write(&outside, "z").unwrap();
    h.update(|app, _| {
        app.os_clipboard.set_files(std::slice::from_ref(&outside)).unwrap();
        app.tab_mut().loc = Location::List {
            title: "results".into(),
            base: PathBuf::from("/"),
            items: Arc::new(Vec::new()),
        };
    });
    h.press(Key::V, CTRL);
    assert!(h.app().ops.is_empty(), "nothing was started");
    assert!(
        matches!(h.app().dialog, Some(Dialog::Message { .. })),
        "an error is shown"
    );
    assert!(!h.left.join("z.txt").exists());
}

#[test]
fn clipboard_cut_and_paste_moves_files() {
    let mut h = harness();
    h.goto("beta.txt");
    h.press(Key::X, CTRL);
    h.press(Key::Tab, NONE);
    h.press(Key::V, CTRL);
    h.wait_ops();
    assert!(h.right.join("beta.txt").exists());
    assert!(!h.left.join("beta.txt").exists());
}

#[test]
fn pasting_foreign_text_goes_to_the_command_line() {
    let mut h = harness();
    h.cx.write_to_clipboard(ClipboardItem::new_string("echo hi".into()));
    h.press(Key::V, CTRL);
    assert_eq!(h.cmd(), "echo hi");
}

#[test]
fn alt_f5_packs_and_archives_can_be_browsed_extracted_and_unpacked() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F5, ALT);
    let zip = h.right.join("alpha.zip");
    assert_eq!(h.input().value.text, zip.to_string_lossy());
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(zip.is_file());

    // Enter on the zip browses into it
    h.press(Key::Tab, NONE);
    h.goto("alpha.zip");
    h.press(Key::Enter, NONE);
    assert!(matches!(h.app().tab().loc, Location::Archive { .. }));
    assert_eq!(h.names(1), ["..", "alpha.txt"]);

    // F5 inside the archive extracts
    h.goto("alpha.txt");
    h.press(Key::F5, NONE);
    assert!(matches!(h.input().kind, InputKind::ExtractTo { .. }));
    let extracted = h.left.join("extracted");
    h.answer_input(&extracted.to_string_lossy());
    h.wait_ops();
    assert_eq!(fs::read_to_string(extracted.join("alpha.txt")).unwrap(), "aaaaa");

    // Backspace leaves the archive with the cursor on it
    h.press(Key::Backspace, NONE);
    assert_eq!(h.dir(1), h.right);
    assert_eq!(h.cursor_name(), "alpha.zip");

    // Alt+F9 unpacks
    h.press(Key::F9, ALT);
    assert!(matches!(h.input().kind, InputKind::UnpackTo { .. }));
    let out = h.right.join("out");
    h.answer_input(&out.to_string_lossy());
    h.wait_ops();
    assert!(out.join("alpha.txt").is_file());
}

#[test]
fn alt_shift_f5_packs_and_moves() {
    let mut h = harness();
    h.goto("gamma.rs");
    h.press(Key::F5, alt_shift());
    assert_eq!(
        h.input().check.as_ref().map(|c| c.1),
        Some(true),
        "'move to archive' is pre-checked"
    );
    h.press(Key::Enter, NONE);
    h.wait_ops();
    assert!(h.right.join("gamma.zip").is_file());
    assert!(!h.left.join("gamma.rs").exists());
}

// ------------------------------------------------------------------ viewer & tools

#[test]
fn f3_opens_the_lister() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F3, NONE);
    assert_eq!(h.listers(), [h.left.join("alpha.txt")]);
    // Esc in the Lister window closes it.
    let w = h.lister_windows()[0];
    h.cx.dispatch_keystroke(w.into(), crate::keys::keystroke(Key::Escape, NONE, None));
    h.frame();
    h.update(|_, _| ());
    assert!(h.listers().is_empty());
}

#[test]
fn lister_keys_switch_modes_and_files() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F3, NONE);
    let w = h.lister_windows()[0];
    let key = |h: &mut H, k: Key, text: Option<&str>| {
        h.cx.dispatch_keystroke(w.into(), crate::keys::keystroke(k, NONE, text));
        h.frame();
    };
    key(&mut h, Key::Num3, Some("3"));
    let mode = |h: &H| w.read(&h.cx.app.borrow()).map(|v| v.viewer.mode).unwrap();
    assert_eq!(mode(&h), crate::viewer::Mode::Hex);
    key(&mut h, Key::N, Some("n"));
    assert_eq!(h.listers(), [h.left.join("beta.txt")], "N shows the next file");
    // F7 opens the find bar; typed text goes into its field, not to the key map.
    key(&mut h, Key::F7, None);
    key(&mut h, Key::N, Some("n"));
    assert_eq!(
        h.listers(),
        [h.left.join("beta.txt")],
        "'n' was typed into the find field"
    );
}

#[test]
fn f3_on_a_directory_computes_its_size() {
    let mut h = harness();
    h.goto("docs");
    h.press(Key::F3, NONE);
    assert!(h.listers().is_empty());
    h.wait("directory size", |a| {
        a.panels[0]
            .tab()
            .entries
            .iter()
            .any(|e| e.name == "docs" && e.dir_size == Some(6))
    });
}

#[test]
fn ctrl_q_quick_view_follows_the_cursor() {
    let mut h = harness();
    h.press(Key::Q, CTRL);
    h.goto("alpha.txt");
    assert_eq!(
        h.app().qv.as_ref().map(|v| v.path.clone()),
        Some(h.left.join("alpha.txt"))
    );
    h.press(Key::ArrowDown, NONE);
    assert_eq!(
        h.app().qv.as_ref().map(|v| v.path.clone()),
        Some(h.left.join("beta.txt"))
    );
    h.press(Key::Q, CTRL);
    assert!(h.app().qv.is_none());
}

#[test]
fn quick_view_follows_the_cursor_without_waiting_for_the_timer() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press_only(Key::Q, CTRL);
    assert_eq!(
        h.app().qv.as_ref().map(|v| v.path.clone()),
        Some(h.left.join("alpha.txt"))
    );
    h.press_only(Key::ArrowDown, NONE);
    assert_eq!(
        h.app().qv.as_ref().map(|v| v.path.clone()),
        Some(h.left.join("beta.txt"))
    );
}

#[test]
fn ctrl_l_shows_occupied_space() {
    let mut h = harness();
    h.press(Key::A, CTRL);
    h.press(Key::L, CTRL);
    h.wait("size summary", |a| matches!(a.dialog, Some(Dialog::Message { .. })));
    match &h.app().dialog {
        Some(Dialog::Message { text, .. }) => assert!(text.contains("25 bytes"), "{text}"),
        _ => unreachable!(),
    };
}

#[test]
fn alt_enter_shows_properties() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Enter, ALT);
    match &h.app().dialog {
        Some(Dialog::Properties { lines, .. }) => {
            assert!(lines.iter().any(|(k, v)| k == "Name" && v == "alpha.txt"));
            assert!(lines.iter().any(|(k, v)| k == "Size" && v.starts_with("5 bytes")));
        }
        _ => panic!("Alt+Enter shows properties"),
    };
}

#[test]
fn alt_f7_opens_find_files_in_the_current_directory() {
    let mut h = harness();
    h.press(Key::F7, ALT);
    match &h.app().dialog {
        Some(Dialog::Find(f)) => assert_eq!(PathBuf::from(&f.dir.text), h.left),
        _ => panic!("Alt+F7 opens Find files"),
    }
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
}

#[test]
fn find_files_searches_and_goes_to_the_result() {
    let mut h = harness();
    h.press(Key::F7, ALT);
    h.update(|a, _| a.dialog.as_mut().unwrap().field_mut().unwrap().set("readme*"));
    h.press(Key::Enter, NONE);
    h.wait("search results", |a| match &a.dialog {
        Some(Dialog::Find(f)) => !f.running && f.job.is_some(),
        _ => false,
    });
    h.frame();
    match &h.app().dialog {
        Some(Dialog::Find(f)) => assert_eq!(f.results, [h.left.join("docs").join("readme.md")]),
        _ => panic!("Find files stays open"),
    }
    // After the search, Enter goes to the selected file.
    h.press(Key::Enter, NONE);
    assert!(!h.has_dialog());
    assert_eq!(h.dir(0), h.left.join("docs"));
    assert_eq!(h.cursor_name(), "readme.md");
}

#[test]
fn find_feed_to_listbox_shows_results_in_the_panel() {
    let mut h = harness();
    let items = vec![h.left.join("docs/readme.md")];
    let base = h.left.clone();
    h.update(move |a, cx| {
        a.handle_dialog_out(
            cx,
            DlgOut::FindFeed {
                base,
                items,
                masks: "*.md".into(),
            },
        )
    });
    assert!(matches!(h.app().tab().loc, Location::List { .. }));
    assert_eq!(h.names(0).len(), 2);
    assert_eq!(h.app().last_find_mask, "*.md");
}

#[test]
fn ctrl_m_opens_multi_rename_for_the_selection() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::Insert, NONE);
    h.press(Key::Insert, NONE);
    h.press(Key::M, CTRL);
    match &h.app().dialog {
        Some(Dialog::MultiRename(m)) => assert_eq!(m.mr.files.len(), 2),
        _ => panic!("Ctrl+M opens the Multi-Rename tool"),
    }
    // Typed text edits the mask and updates the preview.
    h.press(Key::End, NONE);
    h.type_text("_x");
    match &h.app().dialog {
        Some(Dialog::MultiRename(m)) => assert_eq!(m.mr.preview[0].1, "alpha_x.txt"),
        _ => unreachable!(),
    }
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
}

#[test]
fn options_dialog_edits_and_saves_settings() {
    let mut h = harness();
    h.update(|a, cx| a.action(cx, Action::Options));
    assert!(matches!(h.app().dialog, Some(Dialog::Options(_))));
    // The first field (date format) has the keyboard.
    h.press(Key::A, CTRL);
    h.type_text("%Y");
    h.press(Key::Enter, NONE);
    assert!(!h.has_dialog());
    assert_eq!(h.app().settings.date_format, "%Y");
}

#[test]
fn f1_opens_help() {
    let mut h = harness();
    h.press(Key::F1, NONE);
    assert!(matches!(h.app().dialog, Some(Dialog::Help)));
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
}

// ------------------------------------------------------------------ mouse & misc

#[test]
fn mouse_click_moves_cursor_and_double_click_opens() {
    let mut h = harness();
    let p = h.row_pos(0, 2);
    h.click(p);
    assert_eq!(h.cursor_name(), "alpha.txt");
    let docs = h.row_pos(0, 1);
    h.click(docs);
    h.click(docs);
    assert_eq!(h.dir(0), h.left.join("docs"), "double-click enters the directory");
}

#[test]
fn long_paths_are_shortened_from_the_front() {
    let mut h = harness();
    let deep = h
        .left
        .join("a_rather_long_directory_name_number_one")
        .join("another_quite_long_directory_name_two")
        .join("and_a_third_long_directory_name_three")
        .join("the_current_folder");
    fs::create_dir_all(&deep).unwrap();
    h.type_text(&format!("cd {}", deep.display()));
    h.press(Key::Enter, NONE);
    h.frame();
    assert_eq!(h.dir(0), deep);
    let header = h.app().header_text[0].clone();
    assert!(header.starts_with('…'), "{header}");
    let tail = format!("the_current_folder{}*.*", std::path::MAIN_SEPARATOR);
    assert!(header.ends_with(&tail), "the current folder stays visible: {header}");
    assert!(
        !h.app().header_text[1].starts_with('…'),
        "short paths are shown in full"
    );
    // The long prompt is shortened too, so the command line keeps most of the width.
    let w = f32::from(h.app().cmd_rect.size.width);
    assert!(w > 1280.0 * 0.55, "{w}");
}

#[test]
fn command_line_field_fills_the_rest_of_the_line() {
    let h = harness();
    let r = h.app().cmd_rect;
    assert!(f32::from(r.origin.x + r.size.width) > 1280.0 - 24.0, "{r:?}");
}

#[test]
fn quick_clicks_on_different_rows_are_not_a_double_click() {
    let mut h = harness();
    let docs = h.row_pos(0, 1);
    let alpha = h.row_pos(0, 2);
    h.click(docs);
    h.click(alpha);
    assert_eq!(h.dir(0), h.left, "nothing was opened");
    assert_eq!(h.cursor_name(), "alpha.txt");
}

#[test]
fn clicking_the_other_panel_activates_it() {
    let mut h = harness();
    let p = h.row_pos(1, 0);
    h.click(p);
    assert_eq!(h.app().active, 1);
}

#[test]
fn mouse_wheel_scrolls_the_list() {
    let mut h = harness();
    for i in 0..120 {
        fs::write(h.left.join(format!("file{i:03}.txt")), "x").unwrap();
    }
    h.press(Key::R, CTRL);
    let p = h.row_pos(0, 3);
    h.cx.simulate_event(gpui::ScrollEvent {
        position: p,
        delta: gpui::ScrollDelta::Lines(point(0.0, -5.0)),
        ..Default::default()
    });
    h.frame();
    assert_eq!(h.app().tab().scroll, 5);
    assert_eq!(h.app().tab().cursor, 0, "scrolling does not move the cursor");
}

#[test]
fn right_click_opens_the_context_menu() {
    let mut h = harness();
    let p = h.row_pos(0, 3);
    h.mouse_down(p, MouseButton::Right);
    assert_eq!(h.cursor_name(), "beta.txt");
    assert!(matches!(
        h.app().popup.as_ref().map(|p| &p.kind),
        Some(PopupKind::Context)
    ));
    // Keyboard: Down to the first item ("Open"), Escape closes.
    h.press(Key::Escape, NONE);
    assert!(h.app().popup.is_none());
    // Properties from the menu (last item).
    h.mouse_down(p, MouseButton::Right);
    h.press(Key::ArrowUp, NONE);
    h.press(Key::Enter, NONE);
    assert!(matches!(h.app().dialog, Some(Dialog::Properties { .. })));
}

#[test]
fn the_in_window_menu_bar_opens_menus() {
    let mut h = harness();
    let titles = h.app().menu_model().len();
    let help = MENU_TITLE_BASE + titles - 1;
    let b = h
        .app()
        .geo
        .borrow()
        .fields
        .get(&help)
        .copied()
        .expect("Help menu title painted");
    assert!(f32::from(b.origin.y) < 8.0, "the menu bar is at the top: {b:?}");
    h.click(b.center());
    assert!(matches!(h.app().popup.as_ref().map(|p| &p.kind), Some(PopupKind::MainMenu(i)) if *i == titles - 1));
    h.press(Key::ArrowDown, NONE);
    h.press(Key::Enter, NONE);
    assert!(h.app().popup.is_none());
    assert!(
        matches!(h.app().dialog, Some(Dialog::Help)),
        "the first Help item opens the shortcuts"
    );
}

#[test]
fn dragging_files_to_the_other_panel_asks_to_copy() {
    let mut h = harness();
    let start = h.row_pos(0, 2); // alpha.txt
    let target = h.row_pos(1, 0);
    let mods = gpui::Modifiers::default();
    h.mouse_down(start, MouseButton::Left);
    h.cx.simulate_mouse_move(point(start.x + px(30.0), start.y), Some(MouseButton::Left), mods);
    h.cx.simulate_mouse_move(target, Some(MouseButton::Left), mods);
    h.frame();
    assert!(h.app().drag.is_some());
    h.cx.simulate_mouse_up(target, MouseButton::Left, mods);
    h.frame();
    match &h.app().dialog {
        Some(Dialog::Input(InputDialog {
            kind: InputKind::CopyTo {
                sources,
                is_move: false,
            },
            ..
        })) => {
            assert_eq!(sources, &[h.left.join("alpha.txt")]);
        }
        _ => panic!("dropping on the other panel opens the copy dialog"),
    };
}

#[test]
fn file_drag_payload_contains_selected_files_and_directory_flags() {
    let mut h = harness();
    h.update(|app, _| {
        let tab = app.panels[0].tab_mut();
        tab.entries[1].selected = true;
        tab.entries[2].selected = true;
    });
    let drag = h.app().drag_files(0, 1);
    assert_eq!(
        drag.paths,
        [h.left.join("docs"), h.left.join("alpha.txt")],
        "all selected files are offered to the native drag destination"
    );
    assert_eq!(drag.directories, [true, false]);
    assert_eq!(
        drag.file_drag_paths().unwrap().entries(),
        [(h.left.join("docs"), true), (h.left.join("alpha.txt"), false)]
    );
}

#[test]
fn file_list_column_dividers_resize_and_persist_independently() {
    let mut h = harness();
    let left_sum = h.app().geo.borrow().colwidths[0].iter().sum::<f32>();
    let right_before = h.app().geo.borrow().colwidths[1];
    let mods = gpui::Modifiers::default();
    for i in 0..4 {
        let divider = h.app().geo.borrow().coldivs[0][i].1.center();
        assert_eq!(
            h.app().column_divider_at(divider),
            Some((0, i)),
            "the resize hitbox covers the painted divider"
        );
        let before = h.app().geo.borrow().colwidths[0];
        let delta = 8.0;
        let target = point(divider.x + px(delta), divider.y);
        h.mouse_down(divider, MouseButton::Left);
        h.cx.simulate_mouse_move(target, Some(MouseButton::Left), mods);
        h.frame();
        h.cx.simulate_mouse_up(target, MouseButton::Left, mods);
        h.frame();
        let after = h.app().panels[0].column_widths;
        assert!((after[i] - (before[i] + delta)).abs() < 0.1);
        assert!((after[i + 1] - (before[i + 1] - delta)).abs() < 0.1);
    }
    let left_after = h.app().panels[0].column_widths;
    let right_divider = h.app().geo.borrow().coldivs[1][0].1.center();
    let target = point(right_divider.x - px(8.0), right_divider.y);
    h.mouse_down(right_divider, MouseButton::Left);
    h.cx.simulate_mouse_move(target, Some(MouseButton::Left), mods);
    h.frame();
    h.cx.simulate_mouse_up(target, MouseButton::Left, mods);
    h.frame();
    assert_eq!(h.app().panels[0].column_widths, left_after);
    assert!((h.app().panels[1].column_widths[0] - (right_before[0] - 8.0)).abs() < 0.1);
    assert!((h.app().panels[1].column_widths[1] - (right_before[1] + 8.0)).abs() < 0.1);

    let widths = h.app().persisted();
    assert!((widths.left.column_widths.iter().sum::<f32>() - left_sum).abs() < 0.1);

    let restored = App::with_state(widths.clone(), &[], Notifier::noop());
    assert_eq!(restored.panels[0].column_widths, widths.left.column_widths);
    assert_eq!(restored.panels[1].column_widths, widths.right.column_widths);
    let ext_header = h.app().geo.borrow().colheads[0][1].1.center();
    h.click(ext_header);
    assert_eq!(h.app().panels[0].tab().sort, SortMode::Ext);
}

#[test]
fn dropped_files_from_other_apps_open_the_copy_dialog() {
    let mut h = harness();
    let f = h._tmp.path().join("outside.txt");
    fs::write(&f, "x").unwrap();
    let p = h.row_pos(1, 0);
    h.cx.simulate_event(FileDropEvent::Entered {
        position: p,
        paths: ExternalPaths(vec![f.clone()].into()),
    });
    h.cx.simulate_event(FileDropEvent::Submit { position: p });
    h.frame();
    assert!(
        matches!(&h.app().dialog, Some(Dialog::Input(d)) if matches!(&d.kind, InputKind::CopyTo { sources, .. } if sources == std::slice::from_ref(&f))),
        "a drop opens the copy dialog"
    );
    assert_eq!(h.app().active, 1, "into the panel the files were dropped on");
}

#[test]
fn dropped_files_target_a_directory_row() {
    let mut h = harness();
    let dest = h.right.join("dest");
    fs::create_dir(&dest).unwrap();
    h.press(Key::Tab, NONE);
    h.press(Key::R, CTRL);
    assert_eq!(h.names(1), ["..", "dest"]);
    let outside = h._tmp.path().join("outside.txt");
    fs::write(&outside, "x").unwrap();
    let p = h.row_pos(1, 1);
    h.update(|app, _| app.dropped_files(vec![outside], p));
    let mut expected = dest.to_string_lossy().into_owned();
    expected.push(std::path::MAIN_SEPARATOR);
    assert_eq!(h.input().value.text, expected);
}

#[test]
fn client_side_decorations_add_a_title_bar_and_a_resize_border() {
    let mut h = harness();
    assert!(
        h.cx.debug_bounds("title-drag").is_none(),
        "with server-side decorations the system draws the title bar"
    );
    // GNOME on Wayland: the app draws its own title bar and border.
    let win = h.window.into();
    h.cx.simulate_window_decorations_change(
        win,
        gpui::Decorations::Client {
            tiling: gpui::Tiling::default(),
        },
    );
    h.frame();
    for sel in [
        "title-drag",
        "window-minimize",
        "window-maximize",
        "window-close",
        "resize-top",
        "resize-bottom-right",
    ] {
        assert!(h.cx.debug_bounds(sel).is_some(), "{sel} is drawn");
    }
    let inset = crate::widgets::FRAME_INSET;
    assert!(
        f32::from(h.app().list_rects[0].origin.x) >= inset,
        "the content sits inside the resize border"
    );
    // The title bar keeps the menus.
    let titles = h.app().menu_model().len();
    assert!(h
        .app()
        .geo
        .borrow()
        .fields
        .contains_key(&(MENU_TITLE_BASE + titles - 1)));
    // Maximized (tiled on every side): no resize border.
    h.cx.simulate_window_decorations_change(
        win,
        gpui::Decorations::Client {
            tiling: gpui::Tiling::tiled(),
        },
    );
    h.frame();
    assert!(h.cx.debug_bounds("resize-top").is_none());
    assert!(h.cx.debug_bounds("window-close").is_some());
    // The close button quits like closing the window.
    let close = h.cx.debug_bounds("window-close").unwrap();
    h.click(close.center());
    assert!(h.app().quit_requested);
}

#[test]
fn application_title_includes_version_and_username() {
    assert_eq!(
        crate::app_ui::application_title_for(Some("milunka")),
        format!("Dual Commander {} - milunka", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(
        crate::app_ui::application_title_for(None),
        format!("Dual Commander {} - unknown", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn panel_tabs_are_drawn_as_connected_controls() {
    let mut h = harness();
    h.press(Key::T, CTRL);

    let first = h.cx.debug_bounds("panel-tab-0-0").expect("first tab is drawn");
    let second = h.cx.debug_bounds("panel-tab-0-1").expect("second tab is drawn");
    assert!(
        (f32::from(first.origin.x + first.size.width) - f32::from(second.origin.x)).abs() < 1.0,
        "tabs touch instead of being separated like buttons"
    );
}

#[test]
fn macos_function_keys_are_compact_and_sit_inside_window_corners() {
    let mac = crate::app_ui::fkey_style(true);
    let desktop = crate::app_ui::fkey_style(false);
    assert!(mac.button_x < desktop.button_x);
    assert!(mac.button_y < desktop.button_y);
    assert!(mac.gap < desktop.gap);
    assert!(mac.outer_x > desktop.outer_x);

    let mut h = harness();
    let bar = h.cx.debug_bounds("fkey-bar").expect("function-key bar is drawn");
    for (i, selector) in ["fkey-0", "fkey-1", "fkey-2", "fkey-3", "fkey-4", "fkey-5", "fkey-6"]
        .into_iter()
        .enumerate()
    {
        let button =
            h.cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("function key {i} is drawn"));
        assert!(button.origin.x >= bar.origin.x);
        assert!(button.origin.x + button.size.width <= bar.origin.x + bar.size.width);
    }
}

#[test]
fn the_lister_draws_its_own_title_bar_when_needed() {
    let mut h = harness();
    h.goto("alpha.txt");
    h.press(Key::F3, NONE);
    let w = h.lister_windows()[0];
    let mut lcx = VisualTestContext::from_window(w.into(), &h.cx);
    lcx.simulate_window_decorations_change(
        w.into(),
        gpui::Decorations::Client {
            tiling: gpui::Tiling::default(),
        },
    );
    lcx.run_until_parked();
    let close = lcx.debug_bounds("window-close").expect("the Lister has a close button");
    lcx.simulate_click(close.center(), gpui::Modifiers::default());
    h.frame();
    h.update(|_, _| ());
    assert!(h.listers().is_empty(), "the close button closes the Lister");
}

#[test]
fn every_dialog_renders_in_both_themes() {
    for dark in [false, true] {
        let mut h = harness();
        h.update(move |a, _| a.settings.dark_mode = dark);
        let dir = h.left.clone();
        let settings = h.app().settings.clone();
        let dialogs: Vec<Dialog> = vec![
            Dialog::Help,
            Dialog::Options(Box::new(OptionsDialog::new(settings))),
            Dialog::Message {
                title: "t".into(),
                text: "x\ny".into(),
            },
            Dialog::Find(Box::new(FindDialog::new(dir.clone(), "*".into()))),
            Dialog::MultiRename(Box::new(MrtDialog::new(MultiRename::new(
                dir.clone(),
                vec![dir.join("alpha.txt")],
            )))),
            Dialog::Properties {
                title: "p".into(),
                lines: vec![("a".into(), "b".into())],
            },
        ];
        for d in dialogs {
            h.update(move |a, _| a.dialog = Some(d));
            h.frame();
            assert!(h.has_dialog());
            assert_eq!(h.app().colors.dark, dark);
        }
        h.update(|a, _| a.dialog = None);
        h.press(Key::F1, CTRL);
        h.press(Key::Q, CTRL);
        h.frame();
    }
}

#[test]
fn settings_survive_a_save_and_restore() {
    let mut h = harness();
    h.press(Key::F6, CTRL);
    h.press(Key::T, CTRL);
    let right = h.right.clone();
    h.update(move |a, _| a.hotlist.push(right));
    let st = h.app().persisted();
    assert_eq!(st.left.tabs.len(), 2);
    assert_eq!(st.left.tabs[0].sort, SortMode::Size);
    assert!(st.window.is_some(), "the window geometry is saved too");
    let restored = App::with_state(st, &[], Notifier::noop());
    assert_eq!(restored.panels[0].tabs.len(), 2);
    assert_eq!(restored.panels[0].tabs[0].sort, SortMode::Size);
    assert_eq!(restored.hotlist, [h.right.clone()]);
    assert_eq!(restored.panels[1].tab().loc.fs_dir(), h.right);
}

// ------------------------------------------------------------------ main menu

/// The label and check mark of the main menu item that runs `a`.
fn menu_entry(app: &App, a: Action) -> (String, Option<bool>) {
    app.menu_model()
        .into_iter()
        .flat_map(|m| m.items)
        .find_map(|it| match it {
            MenuItem::Item {
                label, action, checked, ..
            } if action == a => Some((label, checked)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no menu item for {a:?}"))
}

fn is_mkdir_dialog(app: &App) -> bool {
    matches!(&app.dialog, Some(Dialog::Input(d)) if matches!(d.kind, InputKind::Mkdir))
}

#[test]
fn menu_check_marks_and_labels_follow_the_state() {
    let mut h = harness();
    let hidden = h.app().settings.show_hidden;
    assert_eq!(menu_entry(&h.app(), Action::ViewFull), ("Full".into(), Some(true)));
    assert_eq!(menu_entry(&h.app(), Action::ViewBrief).1, Some(false));
    assert_eq!(
        menu_entry(&h.app(), Action::SortName),
        ("Sort by name ↑".into(), Some(true))
    );
    assert_eq!(
        menu_entry(&h.app(), Action::SortSize),
        ("Sort by size".into(), Some(false))
    );
    assert_eq!(menu_entry(&h.app(), Action::QuickView).1, Some(false));
    assert_eq!(menu_entry(&h.app(), Action::ToggleHidden).1, Some(hidden));
    assert_eq!(
        menu_entry(&h.app(), Action::Reread).1,
        None,
        "a plain item has no check mark"
    );

    h.press(Key::F1, CTRL); // brief view
    h.press(Key::F3, CTRL); // sort by name, descending
    h.press(Key::H, CTRL); // hidden files
    h.press(Key::Q, CTRL); // quick view
    assert_eq!(menu_entry(&h.app(), Action::ViewBrief).1, Some(true));
    assert_eq!(menu_entry(&h.app(), Action::ViewFull).1, Some(false));
    assert_eq!(
        menu_entry(&h.app(), Action::SortName),
        ("Sort by name ↓".into(), Some(true))
    );
    assert_eq!(menu_entry(&h.app(), Action::ToggleHidden).1, Some(!hidden));
    assert_eq!(menu_entry(&h.app(), Action::QuickView).1, Some(true));
}

#[test]
fn menu_about_shows_the_version() {
    let mut h = harness();
    h.update(|a, cx| a.menu_clicked(cx, Action::About));
    match &h.app().dialog {
        Some(Dialog::Message { title, text }) => {
            assert_eq!(title, "About Dual Commander");
            assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        }
        _ => panic!("About opens no message box"),
    };
}

#[test]
fn menu_clicks_wait_for_the_open_dialog() {
    let mut h = harness();
    h.update(|a, cx| a.menu_clicked(cx, Action::Mkdir));
    assert!(is_mkdir_dialog(&h.app()), "a menu click runs its action");
    // The macOS menu bar stays clickable over a dialog: a click must not replace it.
    h.update(|a, cx| a.menu_clicked(cx, Action::About));
    assert!(is_mkdir_dialog(&h.app()));
    h.press(Key::Escape, NONE);
    assert!(!h.has_dialog());
    h.update(|a, cx| a.menu_clicked(cx, Action::About));
    assert!(matches!(h.app().dialog, Some(Dialog::Message { .. })));
}

#[test]
fn native_menu_commands_dispatch_to_the_app() {
    let mut h = harness();
    h.update(|_, cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "f20",
            MenuCommand { action: Action::Mkdir },
            None,
        )])
    });
    h.cx.dispatch_keystroke(
        h.window.into(),
        gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "f20".into(),
            key_char: None,
        },
    );
    h.frame();
    assert!(is_mkdir_dialog(&h.app()));
}

#[test]
fn macos_menu_bar_has_about_and_quit_only_in_the_application_menu() {
    let h = harness();
    let full = h.app().menu_model();
    let mac = crate::menu::macos_menus(full.clone());
    let titles = |ms: &[Menu]| ms.iter().map(|m| m.title).collect::<Vec<_>>();
    assert_eq!(titles(&mac), titles(&full), "every menu stays");
    let app_menu_item = |it: &MenuItem| {
        matches!(
            it,
            MenuItem::Item {
                action: Action::About | Action::Quit,
                ..
            }
        )
    };
    for m in &mac {
        assert!(!m.items.iter().any(app_menu_item), "{}", m.title);
        let sep = |it: Option<&MenuItem>| matches!(it, Some(MenuItem::Separator));
        assert!(
            !sep(m.items.first()) && !sep(m.items.last()),
            "{}: separator at an end",
            m.title
        );
        assert!(
            !m.items.windows(2).any(|w| sep(w.first()) && sep(w.get(1))),
            "{}: two separators in a row",
            m.title
        );
    }
    let actions = |ms: Vec<Menu>| {
        ms.into_iter()
            .flat_map(|m| m.items)
            .filter(|it| !matches!(it, MenuItem::Separator) && !app_menu_item(it))
            .collect::<Vec<_>>()
    };
    assert_eq!(actions(mac), actions(full), "all other items stay, in order");
}
