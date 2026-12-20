//! Application state, keyboard handling (Total Commander key map) and actions.

use crate::config::{Persisted, Settings, SortMode, ViewMode, WindowGeom};
use crate::dialogs::{
    self, Chooser, ChooserItem, ChooserKind, ChooserValue, ConfirmAction, Dialog, DlgOut, FindDialog, InputDialog,
    InputKind, MrtDialog, OptionsDialog,
};
use crate::drives::{self, SharedDrives};
pub use crate::keys::{Key, KeyPress, Modifiers};
use crate::listing::{Entry, Location};
use crate::multirename::MultiRename;
use crate::notify::Notifier;
use crate::ops::{self, OpHandle, OpKind, OpRequest};
use crate::os_clipboard::{self, OsClipboard};
use crate::panel::{Panel, ShowFilter, Tab};
use crate::text_field::{FieldKey, TextField};
use crate::theme::{self, Colors};
use crate::util;
use crate::viewer::Viewer;
use crate::widgets::PopupItem;
use gpui::{Bounds, ClipboardItem, FileDragPaths, FocusHandle, Pixels, Point};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, gpui::private::schemars::JsonSchema)]
pub enum Action {
    Help,
    About,
    Reread,
    CompareDirs,
    View,
    ViewCursorOnly,
    Edit,
    EditNew,
    Copy,
    CopySameDir,
    Move,
    RenameInline,
    Mkdir,
    Delete,
    DeletePermanent,
    Pack,
    PackMove,
    Unpack,
    Find,
    Quit,
    DriveLeft,
    DriveRight,
    CmdHistory,
    ViewBrief,
    ViewFull,
    SortName,
    SortExt,
    SortDate,
    SortSize,
    Unsorted,
    ShowAll,
    ShowPrograms,
    ShowCustom,
    ToggleHidden,
    SwitchPanel,
    NextTab,
    PrevTab,
    NewTab,
    CloseTab,
    CloseOtherTabs,
    OpenInNewTab,
    OpenInOtherNewTab,
    Enter,
    Parent,
    Root,
    OpenUnderCursor,
    ShowInLeft,
    ShowInRight,
    HistBack,
    HistForward,
    HistList,
    SelectGroup,
    SelectGroupDirs,
    UnselectGroup,
    SelectAll,
    SelectAllDirs,
    UnselectAll,
    InvertSel,
    InvertSelAll,
    RestoreSel,
    SelectSameExt,
    UnselectSameExt,
    CopyClipboard,
    CutClipboard,
    PasteClipboard,
    Hotlist,
    CalcSpace,
    CalcAllDirs,
    MultiRename,
    PathToCmd,
    NameToCmd,
    FullNameToCmd,
    QuickView,
    QuickFilter,
    Swap,
    SwapWithTabs,
    TargetEqualsSource,
    BranchView,
    Properties,
    Terminal,
    Options,
    ToggleDark,
    CopyNames,
    CopyFullNames,
    FontBigger,
    FontSmaller,
    GoToPath,
    RunInTerminal,
}

pub struct FileClip {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
    pub text: String,
}

pub struct QuickSearch {
    pub side: usize,
    pub text: String,
    pub filter: bool,
}

pub struct InlineRename {
    pub side: usize,
    pub index: usize,
    pub field: TextField,
    pub orig: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DragFiles {
    pub side: usize,
    pub paths: Vec<PathBuf>,
    pub directories: Vec<bool>,
}

impl DragFiles {
    pub(crate) fn file_drag_paths(&self) -> Option<FileDragPaths> {
        (!self.paths.is_empty())
            .then(|| FileDragPaths::new(self.paths.iter().cloned().zip(self.directories.iter().copied())))
    }
}

/// Background directory size calculation (Space, Ctrl+L, Alt+Shift+Enter).
/// A directory size result: (directory, bytes, files, subdirectories).
pub type SizeResult = (PathBuf, u64, u64, u64);

pub struct SizeJob {
    pub side: usize,
    pub results: Arc<Mutex<Vec<SizeResult>>>,
    pub done: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub summary: bool,
    pub files_bytes: u64,
    pub files_count: u64,
}

/// Screen geometry recorded while painting, for mouse hit tests and the IME.
#[derive(Default)]
pub struct Geometry {
    /// Text fields by id (see `FIELD_*` and the dialogs' field indices).
    pub fields: HashMap<usize, Bounds<Pixels>>,
    /// Caret of the text field that receives typed text.
    pub caret: Option<Bounds<Pixels>>,
    /// Both panels together (for the splitter).
    pub panels: Bounds<Pixels>,
    /// Column header cells of each panel: (sort mode, bounds).
    pub colheads: [Vec<(SortMode, Bounds<Pixels>)>; 2],
    /// Full-view column dividers: (left column index, bounds).
    pub coldivs: [Vec<(usize, Bounds<Pixels>)>; 2],
    /// Displayed file-column widths from the last paint, by panel.
    pub colwidths: [[f32; 5]; 2],
    /// Scrollbar tracks of the file lists.
    pub scrollbars: [Option<Bounds<Pixels>>; 2],
}

/// Field id of the inline rename editor in [`Geometry::fields`].
pub const FIELD_RENAME: usize = 1000;
/// Field id of the command line.
pub const FIELD_CMD: usize = 1001;

/// What a popup menu (context menu, drive list, combo box) is for.
#[derive(Clone, Debug, PartialEq)]
pub enum PopupKind {
    /// The in-window main menu `n` (index into `App::menu_model`).
    MainMenu(usize),
    /// Right-click menu of a file list.
    Context,
    /// Drive combo box of a panel.
    Drives(usize),
    /// Case combo box of the Multi-Rename tool.
    MrtCase,
}

pub struct Popup {
    pub kind: PopupKind,
    pub pos: Point<Pixels>,
    pub items: Vec<PopupItem>,
    /// What each item does (same order as `items`).
    pub picks: Vec<PopupPick>,
    /// Keyboard highlight.
    pub hover: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PopupPick {
    None,
    Action(Action),
    Drive(usize, PathBuf),
    Case(crate::multirename::CaseMode),
}

pub struct ColumnDrag {
    pub side: usize,
    pub divider: usize,
    pub start_x: f32,
    pub widths: [f32; 5],
}

pub struct App {
    pub(crate) panels: [Panel; 2],
    pub(crate) active: usize,
    pub(crate) settings: Settings,
    pub(crate) hotlist: Vec<PathBuf>,
    pub(crate) cmd_history: Vec<String>,
    pub(crate) last_select_mask: String,
    pub(crate) last_find_mask: String,
    pub(crate) cmd: String,
    pub(crate) cmd_cursor: usize,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) ops: Vec<OpHandle>,
    pub(crate) next_id: u64,
    pub(crate) viewers: Vec<Viewer>,
    pub(crate) quick_view: bool,
    pub(crate) qv: Option<Viewer>,
    pub(crate) drives: SharedDrives,
    pub(crate) modifiers: Modifiers,
    pub(crate) clipboard: Option<FileClip>,
    /// Files on the system clipboard (an in-memory clipboard in the tests).
    pub(crate) os_clipboard: OsClipboard,
    pub(crate) quick: Option<QuickSearch>,
    pub(crate) split: f32,
    pub(crate) last_poll: f64,
    pub(crate) status: Option<(String, f64)>,
    pub(crate) drag: Option<DragFiles>,
    /// Where the mouse is while files are dragged.
    pub(crate) drag_pos: Option<Point<Pixels>>,
    /// A file-list column divider is being dragged.
    pub(crate) column_drag: Option<ColumnDrag>,
    /// Splitter between the panels is being dragged.
    pub(crate) split_drag: bool,
    /// A file list's scrollbar is being dragged (its side).
    pub(crate) sb_drag: Option<usize>,
    /// An action a mouse handler asked for (run with the app context after it).
    pub(crate) pending_action: Option<Action>,
    pub(crate) list_rects: [Bounds<Pixels>; 2],
    /// Last primary click on a panel row (side, row, time), for double-click detection.
    pub(crate) last_click: Option<(usize, usize, f64)>,
    /// Text shown in each panel's path header in the last frame (after eliding).
    pub(crate) header_text: [String; 2],
    /// Screen rectangle of the command-line field in the last frame.
    pub(crate) cmd_rect: Bounds<Pixels>,
    pub(crate) rename: Option<InlineRename>,
    pub(crate) colors: Colors,
    pub(crate) size_jobs: Vec<SizeJob>,
    pub(crate) now: f64,
    pub(crate) started: Instant,
    /// Wakes the UI from background threads.
    pub(crate) notifier: Notifier,
    /// Keyboard focus of the main window (all keys go through `App::on_key`).
    pub(crate) focus: Option<FocusHandle>,
    pub(crate) geo: Rc<RefCell<Geometry>>,
    /// Open popup menu (in-window main menu, context menu, combo box).
    pub(crate) popup: Option<Popup>,
    /// Lister windows that are open.
    pub(crate) listers: Vec<gpui::WindowHandle<crate::lister::ListerView>>,
    /// Main window geometry (saved with the state).
    pub(crate) window_geom: Option<WindowGeom>,
    /// macOS: the main menu is in the system menu bar (not in the tests, which
    /// show the in-window menu as on other systems).
    pub(crate) native_menu: bool,
    /// The menus last put into the native menu bar (to skip unchanged updates).
    pub(crate) native_menu_shown: Option<Vec<crate::menu::Menu>>,
    /// Save the state at exit and periodically (only the real application: the
    /// tests must never write the user's state file).
    pub(crate) save_on_exit: bool,
    /// Last automatic save (seconds, see `clock`).
    pub(crate) last_save: f64,
    /// Client-side title bar: the mouse was pressed in its drag area.
    pub(crate) title_moving: Rc<std::cell::Cell<bool>>,
    /// `quit` was called (the app is exiting).
    pub(crate) quit_requested: bool,
    /// For the App Nap guard (set by `attach`).
    pub(crate) executor: Option<gpui::BackgroundExecutor>,
    /// Held while background work the user waits for runs (see `update_nap_guard`).
    pub(crate) nap_guard: Option<gpui::ActivityGuard>,
}

impl App {
    /// Build the application from persisted state. `notifier` wakes the UI from
    /// background threads (the tests pass a no-op one and poll instead).
    pub fn with_state(mut st: Persisted, args: &[String], notifier: Notifier) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| util::home_dir());
        for (i, a) in args.iter().take(2).enumerate() {
            let p = util::resolve_path(&cwd, a);
            let ps = if i == 0 { &mut st.left } else { &mut st.right };
            ps.tabs = vec![crate::config::TabState {
                path: p,
                ..Default::default()
            }];
            ps.active_tab = 0;
        }
        let sh = st.settings.show_hidden;
        let home = util::home_dir();
        let left = Panel::from_state(&st.left, sh, if args.is_empty() { home.clone() } else { cwd.clone() });
        let right = Panel::from_state(&st.right, sh, home);
        let drives = drives::start_monitor(notifier.clone());
        App {
            panels: [left, right],
            active: st.active_side.min(1),
            colors: theme::colors(st.settings.dark_mode),
            settings: st.settings,
            hotlist: st.hotlist,
            cmd_history: st.cmd_history,
            last_select_mask: if st.last_select_mask.is_empty() {
                "*.*".into()
            } else {
                st.last_select_mask
            },
            last_find_mask: if st.last_find_mask.is_empty() {
                "*".into()
            } else {
                st.last_find_mask
            },
            cmd: String::new(),
            cmd_cursor: 0,
            dialog: None,
            ops: Vec::new(),
            next_id: 1,
            viewers: Vec::new(),
            quick_view: false,
            qv: None,
            drives,
            modifiers: Modifiers::NONE,
            clipboard: None,
            os_clipboard: OsClipboard::memory(),
            quick: None,
            split: if st.split > 0.05 && st.split < 0.95 {
                st.split
            } else {
                0.5
            },
            last_poll: 0.0,
            status: None,
            drag: None,
            drag_pos: None,
            column_drag: None,
            split_drag: false,
            sb_drag: None,
            pending_action: None,
            list_rects: [Bounds::default(); 2],
            last_click: None,
            header_text: Default::default(),
            cmd_rect: Bounds::default(),
            rename: None,
            size_jobs: Vec::new(),
            now: 0.0,
            started: Instant::now(),
            notifier,
            focus: None,
            geo: Rc::new(RefCell::new(Geometry::default())),
            popup: None,
            listers: Vec::new(),
            window_geom: st.window,
            native_menu: false,
            native_menu_shown: None,
            save_on_exit: false,
            last_save: 0.0,
            title_moving: Rc::default(),
            quit_requested: false,
            executor: None,
            nap_guard: None,
        }
    }

    pub fn persisted(&self) -> Persisted {
        Persisted {
            settings: self.settings.clone(),
            left: self.panels[0].to_state(),
            right: self.panels[1].to_state(),
            active_side: self.active,
            split: self.split,
            hotlist: self.hotlist.clone(),
            cmd_history: self.cmd_history.iter().take(100).cloned().collect(),
            last_select_mask: self.last_select_mask.clone(),
            last_find_mask: self.last_find_mask.clone(),
            window: self.window_geom,
        }
    }

    // ------------------------------------------------------------ helpers

    pub(crate) fn tab(&self) -> &Tab {
        self.panels[self.active].tab()
    }

    pub(crate) fn tab_mut(&mut self) -> &mut Tab {
        let a = self.active;
        self.panels[a].tab_mut()
    }

    pub(crate) fn other_tab(&self) -> &Tab {
        self.panels[1 - self.active].tab()
    }

    /// Whether keyboard input should go to the panels (vs. egui widgets).
    pub(crate) fn panel_mode(&self) -> bool {
        self.dialog.is_none() && self.rename.is_none() && self.ops.iter().all(|o| o.background)
    }

    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.dialog = Some(Dialog::Message {
            title: "Error".into(),
            text: text.into(),
        });
    }

    pub(crate) fn info(&mut self, title: &str, text: impl Into<String>) {
        self.dialog = Some(Dialog::Message {
            title: title.into(),
            text: text.into(),
        });
    }

    pub(crate) fn flash(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), self.now + 4.0));
    }

    pub(crate) fn reload(&mut self, side: usize) {
        let sh = self.settings.show_hidden;
        let t = self.panels[side].tab_mut();
        if let Err(e) = t.load(sh, None) {
            // Directory vanished: go up until something exists.
            let mut p = t.loc.fs_dir();
            while !p.is_dir() {
                match p.parent() {
                    Some(par) => p = par.to_path_buf(),
                    None => break,
                }
            }
            if t.navigate(Location::Fs(p), None, sh, false).is_err() {
                self.flash(e);
            }
        }
    }

    pub(crate) fn reload_all(&mut self) {
        self.reload(0);
        self.reload(1);
    }

    pub(crate) fn go(&mut self, side: usize, loc: Location, focus: Option<String>) {
        let sh = self.settings.show_hidden;
        let p = &mut self.panels[side];
        match p.tab_mut().navigate(loc, focus.as_deref(), sh, true) {
            Ok(()) => {
                if let Some(fs) = p.tab().loc.as_fs().map(Path::to_path_buf) {
                    p.remember(&fs);
                }
            }
            Err(e) => self.error(e),
        }
        if side == self.active {
            self.quick = None;
        }
    }

    pub(crate) fn go_parent(&mut self, side: usize) {
        if let Some((loc, name)) = self.panels[side].tab().parent_location() {
            self.go(side, loc, Some(name));
        }
    }

    fn cur_dir(&self) -> PathBuf {
        self.tab().loc.fs_dir()
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn insert_cmd(&mut self, s: &str) {
        let byte = self
            .cmd
            .char_indices()
            .nth(self.cmd_cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.cmd.len());
        self.cmd.insert_str(byte, s);
        self.cmd_cursor += s.chars().count();
    }

    // ------------------------------------------------------------ keyboard

    /// Seconds since the start (for blinking, status messages, double-clicks).
    pub(crate) fn clock(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// A key-down in the main window. Returns whether the key was used; an unused
    /// key types its character (through the input handler: `on_text` or the
    /// focused text field).
    ///
    /// `prefer_text`: the platform says the key types a character even with
    /// modifiers held (AltGr on Windows), so it must not run a shortcut.
    pub(crate) fn on_key(&mut self, kp: &KeyPress, prefer_text: bool, cx: &mut gpui::App) -> bool {
        self.now = self.clock();
        self.modifiers = kp.mods;
        if self.popup.is_some() {
            return self.popup_key(kp, cx);
        }
        if self.ops.iter().any(|o| !o.background) {
            self.op_key(kp);
            return true;
        }
        if prefer_text && kp.text.as_deref().is_some_and(|t| !t.chars().any(char::is_control)) {
            return false;
        }
        if self.rename.is_some() {
            return self.rename_key(kp, cx);
        }
        if self.dialog.is_some() {
            return self.dialog_key(kp, cx);
        }
        self.handle_key(cx, kp.key, kp.mods, kp.text.as_deref())
    }

    /// Keys while a foreground file operation shows its progress.
    fn op_key(&mut self, kp: &KeyPress) {
        if kp.key != Key::Escape {
            return;
        }
        if let Some(op) = self.ops.iter().find(|o| !o.background) {
            if op.progress.lock().unwrap().question.is_some() {
                let _ = op.answer_tx.send(ops::Answer::Cancel);
            } else {
                op.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Apply a text-field key result (clipboard). Returns whether the key was used.
    fn field_result(field: &mut TextField, r: FieldKey, cx: &mut gpui::App) -> bool {
        match r {
            FieldKey::Ignored => false,
            FieldKey::Handled => true,
            FieldKey::Copy(t) | FieldKey::Cut(t) => {
                if !t.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                }
                true
            }
            FieldKey::Paste => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    field.insert(&t.replace(['\r', '\n'], " "));
                }
                true
            }
        }
    }

    fn rename_key(&mut self, kp: &KeyPress, cx: &mut gpui::App) -> bool {
        match kp.key {
            Key::Escape => {
                self.rename = None;
                true
            }
            Key::Enter => {
                if let Some(r) = self.rename.take() {
                    self.commit_rename(r);
                }
                true
            }
            _ => {
                let Some(r) = self.rename.as_mut() else { return false };
                let res = r.field.key(kp);
                Self::field_result(&mut r.field, res, cx)
            }
        }
    }

    fn dialog_key(&mut self, kp: &KeyPress, cx: &mut gpui::App) -> bool {
        let Some(d) = self.dialog.as_mut() else { return false };
        if let Some(f) = d.field_mut() {
            let res = f.key(kp);
            let used = !matches!(res, FieldKey::Ignored);
            if Self::field_result(f, res, cx) || used {
                d.edited();
                return true;
            }
        }
        let notifier = self.notifier.clone();
        let out = d.key(kp, &notifier);
        let used = !matches!(out, DlgOut::Ignored);
        self.apply_dialog_out(cx, out);
        used
    }

    /// Typed text (from the input handler) while the panels have the keyboard.
    pub(crate) fn on_text(&mut self, t: &str) {
        self.now = self.clock();
        if !self.panel_mode() || self.popup.is_some() {
            return;
        }
        let t: String = t.chars().filter(|c| !c.is_control()).collect();
        if !t.is_empty() {
            self.handle_text(&t);
        }
    }

    /// Text typed into the field that has the keyboard (dialog or inline rename).
    pub(crate) fn field_mut(&mut self) -> Option<&mut TextField> {
        if self.popup.is_some() || self.ops.iter().any(|o| !o.background) {
            return None;
        }
        if let Some(r) = self.rename.as_mut() {
            return Some(&mut r.field);
        }
        self.dialog.as_mut().and_then(|d| d.field_mut())
    }

    pub(crate) fn field_ref(&self) -> Option<&TextField> {
        if self.popup.is_some() || self.ops.iter().any(|o| !o.background) {
            return None;
        }
        if let Some(r) = self.rename.as_ref() {
            return Some(&r.field);
        }
        self.dialog.as_ref().and_then(|d| d.field())
    }

    /// The focused field's text changed (Multi-Rename updates its preview).
    pub(crate) fn field_edited(&mut self) {
        if self.rename.is_none() {
            if let Some(d) = self.dialog.as_mut() {
                d.edited();
            }
        }
    }

    /// A dialog result: keep the dialog, or close it and carry out the result.
    pub(crate) fn apply_dialog_out(&mut self, cx: &mut gpui::App, out: DlgOut) {
        match out {
            DlgOut::Keep | DlgOut::Ignored => {}
            DlgOut::ChooserDelete { .. } => self.handle_dialog_out(cx, out),
            DlgOut::Popup(kind, pos) => self.open_popup(kind, pos),
            other => {
                self.dialog = None;
                self.handle_dialog_out(cx, other);
            }
        }
    }

    // ------------------------------------------------------------ popups

    pub(crate) fn open_popup(&mut self, kind: PopupKind, pos: Point<Pixels>) {
        let (items, picks): (Vec<PopupItem>, Vec<PopupPick>) = match &kind {
            PopupKind::MainMenu(i) => {
                let menus = self.menu_model();
                let Some(m) = menus.get(*i) else { return };
                m.items
                    .iter()
                    .map(|it| match it {
                        crate::menu::MenuItem::Separator => (PopupItem::Separator, PopupPick::None),
                        crate::menu::MenuItem::Item {
                            label,
                            shortcut,
                            action,
                            checked,
                        } => (
                            PopupItem::Item {
                                label: label.clone(),
                                shortcut: shortcut.to_string(),
                                checked: *checked,
                                enabled: true,
                            },
                            PopupPick::Action(*action),
                        ),
                    })
                    .unzip()
            }
            PopupKind::Context => {
                let mut v = Vec::new();
                for (label, key, a) in [
                    ("Open", "Enter", Some(Action::Enter)),
                    ("View", "F3", Some(Action::View)),
                    ("Edit", "F4", Some(Action::Edit)),
                    ("", "", None),
                    ("Copy…", "F5", Some(Action::Copy)),
                    ("Move…", "F6", Some(Action::Move)),
                    ("Rename", "Shift+F6", Some(Action::RenameInline)),
                    ("Delete", "F8", Some(Action::Delete)),
                    ("", "", None),
                    ("Copy to clipboard", "Ctrl+C", Some(Action::CopyClipboard)),
                    ("Cut to clipboard", "Ctrl+X", Some(Action::CutClipboard)),
                    ("Paste", "Ctrl+V", Some(Action::PasteClipboard)),
                    ("Copy full path", "", Some(Action::CopyFullNames)),
                    ("", "", None),
                    ("Pack…", "Alt+F5", Some(Action::Pack)),
                    ("Open terminal here", "", Some(Action::Terminal)),
                    ("Properties", "Alt+Enter", Some(Action::Properties)),
                ] {
                    match a {
                        Some(a) => v.push((PopupItem::item(label, key), PopupPick::Action(a))),
                        None => v.push((PopupItem::Separator, PopupPick::None)),
                    }
                }
                v.into_iter().unzip()
            }
            PopupKind::Drives(side) => {
                let drives = self.drives.lock().unwrap().clone();
                drives
                    .iter()
                    .map(|d| {
                        (
                            PopupItem::item(format!("{}   {}", d.label, d.path.display()), ""),
                            PopupPick::Drive(*side, d.path.clone()),
                        )
                    })
                    .unzip()
            }
            PopupKind::MrtCase => {
                let cur = match &self.dialog {
                    Some(Dialog::MultiRename(m)) => m.mr.case,
                    _ => return,
                };
                crate::multirename::CaseMode::ALL
                    .iter()
                    .map(|c| (PopupItem::check(c.label(), "", *c == cur), PopupPick::Case(*c)))
                    .unzip()
            }
        };
        self.popup = Some(Popup {
            kind,
            pos,
            items,
            picks,
            hover: None,
        });
    }

    /// An item of the open popup was chosen.
    pub(crate) fn popup_pick(&mut self, i: usize, cx: &mut gpui::App) {
        let Some(p) = self.popup.take() else { return };
        match p.picks.get(i).cloned().unwrap_or(PopupPick::None) {
            PopupPick::None => {}
            PopupPick::Action(a) => self.action(cx, a),
            PopupPick::Drive(side, path) => {
                self.active = side;
                self.quick = None;
                self.go(side, Location::Fs(path), None);
            }
            PopupPick::Case(c) => {
                if let Some(Dialog::MultiRename(m)) = self.dialog.as_mut() {
                    m.mr.case = c;
                    m.mr.mark_dirty();
                    m.mr.update_preview();
                }
            }
        }
    }

    fn popup_key(&mut self, kp: &KeyPress, cx: &mut gpui::App) -> bool {
        let Some(p) = self.popup.as_mut() else { return false };
        let n = p.items.len();
        let selectable =
            |items: &[PopupItem], i: usize| matches!(items.get(i), Some(PopupItem::Item { enabled: true, .. }));
        match kp.key {
            Key::Escape => self.popup = None,
            Key::ArrowDown | Key::ArrowUp if n > 0 => {
                let down = kp.key == Key::ArrowDown;
                let mut i = p.hover.unwrap_or(if down { n - 1 } else { 0 });
                for _ in 0..n {
                    i = if down { (i + 1) % n } else { (i + n - 1) % n };
                    if selectable(&p.items, i) {
                        p.hover = Some(i);
                        break;
                    }
                }
            }
            Key::ArrowLeft | Key::ArrowRight => {
                if let PopupKind::MainMenu(m) = p.kind {
                    let count = self.menu_model().len();
                    let next = if kp.key == Key::ArrowRight {
                        (m + 1) % count
                    } else {
                        (m + count - 1) % count
                    };
                    let pos = self.menu_title_pos(next);
                    self.open_popup(PopupKind::MainMenu(next), pos);
                }
            }
            Key::Enter | Key::Space => {
                if let Some(i) = p.hover {
                    self.popup_pick(i, cx);
                }
            }
            _ => {}
        }
        true
    }

    /// Where the drop-down of main menu `i` opens (below its title).
    pub(crate) fn menu_title_pos(&self, i: usize) -> Point<Pixels> {
        self.geo
            .borrow()
            .fields
            .get(&(MENU_TITLE_BASE + i))
            .map(|b| gpui::point(b.origin.x, b.origin.y + b.size.height))
            .unwrap_or_default()
    }

    fn quick_jump(&mut self) {
        let Some(q) = &self.quick else { return };
        let text = q.text.clone();
        let filter = q.filter;
        let t = self.tab_mut();
        if filter {
            let focus = t.cursor_entry().map(|e| e.name.clone());
            t.quick_filter = Some(text);
            let c = t.cursor;
            t.rebuild_view(focus.as_deref(), c);
        } else if let Some(i) = t.find_quick(&text, t.cursor, true) {
            t.set_cursor(i);
        }
    }

    /// Keys while the quick search / filter box is open. Some(consumed) = handled.
    fn quick_key(&mut self, cx: &mut gpui::App, key: Key, m: Modifiers, text: Option<&str>) -> Option<bool> {
        let q = self.quick.as_mut()?;
        let ctrl = m.command();
        match key {
            Key::Escape => {
                if q.filter {
                    let t = self.tab_mut();
                    t.quick_filter = None;
                    let f = t.cursor_entry().map(|e| e.name.clone());
                    let c = t.cursor;
                    t.rebuild_view(f.as_deref(), c);
                }
                self.quick = None;
                Some(true)
            }
            Key::Backspace => {
                q.text.pop();
                if q.text.is_empty() && !q.filter {
                    self.quick = None;
                } else {
                    self.quick_jump();
                }
                Some(true)
            }
            Key::Enter => {
                let filter = q.filter;
                self.quick = None;
                if !filter {
                    self.action(cx, Action::Enter);
                }
                Some(true)
            }
            Key::ArrowDown | Key::ArrowUp if !q.filter => {
                let text = q.text.clone();
                let t = self.tab_mut();
                let n = t.entries.len().max(1);
                let r = if key == Key::ArrowDown {
                    t.find_quick(&text, (t.cursor + 1) % n, true)
                } else {
                    t.find_quick(&text, (t.cursor + n - 1) % n, false)
                };
                if let Some(i) = r {
                    t.set_cursor(i);
                }
                Some(true)
            }
            _ => {
                if let Some(s) = text.filter(|t| !ctrl && !t.chars().any(char::is_control)) {
                    q.text.push_str(s);
                    self.quick_jump();
                    return Some(true);
                }
                if let Some(c) = key.char().filter(|_| m.alt && !ctrl) {
                    q.text.push(c);
                    self.quick_jump();
                    return Some(true);
                }
                if !q.filter
                    || !matches!(
                        key,
                        Key::ArrowDown | Key::ArrowUp | Key::PageDown | Key::PageUp | Key::Home | Key::End
                    )
                {
                    self.quick = None;
                }
                None
            }
        }
    }

    fn handle_text(&mut self, t: &str) {
        if let Some(q) = &mut self.quick {
            q.text.push_str(t);
            self.quick_jump();
            return;
        }
        let cmd_empty = self.cmd.is_empty();
        let alt = self.modifiers.alt;
        if cmd_empty
            && !alt
            && self.settings.quick_search_letters
            && !t.trim().is_empty()
            && !matches!(t, "*" | "+" | "-" | "/")
        {
            self.quick = Some(QuickSearch {
                side: self.active,
                text: t.to_string(),
                filter: false,
            });
            self.quick_jump();
            return;
        }
        if alt {
            return;
        }
        self.insert_cmd(t);
    }

    fn handle_key(&mut self, cx: &mut gpui::App, key: Key, m: Modifiers, text: Option<&str>) -> bool {
        if self.quick.as_ref().map(|q| q.side != self.active).unwrap_or(false) {
            self.quick = None;
        }
        if self.quick.is_some() {
            if let Some(consumed) = self.quick_key(cx, key, m, text) {
                return consumed;
            }
        }
        let ctrl = m.command();
        let alt = m.alt;
        let shift = m.shift;
        let plain = !ctrl && !alt;
        let cmd_empty = self.cmd.is_empty();

        use Action as A;
        let act: Option<Action> = match key {
            Key::F1 if alt => Some(A::DriveLeft),
            Key::F1 if ctrl => Some(A::ViewBrief),
            Key::F1 => Some(A::Help),
            Key::F2 if alt => Some(A::DriveRight),
            Key::F2 if ctrl => Some(A::ViewFull),
            Key::F2 if shift => Some(A::CompareDirs),
            Key::F2 => Some(A::Reread),
            Key::F3 if ctrl => Some(A::SortName),
            Key::F3 if shift => Some(A::ViewCursorOnly),
            Key::F3 => Some(A::View),
            Key::F4 if alt => Some(A::Quit),
            Key::F4 if ctrl => Some(A::SortExt),
            Key::F4 if shift => Some(A::EditNew),
            Key::F4 => Some(A::Edit),
            Key::F5 if alt && shift => Some(A::PackMove),
            Key::F5 if alt => Some(A::Pack),
            Key::F5 if ctrl => Some(A::SortDate),
            Key::F5 if shift => Some(A::CopySameDir),
            Key::F5 => Some(A::Copy),
            Key::F6 if ctrl => Some(A::SortSize),
            Key::F6 if shift => Some(A::RenameInline),
            Key::F6 if plain => Some(A::Move),
            Key::F7 if alt => Some(A::Find),
            Key::F7 if ctrl => Some(A::Unsorted),
            Key::F7 if plain => Some(A::Mkdir),
            Key::F8 if alt => Some(A::CmdHistory),
            Key::F8 if shift => Some(A::DeletePermanent),
            Key::F8 if plain => Some(A::Delete),
            Key::F9 if alt => Some(A::Unpack),
            Key::F10 if ctrl => Some(A::ShowAll),
            Key::F11 if ctrl => Some(A::ShowPrograms),
            Key::F12 if ctrl => Some(A::ShowCustom),

            Key::Tab if ctrl && shift => Some(A::PrevTab),
            Key::Tab if ctrl => Some(A::NextTab),
            Key::Tab => Some(A::SwitchPanel),

            Key::Enter if !cmd_empty && plain => {
                self.execute_cmdline(shift);
                return true;
            }
            Key::Enter if ctrl && shift => Some(A::FullNameToCmd),
            Key::Enter if ctrl => Some(A::NameToCmd),
            Key::Enter if alt && shift => Some(A::CalcAllDirs),
            Key::Enter if alt => Some(A::Properties),
            Key::Enter if shift => Some(A::RunInTerminal),
            Key::Enter => Some(A::Enter),

            Key::Backspace if !cmd_empty => {
                if self.cmd_cursor > 0 {
                    let idx = self
                        .cmd
                        .char_indices()
                        .nth(self.cmd_cursor - 1)
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    self.cmd.remove(idx);
                    self.cmd_cursor -= 1;
                }
                return true;
            }
            Key::Backspace if plain => Some(A::Parent),
            Key::Delete if !cmd_empty => {
                if let Some((idx, _)) = self.cmd.char_indices().nth(self.cmd_cursor) {
                    self.cmd.remove(idx);
                }
                return true;
            }
            Key::Delete if shift => Some(A::DeletePermanent),
            Key::Delete if plain => Some(A::Delete),
            Key::Escape => {
                if !cmd_empty {
                    self.cmd.clear();
                    self.cmd_cursor = 0;
                } else if self.tab().quick_filter.is_some() {
                    let t = self.tab_mut();
                    t.quick_filter = None;
                    let f = t.cursor_entry().map(|e| e.name.clone());
                    let c = t.cursor;
                    t.rebuild_view(f.as_deref(), c);
                }
                return true;
            }

            Key::PageUp if ctrl => Some(A::Parent),
            Key::PageDown if ctrl => Some(A::OpenUnderCursor),
            Key::Backslash if ctrl => Some(A::Root),
            Key::ArrowUp if ctrl && shift => Some(A::OpenInOtherNewTab),
            Key::ArrowUp if ctrl => Some(A::OpenInNewTab),
            Key::ArrowLeft if ctrl => Some(A::ShowInLeft),
            Key::ArrowRight if ctrl => Some(A::ShowInRight),
            Key::ArrowLeft if alt => Some(A::HistBack),
            Key::ArrowRight if alt => Some(A::HistForward),
            Key::ArrowDown if alt => Some(A::HistList),

            Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End if !cmd_empty && plain && !shift => {
                let n = self.cmd.chars().count();
                self.cmd_cursor = match key {
                    Key::ArrowLeft => self.cmd_cursor.saturating_sub(1),
                    Key::ArrowRight => (self.cmd_cursor + 1).min(n),
                    Key::Home => 0,
                    _ => n,
                };
                return true;
            }
            Key::ArrowUp
            | Key::ArrowDown
            | Key::PageUp
            | Key::PageDown
            | Key::Home
            | Key::End
            | Key::ArrowLeft
            | Key::ArrowRight
                if !ctrl && !alt =>
            {
                self.move_key(key, shift);
                return true;
            }

            Key::Insert if plain => {
                let t = self.tab_mut();
                let c = t.cursor;
                t.toggle_select(c);
                t.move_cursor(1);
                return true;
            }
            Key::Space if plain && cmd_empty => {
                self.space_select();
                return true;
            }
            // Numeric keypad: TC's selection keys. (On the main keyboard these
            // characters go to the command line.)
            Key::KpPlus if ctrl => Some(if shift { A::SelectAllDirs } else { A::SelectAll }),
            Key::KpPlus if alt => Some(A::SelectSameExt),
            Key::KpPlus if cmd_empty => Some(if shift { A::SelectGroupDirs } else { A::SelectGroup }),
            Key::KpMinus if ctrl => Some(A::UnselectAll),
            Key::KpMinus if alt => Some(A::UnselectSameExt),
            Key::KpMinus if cmd_empty => Some(A::UnselectGroup),
            Key::KpMultiply if ctrl => Some(A::InvertSelAll),
            Key::KpMultiply if cmd_empty => Some(A::InvertSel),
            Key::KpDivide if cmd_empty && plain => Some(A::RestoreSel),

            Key::A if ctrl => Some(A::SelectAll),
            Key::B if ctrl => Some(A::BranchView),
            Key::C if ctrl => Some(A::CopyClipboard),
            Key::D if ctrl => Some(A::Hotlist),
            Key::H if ctrl => Some(A::ToggleHidden),
            Key::L if ctrl => Some(A::CalcSpace),
            Key::M if ctrl => Some(A::MultiRename),
            Key::P if ctrl => Some(A::PathToCmd),
            Key::Q if ctrl => Some(A::QuickView),
            Key::R if ctrl => Some(A::Reread),
            Key::S if ctrl => Some(A::QuickFilter),
            Key::T if ctrl => Some(A::NewTab),
            Key::U if ctrl && shift => Some(A::SwapWithTabs),
            Key::U if ctrl => Some(A::Swap),
            Key::V if ctrl => Some(A::PasteClipboard),
            Key::W if ctrl && shift => Some(A::CloseOtherTabs),
            Key::W if ctrl => Some(A::CloseTab),
            Key::X if ctrl => Some(A::CutClipboard),
            Key::E if ctrl => {
                // previous command (TC: Ctrl+E)
                if let Some(c) = self.cmd_history.first().cloned() {
                    self.cmd = c;
                    self.cmd_cursor = self.cmd.chars().count();
                }
                return true;
            }
            Key::Equals | Key::Plus | Key::KpPlus if ctrl && alt => Some(A::FontBigger),
            Key::Minus | Key::KpMinus if ctrl && alt => Some(A::FontSmaller),
            _ => None,
        };
        if let Some(a) = act {
            self.action(cx, a);
            return true;
        }
        // Alt+letter (or Ctrl+Alt+letter) => quick search
        if alt {
            if let Some(c) = key.char() {
                let ch = match text {
                    Some(t) if !cfg!(target_os = "macos") && !t.is_empty() => t.to_string(),
                    _ => c.to_string(),
                };
                self.quick = Some(QuickSearch {
                    side: self.active,
                    text: ch,
                    filter: false,
                });
                self.quick_jump();
                return true;
            }
        }
        false
    }

    fn move_key(&mut self, key: Key, shift: bool) {
        let t = self.tab_mut();
        let n = t.entries.len();
        if n == 0 {
            return;
        }
        let page = t.page_rows.max(1);
        let brief = t.view == ViewMode::Brief;
        let c = t.cursor;
        let target: isize = match key {
            Key::ArrowUp => c as isize - 1,
            Key::ArrowDown => c as isize + 1,
            Key::PageUp if brief => c as isize - (page * t.page_cols.max(1)) as isize + 1,
            Key::PageDown if brief => c as isize + (page * t.page_cols.max(1)) as isize - 1,
            Key::PageUp => c as isize - page as isize + 1,
            Key::PageDown => c as isize + page as isize - 1,
            Key::Home => 0,
            Key::End => n as isize - 1,
            Key::ArrowLeft if brief => c as isize - page as isize,
            Key::ArrowRight if brief => c as isize + page as isize,
            Key::ArrowLeft => 0,
            Key::ArrowRight => n as isize - 1,
            _ => c as isize,
        };
        let target = target.clamp(0, n as isize - 1) as usize;
        if shift {
            match key {
                Key::ArrowUp | Key::ArrowDown => {
                    let st = !t.entries[c].selected;
                    t.set_selected(c, st);
                }
                _ => {
                    let (a, b) = if target > c { (c, target) } else { (target, c) };
                    t.select_range(a, b, true);
                }
            }
        }
        t.set_cursor(target);
    }

    fn space_select(&mut self) {
        let t = self.tab();
        let Some(e) = t.cursor_entry().cloned() else { return };
        if e.is_dir && !e.is_up && !e.selected && !matches!(t.loc, Location::Archive { .. }) {
            self.start_size_job(vec![e.path.clone()], false);
        }
        let t = self.tab_mut();
        let c = t.cursor;
        t.toggle_select(c);
        t.move_cursor(1);
    }

    pub(crate) fn start_size_job(&mut self, dirs: Vec<PathBuf>, summary: bool) {
        let results = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (r, d, c, ctx2) = (results.clone(), done.clone(), cancel.clone(), self.notifier.clone());
        std::thread::spawn(move || {
            for dir in dirs {
                let (b, f, ds) = crate::listing::dir_size(&dir, &|| c.load(Ordering::Relaxed));
                r.lock().unwrap().push((dir, b, f, ds));
                ctx2.notify();
                if c.load(Ordering::Relaxed) {
                    break;
                }
            }
            d.store(true, Ordering::Release);
            ctx2.notify();
        });
        self.size_jobs.push(SizeJob {
            side: self.active,
            results,
            done,
            cancel,
            summary,
            files_bytes: 0,
            files_count: 0,
        });
    }

    pub(crate) fn poll_size_jobs(&mut self) {
        let mut finished = Vec::new();
        for (i, job) in self.size_jobs.iter().enumerate() {
            // Read `done` before taking the results: everything pushed before the
            // worker set `done` is then guaranteed to be in this batch.
            let done = job.done.load(Ordering::Acquire);
            let res: Vec<(PathBuf, u64, u64, u64)> = std::mem::take(&mut *job.results.lock().unwrap());
            if !res.is_empty() {
                let side = job.side;
                for (path, bytes, _, _) in &res {
                    for p in &mut self.panels[side].tabs {
                        for e in p.entries.iter_mut().filter(|e| e.path == *path && e.is_dir) {
                            e.dir_size = Some(*bytes);
                        }
                    }
                }
                if job.summary {
                    job.results.lock().unwrap().extend(res);
                }
            }
            if done {
                finished.push(i);
            }
        }
        for i in finished.into_iter().rev() {
            let job = self.size_jobs.remove(i);
            if job.summary && !job.cancel.load(Ordering::Relaxed) {
                let res = job.results.lock().unwrap();
                let bytes: u64 = res.iter().map(|r| r.1).sum::<u64>() + job.files_bytes;
                let files: u64 = res.iter().map(|r| r.2).sum::<u64>() + job.files_count;
                let dirs: u64 = res.iter().map(|r| r.3 + 1).sum();
                self.info(
                    "Occupied space",
                    format!(
                        "{} bytes ({})\n\nin {} file(s) and {} directory(ies)",
                        util::format_thousands(bytes),
                        util::format_size_short(bytes),
                        util::format_thousands(files),
                        util::format_thousands(dirs)
                    ),
                );
            }
        }
    }

    // ------------------------------------------------------------ actions

    pub(crate) fn action(&mut self, cx: &mut gpui::App, a: Action) {
        let side = self.active;
        let sh = self.settings.show_hidden;
        match a {
            Action::Help => self.dialog = Some(Dialog::Help),
            Action::About => self.info(
                "About Dual Commander",
                format!(
                    "Dual Commander {}\n\nA fast dual-pane file manager with Total Commander keyboard shortcuts.\nWritten in Rust with GPUI.",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
            Action::Reread => {
                self.reload(side);
                self.flash("Reread");
            }
            Action::CompareDirs => self.compare_dirs(),
            Action::View => self.view(false),
            Action::ViewCursorOnly => self.view(true),
            Action::Edit => self.edit(),
            Action::EditNew => {
                if !self.tab().loc.is_fs() {
                    return self.error("Cannot create files here.");
                }
                let name = self
                    .tab()
                    .cursor_entry()
                    .filter(|e| !e.is_up && !e.is_dir)
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| "new.txt".into());
                let stem_len = util::split_ext(&name).0.chars().count();
                self.dialog = Some(Dialog::Input(
                    InputDialog::new("Edit new file", "File name:", name, InputKind::NewFile).with_select(0, stem_len),
                ));
            }
            Action::Copy | Action::Move => self.copy_dialog(a == Action::Move),
            Action::CopySameDir => {
                let Some(e) = self.tab().cursor_entry().filter(|e| !e.is_up).cloned() else {
                    return;
                };
                if !self.tab().loc.is_fs() {
                    return self.error("Not possible here.");
                }
                let stem_len = util::split_ext(&e.name).0.chars().count();
                self.dialog = Some(Dialog::Input(
                    InputDialog::new(
                        "Copy",
                        &format!("Copy \"{}\" to:", e.name),
                        e.name.clone(),
                        InputKind::CopySameDir { src: e.path.clone() },
                    )
                    .with_select(0, if e.is_dir { e.name.chars().count() } else { stem_len }),
                ));
            }
            Action::RenameInline => {
                let t = self.tab();
                if matches!(t.loc, Location::Archive { .. }) {
                    return self.error("Renaming inside archives is not supported.");
                }
                if let Some(e) = t.cursor_entry().filter(|e| !e.is_up) {
                    let name = util::file_name_string(&e.path);
                    // Select the name without the extension, like Total Commander.
                    let mut field = TextField::new(name.clone());
                    let n = name.chars().count();
                    let stem = if e.is_dir {
                        n
                    } else {
                        util::split_ext(&name).0.chars().count()
                    };
                    field.select_chars(0, stem);
                    self.rename = Some(InlineRename {
                        side,
                        index: t.cursor,
                        field,
                        orig: name,
                    });
                }
            }
            Action::Mkdir => {
                if !self.tab().loc.is_fs() {
                    return self.error("Cannot create directories here.");
                }
                let name = self
                    .tab()
                    .cursor_entry()
                    .filter(|e| !e.is_up)
                    .map(|e| e.name.clone())
                    .unwrap_or_default();
                self.dialog = Some(Dialog::Input(InputDialog::new(
                    "New folder",
                    "New folder (directory):",
                    name,
                    InputKind::Mkdir,
                )));
            }
            Action::Delete => self.delete_dialog(self.settings.delete_to_trash),
            Action::DeletePermanent => self.delete_dialog(false),
            Action::Pack | Action::PackMove => self.pack_dialog(a == Action::PackMove),
            Action::Unpack => self.unpack_dialog(),
            Action::Find => {
                let dir = self.cur_dir();
                self.dialog = Some(Dialog::Find(Box::new(FindDialog::new(dir, self.last_find_mask.clone()))));
            }
            Action::Quit => self.quit(cx),
            Action::DriveLeft | Action::DriveRight => {
                let s = if a == Action::DriveLeft { 0 } else { 1 };
                let drives = self.drives.lock().unwrap().clone();
                let cur = self.panels[s].tab().loc.fs_dir();
                let cur_drive = drives::drive_for_path(&drives, &cur).map(|d| d.path.clone());
                let mut sel = drives
                    .iter()
                    .position(|d| Some(&d.path) == cur_drive.as_ref())
                    .unwrap_or(0);
                if let Some(i) = drives
                    .iter()
                    .position(|d| d.kind == drives::DriveKind::Home && cur.starts_with(&d.path))
                {
                    if !cfg!(windows) && cur == drives[i].path {
                        sel = i;
                    }
                }
                let title = if s == 0 {
                    "Change left drive"
                } else {
                    "Change right drive"
                };
                self.dialog = Some(Dialog::Chooser(Chooser::new(
                    title,
                    dialogs::drive_items(&drives),
                    sel,
                    ChooserKind::Drive,
                    s,
                )));
            }
            Action::CmdHistory => {
                let items = self
                    .cmd_history
                    .iter()
                    .map(|c| ChooserItem {
                        label: c.clone(),
                        detail: String::new(),
                        value: ChooserValue::Text(c.clone()),
                        key: None,
                    })
                    .collect();
                self.dialog = Some(Dialog::Chooser(Chooser::new(
                    "Command line history",
                    items,
                    0,
                    ChooserKind::CmdHistory,
                    side,
                )));
            }
            Action::ViewBrief | Action::ViewFull => {
                let t = self.tab_mut();
                t.view = if a == Action::ViewBrief {
                    ViewMode::Brief
                } else {
                    ViewMode::Full
                };
                t.scroll = 0;
                t.ensure_visible = true;
            }
            Action::SortName => self.tab_mut().set_sort(SortMode::Name),
            Action::SortExt => self.tab_mut().set_sort(SortMode::Ext),
            Action::SortDate => self.tab_mut().set_sort(SortMode::Date),
            Action::SortSize => self.tab_mut().set_sort(SortMode::Size),
            Action::Unsorted => self.tab_mut().set_sort(SortMode::Unsorted),
            Action::ShowAll | Action::ShowPrograms => {
                let t = self.tab_mut();
                t.show_filter = if a == Action::ShowAll {
                    ShowFilter::All
                } else {
                    ShowFilter::Programs
                };
                t.quick_filter = None;
                let f = t.cursor_entry().map(|e| e.name.clone());
                let c = t.cursor;
                t.rebuild_view(f.as_deref(), c);
            }
            Action::ShowCustom => {
                let cur = match &self.tab().show_filter {
                    ShowFilter::Custom(m) => m.clone(),
                    _ => "*.*".into(),
                };
                self.dialog = Some(Dialog::Input(InputDialog::new(
                    "Show files",
                    "Show only files matching (e.g. *.txt *.md | *.bak):",
                    cur,
                    InputKind::ShowMask,
                )));
            }
            Action::ToggleHidden => {
                self.settings.show_hidden = !self.settings.show_hidden;
                for p in &mut self.panels {
                    for t in &mut p.tabs {
                        let _ = t.load(self.settings.show_hidden, None);
                    }
                }
                self.flash(if self.settings.show_hidden {
                    "Hidden files shown"
                } else {
                    "Hidden files hidden"
                });
            }
            Action::SwitchPanel => {
                self.active = 1 - self.active;
                self.quick = None;
            }
            Action::NextTab | Action::PrevTab => {
                let p = &mut self.panels[side];
                let n = p.tabs.len();
                if n > 1 {
                    p.active = if a == Action::NextTab {
                        (p.active + 1) % n
                    } else {
                        (p.active + n - 1) % n
                    };
                    let _ = p.tab_mut().load(sh, None);
                }
            }
            Action::NewTab => {
                let p = &mut self.panels[side];
                let t = p.tab().duplicate(sh);
                p.tabs.insert(p.active + 1, t);
                if !self.modifiers.shift {
                    p.active += 1;
                }
            }
            Action::CloseTab => {
                let p = &mut self.panels[side];
                if p.tabs.len() > 1 {
                    p.tabs.remove(p.active);
                    p.active = p.active.min(p.tabs.len() - 1);
                    let _ = p.tab_mut().load(sh, None);
                }
            }
            Action::CloseOtherTabs => {
                let p = &mut self.panels[side];
                let keep = p.tabs.remove(p.active);
                p.tabs = vec![keep];
                p.active = 0;
            }
            Action::OpenInNewTab | Action::OpenInOtherNewTab => {
                let target_side = if a == Action::OpenInNewTab { side } else { 1 - side };
                let loc = self
                    .entry_location(self.tab().cursor_entry().cloned())
                    .unwrap_or_else(|| self.tab().loc.clone());
                let mut t = Tab::new(loc);
                t.sort = self.tab().sort;
                t.sort_desc = self.tab().sort_desc;
                t.archive = self.tab().archive.clone();
                match t.load(sh, None) {
                    Ok(()) => {
                        let p = &mut self.panels[target_side];
                        p.tabs.insert(p.active + 1, t);
                        p.active += 1;
                    }
                    Err(e) => self.error(e),
                }
            }
            Action::Enter => self.open_cursor(),
            Action::RunInTerminal => {
                let Some(e) = self.tab().cursor_entry().cloned() else {
                    return;
                };
                if !e.is_dir && self.tab().loc.is_fs() {
                    let cmdline = util::quote_arg(&e.path.to_string_lossy());
                    let cwd = self.cur_dir();
                    if let Err(err) = util::run_shell(&cmdline, &cwd, true, &self.settings.terminal) {
                        self.error(format!("Cannot run: {err}"));
                    }
                } else {
                    self.open_cursor();
                }
            }
            Action::Parent => self.go_parent(side),
            Action::Root => {
                let loc = self.tab().root_location();
                self.go(side, loc, None);
            }
            Action::OpenUnderCursor => {
                let e = self.tab().cursor_entry().cloned();
                if let Some(loc) = self.entry_location(e) {
                    self.go(side, loc, None);
                }
            }
            Action::ShowInLeft | Action::ShowInRight => {
                let target = if a == Action::ShowInLeft { 0 } else { 1 };
                let loc = if target != side {
                    self.entry_location(self.tab().cursor_entry().cloned())
                        .unwrap_or_else(|| self.tab().loc.clone())
                } else {
                    self.other_tab().loc.clone()
                };
                self.go(target, loc, None);
            }
            Action::HistBack | Action::HistForward => {
                let t = self.tab_mut();
                let next = if a == Action::HistBack {
                    t.back.pop()
                } else {
                    t.forward.pop()
                };
                if let Some(loc) = next {
                    let cur = t.loc.clone();
                    match t.navigate(loc, None, sh, false) {
                        Ok(()) => {
                            if a == Action::HistBack {
                                t.forward.push(cur);
                            } else {
                                t.back.push(cur);
                            }
                        }
                        Err(e) => self.error(e),
                    }
                }
            }
            Action::HistList => {
                let items = self.panels[side]
                    .history
                    .iter()
                    .map(|p| ChooserItem {
                        label: p.to_string_lossy().into_owned(),
                        detail: String::new(),
                        value: ChooserValue::Path(p.clone()),
                        key: None,
                    })
                    .collect();
                self.dialog = Some(Dialog::Chooser(Chooser::new(
                    "Directory history",
                    items,
                    0,
                    ChooserKind::History,
                    side,
                )));
            }
            Action::SelectGroup | Action::SelectGroupDirs | Action::UnselectGroup => {
                let select = a != Action::UnselectGroup;
                let dirs = a == Action::SelectGroupDirs || self.settings.select_dirs_with_files || !select;
                let title = if select { "Select" } else { "Unselect" };
                let label = if select {
                    "Select files matching (e.g. *.txt *.md | *.bak):"
                } else {
                    "Unselect files matching:"
                };
                self.dialog = Some(Dialog::Input(InputDialog::new(
                    title,
                    label,
                    self.last_select_mask.clone(),
                    InputKind::SelectGroup { select, dirs },
                )));
            }
            Action::SelectAll => self.tab_mut().select_all(true, true),
            Action::SelectAllDirs => self.tab_mut().select_all(true, true),
            Action::UnselectAll => self.tab_mut().select_all(false, true),
            Action::InvertSel => {
                let d = self.settings.select_dirs_with_files;
                self.tab_mut().invert_selection(d);
            }
            Action::InvertSelAll => self.tab_mut().invert_selection(true),
            Action::RestoreSel => self.tab_mut().restore_selection(),
            Action::SelectSameExt => self.tab_mut().select_same_ext(true),
            Action::UnselectSameExt => self.tab_mut().select_same_ext(false),
            Action::CopyClipboard | Action::CutClipboard => {
                let paths: Vec<PathBuf> = self
                    .tab()
                    .targets()
                    .into_iter()
                    .filter(|e| e.inner.is_none())
                    .map(|e| e.path)
                    .collect();
                if paths.is_empty() {
                    return;
                }
                let text = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n");
                let cut = a == Action::CutClipboard;
                // Ctrl+C puts a real file list on the system clipboard, so the
                // files can be pasted into other applications. Ctrl+X keeps
                // putting only the paths there: other applications would copy
                // the files instead of moving them.
                if cut || self.os_clipboard.set_files(&paths).is_err() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
                self.flash(format!(
                    "{} item(s) {} to clipboard",
                    paths.len(),
                    if cut { "cut" } else { "copied" }
                ));
                self.clipboard = Some(FileClip { paths, cut, text });
            }
            Action::PasteClipboard => self.paste_from_os(cx),
            Action::Hotlist => self.hotlist_dialog(),
            Action::CalcSpace => {
                let targets = self.tab().targets();
                let targets: Vec<Entry> = if targets.is_empty() {
                    self.tab().entries.iter().filter(|e| !e.is_up).cloned().collect()
                } else {
                    targets
                };
                if !self.tab().loc.is_fs() && !matches!(self.tab().loc, Location::List { .. }) {
                    let bytes: u64 = targets.iter().map(|e| e.total_size()).sum();
                    return self.info(
                        "Occupied space",
                        format!(
                            "{} bytes ({})",
                            util::format_thousands(bytes),
                            util::format_size_short(bytes)
                        ),
                    );
                }
                let dirs: Vec<PathBuf> = targets.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
                let fb: u64 = targets.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
                let fc = targets.iter().filter(|e| !e.is_dir).count() as u64;
                self.start_size_job(dirs, true);
                if let Some(j) = self.size_jobs.last_mut() {
                    j.files_bytes = fb;
                    j.files_count = fc;
                }
            }
            Action::CalcAllDirs => {
                if self.tab().loc.is_fs() {
                    let dirs: Vec<PathBuf> = self
                        .tab()
                        .entries
                        .iter()
                        .filter(|e| e.is_dir && !e.is_up)
                        .map(|e| e.path.clone())
                        .collect();
                    self.start_size_job(dirs, false);
                }
            }
            Action::MultiRename => {
                if matches!(self.tab().loc, Location::Archive { .. }) {
                    return self.error("Renaming inside archives is not supported.");
                }
                let files: Vec<PathBuf> = self.tab().targets().into_iter().map(|e| e.path).collect();
                if files.is_empty() {
                    return;
                }
                self.dialog = Some(Dialog::MultiRename(Box::new(MrtDialog::new(MultiRename::new(
                    self.cur_dir(),
                    files,
                )))));
            }
            Action::PathToCmd => {
                let mut p = self.cur_dir().to_string_lossy().into_owned();
                if !p.ends_with(std::path::MAIN_SEPARATOR) {
                    p.push(std::path::MAIN_SEPARATOR);
                }
                self.insert_cmd(&p);
            }
            Action::NameToCmd | Action::FullNameToCmd => {
                if let Some(e) = self.tab().cursor_entry().filter(|e| !e.is_up).cloned() {
                    let s = if a == Action::NameToCmd {
                        util::file_name_string(&e.path)
                    } else {
                        e.path.to_string_lossy().into_owned()
                    };
                    self.insert_cmd(&format!("{} ", util::quote_arg(&s)));
                }
            }
            Action::QuickView => {
                self.quick_view = !self.quick_view;
                if !self.quick_view {
                    self.qv = None;
                }
            }
            Action::QuickFilter => {
                let text = if self.modifiers.shift {
                    self.tab().quick_filter.clone().unwrap_or_default()
                } else {
                    String::new()
                };
                self.quick = Some(QuickSearch {
                    side,
                    text,
                    filter: true,
                });
                self.quick_jump();
            }
            Action::Swap => {
                let (l, r) = self.panels.split_at_mut(1);
                let la = l[0].active;
                let ra = r[0].active;
                std::mem::swap(&mut l[0].tabs[la], &mut r[0].tabs[ra]);
            }
            Action::SwapWithTabs => {
                let (l, r) = self.panels.split_at_mut(1);
                std::mem::swap(&mut l[0].tabs, &mut r[0].tabs);
                std::mem::swap(&mut l[0].active, &mut r[0].active);
            }
            Action::TargetEqualsSource => {
                let loc = self.tab().loc.clone();
                self.go(1 - side, loc, None);
            }
            Action::BranchView => self.branch_view(),
            Action::Properties => self.properties(),
            Action::Terminal => {
                let cwd = self.cur_dir();
                if let Err(e) = util::open_terminal(&cwd, None, &self.settings.terminal) {
                    self.error(format!(
                        "Cannot open a terminal: {e}\n\nSet the terminal command in Configuration > Options."
                    ));
                }
            }
            Action::Options => self.dialog = Some(Dialog::Options(Box::new(OptionsDialog::new(self.settings.clone())))),
            Action::ToggleDark => self.settings.dark_mode = !self.settings.dark_mode,
            Action::CopyNames | Action::CopyFullNames => {
                let names: Vec<String> = self
                    .tab()
                    .targets()
                    .iter()
                    .map(|e| {
                        if a == Action::CopyNames {
                            util::file_name_string(&e.path)
                        } else {
                            e.path.to_string_lossy().into_owned()
                        }
                    })
                    .collect();
                cx.write_to_clipboard(ClipboardItem::new_string(names.join("\n")));
                self.flash(format!("{} name(s) copied to clipboard", names.len()));
            }
            Action::FontBigger => self.settings.font_size = (self.settings.font_size + 1.0).min(24.0),
            Action::FontSmaller => self.settings.font_size = (self.settings.font_size - 1.0).max(9.0),
            Action::GoToPath => {
                let cur = self.cur_dir().to_string_lossy().into_owned();
                self.dialog = Some(Dialog::Input(InputDialog::new(
                    "Go to directory",
                    "Directory:",
                    cur,
                    InputKind::GoTo { side },
                )));
            }
        }
    }

    /// Location represented by an entry (directory, archive), if it can be entered.
    fn entry_location(&self, e: Option<Entry>) -> Option<Location> {
        let e = e?;
        if e.is_up {
            return self.tab().parent_location().map(|x| x.0);
        }
        match &self.tab().loc {
            Location::Archive { archive, .. } => {
                if e.is_dir {
                    Some(Location::Archive {
                        archive: archive.clone(),
                        inner: e.inner.clone().unwrap_or_default(),
                    })
                } else {
                    None
                }
            }
            _ => {
                if e.is_dir {
                    Some(Location::Fs(e.path.clone()))
                } else if util::is_archive_name(&e.name) {
                    Some(Location::Archive {
                        archive: e.path.clone(),
                        inner: String::new(),
                    })
                } else {
                    None
                }
            }
        }
    }

    fn open_cursor(&mut self) {
        let side = self.active;
        let Some(e) = self.tab().cursor_entry().cloned() else {
            return;
        };
        if e.is_up {
            return self.go_parent(side);
        }
        if e.is_dir {
            if let Some(loc) = self.entry_location(Some(e)) {
                self.go(side, loc, None);
            }
            return;
        }
        if let Location::Archive { archive, .. } = &self.tab().loc {
            let archive = archive.clone();
            match ops::extract_to_temp(&archive, e.inner.as_deref().unwrap_or("")) {
                Ok(p) => {
                    if let Err(err) = util::launch(&p) {
                        self.error(format!("Cannot open {}: {err}", p.display()));
                    }
                }
                Err(err) => self.error(err),
            }
            return;
        }
        if util::ext_lower(&e.name) == "zip" {
            self.go(
                side,
                Location::Archive {
                    archive: e.path.clone(),
                    inner: String::new(),
                },
                None,
            );
            return;
        }
        if let Err(err) = util::launch(&e.path) {
            self.error(format!("Cannot open {}: {err}", e.path.display()));
        }
    }

    fn view(&mut self, cursor_only: bool) {
        let t = self.tab();
        let Some(e) = t.cursor_entry().cloned() else { return };
        if e.is_up {
            return;
        }
        if e.is_dir {
            if !matches!(t.loc, Location::Archive { .. }) {
                self.start_size_job(vec![e.path.clone()], false);
            }
            return;
        }
        let path = if let Location::Archive { archive, .. } = &t.loc {
            match ops::extract_to_temp(archive, e.inner.as_deref().unwrap_or("")) {
                Ok(p) => p,
                Err(err) => return self.error(err),
            }
        } else {
            e.path.clone()
        };
        let siblings: Vec<PathBuf> = if t.loc.is_fs() || matches!(t.loc, Location::List { .. }) {
            let sel: Vec<PathBuf> = t
                .entries
                .iter()
                .filter(|x| x.selected && !x.is_dir)
                .map(|x| x.path.clone())
                .collect();
            if !sel.is_empty() && !cursor_only {
                sel
            } else {
                t.entries.iter().filter(|x| !x.is_dir).map(|x| x.path.clone()).collect()
            }
        } else {
            vec![path.clone()]
        };
        let id = self.next_id();
        let v = Viewer::new(
            id,
            path.clone(),
            crate::viewer::siblings_of(&siblings, &path),
            self.settings.viewer_font_size,
            self.settings.viewer_wrap,
        );
        self.viewers.push(v);
    }

    fn edit(&mut self) {
        let t = self.tab();
        let Some(e) = t.cursor_entry().cloned() else { return };
        if e.is_up || e.is_dir {
            return;
        }
        let path = if let Location::Archive { archive, .. } = &t.loc {
            match ops::extract_to_temp(archive, e.inner.as_deref().unwrap_or("")) {
                Ok(p) => {
                    self.flash("Editing a temporary copy; changes are not written back into the archive.");
                    p
                }
                Err(err) => return self.error(err),
            }
        } else {
            e.path.clone()
        };
        if let Err(err) = util::open_in_editor(
            &self.settings.editor,
            &path,
            self.settings.editor_in_terminal,
            &self.settings.terminal,
        ) {
            self.error(format!(
                "Cannot start editor \"{}\": {err}\n\nConfigure it in Configuration > Options.",
                self.settings.editor
            ));
        }
    }

    fn copy_dialog(&mut self, is_move: bool) {
        let t = self.tab();
        let targets = t.targets();
        if targets.is_empty() {
            return;
        }
        let other = self.other_tab();
        let dest = match &other.loc {
            Location::Fs(p) => {
                let mut s = p.to_string_lossy().into_owned();
                if !s.ends_with(std::path::MAIN_SEPARATOR) {
                    s.push(std::path::MAIN_SEPARATOR);
                }
                s
            }
            Location::Archive { .. } => {
                return self
                    .error("Copying into an archive is not supported.\nUse Alt+F5 (Pack) to create a zip archive.");
            }
            Location::List { base, .. } => base.to_string_lossy().into_owned(),
        };
        let what = if targets.len() == 1 {
            format!("\"{}\"", targets[0].name)
        } else {
            let files = targets.iter().filter(|e| !e.is_dir).count();
            let dirs = targets.len() - files;
            format!("{files} file(s), {dirs} director(ies)")
        };
        if let Location::Archive { archive, inner } = &t.loc {
            if is_move {
                return self.error("Moving out of an archive is not supported. Use F5 to extract.");
            }
            let inner_paths: Vec<String> = targets.iter().filter_map(|e| e.inner.clone()).collect();
            let kind = InputKind::ExtractTo {
                archive: archive.clone(),
                inner: inner_paths,
                strip: inner.clone(),
            };
            self.dialog = Some(Dialog::Input(InputDialog::new(
                "Extract",
                &format!("Extract {what} to:"),
                dest,
                kind,
            )));
            return;
        }
        let sources: Vec<PathBuf> = targets.iter().map(|e| e.path.clone()).collect();
        let verb = if is_move { "Move/rename" } else { "Copy" };
        let title = if is_move { "Move" } else { "Copy" };
        self.dialog = Some(Dialog::Input(InputDialog::new(
            title,
            &format!("{verb} {what} to:"),
            dest,
            InputKind::CopyTo { sources, is_move },
        )));
    }

    fn delete_dialog(&mut self, trash: bool) {
        let t = self.tab();
        if matches!(t.loc, Location::Archive { .. }) {
            return self.error("Deleting from archives is not supported.");
        }
        let targets = t.targets();
        if targets.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = targets.iter().map(|e| e.path.clone()).collect();
        if !self.settings.confirm_delete {
            return self.start_op(OpRequest {
                kind: OpKind::Delete { trash },
                sources: paths,
                dest: PathBuf::new(),
            });
        }
        let what = if targets.len() == 1 {
            format!(
                "{} \"{}\"",
                if targets[0].is_dir { "the directory" } else { "the file" },
                targets[0].name
            )
        } else {
            format!("the {} selected files/directories", targets.len())
        };
        let how = if trash {
            "move to the trash"
        } else {
            "PERMANENTLY delete"
        };
        let title = if trash { "Delete" } else { "Delete permanently" };
        self.dialog = Some(Dialog::Confirm {
            title: title.into(),
            text: format!("Do you really want to {how} {what}?"),
            action: ConfirmAction::Delete { paths, trash },
        });
    }

    fn pack_dialog(&mut self, move_files: bool) {
        let t = self.tab();
        if !t.loc.is_fs() {
            return self.error("Packing is only possible from a normal directory.");
        }
        let targets = t.targets();
        if targets.is_empty() {
            return;
        }
        let name = if targets.len() == 1 {
            format!(
                "{}.zip",
                if targets[0].is_dir {
                    targets[0].name.as_str()
                } else {
                    util::split_ext(&targets[0].name).0
                }
            )
        } else {
            let n = t.title();
            format!("{}.zip", if n.is_empty() || n == "/" { "archive" } else { &n })
        };
        let dest_dir = match &self.other_tab().loc {
            Location::Fs(p) => p.clone(),
            _ => self.cur_dir(),
        };
        let dest = dest_dir.join(&name).to_string_lossy().into_owned();
        let stem_start = dest.chars().count() - name.chars().count();
        let stem_end = dest.chars().count() - 4;
        let sources = targets.iter().map(|e| e.path.clone()).collect();
        let base = self.cur_dir();
        self.dialog = Some(Dialog::Input(
            InputDialog::new(
                "Pack files",
                &format!("Pack {} item(s) to zip archive:", targets.len()),
                dest,
                InputKind::PackTo { sources, base },
            )
            .with_check("Move to archive (delete originals)", move_files)
            .with_select(stem_start, stem_end),
        ));
    }

    fn unpack_dialog(&mut self) {
        let t = self.tab();
        if !t.loc.is_fs() && !matches!(t.loc, Location::List { .. }) {
            return self.error("Select a zip archive in a normal directory.");
        }
        let archives: Vec<PathBuf> = t
            .targets()
            .into_iter()
            .filter(|e| !e.is_dir && util::is_archive_name(&e.name))
            .map(|e| e.path)
            .collect();
        if archives.is_empty() {
            return self.error("No zip archive selected.");
        }
        let dest = match &self.other_tab().loc {
            Location::Fs(p) => p.clone(),
            _ => self.cur_dir(),
        };
        self.dialog = Some(Dialog::Input(
            InputDialog::new(
                "Unpack",
                &format!("Unpack {} archive(s) to:", archives.len()),
                dest.to_string_lossy().into_owned(),
                InputKind::UnpackTo { archives },
            )
            .with_check("Unpack each archive to a separate subdirectory", false),
        ));
    }

    fn hotlist_dialog(&mut self) {
        let side = self.active;
        let cur = self.cur_dir();
        let mut items: Vec<ChooserItem> = self
            .hotlist
            .iter()
            .enumerate()
            .map(|(i, p)| ChooserItem {
                label: p.to_string_lossy().into_owned(),
                detail: String::new(),
                value: ChooserValue::Path(p.clone()),
                key: char::from_digit(((i + 1) % 10) as u32, 10).filter(|_| i < 10),
            })
            .collect();
        if self.hotlist.contains(&cur) {
            items.push(ChooserItem {
                label: format!("- Remove \"{}\" from hotlist", cur.display()),
                detail: String::new(),
                value: ChooserValue::RemoveHotlist,
                key: None,
            });
        } else {
            items.push(ChooserItem {
                label: format!("+ Add \"{}\"", cur.display()),
                detail: String::new(),
                value: ChooserValue::AddHotlist,
                key: Some('a'),
            });
        }
        self.dialog = Some(Dialog::Chooser(Chooser::new(
            "Directory hotlist",
            items,
            0,
            ChooserKind::Hotlist,
            side,
        )));
    }

    fn compare_dirs(&mut self) {
        use std::collections::HashMap;
        let maps: Vec<HashMap<String, (Option<std::time::SystemTime>, u64)>> = (0..2)
            .map(|s| {
                self.panels[s]
                    .tab()
                    .entries
                    .iter()
                    .filter(|e| !e.is_dir)
                    .map(|e| (e.name.to_lowercase(), (e.mtime, e.size)))
                    .collect()
            })
            .collect();
        let mut count = 0;
        for s in 0..2 {
            let other = &maps[1 - s];
            for e in self.panels[s].tab_mut().entries.iter_mut() {
                if e.is_dir || e.is_up {
                    e.selected = false;
                    continue;
                }
                let sel = match other.get(&e.name.to_lowercase()) {
                    None => true,
                    Some((t, size)) => {
                        let newer = match (e.mtime, t) {
                            (Some(a), Some(b)) => a.duration_since(*b).map(|d| d.as_secs() > 2).unwrap_or(false),
                            _ => false,
                        };
                        newer || (e.mtime == *t && e.size != *size)
                    }
                };
                e.selected = sel;
                if sel {
                    count += 1;
                }
            }
        }
        if count == 0 {
            self.info(
                "Compare directories",
                "The file lists are identical (by name, date and size).",
            );
        } else {
            self.flash(format!("{count} differing / newer file(s) selected"));
        }
    }

    fn branch_view(&mut self) {
        let Some(base) = self.tab().loc.as_fs().map(Path::to_path_buf) else {
            return;
        };
        let sh = self.settings.show_hidden;
        let started = std::time::Instant::now();
        let mut items = Vec::new();
        let mut stack = vec![base.clone()];
        let mut truncated = false;
        while let Some(d) = stack.pop() {
            if started.elapsed().as_secs() > 5 || items.len() > 300_000 {
                truncated = true;
                break;
            }
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for de in rd.flatten() {
                let name = de.file_name().to_string_lossy().into_owned();
                if !sh && name.starts_with('.') {
                    continue;
                }
                match de.file_type() {
                    Ok(ft) if ft.is_dir() => stack.push(de.path()),
                    Ok(_) => items.push(de.path()),
                    Err(_) => {}
                }
            }
        }
        let title = format!("Branch view: {}", base.display());
        let loc = Location::List {
            title,
            base,
            items: Arc::new(items),
        };
        let side = self.active;
        self.go(side, loc, None);
        if truncated {
            self.flash("Branch view truncated (too many files)");
        }
    }

    fn properties(&mut self) {
        let Some(e) = self.tab().cursor_entry().cloned() else {
            return;
        };
        if e.is_up {
            return;
        }
        let mut lines: Vec<(String, String)> = Vec::new();
        let fmt = |t: Option<std::time::SystemTime>| util::format_time(t, "%d.%m.%Y %H:%M:%S");
        lines.push(("Name".into(), e.name.clone()));
        if let Some(inner) = &e.inner {
            lines.push(("Archive".into(), e.path.display().to_string()));
            lines.push(("Path in archive".into(), inner.clone()));
            lines.push((
                "Size".into(),
                format!("{} bytes", util::format_thousands(e.total_size())),
            ));
            lines.push(("Modified".into(), fmt(e.mtime)));
        } else {
            lines.push((
                "Location".into(),
                e.path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
            ));
            let lmd = std::fs::symlink_metadata(&e.path).ok();
            let md = std::fs::metadata(&e.path).ok();
            let kind = if e.is_link {
                "Symbolic link"
            } else if e.is_dir {
                "Directory"
            } else {
                "File"
            };
            lines.push(("Type".into(), kind.into()));
            if e.is_link {
                if let Ok(t) = std::fs::read_link(&e.path) {
                    lines.push(("Link target".into(), t.display().to_string()));
                }
            }
            let size = if e.is_dir { e.dir_size } else { Some(e.size) };
            lines.push((
                "Size".into(),
                match size {
                    Some(s) => format!("{} bytes ({})", util::format_thousands(s), util::format_size_short(s)),
                    None => "(press Space or Ctrl+L to calculate)".into(),
                },
            ));
            if let Some(m) = &md {
                lines.push(("Modified".into(), fmt(m.modified().ok())));
                lines.push(("Accessed".into(), fmt(m.accessed().ok())));
                lines.push(("Created".into(), fmt(m.created().ok())));
            }
            #[cfg(unix)]
            if let Some(m) = &lmd {
                use std::os::unix::fs::MetadataExt;
                lines.push(("Permissions".into(), format!("{} ({:o})", e.attrs, m.mode() & 0o7777)));
                lines.push(("Owner (uid:gid)".into(), format!("{}:{}", m.uid(), m.gid())));
                lines.push(("Inode / links".into(), format!("{} / {}", m.ino(), m.nlink())));
            }
            #[cfg(windows)]
            {
                let _ = &lmd;
                lines.push(("Attributes".into(), e.attrs.clone()));
            }
        }
        self.dialog = Some(Dialog::Properties {
            title: "Properties".into(),
            lines,
        });
    }

    /// Ctrl+V: paste whatever the system clipboard holds. Files (copied here
    /// or in another application) are copied into the current directory;
    /// text goes through [`App::paste`] (our own cut, or the command line).
    fn paste_from_os(&mut self, cx: &mut gpui::App) {
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        let our_cut = self
            .clipboard
            .as_ref()
            .is_some_and(|c| c.cut && text.as_deref().is_some_and(|t| t.trim() == c.text.trim()));
        let files = if our_cut { None } else { self.os_clipboard.files() };
        let Some(files) = files else {
            return self.paste(cx, text);
        };
        let Some(dest) = self.tab().loc.as_fs().map(Path::to_path_buf) else {
            return self.error("Can only paste into a normal directory.");
        };
        let ours = self
            .clipboard
            .as_ref()
            .is_some_and(|c| !c.cut && os_clipboard::same_files(&c.paths, &files));
        if !ours {
            self.clipboard = None;
        }
        self.start_op(OpRequest {
            kind: OpKind::Copy,
            sources: files,
            dest,
        });
    }

    fn paste(&mut self, cx: &mut gpui::App, text: Option<String>) {
        let _ = cx;
        let use_files = match (&self.clipboard, &text) {
            (Some(c), Some(t)) => c.text.trim() == t.trim(),
            (Some(_), None) => true,
            _ => false,
        };
        if use_files {
            let Some(dest) = self.tab().loc.as_fs().map(Path::to_path_buf) else {
                return self.error("Can only paste into a normal directory.");
            };
            let clip = self.clipboard.take().unwrap();
            let kind = if clip.cut { OpKind::Move } else { OpKind::Copy };
            if !clip.cut {
                self.clipboard = Some(FileClip {
                    paths: clip.paths.clone(),
                    cut: false,
                    text: clip.text.clone(),
                });
            }
            self.start_op(OpRequest {
                kind,
                sources: clip.paths,
                dest,
            });
        } else if let Some(t) = text {
            self.clipboard = None;
            let line = t.replace(['\r', '\n'], " ");
            self.insert_cmd(&line);
        }
    }

    pub(crate) fn execute_cmdline(&mut self, keep_open: bool) {
        let cmd = self.cmd.trim().to_string();
        if cmd.is_empty() {
            return;
        }
        self.cmd_history.retain(|c| *c != cmd);
        self.cmd_history.insert(0, cmd.clone());
        self.cmd_history.truncate(100);
        self.cmd.clear();
        self.cmd_cursor = 0;
        let side = self.active;
        let cwd = self.cur_dir();
        let lower = cmd.to_lowercase();
        if lower == "cd" && !cfg!(windows) {
            return self.go(side, Location::Fs(util::home_dir()), None);
        }
        if lower == "cd.." || lower == "cd .." {
            return self.go_parent(side);
        }
        if let Some(rest) = cmd.strip_prefix("cd ").or_else(|| cmd.strip_prefix("cd\t")) {
            let rest = rest.trim().trim_matches('"').trim_matches('\'');
            let rest = rest.strip_prefix("/d ").unwrap_or(rest);
            let target = util::resolve_path(&cwd, rest);
            return self.go(side, Location::Fs(target), None);
        }
        if cfg!(windows) && cmd.len() == 2 && cmd.ends_with(':') {
            return self.go(side, Location::Fs(PathBuf::from(format!("{cmd}\\"))), None);
        }
        if let Err(e) = util::run_shell(&cmd, &cwd, keep_open, &self.settings.terminal) {
            self.error(format!("Cannot run \"{cmd}\": {e}"));
        }
    }

    pub(crate) fn start_op(&mut self, req: OpRequest) {
        let id = self.next_id();
        let h = ops::start(id, req, self.active, self.notifier.clone());
        self.ops.push(h);
        self.update_nap_guard();
    }

    /// Background work the user waits for is running: file operations,
    /// directory sizes, Find Files.
    pub(crate) fn busy(&self) -> bool {
        !self.ops.is_empty() || !self.size_jobs.is_empty() || matches!(&self.dialog, Some(Dialog::Find(f)) if f.running)
    }

    /// Hold an activity while the app is `busy`, so macOS doesn't put it into
    /// App Nap when its window is hidden or covered. A napping app's disk I/O
    /// is throttled: copying thousands of small files could take minutes
    /// instead of seconds. (A no-op on other systems.)
    pub(crate) fn update_nap_guard(&mut self) {
        let busy = self.busy();
        if busy && self.nap_guard.is_none() {
            self.nap_guard = self.executor.as_ref().map(|e| e.prevent_app_nap("File operations"));
        } else if !busy {
            self.nap_guard = None;
        }
    }

    // ------------------------------------------------------------ dialog results

    pub(crate) fn handle_dialog_out(&mut self, cx: &mut gpui::App, out: DlgOut) {
        let side = self.active;
        let sh = self.settings.show_hidden;
        match out {
            DlgOut::Keep | DlgOut::Close | DlgOut::Ignored | DlgOut::Popup(..) => {}
            DlgOut::Confirm(ConfirmAction::Delete { paths, trash }) => {
                self.start_op(OpRequest {
                    kind: OpKind::Delete { trash },
                    sources: paths,
                    dest: PathBuf::new(),
                });
            }
            DlgOut::Input { kind, value, check } => {
                let cwd = self.cur_dir();
                let value_t = value.trim().to_string();
                if value_t.is_empty() {
                    return;
                }
                match kind {
                    InputKind::CopyTo { sources, is_move } => {
                        let mut dest = util::resolve_path(&cwd, &value_t);
                        if value_t.ends_with(['/', '\\']) && !dest.exists() {
                            // explicit directory target
                            let _ = std::fs::create_dir_all(&dest);
                        }
                        // "dir/*.*" style targets from TC habits
                        if dest.file_name().map(|n| n == "*.*" || n == "*").unwrap_or(false) {
                            dest.pop();
                        }
                        self.start_op(OpRequest {
                            kind: if is_move { OpKind::Move } else { OpKind::Copy },
                            sources,
                            dest,
                        });
                    }
                    InputKind::ExtractTo { archive, inner, strip } => {
                        let dest = util::resolve_path(&cwd, &value_t);
                        self.start_op(OpRequest {
                            kind: OpKind::Extract { archive, inner, strip },
                            sources: vec![],
                            dest,
                        });
                    }
                    InputKind::CopySameDir { src } => {
                        let dest = util::resolve_path(&cwd, &value_t);
                        if dest == src {
                            return self.error("Source and target are the same.");
                        }
                        self.start_op(OpRequest {
                            kind: OpKind::Copy,
                            sources: vec![src],
                            dest,
                        });
                    }
                    InputKind::Mkdir => {
                        let p = util::resolve_path(&cwd, &value_t);
                        match std::fs::create_dir_all(&p) {
                            Ok(()) => {
                                let first = p
                                    .strip_prefix(&cwd)
                                    .ok()
                                    .and_then(|r| r.components().next())
                                    .map(|c| c.as_os_str().to_string_lossy().into_owned());
                                let _ = self.tab_mut().load(sh, first.as_deref());
                                self.reload(1 - side);
                            }
                            Err(e) => self.error(format!("Cannot create directory {}: {e}", p.display())),
                        }
                    }
                    InputKind::NewFile => {
                        let p = util::resolve_path(&cwd, &value_t);
                        if !p.exists() {
                            if let Err(e) = std::fs::File::create(&p) {
                                return self.error(format!("Cannot create {}: {e}", p.display()));
                            }
                        }
                        let name = util::file_name_string(&p);
                        let _ = self.tab_mut().load(sh, Some(&name));
                        if let Err(e) = util::open_in_editor(
                            &self.settings.editor,
                            &p,
                            self.settings.editor_in_terminal,
                            &self.settings.terminal,
                        ) {
                            self.error(format!("Cannot start editor: {e}"));
                        }
                    }
                    InputKind::SelectGroup { select, dirs } => {
                        self.last_select_mask = value_t.clone();
                        self.tab_mut().select_mask(&value_t, select, dirs);
                    }
                    InputKind::GoTo { side } => {
                        let p = util::resolve_path(&cwd, &value_t);
                        if p.is_file() {
                            let name = util::file_name_string(&p);
                            if let Some(parent) = p.parent() {
                                self.go(side, Location::Fs(parent.to_path_buf()), Some(name));
                            }
                        } else {
                            self.go(side, Location::Fs(p), None);
                        }
                    }
                    InputKind::PackTo { sources, base } => {
                        let mut dest = util::resolve_path(&cwd, &value_t);
                        if dest.extension().is_none() {
                            dest.set_extension("zip");
                        }
                        self.start_op(OpRequest {
                            kind: OpKind::Pack {
                                base,
                                move_files: check,
                            },
                            sources,
                            dest,
                        });
                    }
                    InputKind::UnpackTo { archives } => {
                        let dest = util::resolve_path(&cwd, &value_t);
                        self.start_op(OpRequest {
                            kind: OpKind::Unpack { separate_dirs: check },
                            sources: archives,
                            dest,
                        });
                    }
                    InputKind::ShowMask => {
                        let t = self.tab_mut();
                        t.show_filter = if value_t == "*.*" || value_t == "*" {
                            ShowFilter::All
                        } else {
                            ShowFilter::Custom(value_t)
                        };
                        let f = t.cursor_entry().map(|e| e.name.clone());
                        let c = t.cursor;
                        t.rebuild_view(f.as_deref(), c);
                    }
                }
            }
            DlgOut::Choose { kind, side, value } => match (kind, value) {
                (ChooserKind::Drive | ChooserKind::History | ChooserKind::Hotlist, ChooserValue::Path(p)) => {
                    self.active = side;
                    self.go(side, Location::Fs(p), None);
                }
                (ChooserKind::Hotlist, ChooserValue::AddHotlist) => {
                    let cur = self.cur_dir();
                    if !self.hotlist.contains(&cur) {
                        self.hotlist.push(cur.clone());
                        self.flash(format!("Added {} to the hotlist", cur.display()));
                    }
                }
                (ChooserKind::Hotlist, ChooserValue::RemoveHotlist) => {
                    let cur = self.cur_dir();
                    self.hotlist.retain(|p| *p != cur);
                }
                (ChooserKind::CmdHistory, ChooserValue::Text(t)) => {
                    self.cmd = t;
                    self.cmd_cursor = self.cmd.chars().count();
                }
                _ => {}
            },
            DlgOut::ChooserDelete { kind, value } => {
                match (kind, value) {
                    (ChooserKind::Hotlist, ChooserValue::Path(p)) => self.hotlist.retain(|x| *x != p),
                    (ChooserKind::History, ChooserValue::Path(p)) => self.panels[side].history.retain(|x| *x != p),
                    (ChooserKind::CmdHistory, ChooserValue::Text(t)) => self.cmd_history.retain(|x| *x != t),
                    _ => {}
                }
                // keep the chooser open (it removed the row itself)
            }
            DlgOut::FindGoTo(p) => {
                if let Some(parent) = p.parent() {
                    let name = util::file_name_string(&p);
                    self.go(side, Location::Fs(parent.to_path_buf()), Some(name));
                }
            }
            DlgOut::FindView(p) => {
                if p.is_file() {
                    let id = self.next_id();
                    self.viewers.push(Viewer::new(
                        id,
                        p.clone(),
                        vec![p],
                        self.settings.viewer_font_size,
                        self.settings.viewer_wrap,
                    ));
                }
            }
            DlgOut::FindFeed { base, items, masks } => {
                self.last_find_mask = masks;
                let title = format!("Search results: {} file(s) in {}", items.len(), base.display());
                self.go(
                    side,
                    Location::List {
                        title,
                        base,
                        items: Arc::new(items),
                    },
                    None,
                );
            }
            DlgOut::OptionsSave(s) => {
                let hidden_changed = s.show_hidden != self.settings.show_hidden;
                self.settings = *s;
                if hidden_changed {
                    for p in &mut self.panels {
                        for t in &mut p.tabs {
                            let _ = t.load(self.settings.show_hidden, None);
                        }
                    }
                }
            }
            DlgOut::RenamedClose => self.reload_all(),
        }
        let _ = cx;
    }

    /// Commit an inline rename (Shift+F6).
    pub(crate) fn commit_rename(&mut self, r: InlineRename) {
        let new = r.field.text.trim().to_string();
        if new.is_empty() || new == r.orig {
            return;
        }
        let tab = self.panels[r.side].tab();
        let Some(old_path) = tab.entries.get(r.index).map(|e| e.path.clone()) else {
            return;
        };
        let is_list = matches!(tab.loc, Location::List { .. });
        let target = old_path.with_file_name(&new);
        let same_file = target.to_string_lossy().to_lowercase() == old_path.to_string_lossy().to_lowercase();
        if target.exists() && !same_file {
            return self.error(format!("\"{new}\" already exists."));
        }
        match std::fs::rename(&old_path, &target) {
            Ok(()) => {
                let sh = self.settings.show_hidden;
                let t = self.panels[r.side].tab_mut();
                let mut focus = Some(new.clone());
                if is_list {
                    if let Location::List { title, base, items } = t.loc.clone() {
                        let v: Vec<PathBuf> = items
                            .iter()
                            .map(|p| if *p == old_path { target.clone() } else { p.clone() })
                            .collect();
                        focus = target
                            .strip_prefix(&base)
                            .ok()
                            .map(|r| r.to_string_lossy().into_owned());
                        t.loc = Location::List {
                            title,
                            base,
                            items: Arc::new(v),
                        };
                    }
                }
                let _ = t.load(sh, focus.as_deref());
                self.reload(1 - r.side);
            }
            Err(err) => self.error(format!("Cannot rename: {err}")),
        }
    }
}

/// Ids above this in [`Geometry::fields`] are the in-window main menu titles.
pub const MENU_TITLE_BASE: usize = 2000;

#[cfg(test)]
mod tests;
