//! Files on the operating system clipboard.
//!
//! GPUI's clipboard writes text and images only (it ignores
//! `ClipboardEntry::ExternalPaths` on every platform). To let other
//! applications paste the files copied in Dual Commander (Finder, Explorer,
//! Nautilus, Dolphin, mail clients, chat apps, ...), Ctrl+C has to put a
//! *file list* there, in the native format of each platform:
//!
//! | Platform | Format written by `arboard`                             |
//! |----------|---------------------------------------------------------|
//! | macOS    | `NSURL` file URLs on `NSPasteboard` (`public.file-url`) |
//! | Windows  | `CF_HDROP` (the format Explorer uses)                   |
//! | Linux    | `text/uri-list` on X11 and on Wayland (data-control)    |
//!
//! Text keeps going through GPUI (`cx.write_to_clipboard`). The backend is a
//! trait so that the tests use an in-memory clipboard and never touch the
//! user's real one.

use std::path::{Path, PathBuf};

/// What the application needs from a file clipboard.
pub trait ClipboardBackend {
    /// Replace the clipboard contents with a list of files.
    fn set_files(&mut self, paths: &[PathBuf]) -> Result<(), String>;
    /// Files on the clipboard (copied here or in another application), if any.
    fn files(&mut self) -> Option<Vec<PathBuf>>;
}

/// The file clipboard as the application sees it.
pub struct OsClipboard {
    backend: Box<dyn ClipboardBackend>,
}

impl OsClipboard {
    /// The real system clipboard.
    pub fn system() -> Self {
        Self {
            backend: Box::new(SystemClipboard::default()),
        }
    }

    /// An in-memory clipboard (tests, headless use).
    pub fn memory() -> Self {
        Self {
            backend: Box::new(MemoryClipboard::default()),
        }
    }

    /// Put a list of files on the clipboard. An empty list is an error.
    pub fn set_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Err("no files".into());
        }
        self.backend.set_files(paths)
    }

    /// Files on the clipboard; `None` when there are none (or only text).
    pub fn files(&mut self) -> Option<Vec<PathBuf>> {
        self.backend.files().filter(|f| !f.is_empty())
    }
}

/// The platform clipboard through `arboard`.
///
/// The `arboard::Clipboard` handle is kept alive for the whole session:
/// on X11 and Wayland the clipboard content is served by the process that
/// owns it, so dropping the handle right after copying would lose the files.
#[derive(Default)]
struct SystemClipboard {
    inner: Option<arboard::Clipboard>,
}

impl SystemClipboard {
    fn get(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.inner.is_none() {
            self.inner = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        Ok(self.inner.as_mut().expect("initialised above"))
    }
}

impl ClipboardBackend for SystemClipboard {
    fn set_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        self.get()?.set().file_list(paths).map_err(|e| e.to_string())
    }

    fn files(&mut self) -> Option<Vec<PathBuf>> {
        self.get().ok()?.get().file_list().ok()
    }
}

/// Clipboard content kept in memory.
#[derive(Default)]
pub struct MemoryClipboard {
    files: Option<Vec<PathBuf>>,
}

impl ClipboardBackend for MemoryClipboard {
    fn set_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        self.files = Some(paths.to_vec());
        Ok(())
    }

    fn files(&mut self) -> Option<Vec<PathBuf>> {
        self.files.clone()
    }
}

/// Do two path lists name the same files (order-insensitive, after resolving
/// symlinks where possible)? Used to recognise our own copy on paste,
/// because macOS and Windows hand the paths back canonicalised.
pub fn same_files(a: &[PathBuf], b: &[PathBuf]) -> bool {
    fn norm(v: &[PathBuf]) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = v.iter().map(|p| canon(p)).collect();
        v.sort();
        v
    }
    a.len() == b.len() && norm(a) == norm(b)
}

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_clipboard_returns_the_files() {
        let mut c = OsClipboard::memory();
        assert_eq!(c.files(), None);
        c.set_files(&[PathBuf::from("/a")]).unwrap();
        assert_eq!(c.files(), Some(vec![PathBuf::from("/a")]));
    }

    #[test]
    fn empty_file_list_is_rejected() {
        let mut c = OsClipboard::memory();
        assert!(c.set_files(&[]).is_err());
        assert_eq!(c.files(), None);
    }

    #[test]
    fn same_files_ignores_order() {
        let a = vec![PathBuf::from("/x/1"), PathBuf::from("/x/2")];
        let b = vec![PathBuf::from("/x/2"), PathBuf::from("/x/1")];
        assert!(same_files(&a, &b));
        assert!(!same_files(&a, &a[..1]));
    }
}
