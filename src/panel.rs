//! State of one file panel and its folder tabs.

use crate::config::{PanelState, SortMode, TabState, ViewMode};
use crate::listing::{self, ArchiveIndex, Entry, Location};
use crate::util;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShowFilter {
    All,
    Programs,
    Custom(String),
}

pub struct Tab {
    pub loc: Location,
    /// Everything read from the location (hidden files already filtered).
    pub all: Vec<Entry>,
    /// What is displayed: `all` after quick filter / show filter, sorted.
    pub entries: Vec<Entry>,
    pub cursor: usize,
    pub scroll: usize,
    pub sort: SortMode,
    pub sort_desc: bool,
    pub view: ViewMode,
    pub quick_filter: Option<String>,
    pub show_filter: ShowFilter,
    pub back: Vec<Location>,
    pub forward: Vec<Location>,
    pub stamp: Option<SystemTime>,
    pub error: Option<String>,
    pub archive: Option<Arc<ArchiveIndex>>,
    pub saved_selection: Vec<String>,
    pub ensure_visible: bool,
    pub page_rows: usize,
    pub page_cols: usize,
    pub wheel_acc: f32,
}

impl Tab {
    pub fn new(loc: Location) -> Self {
        Tab {
            loc,
            all: Vec::new(),
            entries: Vec::new(),
            cursor: 0,
            scroll: 0,
            sort: SortMode::Name,
            sort_desc: false,
            view: ViewMode::Full,
            quick_filter: None,
            show_filter: ShowFilter::All,
            back: Vec::new(),
            forward: Vec::new(),
            stamp: None,
            error: None,
            archive: None,
            saved_selection: Vec::new(),
            ensure_visible: true,
            page_rows: 20,
            page_cols: 1,
            wheel_acc: 0.0,
        }
    }

    pub fn from_state(st: &TabState, show_hidden: bool) -> Self {
        let mut path = st.path.clone();
        // Walk up until an existing directory is found.
        while !path.is_dir() {
            match path.parent() {
                Some(p) => path = p.to_path_buf(),
                None => {
                    path = util::home_dir();
                    break;
                }
            }
        }
        if path.as_os_str().is_empty() {
            path = util::home_dir();
        }
        let mut t = Tab::new(Location::Fs(path));
        t.sort = st.sort;
        t.sort_desc = st.sort_desc;
        t.view = st.view;
        let _ = t.load(show_hidden, None);
        t
    }

    pub fn to_state(&self) -> TabState {
        TabState {
            path: self.loc.fs_dir(),
            sort: self.sort,
            sort_desc: self.sort_desc,
            view: self.view,
        }
    }

    pub fn duplicate(&self, show_hidden: bool) -> Tab {
        let mut t = Tab::new(self.loc.clone());
        t.sort = self.sort;
        t.sort_desc = self.sort_desc;
        t.view = self.view;
        t.archive = self.archive.clone();
        let focus = self.cursor_entry().map(|e| e.name.clone());
        let _ = t.load(show_hidden, focus.as_deref());
        t
    }

    pub fn title(&self) -> String {
        match &self.loc {
            Location::Fs(p) => {
                let n = util::file_name_string(p);
                if n.is_empty() {
                    p.to_string_lossy().into_owned()
                } else {
                    n
                }
            }
            Location::Archive { archive, inner } => {
                if inner.is_empty() {
                    util::file_name_string(archive)
                } else {
                    inner.rsplit('/').next().unwrap_or(inner).to_string()
                }
            }
            Location::List { .. } => "Results".into(),
        }
    }

    fn read_location(&mut self) -> Result<Vec<Entry>, String> {
        match &self.loc {
            Location::Fs(p) => {
                let mut v = listing::read_dir(p).map_err(|e| format!("{}: {e}", p.display()))?;
                if let Some(parent) = p.parent() {
                    v.insert(0, Entry::up(parent.to_path_buf()));
                }
                self.stamp = std::fs::metadata(p).and_then(|m| m.modified()).ok();
                Ok(v)
            }
            Location::Archive { archive, inner } => {
                let stamp = std::fs::metadata(archive).and_then(|m| m.modified()).ok();
                let index = match &self.archive {
                    Some(ix) if ix.archive == *archive && ix.stamp == stamp => ix.clone(),
                    _ => {
                        let ix = Arc::new(listing::read_archive_index(archive)?);
                        self.archive = Some(ix.clone());
                        ix
                    }
                };
                self.stamp = stamp;
                let mut v = listing::archive_children(&index, inner);
                v.insert(0, Entry::up(archive.clone()));
                Ok(v)
            }
            Location::List { base, items, .. } => {
                let mut v = Vec::with_capacity(items.len() + 1);
                v.push(Entry::up(base.clone()));
                for p in items.iter() {
                    let disp = p
                        .strip_prefix(base)
                        .map(|r| r.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| p.to_string_lossy().into_owned());
                    if let Some(e) = Entry::from_path(p, disp) {
                        v.push(e);
                    }
                }
                self.stamp = None;
                Ok(v)
            }
        }
    }

    /// (Re)load the current location, keeping selection, computed dir sizes and
    /// the cursor (or moving it to `focus`).
    pub fn load(&mut self, show_hidden: bool, focus: Option<&str>) -> Result<(), String> {
        self.sync_to_all();
        let selected: HashSet<String> = self.all.iter().filter(|e| e.selected).map(|e| e.name.clone()).collect();
        let sizes: HashMap<String, u64> = self
            .all
            .iter()
            .filter_map(|e| e.dir_size.map(|s| (e.name.clone(), s)))
            .collect();
        let cursor_name = focus
            .map(str::to_string)
            .or_else(|| self.cursor_entry().map(|e| e.name.clone()));
        let old_cursor = self.cursor;

        let mut v = match self.read_location() {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(e.clone());
                return Err(e);
            }
        };
        self.error = None;
        let keep_hidden = show_hidden || matches!(self.loc, Location::List { .. });
        v.retain(|e| keep_hidden || e.is_up || !e.hidden);
        for e in &mut v {
            if selected.contains(&e.name) {
                e.selected = true;
            }
            if e.is_dir && !matches!(self.loc, Location::Archive { .. }) {
                if let Some(s) = sizes.get(&e.name) {
                    e.dir_size = Some(*s);
                }
            }
        }
        self.all = v;
        self.rebuild_view(cursor_name.as_deref(), old_cursor);
        Ok(())
    }

    /// Apply filters and sorting to `all`, producing `entries`.
    /// Copy selection and computed directory sizes from the visible list back into `all`.
    fn sync_to_all(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let vis: HashMap<&str, (bool, Option<u64>)> = self
            .entries
            .iter()
            .map(|e| (e.name.as_str(), (e.selected, e.dir_size)))
            .collect();
        for e in &mut self.all {
            if let Some((sel, size)) = vis.get(e.name.as_str()) {
                e.selected = *sel;
                if size.is_some() {
                    e.dir_size = *size;
                }
            }
        }
    }

    pub fn rebuild_view(&mut self, focus: Option<&str>, fallback_cursor: usize) {
        self.sync_to_all();

        let qf = self.quick_filter.clone().filter(|s| !s.is_empty());
        let qf_mask = qf.as_ref().map(|q| {
            if q.contains(['*', '?']) {
                q.clone()
            } else {
                format!("*{q}*")
            }
        });
        let mut v: Vec<Entry> = self
            .all
            .iter()
            .filter(|e| {
                if e.is_up {
                    return true;
                }
                if let Some(m) = &qf_mask {
                    if !util::wildcard_match(m, &e.name) {
                        return false;
                    }
                }
                if e.is_dir {
                    return true;
                }
                match &self.show_filter {
                    ShowFilter::All => true,
                    ShowFilter::Programs => e.exec,
                    ShowFilter::Custom(m) => util::match_masks(m, &e.name),
                }
            })
            .cloned()
            .collect();
        listing::sort_entries(&mut v, self.sort, self.sort_desc);
        self.entries = v;
        self.cursor = focus
            .and_then(|n| self.entries.iter().position(|e| e.name == n))
            .unwrap_or_else(|| fallback_cursor.min(self.entries.len().saturating_sub(1)));
        self.ensure_visible = true;
    }

    pub fn set_sort(&mut self, mode: SortMode) {
        if self.sort == mode {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort = mode;
            self.sort_desc = false;
        }
        let focus = self.cursor_entry().map(|e| e.name.clone());
        let c = self.cursor;
        self.rebuild_view(focus.as_deref(), c);
    }

    /// Go to another location. On failure the current location is kept.
    pub fn navigate(
        &mut self,
        loc: Location,
        focus: Option<&str>,
        show_hidden: bool,
        record: bool,
    ) -> Result<(), String> {
        let old = std::mem::replace(&mut self.loc, loc);
        let old_all = std::mem::take(&mut self.all);
        let old_entries = std::mem::take(&mut self.entries);
        let old_cursor = self.cursor;
        let old_scroll = self.scroll;
        let old_filter = self.quick_filter.take();
        self.cursor = 0;
        self.scroll = 0;
        match self.load(show_hidden, focus) {
            Ok(()) => {
                if record && !old.same_as(&self.loc) {
                    self.back.push(old);
                    if self.back.len() > 100 {
                        self.back.remove(0);
                    }
                    self.forward.clear();
                }
                self.saved_selection.clear();
                Ok(())
            }
            Err(e) => {
                self.loc = old;
                self.all = old_all;
                self.entries = old_entries;
                self.cursor = old_cursor;
                self.scroll = old_scroll;
                self.quick_filter = old_filter;
                self.error = None;
                Err(e)
            }
        }
    }

    /// Location one level up and the name to focus there.
    pub fn parent_location(&self) -> Option<(Location, String)> {
        match &self.loc {
            Location::Fs(p) => {
                let parent = p.parent()?;
                Some((Location::Fs(parent.to_path_buf()), util::file_name_string(p)))
            }
            Location::Archive { archive, inner } => {
                if inner.is_empty() {
                    let parent = archive.parent().map(Path::to_path_buf).unwrap_or_else(util::home_dir);
                    Some((Location::Fs(parent), util::file_name_string(archive)))
                } else {
                    let (up, name) = match inner.rsplit_once('/') {
                        Some((a, b)) => (a.to_string(), b.to_string()),
                        None => (String::new(), inner.clone()),
                    };
                    Some((
                        Location::Archive {
                            archive: archive.clone(),
                            inner: up,
                        },
                        name,
                    ))
                }
            }
            Location::List { base, .. } => Some((Location::Fs(base.clone()), String::new())),
        }
    }

    pub fn root_location(&self) -> Location {
        let mut p = self.loc.fs_dir();
        while let Some(par) = p.parent() {
            p = par.to_path_buf();
        }
        Location::Fs(p)
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.entries.get(self.cursor)
    }

    pub fn cursor_entry_mut(&mut self) -> Option<&mut Entry> {
        self.entries.get_mut(self.cursor)
    }

    /// Selected entries, or the entry under the cursor when nothing is selected.
    pub fn targets(&self) -> Vec<Entry> {
        let sel: Vec<Entry> = self
            .entries
            .iter()
            .filter(|e| e.selected && !e.is_up)
            .cloned()
            .collect();
        if !sel.is_empty() {
            return sel;
        }
        self.cursor_entry().filter(|e| !e.is_up).cloned().into_iter().collect()
    }

    pub fn has_selection(&self) -> bool {
        self.entries.iter().any(|e| e.selected)
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let max = self.entries.len() as isize - 1;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        self.ensure_visible = true;
    }

    pub fn set_cursor(&mut self, idx: usize) {
        if !self.entries.is_empty() {
            self.cursor = idx.min(self.entries.len() - 1);
            self.ensure_visible = true;
        }
    }

    pub fn toggle_select(&mut self, idx: usize) {
        if let Some(e) = self.entries.get_mut(idx) {
            if !e.is_up {
                e.selected = !e.selected;
            }
        }
    }

    pub fn set_selected(&mut self, idx: usize, sel: bool) {
        if let Some(e) = self.entries.get_mut(idx) {
            if !e.is_up {
                e.selected = sel;
            }
        }
    }

    /// Selection range used by Shift+cursor keys: set every entry in [a, b] to `sel`.
    pub fn select_range(&mut self, a: usize, b: usize, sel: bool) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        for i in lo..=hi.min(self.entries.len().saturating_sub(1)) {
            self.set_selected(i, sel);
        }
    }

    pub fn save_selection(&mut self) {
        let s: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.selected)
            .map(|e| e.name.clone())
            .collect();
        if !s.is_empty() {
            self.saved_selection = s;
        }
    }

    pub fn restore_selection(&mut self) {
        let set: HashSet<&String> = self.saved_selection.iter().collect();
        for e in &mut self.entries {
            if !e.is_up {
                e.selected = set.contains(&e.name);
            }
        }
    }

    /// Select/unselect by mask. `dirs`: also directories.
    pub fn select_mask(&mut self, mask: &str, select: bool, dirs: bool) {
        if select {
            self.save_selection();
        }
        for e in &mut self.entries {
            if e.is_up || (e.is_dir && !dirs) {
                continue;
            }
            if util::match_masks(mask, &e.name) {
                e.selected = select;
            }
        }
    }

    pub fn select_all(&mut self, select: bool, dirs: bool) {
        if !select {
            self.save_selection();
        }
        for e in &mut self.entries {
            if e.is_up || (e.is_dir && !dirs && select) {
                continue;
            }
            e.selected = select;
        }
    }

    pub fn invert_selection(&mut self, dirs: bool) {
        for e in &mut self.entries {
            if e.is_up || (e.is_dir && !dirs) {
                continue;
            }
            e.selected = !e.selected;
        }
    }

    pub fn select_same_ext(&mut self, select: bool) {
        let Some(cur) = self.cursor_entry() else { return };
        if cur.is_up {
            return;
        }
        let is_dir = cur.is_dir;
        let ext = cur.ext().to_lowercase();
        for e in &mut self.entries {
            if !e.is_up && e.is_dir == is_dir && e.ext().to_lowercase() == ext {
                e.selected = select;
            }
        }
    }

    /// (selected files, total files, selected dirs, total dirs, selected bytes, total bytes)
    pub fn stats(&self) -> (usize, usize, usize, usize, u64, u64) {
        let (mut sf, mut tf, mut sd, mut td, mut sb, mut tb) = (0, 0, 0, 0, 0u64, 0u64);
        for e in &self.entries {
            if e.is_up {
                continue;
            }
            let size = e.total_size();
            if e.is_dir {
                td += 1;
                if e.selected {
                    sd += 1;
                }
            } else {
                tf += 1;
            }
            tb += size;
            if e.selected {
                if !e.is_dir {
                    sf += 1;
                }
                sb += size;
            }
        }
        (sf, tf, sd, td, sb, tb)
    }

    /// Index of the next entry (after `from`, wrapping) whose name matches the quick-search text.
    pub fn find_quick(&self, text: &str, from: usize, forward: bool) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        // Prefix match; the user may type * and ? wildcards.
        let pat = format!("{text}*");
        let n = self.entries.len();
        for k in 0..n {
            let i = if forward {
                (from + k) % n
            } else {
                (from + n - k % n) % n
            };
            let e = &self.entries[i];
            if !e.is_up && util::wildcard_match(&pat, &e.name) {
                return Some(i);
            }
        }
        None
    }
}

pub struct Panel {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// Recently visited directories (Alt+Down).
    pub history: Vec<PathBuf>,
    /// Full-view widths for Name, Ext, Size, Date and Attr. Zero keeps automatic layout.
    pub column_widths: [f32; 5],
}

impl Panel {
    pub fn from_state(st: &PanelState, show_hidden: bool, default_path: PathBuf) -> Panel {
        let mut tabs: Vec<Tab> = st.tabs.iter().map(|t| Tab::from_state(t, show_hidden)).collect();
        if tabs.is_empty() {
            tabs.push(Tab::from_state(
                &TabState {
                    path: default_path,
                    ..Default::default()
                },
                show_hidden,
            ));
        }
        let active = st.active_tab.min(tabs.len() - 1);
        Panel {
            tabs,
            active,
            history: st.history.clone(),
            column_widths: st.column_widths,
        }
    }

    pub fn to_state(&self) -> PanelState {
        PanelState {
            tabs: self.tabs.iter().map(Tab::to_state).collect(),
            active_tab: self.active,
            history: self.history.iter().take(50).cloned().collect(),
            column_widths: self.column_widths,
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn remember(&mut self, p: &Path) {
        self.history.retain(|x| x != p);
        self.history.insert(0, p.to_path_buf());
        self.history.truncate(50);
    }
}
