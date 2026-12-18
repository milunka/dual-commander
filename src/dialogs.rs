//! Modal dialogs: their state and behaviour.
//!
//! A dialog never touches the application. Keys ([`Dialog::key`]) and mouse
//! clicks ([`Dialog::msg`], sent by the dialog's view in `dialogs_ui.rs`) return
//! a [`DlgOut`] that the application then carries out. Typed text goes straight
//! into the focused [`TextField`] ([`Dialog::field_mut`]).

use crate::app::PopupKind;
use crate::config::Settings;
use crate::keys::{Key, KeyPress};
use crate::multirename::MultiRename;
use crate::notify::Notifier;
use crate::search::{self, FindJob, FindParams};
use crate::text_field::TextField;
use crate::util;
use gpui::{Pixels, Point, ScrollStrategy, UniformListScrollHandle};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub enum ConfirmAction {
    Delete { paths: Vec<PathBuf>, trash: bool },
}

#[derive(Clone, Debug)]
pub enum InputKind {
    CopyTo {
        sources: Vec<PathBuf>,
        is_move: bool,
    },
    ExtractTo {
        archive: PathBuf,
        inner: Vec<String>,
        strip: String,
    },
    CopySameDir {
        src: PathBuf,
    },
    Mkdir,
    NewFile,
    SelectGroup {
        select: bool,
        dirs: bool,
    },
    GoTo {
        side: usize,
    },
    PackTo {
        sources: Vec<PathBuf>,
        base: PathBuf,
    },
    UnpackTo {
        archives: Vec<PathBuf>,
    },
    ShowMask,
}

#[derive(Clone, Debug)]
pub struct InputDialog {
    pub title: String,
    pub label: String,
    pub value: TextField,
    pub kind: InputKind,
    pub check: Option<(String, bool)>,
    /// 0: the text field, 1: the check box.
    pub focus: usize,
}

impl InputDialog {
    /// The whole value starts selected (typing replaces it).
    pub fn new(title: &str, label: &str, value: String, kind: InputKind) -> Self {
        let mut field = TextField::new(value);
        field.select_all();
        InputDialog {
            title: title.into(),
            label: label.into(),
            value: field,
            kind,
            check: None,
            focus: 0,
        }
    }
    pub fn with_check(mut self, label: &str, v: bool) -> Self {
        self.check = Some((label.into(), v));
        self
    }
    /// Pre-select characters `a..b` of the value instead of all of it.
    pub fn with_select(mut self, a: usize, b: usize) -> Self {
        self.value.select_chars(a, b);
        self
    }

    fn out(&self) -> DlgOut {
        DlgOut::Input {
            kind: self.kind.clone(),
            value: self.value.text.clone(),
            check: self.check.as_ref().map(|c| c.1).unwrap_or(false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChooserKind {
    Drive,
    History,
    Hotlist,
    CmdHistory,
}

#[derive(Clone, Debug)]
pub enum ChooserValue {
    Path(PathBuf),
    Text(String),
    AddHotlist,
    RemoveHotlist,
}

#[derive(Clone, Debug)]
pub struct ChooserItem {
    pub label: String,
    pub detail: String,
    pub value: ChooserValue,
    /// Keyboard accelerator (drive letter, hotlist number).
    pub key: Option<char>,
}

pub struct Chooser {
    pub title: String,
    pub items: Vec<ChooserItem>,
    pub selected: usize,
    pub kind: ChooserKind,
    pub side: usize,
    pub scroll: UniformListScrollHandle,
}

impl Chooser {
    pub fn new(title: &str, items: Vec<ChooserItem>, selected: usize, kind: ChooserKind, side: usize) -> Self {
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(selected, ScrollStrategy::Nearest);
        Chooser {
            title: title.into(),
            items,
            selected,
            kind,
            side,
            scroll,
        }
    }

    fn select(&mut self, i: usize) {
        self.selected = i;
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
    }

    fn choose(&self, i: usize) -> DlgOut {
        match self.items.get(i) {
            Some(it) => DlgOut::Choose {
                kind: self.kind,
                side: self.side,
                value: it.value.clone(),
            },
            None => DlgOut::Keep,
        }
    }

    fn key(&mut self, kp: &KeyPress) -> DlgOut {
        let n = self.items.len();
        let last = n.saturating_sub(1);
        match kp.key {
            Key::ArrowDown => self.select((self.selected + 1).min(last)),
            Key::ArrowUp => self.select(self.selected.saturating_sub(1)),
            Key::Home => self.select(0),
            Key::End => self.select(last),
            Key::PageDown => self.select((self.selected + 10).min(last)),
            Key::PageUp => self.select(self.selected.saturating_sub(10)),
            Key::Enter => return self.choose(self.selected),
            Key::Escape => return DlgOut::Close,
            Key::Delete => {
                if let Some(it) = self.items.get(self.selected) {
                    if matches!(
                        self.kind,
                        ChooserKind::Hotlist | ChooserKind::History | ChooserKind::CmdHistory
                    ) && matches!(it.value, ChooserValue::Path(_) | ChooserValue::Text(_))
                    {
                        let v = it.value.clone();
                        self.items.remove(self.selected);
                        let s = self.selected.min(self.items.len().saturating_sub(1));
                        self.select(s);
                        return DlgOut::ChooserDelete {
                            kind: self.kind,
                            value: v,
                        };
                    }
                }
            }
            _ => {
                // Accelerators: the typed character (drive letter, hotlist number).
                let ch = kp
                    .text
                    .as_deref()
                    .and_then(|t| t.chars().next())
                    .or_else(|| kp.key.char())
                    .map(|c| c.to_ascii_lowercase());
                if let Some(i) = ch
                    .filter(|_| !kp.mods.command())
                    .and_then(|ch| self.items.iter().position(|it| it.key == Some(ch)))
                {
                    return self.choose(i);
                }
                return DlgOut::Ignored;
            }
        }
        DlgOut::Keep
    }
}

pub struct FindDialog {
    pub masks: TextField,
    pub dir: TextField,
    pub text: TextField,
    pub case: bool,
    pub subdirs: bool,
    pub job: Option<FindJob>,
    pub results: Vec<PathBuf>,
    pub selected: usize,
    pub error: Option<String>,
    pub status: String,
    pub running: bool,
    /// 0..=2: the text fields; 3: the result list.
    pub focus: usize,
    pub scroll: UniformListScrollHandle,
}

impl FindDialog {
    pub fn new(dir: PathBuf, masks: String) -> Self {
        let mut masks = TextField::new(masks);
        masks.select_all();
        FindDialog {
            masks,
            dir: TextField::new(dir.to_string_lossy().into_owned()),
            text: TextField::new(""),
            case: false,
            subdirs: true,
            job: None,
            results: Vec::new(),
            selected: 0,
            error: None,
            status: String::new(),
            running: false,
            focus: 0,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn start(&mut self, notifier: &Notifier) {
        self.results.clear();
        self.selected = 0;
        self.error = None;
        let dir = PathBuf::from(self.dir.text.trim());
        if !dir.is_dir() {
            self.error = Some(format!("Not a directory: {}", dir.display()));
            return;
        }
        let params = FindParams {
            start: dir,
            masks: self.masks.text.clone(),
            text: self.text.text.clone(),
            case_sensitive: self.case,
            subdirs: self.subdirs,
            find_dirs: true,
        };
        match search::start(params, notifier.clone()) {
            Ok(j) => {
                self.job = Some(j);
                self.running = true;
                // Enter now opens the selected result.
                self.focus = 3;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn stop(&self) {
        if let Some(j) = &self.job {
            j.stop();
        }
    }

    fn select(&mut self, i: usize) {
        self.selected = i;
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
    }

    fn feed(&self) -> DlgOut {
        DlgOut::FindFeed {
            base: PathBuf::from(&self.dir.text),
            items: self.results.clone(),
            masks: self.masks.text.clone(),
        }
    }

    /// Pull new results from the search thread. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let Some(job) = &self.job else { return false };
        let g = job.shared.lock().unwrap();
        let mut changed = false;
        if g.results.len() > self.results.len() {
            self.results.extend_from_slice(&g.results[self.results.len()..]);
            changed = true;
        }
        let running = !g.done;
        let status = if running {
            format!("Searching: {}", g.current)
        } else {
            format!(
                "Search finished: {} file(s) found, {} folder(s) searched",
                self.results.len(),
                g.scanned_dirs
            )
        };
        drop(g);
        if status != self.status || running != self.running {
            changed = true;
        }
        self.status = status;
        self.running = running;
        changed
    }

    fn key(&mut self, kp: &KeyPress, notifier: &Notifier) -> DlgOut {
        let n = self.results.len();
        let last = n.saturating_sub(1);
        match kp.key {
            Key::ArrowDown if n > 0 => self.select((self.selected + 1).min(last)),
            Key::ArrowUp => self.select(self.selected.saturating_sub(1)),
            Key::PageDown if n > 0 => self.select((self.selected + 15).min(last)),
            Key::PageUp => self.select(self.selected.saturating_sub(15)),
            Key::Tab => {
                self.focus = if kp.mods.shift {
                    (self.focus + 3) % 4
                } else {
                    (self.focus + 1) % 4
                }
            }
            Key::Enter => {
                if self.focus < 3 || n == 0 {
                    self.start(notifier);
                } else if let Some(p) = self.results.get(self.selected) {
                    return DlgOut::FindGoTo(p.clone());
                }
            }
            Key::F3 => {
                if let Some(p) = self.results.get(self.selected) {
                    return DlgOut::FindView(p.clone());
                }
            }
            Key::Escape => {
                if self.running {
                    self.stop();
                } else {
                    return DlgOut::Close;
                }
            }
            _ => return DlgOut::Ignored,
        }
        DlgOut::Keep
    }
}

/// The Multi-Rename tool with its text fields.
pub struct MrtDialog {
    pub mr: MultiRename,
    /// mask, extension mask, search, replace, counter start, step, digits
    pub fields: Vec<TextField>,
    pub focus: usize,
    pub scroll: UniformListScrollHandle,
}

impl MrtDialog {
    pub fn new(mr: MultiRename) -> Self {
        let fields = vec![
            TextField::new(mr.mask.clone()),
            TextField::new(mr.ext_mask.clone()),
            TextField::new(mr.search.clone()),
            TextField::new(mr.replace.clone()),
            TextField::new(mr.counter_start.to_string()),
            TextField::new(mr.counter_step.to_string()),
            TextField::new(mr.counter_digits.to_string()),
        ];
        MrtDialog {
            mr,
            fields,
            focus: 0,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Copy the fields into the rename settings and refresh the preview.
    fn sync(&mut self) {
        let f = &self.fields;
        let m = &mut self.mr;
        m.mask = f[0].text.clone();
        m.ext_mask = f[1].text.clone();
        m.search = f[2].text.clone();
        m.replace = f[3].text.clone();
        if let Ok(v) = f[4].text.trim().parse() {
            m.counter_start = v;
        }
        if let Ok(v) = f[5].text.trim().parse() {
            m.counter_step = v;
        }
        if let Ok(v) = f[6].text.trim().parse::<usize>() {
            m.counter_digits = v.clamp(1, 10);
        }
        m.mark_dirty();
        m.update_preview();
    }
}

/// The Options dialog: a copy of the settings being edited.
pub struct OptionsDialog {
    pub s: Settings,
    /// date format, editor, terminal
    pub fields: Vec<TextField>,
    /// 0..=2: the text fields.
    pub focus: usize,
}

impl OptionsDialog {
    pub fn new(s: Settings) -> Self {
        let fields = vec![
            TextField::new(s.date_format.clone()),
            TextField::new(s.editor.clone()),
            TextField::new(s.terminal.clone()),
        ];
        OptionsDialog { s, fields, focus: 0 }
    }

    fn settings(&self) -> Settings {
        let mut s = self.s.clone();
        s.date_format = self.fields[0].text.clone();
        s.editor = self.fields[1].text.clone();
        s.terminal = self.fields[2].text.clone();
        s
    }

    /// The check boxes, in display order: (label, value).
    pub fn toggles(&self) -> [(&'static str, bool); 11] {
        let s = &self.s;
        [
            ("Show hidden / system files", s.show_hidden),
            ("Dark mode", s.dark_mode),
            ("Show file sizes as k / M / G", s.dynamic_sizes),
            ("Show drive button bars", s.show_drive_buttons),
            ("Show command line", s.show_command_line),
            ("Show function key buttons", s.show_function_keys),
            ("Num + / Num * also select directories", s.select_dirs_with_files),
            (
                "F8 / Del moves to trash (Shift+F8 deletes permanently)",
                s.delete_to_trash,
            ),
            ("Confirm before deleting", s.confirm_delete),
            ("Run editor in a terminal (vim, nano, ...)", s.editor_in_terminal),
            ("Wrap lines", s.viewer_wrap),
        ]
    }

    fn toggle(&mut self, i: usize) {
        let s = &mut self.s;
        let v = match i {
            0 => &mut s.show_hidden,
            1 => &mut s.dark_mode,
            2 => &mut s.dynamic_sizes,
            3 => &mut s.show_drive_buttons,
            4 => &mut s.show_command_line,
            5 => &mut s.show_function_keys,
            6 => &mut s.select_dirs_with_files,
            7 => &mut s.delete_to_trash,
            8 => &mut s.confirm_delete,
            9 => &mut s.editor_in_terminal,
            10 => &mut s.viewer_wrap,
            _ => return,
        };
        *v = !*v;
    }
}

pub enum Dialog {
    Message {
        title: String,
        text: String,
    },
    Confirm {
        title: String,
        text: String,
        action: ConfirmAction,
    },
    Input(InputDialog),
    Chooser(Chooser),
    Find(Box<FindDialog>),
    MultiRename(Box<MrtDialog>),
    Properties {
        title: String,
        lines: Vec<(String, String)>,
    },
    Options(Box<OptionsDialog>),
    Help,
}

pub enum DlgOut {
    /// Keep the dialog open.
    Keep,
    /// The key was not used by the dialog (it may type a character).
    Ignored,
    Close,
    Confirm(ConfirmAction),
    Input {
        kind: InputKind,
        value: String,
        check: bool,
    },
    Choose {
        kind: ChooserKind,
        side: usize,
        value: ChooserValue,
    },
    ChooserDelete {
        kind: ChooserKind,
        value: ChooserValue,
    },
    FindGoTo(PathBuf),
    FindView(PathBuf),
    FindFeed {
        base: PathBuf,
        items: Vec<PathBuf>,
        masks: String,
    },
    OptionsSave(Box<Settings>),
    /// Multi-rename finished (panel must be reloaded).
    RenamedClose,
    /// Open a popup menu (a combo box of the dialog) at a window position.
    Popup(PopupKind, Point<Pixels>),
}

/// Mouse actions in a dialog's view.
#[derive(Clone, Debug, PartialEq)]
pub enum DlgMsg {
    Ok,
    Cancel,
    /// Click into text field `field`, at byte offset `at` (`extend`: Shift held).
    FieldClick {
        field: usize,
        at: usize,
        extend: bool,
    },
    /// Check box `i` was clicked.
    Toggle(usize),
    /// Quick search option of the Options dialog: letters only?
    QuickLetters(bool),
    /// Font size steppers of the Options dialog (0: panels, 1: Lister).
    Step(usize, i32),
    Defaults,
    /// A list row (chooser, find results) was clicked; `double`: double-click.
    Row(usize, bool),
    FindStart,
    FindStop,
    FindGoTo,
    FindView,
    FindFeed,
    MrtStart,
    MrtUndo,
    MrtCase(Point<Pixels>),
}

impl Dialog {
    /// The text field that receives typed text.
    pub fn field_mut(&mut self) -> Option<&mut TextField> {
        match self {
            Dialog::Input(d) if d.focus == 0 => Some(&mut d.value),
            Dialog::Find(f) => match f.focus {
                0 => Some(&mut f.masks),
                1 => Some(&mut f.dir),
                2 => Some(&mut f.text),
                _ => None,
            },
            Dialog::MultiRename(m) => {
                let i = m.focus;
                m.fields.get_mut(i)
            }
            Dialog::Options(o) => {
                let i = o.focus;
                o.fields.get_mut(i)
            }
            _ => None,
        }
    }

    pub fn field(&self) -> Option<&TextField> {
        match self {
            Dialog::Input(d) if d.focus == 0 => Some(&d.value),
            Dialog::Find(f) => match f.focus {
                0 => Some(&f.masks),
                1 => Some(&f.dir),
                2 => Some(&f.text),
                _ => None,
            },
            Dialog::MultiRename(m) => m.fields.get(m.focus),
            Dialog::Options(o) => o.fields.get(o.focus),
            _ => None,
        }
    }

    /// Index of the focused field (for the views).
    pub fn focused_field(&self) -> Option<usize> {
        match self {
            Dialog::Input(d) => (d.focus == 0).then_some(0),
            Dialog::Find(f) => (f.focus < 3).then_some(f.focus),
            Dialog::MultiRename(m) => Some(m.focus),
            Dialog::Options(o) => Some(o.focus),
            _ => None,
        }
    }

    /// The focused field's text changed.
    pub fn edited(&mut self) {
        if let Dialog::MultiRename(m) = self {
            m.sync();
        }
    }

    /// Background updates (Find Files results). Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        match self {
            Dialog::Find(f) => f.poll(),
            _ => false,
        }
    }

    /// A key the focused text field did not use.
    pub fn key(&mut self, kp: &KeyPress, notifier: &Notifier) -> DlgOut {
        let k = kp.key;
        match self {
            Dialog::Message { .. } | Dialog::Properties { .. } => match k {
                Key::Enter | Key::Escape => DlgOut::Close,
                _ => DlgOut::Ignored,
            },
            Dialog::Help => match k {
                Key::Enter | Key::Escape | Key::F1 => DlgOut::Close,
                _ => DlgOut::Ignored,
            },
            Dialog::Confirm { action, .. } => match k {
                Key::Escape | Key::N => DlgOut::Close,
                Key::Enter | Key::Y => DlgOut::Confirm(action.clone()),
                _ => DlgOut::Ignored,
            },
            Dialog::Input(d) => match k {
                Key::Escape => DlgOut::Close,
                Key::Enter => d.out(),
                Key::Tab if d.check.is_some() => {
                    d.focus = 1 - d.focus;
                    DlgOut::Keep
                }
                Key::Space if d.focus == 1 => {
                    if let Some(c) = d.check.as_mut() {
                        c.1 = !c.1;
                    }
                    DlgOut::Keep
                }
                _ => DlgOut::Ignored,
            },
            Dialog::Chooser(c) => c.key(kp),
            Dialog::Find(f) => f.key(kp, notifier),
            Dialog::MultiRename(m) => match k {
                Key::Escape => DlgOut::RenamedClose,
                Key::Tab => {
                    let n = m.fields.len();
                    m.focus = if kp.mods.shift {
                        (m.focus + n - 1) % n
                    } else {
                        (m.focus + 1) % n
                    };
                    DlgOut::Keep
                }
                _ => DlgOut::Ignored,
            },
            Dialog::Options(o) => match k {
                Key::Escape => DlgOut::Close,
                Key::Enter => DlgOut::OptionsSave(Box::new(o.settings())),
                Key::Tab => {
                    o.focus = if kp.mods.shift {
                        (o.focus + 2) % 3
                    } else {
                        (o.focus + 1) % 3
                    };
                    DlgOut::Keep
                }
                _ => DlgOut::Ignored,
            },
        }
    }

    /// A mouse action in the dialog's view.
    pub fn msg(&mut self, m: DlgMsg, notifier: &Notifier) -> DlgOut {
        if let DlgMsg::FieldClick { field, at, extend } = m {
            self.focus_field(field);
            if let Some(f) = self.field_mut() {
                f.click(at, extend);
            }
            return DlgOut::Keep;
        }
        match self {
            Dialog::Message { .. } | Dialog::Properties { .. } | Dialog::Help => match m {
                DlgMsg::Ok | DlgMsg::Cancel => DlgOut::Close,
                _ => DlgOut::Keep,
            },
            Dialog::Confirm { action, .. } => match m {
                DlgMsg::Ok => DlgOut::Confirm(action.clone()),
                DlgMsg::Cancel => DlgOut::Close,
                _ => DlgOut::Keep,
            },
            Dialog::Input(d) => match m {
                DlgMsg::Ok => d.out(),
                DlgMsg::Cancel => DlgOut::Close,
                DlgMsg::Toggle(_) => {
                    if let Some(c) = d.check.as_mut() {
                        c.1 = !c.1;
                    }
                    DlgOut::Keep
                }
                _ => DlgOut::Keep,
            },
            Dialog::Chooser(c) => match m {
                DlgMsg::Row(i, _) => c.choose(i),
                DlgMsg::Cancel => DlgOut::Close,
                _ => DlgOut::Keep,
            },
            Dialog::Find(f) => match m {
                DlgMsg::Toggle(0) => {
                    f.subdirs = !f.subdirs;
                    DlgOut::Keep
                }
                DlgMsg::Toggle(_) => {
                    f.case = !f.case;
                    DlgOut::Keep
                }
                DlgMsg::FindStart => {
                    f.start(notifier);
                    DlgOut::Keep
                }
                DlgMsg::FindStop => {
                    f.stop();
                    DlgOut::Keep
                }
                DlgMsg::Row(i, double) => {
                    f.select(i);
                    f.focus = 3;
                    match (double, f.results.get(i)) {
                        (true, Some(p)) => DlgOut::FindGoTo(p.clone()),
                        _ => DlgOut::Keep,
                    }
                }
                DlgMsg::FindGoTo => match f.results.get(f.selected) {
                    Some(p) => DlgOut::FindGoTo(p.clone()),
                    None => DlgOut::Keep,
                },
                DlgMsg::FindView => match f.results.get(f.selected) {
                    Some(p) => DlgOut::FindView(p.clone()),
                    None => DlgOut::Keep,
                },
                DlgMsg::FindFeed if !f.results.is_empty() && !f.running => f.feed(),
                DlgMsg::Cancel => DlgOut::Close,
                _ => DlgOut::Keep,
            },
            Dialog::MultiRename(d) => match m {
                DlgMsg::Toggle(_) => {
                    d.mr.regex = !d.mr.regex;
                    d.sync();
                    DlgOut::Keep
                }
                DlgMsg::MrtCase(pos) => DlgOut::Popup(PopupKind::MrtCase, pos),
                DlgMsg::MrtStart => {
                    d.sync();
                    d.mr.execute();
                    DlgOut::Keep
                }
                DlgMsg::MrtUndo => {
                    d.mr.undo_last();
                    DlgOut::Keep
                }
                DlgMsg::Cancel => DlgOut::RenamedClose,
                _ => DlgOut::Keep,
            },
            Dialog::Options(o) => match m {
                DlgMsg::Ok => DlgOut::OptionsSave(Box::new(o.settings())),
                DlgMsg::Cancel => DlgOut::Close,
                DlgMsg::Toggle(i) => {
                    o.toggle(i);
                    DlgOut::Keep
                }
                DlgMsg::QuickLetters(v) => {
                    o.s.quick_search_letters = v;
                    DlgOut::Keep
                }
                DlgMsg::Step(0, d) => {
                    o.s.font_size = (o.s.font_size + d as f32).clamp(9.0, 24.0);
                    DlgOut::Keep
                }
                DlgMsg::Step(_, d) => {
                    o.s.viewer_font_size = (o.s.viewer_font_size + d as f32).clamp(8.0, 40.0);
                    DlgOut::Keep
                }
                DlgMsg::Defaults => {
                    **o = OptionsDialog::new(Settings::default());
                    DlgOut::Keep
                }
                _ => DlgOut::Keep,
            },
        }
    }

    fn focus_field(&mut self, i: usize) {
        match self {
            Dialog::Input(d) => d.focus = 0,
            Dialog::Find(f) => f.focus = i.min(2),
            Dialog::MultiRename(m) => m.focus = i.min(m.fields.len() - 1),
            Dialog::Options(o) => o.focus = i.min(o.fields.len() - 1),
            _ => {}
        }
    }
}

pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Function keys",
        &[
            ("F1", "Help (this window)"),
            ("F2 / Ctrl+R", "Reread source panel"),
            ("F3", "View file (Lister); on a directory: compute its size"),
            ("Shift+F3", "View only the file under cursor"),
            ("F4", "Edit file"),
            ("Shift+F4", "Create new text file and edit it"),
            ("F5", "Copy (from an archive: extract)"),
            ("Shift+F5", "Copy within the same directory"),
            ("F6", "Move / rename"),
            ("Shift+F6", "Rename in place"),
            ("F7", "Create directory"),
            ("F8 / Del", "Delete (to trash, configurable)"),
            ("Shift+F8 / Shift+Del", "Delete permanently"),
            ("Alt+F1 / Alt+F2", "Change drive of left / right panel"),
            ("Alt+F4", "Exit"),
            ("Alt+F5 / Alt+Shift+F5", "Pack into zip / pack and move"),
            ("Alt+F7", "Find files"),
            ("Alt+F8", "Command line history"),
            ("Alt+F9", "Unpack archive(s)"),
            ("Shift+F2", "Compare directories (select differing files)"),
        ],
    ),
    (
        "Navigation",
        &[
            ("Tab", "Switch between panels"),
            ("Enter", "Open directory / archive / file; run command line"),
            (
                "Shift+Enter",
                "Run command line (or file) in a terminal and keep it open",
            ),
            ("Backspace / Ctrl+PgUp", "Parent directory"),
            ("Ctrl+PgDn", "Open directory or archive under cursor"),
            ("Ctrl+\\", "Root directory"),
            (
                "Ctrl+Left / Ctrl+Right",
                "Show directory under cursor in the left / right panel",
            ),
            ("Alt+Left / Alt+Right", "Back / forward in directory history"),
            ("Alt+Down", "Directory history list"),
            ("Ctrl+D", "Directory hotlist (bookmarks)"),
            ("Ctrl+U", "Swap panels (Ctrl+Shift+U: with tabs)"),
            ("Alt+letters", "Quick search (configurable: letters only)"),
            ("Ctrl+S", "Quick filter"),
            ("Ctrl+B", "Branch view: all files in subdirectories"),
            ("Ctrl+Q", "Quick view panel"),
        ],
    ),
    (
        "Selection",
        &[
            (
                "Insert / Space",
                "Select file and move down (Space on a directory computes its size)",
            ),
            ("Shift+Up / Down / PgUp / PgDn / Home / End", "Select while moving"),
            ("Num +  /  Num -", "Select / unselect group by mask"),
            (
                "Num *  /  Ctrl+Num *",
                "Invert selection (files / files and directories)",
            ),
            ("Num /", "Restore previous selection"),
            ("Ctrl+A / Ctrl+Num +", "Select all"),
            ("Ctrl+Num -", "Unselect all"),
            (
                "Alt+Num + / Alt+Num -",
                "Select / unselect files with the same extension",
            ),
            ("Ctrl+L", "Calculate occupied space"),
            ("Alt+Shift+Enter", "Calculate sizes of all directories"),
        ],
    ),
    (
        "View & sort",
        &[
            ("Ctrl+F1 / Ctrl+F2", "Brief / full view"),
            ("Ctrl+F3..F6", "Sort by name / extension / date / size (again: reverse)"),
            ("Ctrl+F7", "Unsorted"),
            ("Ctrl+F10 / F11 / F12", "Show all files / programs / custom mask"),
            ("Ctrl+H", "Toggle hidden files"),
        ],
    ),
    (
        "Tabs, clipboard, command line",
        &[
            ("Ctrl+T", "New tab"),
            ("Ctrl+W", "Close tab (Ctrl+Shift+W: close all other tabs)"),
            ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab"),
            (
                "Ctrl+Up / Ctrl+Shift+Up",
                "Open directory under cursor in a new tab (other panel)",
            ),
            (
                "Ctrl+C / Ctrl+X / Ctrl+V",
                "Copy / cut / paste files (copy and paste work with other apps)",
            ),
            (
                "Ctrl+Enter / Ctrl+Shift+Enter",
                "Copy name / full path to the command line",
            ),
            ("Ctrl+P", "Copy current path to the command line"),
            ("Alt+Enter", "Properties"),
            ("Ctrl+M", "Multi-Rename tool"),
        ],
    ),
    (
        "Lister (F3)",
        &[
            ("1 / 2 / 3 / 4", "Text / binary / hex / image mode"),
            ("W", "Toggle line wrap"),
            ("F7 / Ctrl+F", "Find"),
            ("F3 / Shift+F3", "Find next / previous"),
            ("N / P", "Next / previous file"),
            ("+ / -", "Bigger / smaller font (zoom for images)"),
            ("Esc", "Close"),
        ],
    ),
];

pub fn drive_items(drives: &[crate::drives::Drive]) -> Vec<ChooserItem> {
    drives
        .iter()
        .map(|d| ChooserItem {
            label: if cfg!(windows) {
                format!("[{}]", d.label)
            } else {
                d.label.clone()
            },
            detail: format!(
                "{}  {}{}",
                d.path.display(),
                if d.volume.is_empty() {
                    String::new()
                } else {
                    format!("[{}]  ", d.volume)
                },
                if d.total > 0 {
                    format!(
                        "{} free of {}",
                        util::format_size_short(d.free),
                        util::format_size_short(d.total)
                    )
                } else {
                    String::new()
                }
            ),
            value: ChooserValue::Path(d.path.clone()),
            key: if cfg!(windows) { d.label.chars().next() } else { None },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Modifiers;

    fn kp(key: Key) -> KeyPress {
        KeyPress {
            key,
            mods: Modifiers::NONE,
            text: None,
        }
    }

    #[test]
    fn input_dialog_selects_the_requested_range() {
        let d = InputDialog::new("t", "l", "name.txt".into(), InputKind::Mkdir).with_select(0, 4);
        assert_eq!(d.value.selected_text(), "name");
        let d = InputDialog::new("t", "l", "abc".into(), InputKind::Mkdir);
        assert_eq!(d.value.selected_text(), "abc");
    }

    #[test]
    fn input_dialog_tab_reaches_the_check_box() {
        let mut d = Dialog::Input(InputDialog::new("t", "l", "x".into(), InputKind::Mkdir).with_check("c", false));
        let n = Notifier::noop();
        assert!(d.field_mut().is_some());
        d.key(&kp(Key::Tab), &n);
        assert!(d.field_mut().is_none(), "the check box has the focus");
        d.key(&kp(Key::Space), &n);
        match &d {
            Dialog::Input(i) => assert_eq!(i.check.as_ref().map(|c| c.1), Some(true)),
            _ => unreachable!(),
        }
    }

    #[test]
    fn chooser_accelerators_and_deletion() {
        let item = |l: &str, key| ChooserItem {
            label: l.into(),
            detail: String::new(),
            value: ChooserValue::Text(l.into()),
            key,
        };
        let mut c = Chooser::new(
            "t",
            vec![item("one", Some('1')), item("two", Some('2'))],
            0,
            ChooserKind::CmdHistory,
            0,
        );
        let typed = KeyPress {
            key: Key::Num2,
            mods: Modifiers::NONE,
            text: Some("2".into()),
        };
        assert!(matches!(c.key(&typed), DlgOut::Choose { value: ChooserValue::Text(t), .. } if t == "two"));
        assert!(matches!(c.key(&kp(Key::Delete)), DlgOut::ChooserDelete { .. }));
        assert_eq!(c.items.len(), 1);
        assert!(matches!(c.key(&kp(Key::Escape)), DlgOut::Close));
    }

    #[test]
    fn options_dialog_returns_edited_settings() {
        let mut d = Dialog::Options(Box::new(OptionsDialog::new(Settings::default())));
        let n = Notifier::noop();
        d.msg(DlgMsg::Toggle(1), &n);
        d.msg(DlgMsg::Step(0, 3), &n);
        d.field_mut().unwrap().set("%Y");
        match d.key(&kp(Key::Enter), &n) {
            DlgOut::OptionsSave(s) => {
                assert!(s.dark_mode);
                assert_eq!(s.font_size, Settings::default().font_size + 3.0);
                assert_eq!(s.date_format, "%Y");
            }
            _ => panic!("Enter saves the options"),
        }
    }

    #[test]
    fn multi_rename_fields_update_the_preview() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, "x").unwrap();
        let mut d = Dialog::MultiRename(Box::new(MrtDialog::new(MultiRename::new(
            dir.path().to_path_buf(),
            vec![f],
        ))));
        d.field_mut().unwrap().set("[N]_[C]");
        d.edited();
        match &d {
            Dialog::MultiRename(m) => assert_eq!(m.mr.preview[0].1, "a_1.txt"),
            _ => unreachable!(),
        }
    }
}
