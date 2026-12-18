//! User settings and persisted session state.
//!
//! The state is saved as JSON (`state.json`) in the application's data
//! directory. Versions built on eframe kept it in `app.ron` in the same
//! directory, under [`STORAGE_KEY`]; [`load`] reads that file once when there is
//! no `state.json` yet, so an update keeps the settings, tabs and hotlist.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Key of the state in the `app.ron` of the eframe-based versions.
pub const STORAGE_KEY: &str = "dual_commander_state_v1";
const STATE_FILE: &str = "state.json";
const LEGACY_FILE: &str = "app.ron";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SortMode {
    #[default]
    Name,
    Ext,
    Date,
    Size,
    Unsorted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    Full,
    Brief,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_hidden: bool,
    pub dark_mode: bool,
    /// false: Alt+letters start quick search, plain letters go to the command line (TC default).
    /// true: plain letters start quick search.
    pub quick_search_letters: bool,
    pub delete_to_trash: bool,
    pub confirm_delete: bool,
    pub editor: String,
    pub editor_in_terminal: bool,
    pub terminal: String,
    pub date_format: String,
    pub dynamic_sizes: bool,
    pub font_size: f32,
    pub viewer_font_size: f32,
    pub viewer_wrap: bool,
    /// Num+ selects also directories.
    pub select_dirs_with_files: bool,
    pub show_drive_buttons: bool,
    pub show_function_keys: bool,
    pub show_command_line: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hidden: false,
            dark_mode: false,
            quick_search_letters: false,
            delete_to_trash: true,
            confirm_delete: true,
            editor: crate::util::default_editor(),
            editor_in_terminal: false,
            terminal: String::new(),
            date_format: "%d.%m.%Y %H:%M".into(),
            dynamic_sizes: false,
            font_size: 14.0,
            viewer_font_size: 14.0,
            viewer_wrap: false,
            select_dirs_with_files: false,
            show_drive_buttons: true,
            show_function_keys: true,
            show_command_line: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TabState {
    pub path: PathBuf,
    pub sort: SortMode,
    pub sort_desc: bool,
    pub view: ViewMode,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PanelState {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub history: Vec<PathBuf>,
    /// Full-view file-list column widths, in pixels, for Name, Ext, Size, Date and Attr.
    /// Zero means that the columns still use their automatic widths.
    pub column_widths: [f32; 5],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Persisted {
    pub settings: Settings,
    pub left: PanelState,
    pub right: PanelState,
    pub active_side: usize,
    pub split: f32,
    pub hotlist: Vec<PathBuf>,
    pub cmd_history: Vec<String>,
    pub last_select_mask: String,
    pub last_find_mask: String,
    /// Main window position and size (logical pixels), restored at start.
    pub window: Option<WindowGeom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowGeom {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for Persisted {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            left: PanelState::default(),
            right: PanelState::default(),
            active_side: 0,
            split: 0.5,
            hotlist: Vec::new(),
            cmd_history: Vec::new(),
            last_select_mask: "*.*".into(),
            last_find_mask: "*".into(),
            window: None,
        }
    }
}

/// Where the state lives: the directory eframe used, so both files sit together.
///
/// * Linux: `$XDG_DATA_HOME/dual-commander` (`~/.local/share/dual-commander`)
/// * macOS: `~/Library/Application Support/Dual-Commander`
/// * Windows: `%APPDATA%\Dual Commander\data`
pub fn storage_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        dirs::config_dir().map(|p| p.join("Dual Commander").join("data"))
    } else if cfg!(target_os = "macos") {
        dirs::data_dir().map(|p| p.join("Dual-Commander"))
    } else {
        dirs::data_dir().map(|p| p.join("dual-commander"))
    }
}

/// Load the saved state (defaults when there is none or it cannot be read).
pub fn load() -> Persisted {
    storage_dir().map(|d| load_from(&d)).unwrap_or_default()
}

/// Load the state from `dir`: `state.json`, else the eframe-era `app.ron`.
pub fn load_from(dir: &Path) -> Persisted {
    if let Ok(text) = std::fs::read_to_string(dir.join(STATE_FILE)) {
        return serde_json::from_str(&text).unwrap_or_default();
    }
    std::fs::read_to_string(dir.join(LEGACY_FILE))
        .ok()
        .and_then(|text| from_eframe_ron(&text))
        .unwrap_or_default()
}

/// The state inside eframe's `app.ron`: a map from keys to RON strings.
pub fn from_eframe_ron(text: &str) -> Option<Persisted> {
    let map: std::collections::HashMap<String, String> = ron::from_str(text).ok()?;
    ron::from_str(map.get(STORAGE_KEY)?).ok()
}

/// Save the state (errors are ignored: there is nobody to report them to at exit).
pub fn save(st: &Persisted) {
    if let Some(dir) = storage_dir() {
        let _ = save_to(&dir, st);
    }
}

/// Write `state.json` into `dir` (through a temporary file, so a crash while
/// writing never leaves a truncated state behind).
pub fn save_to(dir: &Path, st: &Persisted) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_string_pretty(st).map_err(std::io::Error::other)?;
    let tmp = dir.join(format!("{STATE_FILE}.tmp"));
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, dir.join(STATE_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_through_json() {
        let d = tempfile::tempdir().unwrap();
        let mut st = Persisted::default();
        st.settings.dark_mode = true;
        st.hotlist.push(PathBuf::from("/tmp/x"));
        st.left.column_widths = [180.0, 50.0, 90.0, 140.0, 80.0];
        st.window = Some(WindowGeom {
            x: 10.0,
            y: 20.0,
            width: 800.0,
            height: 600.0,
            maximized: false,
        });
        save_to(d.path(), &st).unwrap();
        let back = load_from(d.path());
        assert!(back.settings.dark_mode);
        assert_eq!(back.hotlist, st.hotlist);
        assert_eq!(back.left.column_widths, st.left.column_widths);
        assert_eq!(back.right.column_widths, [0.0; 5]);
        assert_eq!(back.window, st.window);
    }

    #[test]
    fn eframe_state_is_migrated_once() {
        let d = tempfile::tempdir().unwrap();
        let inner = r#"(settings:(dark_mode:true,font_size:16.0),left:(tabs:[(path:"/home",sort:Size,sort_desc:true,view:Brief)],active_tab:0,history:[]),hotlist:["/etc"],last_select_mask:"*.rs")"#;
        let ron_file = format!("{{\n  {STORAGE_KEY:?}: {inner:?},\n  \"egui\": \"()\",\n}}");
        std::fs::write(d.path().join(LEGACY_FILE), ron_file).unwrap();
        let st = load_from(d.path());
        assert!(st.settings.dark_mode);
        assert_eq!(st.settings.font_size, 16.0);
        assert_eq!(st.left.tabs[0].sort, SortMode::Size);
        assert_eq!(st.left.tabs[0].view, ViewMode::Brief);
        assert_eq!(st.left.column_widths, [0.0; 5]);
        assert_eq!(st.hotlist, [PathBuf::from("/etc")]);
        assert_eq!(st.last_select_mask, "*.rs");
        // Once state.json exists, it wins over the old file.
        let mut newer = st.clone();
        newer.settings.dark_mode = false;
        save_to(d.path(), &newer).unwrap();
        assert!(!load_from(d.path()).settings.dark_mode);
    }

    #[test]
    fn unreadable_state_falls_back_to_defaults() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(STATE_FILE), "{ not json").unwrap();
        let st = load_from(d.path());
        assert_eq!(st.split, 0.5);
        assert!(st.hotlist.is_empty());
    }
}
