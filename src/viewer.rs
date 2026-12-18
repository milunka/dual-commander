//! Lister: a fast file viewer (F3).
//!
//! Text is never loaded or indexed as a whole: the view position is a byte
//! offset and only the visible lines are decoded each frame, so multi-gigabyte
//! files open instantly (they are memory-mapped). Modes: text, binary
//! (fixed width), hex and image.

use crate::keys::{Key, KeyPress};
use crate::theme::Colors;
use crate::widgets::{self as wd, bounds as rect};
use gpui::{point, px, Bounds, Hsla, Pixels, Point, RenderImage, Window};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

const MAX_LINE: usize = 4096;
const SMALL_FILE: u64 = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Text,
    Binary,
    Hex,
    Image,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Text => "Text",
            Mode::Binary => "Binary",
            Mode::Hex => "Hex",
            Mode::Image => "Image",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enc {
    Utf8,
    Win1250,
    Win1252,
    Iso88592,
    Iso88591,
    Koi8r,
    Ibm866,
    Utf16Le,
    Utf16Be,
}

impl Enc {
    pub const ALL: [Enc; 9] = [
        Enc::Utf8,
        Enc::Win1250,
        Enc::Win1252,
        Enc::Iso88592,
        Enc::Iso88591,
        Enc::Koi8r,
        Enc::Ibm866,
        Enc::Utf16Le,
        Enc::Utf16Be,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Enc::Utf8 => "UTF-8",
            Enc::Win1250 => "Windows-1250 (Central European)",
            Enc::Win1252 => "Windows-1252 (Western)",
            Enc::Iso88592 => "ISO-8859-2 (Latin 2)",
            Enc::Iso88591 => "ISO-8859-1 (Latin 1)",
            Enc::Koi8r => "KOI8-R (Cyrillic)",
            Enc::Ibm866 => "IBM866 (DOS Cyrillic)",
            Enc::Utf16Le => "UTF-16 LE",
            Enc::Utf16Be => "UTF-16 BE",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Enc::Utf8 => "UTF-8",
            Enc::Win1250 => "CP1250",
            Enc::Win1252 => "CP1252",
            Enc::Iso88592 => "ISO-8859-2",
            Enc::Iso88591 => "ISO-8859-1",
            Enc::Koi8r => "KOI8-R",
            Enc::Ibm866 => "IBM866",
            Enc::Utf16Le => "UTF-16LE",
            Enc::Utf16Be => "UTF-16BE",
        }
    }

    fn encoding(self) -> &'static encoding_rs::Encoding {
        match self {
            Enc::Utf8 => encoding_rs::UTF_8,
            Enc::Win1250 => encoding_rs::WINDOWS_1250,
            Enc::Win1252 | Enc::Iso88591 => encoding_rs::WINDOWS_1252,
            Enc::Iso88592 => encoding_rs::ISO_8859_2,
            Enc::Koi8r => encoding_rs::KOI8_R,
            Enc::Ibm866 => encoding_rs::IBM866,
            Enc::Utf16Le => encoding_rs::UTF_16LE,
            Enc::Utf16Be => encoding_rs::UTF_16BE,
        }
    }

    fn single_byte(self) -> bool {
        !matches!(self, Enc::Utf8 | Enc::Utf16Le | Enc::Utf16Be)
    }
}

/// Legacy 8-bit encoding most likely used on this system.
fn default_legacy_encoding() -> Enc {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetACP() -> u32;
        }
        match unsafe { GetACP() } {
            1250 => Enc::Win1250,
            866 => Enc::Ibm866,
            _ => Enc::Win1252,
        }
    }
    #[cfg(not(windows))]
    {
        let lang = std::env::var("LC_ALL")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("LC_CTYPE").ok().filter(|s| !s.is_empty()))
            .or_else(|| std::env::var("LANG").ok())
            .unwrap_or_default()
            .to_lowercase();
        let cc = &lang.get(..2).unwrap_or("");
        match *cc {
            "cs" | "sk" | "pl" | "hu" | "sl" | "hr" | "ro" | "bs" | "sq" => Enc::Win1250,
            "ru" | "uk" | "be" | "bg" => Enc::Koi8r,
            _ => Enc::Win1252,
        }
    }
}

enum Data {
    Mem(Vec<u8>),
    Map(memmap2::Mmap),
}

impl Data {
    fn bytes(&self) -> &[u8] {
        match self {
            Data::Mem(v) => v,
            Data::Map(m) => m,
        }
    }
}

/// Decoded image (downscaled for the GPU, BGRA as GPUI wants it), its size in
/// pixels and its original size, or an error.
type Decoded = Result<(Arc<RenderImage>, [u32; 2], [u32; 2]), String>;

struct ImageState {
    rx: Option<Receiver<Decoded>>,
    tex: Option<Arc<RenderImage>>,
    /// Size of `tex` in pixels.
    size: [u32; 2],
    orig: [u32; 2],
    error: Option<String>,
    /// 0 = fit to window
    zoom: f32,
}

/// Where the viewer painted its parts in the last frame (for the mouse).
#[derive(Clone, Copy, Default)]
struct ViewGeo {
    area: Bounds<Pixels>,
    text: Bounds<Pixels>,
    track: Bounds<Pixels>,
    cw: f32,
    rh: f32,
}

/// What a key did in the Lister.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewerKey {
    Ignored,
    Handled,
    /// Esc: close the Lister window.
    Close,
    /// Ctrl+C: put this text on the clipboard.
    Copy(String),
}

pub struct Viewer {
    pub id: u64,
    pub path: PathBuf,
    pub siblings: Vec<PathBuf>,
    raw: Data,
    /// UTF-16 files converted to UTF-8 for the text modes.
    utf8: Option<Vec<u8>>,
    error: Option<String>,
    pub mode: Mode,
    pub wrap: bool,
    pub enc: Enc,
    top: usize,
    sub: usize,
    hscroll: usize,
    rows: usize,
    cols: usize,
    bpr: usize,
    pub font_size: f32,
    char_table: Vec<char>,
    pub find_open: bool,
    find_text: String,
    find_case: bool,
    find_hex: bool,
    pub find_focus: bool,
    last_match: Option<(usize, usize)>,
    sel_anchor: Option<usize>,
    sel_head: Option<usize>,
    status: String,
    image: Option<ImageState>,
    wheel_acc: f32,
    pub open: bool,
    size: u64,
    geo: ViewGeo,
    /// The mouse is selecting text / dragging the scrollbar.
    dragging_text: bool,
    dragging_bar: bool,
}

impl Viewer {
    pub fn new(id: u64, path: PathBuf, siblings: Vec<PathBuf>, font_size: f32, wrap: bool) -> Viewer {
        let mut v = Viewer {
            id,
            path,
            siblings,
            raw: Data::Mem(Vec::new()),
            utf8: None,
            error: None,
            mode: Mode::Text,
            wrap,
            enc: Enc::Utf8,
            top: 0,
            sub: 0,
            hscroll: 0,
            rows: 1,
            cols: 80,
            bpr: 16,
            font_size,
            char_table: Vec::new(),
            find_open: false,
            find_text: String::new(),
            find_case: false,
            find_hex: false,
            find_focus: false,
            last_match: None,
            sel_anchor: None,
            sel_head: None,
            status: String::new(),
            image: None,
            wheel_acc: 0.0,
            open: true,
            size: 0,
            geo: ViewGeo::default(),
            dragging_text: false,
            dragging_bar: false,
        };
        v.load(None);
        v
    }

    pub fn title(&self) -> String {
        format!("Lister - [{}]", self.path.display())
    }

    /// (Re)load the file. `keep_mode`: keep the current mode instead of auto-detecting.
    fn load(&mut self, keep_mode: Option<Mode>) {
        self.top = 0;
        self.sub = 0;
        self.hscroll = 0;
        self.last_match = None;
        self.clear_selection();
        self.utf8 = None;
        self.error = None;
        self.image = None;
        self.status.clear();
        let name = crate::util::file_name_string(&self.path);
        let res = (|| -> std::io::Result<(Data, u64)> {
            let f = std::fs::File::open(&self.path)?;
            let len = f.metadata()?.len();
            if len == 0 {
                return Ok((Data::Mem(Vec::new()), 0));
            }
            if len <= SMALL_FILE {
                let mut v = Vec::with_capacity(len as usize);
                use std::io::Read;
                let mut f = f;
                f.read_to_end(&mut v)?;
                Ok((Data::Mem(v), len))
            } else {
                // SAFETY: the map is read-only. If another process truncates the
                // file while it is shown, reads could fault; this is the same
                // trade-off every mmap based viewer makes for instant opening.
                let m = unsafe { memmap2::Mmap::map(&f)? };
                Ok((Data::Map(m), len))
            }
        })();
        match res {
            Ok((d, len)) => {
                self.raw = d;
                self.size = len;
            }
            Err(e) => {
                self.raw = Data::Mem(Vec::new());
                self.size = 0;
                self.error = Some(format!("Cannot open {}: {e}", self.path.display()));
                return;
            }
        }

        // Detect encoding
        let head = &self.raw.bytes()[..self.raw.bytes().len().min(64 * 1024)];
        let (enc, binary) = detect(head);
        self.enc = enc;
        self.convert_utf16();
        self.rebuild_char_table();

        self.mode = match keep_mode {
            Some(m) => m,
            None if crate::util::is_image_name(&name) => Mode::Image,
            None if binary => Mode::Hex,
            None => Mode::Text,
        };
        if self.mode == Mode::Image {
            self.start_image();
        }
    }

    fn convert_utf16(&mut self) {
        self.utf8 = None;
        if matches!(self.enc, Enc::Utf16Le | Enc::Utf16Be) {
            let (s, _, _) = self.enc.encoding().decode(self.raw.bytes());
            self.utf8 = Some(s.into_owned().into_bytes());
        }
    }

    fn rebuild_char_table(&mut self) {
        let enc = if self.enc.single_byte() {
            self.enc.encoding()
        } else {
            encoding_rs::WINDOWS_1252
        };
        let mut t = Vec::with_capacity(256);
        for b in 0..=255u8 {
            let c = if b < 0x20 || b == 0x7f {
                '.'
            } else {
                let byte = [b];
                let (s, _) = enc.decode_without_bom_handling(&byte);
                s.chars().next().filter(|c| !c.is_control()).unwrap_or('.')
            };
            t.push(c);
        }
        self.char_table = t;
    }

    pub fn set_encoding(&mut self, enc: Enc) {
        if self.enc == enc {
            return;
        }
        let was_converted = self.utf8.is_some();
        self.enc = enc;
        self.convert_utf16();
        self.rebuild_char_table();
        if was_converted || self.utf8.is_some() {
            self.top = 0;
            self.sub = 0;
        }
        self.last_match = None;
        self.clear_selection();
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        let old = self.mode;
        self.mode = mode;
        self.sub = 0;
        self.clear_selection();
        match mode {
            Mode::Image => {
                if self.image.is_none() {
                    self.start_image();
                }
            }
            Mode::Text => {
                if old == Mode::Image || self.utf8.is_some() {
                    self.top = 0;
                } else {
                    let t = self.text();
                    self.top = line_start_containing(t, self.top);
                }
            }
            Mode::Binary | Mode::Hex => {
                if self.utf8.is_some() || old == Mode::Image {
                    self.top = 0;
                }
            }
        }
    }

    /// Switch to another file (Lister N / P).
    pub fn load_path(&mut self, p: PathBuf) {
        self.path = p;
        let keep = if self.mode == Mode::Image {
            None
        } else {
            Some(self.mode)
        };
        self.load(None);
        if let Some(m) = keep {
            if self.mode != Mode::Image && !(m == Mode::Text && self.mode == Mode::Hex) {
                self.mode = m;
            }
        }
    }

    fn sibling(&mut self, delta: isize) {
        if self.siblings.is_empty() {
            return;
        }
        let idx = self.siblings.iter().position(|p| *p == self.path);
        let n = self.siblings.len() as isize;
        let next = match idx {
            Some(i) => i as isize + delta,
            None => 0,
        };
        if next < 0 || next >= n {
            return;
        }
        let p = self.siblings[next as usize].clone();
        self.load_path(p);
    }

    fn text(&self) -> &[u8] {
        self.utf8.as_deref().unwrap_or_else(|| self.raw.bytes())
    }

    fn decode(&self, b: &[u8]) -> String {
        if self.enc.single_byte() {
            self.enc.encoding().decode_without_bom_handling(b).0.into_owned()
        } else {
            String::from_utf8_lossy(b).into_owned()
        }
    }

    fn line_chars(&self, start: usize, end: usize) -> Vec<char> {
        let t = self.text();
        let s = self.decode(&t[start..end]);
        expand_tabs(&s)
    }

    fn line_rows(&self, start: usize) -> usize {
        if !self.wrap {
            return 1;
        }
        let (end, _) = line_end(self.text(), start);
        let n = self.line_chars(start, end).len();
        n.div_ceil(self.cols.max(1)).max(1)
    }

    fn start_image(&mut self) {
        let (tx, rx) = channel();
        let path = self.path.clone();
        std::thread::spawn(move || {
            let r = (|| -> Decoded {
                let img = image::ImageReader::open(&path)
                    .map_err(|e| e.to_string())?
                    .with_guessed_format()
                    .map_err(|e| e.to_string())?
                    .decode()
                    .map_err(|e| e.to_string())?;
                let orig = [img.width(), img.height()];
                let max = 8192;
                let img = if img.width() > max || img.height() > max {
                    img.resize(max, max, image::imageops::FilterType::Triangle)
                } else {
                    img
                };
                let mut rgba = img.to_rgba8();
                let size = [rgba.width(), rgba.height()];
                // GPUI expects BGRA.
                for p in rgba.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
                let frame = image::Frame::new(rgba);
                Ok((Arc::new(RenderImage::new(vec![frame])), size, orig))
            })();
            let _ = tx.send(r);
        });
        self.image = Some(ImageState {
            rx: Some(rx),
            tex: None,
            size: [0, 0],
            orig: [0, 0],
            error: None,
            zoom: 0.0,
        });
    }

    // ------------------------------------------------------------ scrolling

    fn total_len(&self) -> usize {
        match self.mode {
            Mode::Text => self.text().len(),
            _ => self.raw.bytes().len(),
        }
    }

    fn down(&mut self, n: usize) {
        for _ in 0..n {
            match self.mode {
                Mode::Text => {
                    if self.text_rows_until_eof(self.rows + 1) <= self.rows {
                        return;
                    }
                    let t = self.text();
                    if self.wrap && self.sub + 1 < self.line_rows(self.top) {
                        self.sub += 1;
                    } else {
                        let (_, next) = line_end(t, self.top);
                        if next >= t.len() || next == self.top {
                            return;
                        }
                        self.top = next;
                        self.sub = 0;
                    }
                }
                Mode::Binary | Mode::Hex => {
                    let len = self.raw.bytes().len();
                    if self.top + self.bpr * self.rows < len {
                        self.top += self.bpr;
                    } else {
                        return;
                    }
                }
                Mode::Image => return,
            }
        }
    }

    fn up(&mut self, n: usize) {
        for _ in 0..n {
            match self.mode {
                Mode::Text => {
                    if self.wrap && self.sub > 0 {
                        self.sub -= 1;
                    } else if self.top > 0 {
                        let t = self.text();
                        self.top = line_start_containing(t, self.top - 1);
                        self.sub = if self.wrap { self.line_rows(self.top) - 1 } else { 0 };
                    } else {
                        return;
                    }
                }
                Mode::Binary | Mode::Hex => {
                    if self.top >= self.bpr {
                        self.top -= self.bpr;
                    } else {
                        self.top = 0;
                        return;
                    }
                }
                Mode::Image => return,
            }
        }
    }

    /// Number of screen rows from the current top to EOF (capped at `limit`).
    fn text_rows_until_eof(&self, limit: usize) -> usize {
        let t = self.text();
        let mut count = 0;
        let mut s = self.top;
        let mut sub = self.sub;
        loop {
            let r = self.line_rows(s);
            count += r.saturating_sub(sub);
            sub = 0;
            if count >= limit {
                return count;
            }
            let (_, next) = line_end(t, s);
            if next >= t.len() || next == s {
                return count;
            }
            s = next;
        }
    }

    fn home(&mut self) {
        self.top = 0;
        self.sub = 0;
    }

    fn end(&mut self) {
        match self.mode {
            Mode::Text => {
                let t = self.text();
                let len = t.len();
                let last = if len > 0 && t[len - 1] == b'\n' {
                    line_start_containing(t, len - 1)
                } else {
                    line_start_containing(t, len)
                };
                self.top = last;
                self.sub = if self.wrap { self.line_rows(last) - 1 } else { 0 };
                self.up(self.rows.saturating_sub(1));
            }
            Mode::Binary | Mode::Hex => {
                let len = self.raw.bytes().len();
                let total_rows = len.div_ceil(self.bpr);
                self.top = total_rows.saturating_sub(self.rows) * self.bpr;
            }
            Mode::Image => {}
        }
    }

    fn goto_fraction(&mut self, f: f32) {
        let len = self.total_len();
        let pos = ((len as f64) * f.clamp(0.0, 1.0) as f64) as usize;
        match self.mode {
            Mode::Text => {
                let t = self.text();
                self.top = line_start_containing(t, pos.min(len));
                self.sub = 0;
                if self.text_rows_until_eof(self.rows) < self.rows {
                    self.end();
                }
            }
            Mode::Binary | Mode::Hex => {
                self.top = (pos / self.bpr) * self.bpr;
                let total_rows = len.div_ceil(self.bpr);
                self.top = self.top.min(total_rows.saturating_sub(self.rows) * self.bpr);
            }
            Mode::Image => {}
        }
    }

    // ------------------------------------------------------------ search

    fn build_regex(&self, in_text: bool) -> Result<regex::bytes::Regex, String> {
        let pat = if self.find_hex {
            let clean: String = self.find_text.chars().filter(|c| c.is_ascii_hexdigit()).collect();
            if clean.is_empty() || !clean.len().is_multiple_of(2) {
                return Err("Hex search needs pairs of hex digits, e.g. 4D 5A 90".into());
            }
            let mut p = String::from("(?s-u)");
            for i in (0..clean.len()).step_by(2) {
                p.push_str(&format!("\\x{}", &clean[i..i + 2]));
            }
            p
        } else if in_text && self.enc.single_byte() {
            let enc = self.enc.encoding();
            let mut p = String::from("(?s-u)");
            for c in self.find_text.chars() {
                let mut variants: Vec<char> = vec![c];
                if !self.find_case {
                    variants.extend(c.to_lowercase());
                    variants.extend(c.to_uppercase());
                }
                variants.sort();
                variants.dedup();
                let mut alts: Vec<String> = Vec::new();
                for v in variants {
                    let s = v.to_string();
                    let (bytes, _, bad) = enc.encode(&s);
                    if bad {
                        continue;
                    }
                    alts.push(bytes.iter().map(|b| format!("\\x{b:02X}")).collect());
                }
                if alts.is_empty() {
                    return Err(format!("'{c}' cannot be represented in {}", self.enc.short()));
                }
                p.push_str(&format!("(?:{})", alts.join("|")));
            }
            p
        } else {
            format!(
                "{}{}",
                if self.find_case { "" } else { "(?i)" },
                regex::escape(&self.find_text)
            )
        };
        regex::bytes::RegexBuilder::new(&pat)
            .size_limit(1 << 24)
            .build()
            .map_err(|e| e.to_string())
    }

    pub fn find(&mut self, backward: bool) {
        if self.find_text.is_empty() {
            self.find_open = true;
            self.find_focus = true;
            return;
        }
        if self.mode == Mode::Image {
            self.set_mode(Mode::Text);
        }
        let in_text = self.mode == Mode::Text;
        let re = match self.build_regex(in_text) {
            Ok(r) => r,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let buf: &[u8] = if in_text { self.text() } else { self.raw.bytes() };
        let len = buf.len();
        let found = if !backward {
            let start = match self.last_match {
                Some((s, _)) => s + 1,
                None => self.top,
            };
            if start > len {
                None
            } else {
                re.find_at(buf, start).map(|m| (m.start(), m.end()))
            }
        } else {
            let end = self.last_match.map(|m| m.0).unwrap_or(self.top);
            const W: usize = 1 << 20;
            const OV: usize = 4096;
            let mut hi = end;
            let mut res = None;
            loop {
                let lo = hi.saturating_sub(W);
                let se = (hi + OV).min(len);
                let mut best = None;
                for m in re.find_iter(&buf[lo..se]) {
                    let s = lo + m.start();
                    if s < end {
                        best = Some((s, lo + m.end()));
                    } else {
                        break;
                    }
                }
                if best.is_some() {
                    res = best;
                    break;
                }
                if lo == 0 {
                    break;
                }
                hi = lo;
            }
            res
        };
        match found {
            Some((s, e)) => {
                self.last_match = Some((s, e));
                self.status = format!("Found at offset {s}");
                self.scroll_to_offset(s);
            }
            None => {
                self.status = format!("\"{}\" not found", self.find_text);
            }
        }
    }

    fn scroll_to_offset(&mut self, off: usize) {
        match self.mode {
            Mode::Text => {
                let t = self.text();
                let ls = line_start_containing(t, off);
                let col = expand_tabs(&self.decode(&t[ls..off.max(ls)])).len();
                self.top = ls;
                self.sub = 0;
                if self.wrap {
                    self.sub = col / self.cols.max(1);
                } else if col < self.hscroll || col >= self.hscroll + self.cols.saturating_sub(4) {
                    self.hscroll = col.saturating_sub(self.cols / 3);
                }
                self.up(self.rows.min(9) / 3);
            }
            Mode::Binary | Mode::Hex => {
                self.top = (off / self.bpr) * self.bpr;
                self.up(self.rows.min(9) / 3);
            }
            Mode::Image => {}
        }
    }

    fn clear_selection(&mut self) {
        self.sel_anchor = None;
        self.sel_head = None;
    }

    fn selection_range(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.sel_anchor?, self.sel_head?);
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    /// The selected text for the clipboard (and a status message about it).
    fn copy_selection(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        let (a, b) = self.selection_range()?;
        self.status = format!("Copied {} byte(s)", b - a);
        Some(text)
    }

    fn selected_text(&self) -> Option<String> {
        if self.mode != Mode::Text {
            return None;
        }
        let (a, b) = self.selection_range()?;
        let t = self.text();
        if a >= t.len() || b > t.len() {
            return None;
        }
        Some(self.decode(&t[a..b]))
    }

    fn line_col_to_byte_offset(&self, line: &str, col: usize) -> usize {
        let mut vis = 0usize;
        for (byte_idx, ch) in line.char_indices() {
            if col <= vis {
                return byte_idx;
            }
            if ch == '\t' {
                let w = 8 - vis % 8;
                if col < vis + w {
                    return byte_idx;
                }
                vis += w;
            } else {
                vis += 1;
            }
        }
        line.len()
    }

    fn line_visual_col(&self, line: &[u8]) -> usize {
        expand_tabs(&self.decode(line)).len()
    }

    fn text_offset_from_pos(&self, p: Point<Pixels>, r: Bounds<Pixels>, cw: f32, rh: f32) -> Option<usize> {
        if self.mode != Mode::Text || !r.contains(&p) {
            return None;
        }
        let (px_, py_) = (f32::from(p.x), f32::from(p.y));
        let row_target = ((py_ - wd::y(&r)) / rh.max(1.0)).floor().max(0.0) as usize;
        let col_target = ((px_ - wd::x(&r)) / cw.max(1.0)).floor().max(0.0) as usize;
        let t = self.text();
        let len = t.len();
        let mut s = self.top.min(len);
        let mut sub = self.sub;
        let mut row = 0usize;
        let cols = self.cols.max(1);
        while row < self.rows {
            let (end, next) = line_end(t, s);
            let chars = self.line_chars(s, end);
            let segments: Vec<(usize, usize)> = if self.wrap {
                let n = chars.len().div_ceil(cols).max(1);
                (sub..n)
                    .map(|k| (k * cols, ((k + 1) * cols).min(chars.len())))
                    .collect()
            } else {
                let a = self.hscroll.min(chars.len());
                vec![(a, (self.hscroll + cols).min(chars.len()))]
            };
            for (a, b) in segments {
                if row == row_target {
                    let logical_col = (a + col_target).min(b);
                    let line = self.decode(&t[s..end]);
                    let visual_byte = self.line_col_to_byte_offset(&line, logical_col);
                    let line_byte = if self.enc.single_byte() {
                        line[..visual_byte].chars().count()
                    } else {
                        visual_byte
                    };
                    return Some((s + line_byte).min(end));
                }
                row += 1;
                if row >= self.rows {
                    break;
                }
            }
            sub = 0;
            if next >= len || next == s {
                break;
            }
            s = next;
        }
        Some(len)
    }

    // ------------------------------------------------------------ keyboard

    /// A key in the Lister window (Esc closes it: [`ViewerKey::Close`]).
    /// `find_field_focused`: the find bar's field has the keyboard.
    pub fn key(&mut self, kp: &KeyPress, find_field_focused: bool) -> ViewerKey {
        let ctrl = kp.mods.command();
        let shift = kp.mods.shift;
        if find_field_focused {
            match kp.key {
                Key::Escape => {
                    self.find_open = false;
                    self.find_focus = false;
                }
                Key::Enter => {
                    self.last_match = None;
                    self.find(false);
                }
                Key::F3 => self.find(shift),
                _ => return ViewerKey::Ignored,
            }
            return ViewerKey::Handled;
        }
        match kp.key {
            Key::Escape => {
                if self.find_open {
                    self.find_open = false;
                } else {
                    self.open = false;
                    return ViewerKey::Close;
                }
            }
            Key::ArrowDown => self.down(1),
            Key::ArrowUp => self.up(1),
            Key::PageDown | Key::Space => self.down(self.rows.saturating_sub(1).max(1)),
            Key::PageUp => self.up(self.rows.saturating_sub(1).max(1)),
            Key::Home => {
                self.home();
                if ctrl || self.mode != Mode::Text {
                    self.hscroll = 0;
                }
            }
            Key::End => self.end(),
            Key::ArrowRight if self.mode == Mode::Text && !self.wrap => {
                self.hscroll += if ctrl { 20 } else { 1 };
            }
            Key::ArrowLeft if self.mode == Mode::Text && !self.wrap => {
                self.hscroll = self.hscroll.saturating_sub(if ctrl { 20 } else { 1 });
            }
            Key::Num1 if !ctrl => self.set_mode(Mode::Text),
            Key::Num2 if !ctrl => self.set_mode(Mode::Binary),
            Key::Num3 if !ctrl => self.set_mode(Mode::Hex),
            Key::Num4 if !ctrl => self.set_mode(Mode::Image),
            Key::W if !ctrl => self.toggle_wrap(),
            Key::N if !ctrl => self.sibling(1),
            Key::P if !ctrl => self.sibling(-1),
            Key::F7 => self.open_find(),
            Key::F if ctrl => self.open_find(),
            Key::F3 => self.find(shift),
            Key::F2 | Key::F5 => self.reload(),
            Key::C | Key::Insert if ctrl => {
                return match self.copy_selection() {
                    Some(t) => ViewerKey::Copy(t),
                    None => ViewerKey::Handled,
                }
            }
            Key::Plus | Key::KpPlus | Key::Equals => self.zoom(1),
            Key::Minus | Key::KpMinus => self.zoom(-1),
            _ => return ViewerKey::Ignored,
        }
        ViewerKey::Handled
    }

    pub fn open_find(&mut self) {
        self.find_open = true;
        self.find_focus = true;
    }

    pub fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        self.sub = 0;
    }

    pub fn reload(&mut self) {
        let m = self.mode;
        self.load(Some(m));
    }

    pub fn next_file(&mut self, delta: isize) {
        self.sibling(delta);
    }

    /// The find text changed: the next search starts from the top of the view.
    pub fn set_find_text(&mut self, t: &str) {
        if self.find_text != t {
            self.find_text = t.to_string();
            self.last_match = None;
        }
    }

    pub fn find_options(&self) -> (bool, bool) {
        (self.find_case, self.find_hex)
    }

    pub fn toggle_find_case(&mut self) {
        self.find_case = !self.find_case;
        self.last_match = None;
    }

    pub fn toggle_find_hex(&mut self) {
        self.find_hex = !self.find_hex;
        self.last_match = None;
    }

    pub fn status_message(&self) -> &str {
        &self.status
    }

    pub fn zoom(&mut self, dir: i32) {
        if self.mode == Mode::Image {
            if let Some(img) = &mut self.image {
                if img.zoom == 0.0 {
                    img.zoom = 1.0;
                }
                img.zoom = (img.zoom * if dir > 0 { 1.25 } else { 0.8 }).clamp(0.05, 32.0);
            }
        } else {
            self.font_size = (self.font_size + dir as f32).clamp(8.0, 40.0);
        }
    }

    // ------------------------------------------------------------ mouse

    /// Left button pressed at `p`.
    pub fn mouse_down(&mut self, p: Point<Pixels>) {
        self.find_focus = false;
        let g = self.geo;
        if g.track.contains(&p) && self.mode != Mode::Image {
            self.dragging_bar = true;
            self.scrollbar_to(p);
            return;
        }
        if self.mode == Mode::Text {
            self.dragging_text = true;
            match self.text_offset_from_pos(p, g.text, g.cw, g.rh) {
                Some(off) => {
                    self.sel_anchor = Some(off);
                    self.sel_head = Some(off);
                }
                None => self.clear_selection(),
            }
        }
    }

    /// The mouse moved with the left button held.
    pub fn mouse_drag(&mut self, p: Point<Pixels>) {
        let g = self.geo;
        if self.dragging_bar {
            self.scrollbar_to(p);
        } else if self.dragging_text {
            // Keep selecting above / below the text by clamping into it.
            let t = g.text;
            let y = f32::from(p.y).clamp(wd::y(&t), wd::y(&t) + wd::h(&t) - 1.0);
            let x = f32::from(p.x).clamp(wd::x(&t), wd::x(&t) + wd::w(&t) - 1.0);
            if let Some(off) = self.text_offset_from_pos(point(px(x), px(y)), t, g.cw, g.rh) {
                if self.sel_anchor.is_none() {
                    self.sel_anchor = Some(off);
                }
                self.sel_head = Some(off);
            }
        }
    }

    pub fn mouse_up(&mut self) {
        self.dragging_bar = false;
        self.dragging_text = false;
    }

    pub(crate) fn selectable_text_bounds(&self, b: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        (self.mode == Mode::Text && self.error.is_none())
            .then(|| rect(wd::x(&b) + 4.0, wd::y(&b) + 2.0, wd::w(&b) - 18.0, wd::h(&b) - 2.0))
    }

    fn scrollbar_to(&mut self, p: Point<Pixels>) {
        let t = self.geo.track;
        let thumb_h = 24.0f32.min(wd::h(&t));
        let f = ((f32::from(p.y) - wd::y(&t) - thumb_h / 2.0) / (wd::h(&t) - thumb_h).max(1.0)).clamp(0.0, 1.0);
        self.goto_fraction(f);
    }

    /// Mouse wheel: `dy` pixels (positive = towards the start).
    pub fn wheel(&mut self, dy: f32) {
        if self.mode == Mode::Image {
            self.wheel_acc += dy;
            if self.wheel_acc.abs() > 40.0 {
                let d = if self.wheel_acc > 0.0 { 1 } else { -1 };
                self.wheel_acc = 0.0;
                let area = self.geo.area;
                if let Some(img) = &mut self.image {
                    if img.zoom == 0.0 && img.size[0] > 0 {
                        let fit = (wd::w(&area) / img.size[0] as f32)
                            .min(wd::h(&area) / img.size[1].max(1) as f32)
                            .min(1.0);
                        img.zoom = fit * img.size[0] as f32 / img.orig[0].max(1) as f32;
                    }
                }
                self.zoom(d);
            }
            return;
        }
        let rh = self.geo.rh.max(1.0);
        self.wheel_acc += dy;
        let steps = (self.wheel_acc / rh).trunc();
        if steps != 0.0 {
            self.wheel_acc -= steps * rh;
            if steps > 0.0 {
                self.up(steps as usize);
            } else {
                self.down((-steps) as usize);
            }
        }
    }

    // ------------------------------------------------------------ painting

    /// Whether an image is still being decoded (the window keeps redrawing).
    pub fn loading(&self) -> bool {
        self.image.as_ref().is_some_and(|i| i.rx.is_some())
    }

    pub fn status_text(&self) -> String {
        let len = self.total_len().max(1);
        let pct = if self.mode == Mode::Image {
            0.0
        } else {
            self.top as f64 * 100.0 / len as f64
        };
        match self.mode {
            Mode::Image => {
                let dims = self
                    .image
                    .as_ref()
                    .map(|i| format!("{} x {}", i.orig[0], i.orig[1]))
                    .unwrap_or_default();
                format!("Image  {dims}  |  {} bytes", crate::util::format_thousands(self.size))
            }
            _ => format!(
                "{}  |  {}{}  |  {} bytes  |  {:.0}%",
                self.mode.label(),
                self.enc.short(),
                if self.wrap && self.mode == Mode::Text {
                    "  |  Wrap"
                } else {
                    ""
                },
                crate::util::format_thousands(self.size),
                pct
            ),
        }
    }

    /// Paint the content into `b`: text / binary / hex / image, and a scrollbar.
    pub fn paint(&mut self, b: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App, colors: &Colors) {
        wd::fill_rect(window, b, colors.viewer_bg);
        self.geo.area = b;
        if let Some(err) = self.error.clone() {
            wd::text_centered(window, cx, &err, b, &wd::ui_font(), 14.0, colors.selected_text);
            return;
        }
        if self.mode == Mode::Image {
            self.geo.track = Bounds::default();
            self.paint_image(b, window, cx, colors);
            return;
        }
        let font = wd::mono_font();
        let fs = self.font_size;
        let cw = wd::char_width(window, &font, fs, 'M').max(1.0);
        let rh = (fs * 1.3).round().max(1.0);
        let sb_w = 12.0;
        let text_rect = self.selectable_text_bounds(b).unwrap_or_else(|| {
            rect(
                wd::x(&b) + 4.0,
                wd::y(&b) + 2.0,
                wd::w(&b) - sb_w - 6.0,
                wd::h(&b) - 2.0,
            )
        });
        self.rows = ((wd::h(&text_rect) / rh).floor() as usize).max(1);
        self.cols = ((wd::w(&text_rect) / cw).floor() as usize).max(8);
        self.geo.text = text_rect;
        self.geo.cw = cw;
        self.geo.rh = rh;
        let new_bpr = match self.mode {
            Mode::Hex => {
                let avail = self.cols;
                if avail >= 10 + 32 * 4 + 4 {
                    32
                } else if avail >= 10 + 16 * 4 + 2 {
                    16
                } else {
                    8
                }
            }
            Mode::Binary => self.cols.max(16),
            _ => self.bpr,
        };
        if new_bpr != self.bpr && matches!(self.mode, Mode::Hex | Mode::Binary) {
            self.bpr = new_bpr;
            self.top = (self.top / self.bpr) * self.bpr;
        }
        let hl = colors.highlight_bg;
        let p = Painter {
            r: text_rect,
            font,
            fs,
            cw,
            rh,
            colors: *colors,
            hl,
        };
        wd::clipped(window, text_rect, |window| match self.mode {
            Mode::Text => self.paint_text(&p, window, cx),
            Mode::Binary => self.paint_binary(&p, window, cx),
            Mode::Hex => self.paint_hex(&p, window, cx),
            Mode::Image => {}
        });

        // Scrollbar
        let track = rect(wd::x(&b) + wd::w(&b) - sb_w, wd::y(&b), sb_w, wd::h(&b));
        self.geo.track = track;
        wd::fill_rect(window, track, colors.column_bg);
        let len = self.total_len().max(1) as f32;
        let frac = (self.top as f32 / len).clamp(0.0, 1.0);
        let thumb_h = 24.0f32.min(wd::h(&track));
        let ty = wd::y(&track) + frac * (wd::h(&track) - thumb_h);
        wd::fill_rounded(
            window,
            rect(wd::x(&track) + 2.0, ty, sb_w - 4.0, thumb_h),
            3.0,
            colors.border,
        );
    }

    fn paint_text(&mut self, p: &Painter, window: &mut Window, cx: &mut gpui::App) {
        let t = self.text();
        let len = t.len();
        let mut s = self.top.min(len);
        let mut sub = self.sub;
        let mut row = 0usize;
        let cols = self.cols.max(1);
        let (r, cw, rh) = (p.r, p.cw, p.rh);
        while row < self.rows {
            let (end, next) = line_end(t, s);
            let chars = self.line_chars(s, end);
            // match columns on this line
            let mcols = self.last_match.and_then(|(ms, me)| {
                if me <= s || ms > end.max(s) {
                    return None;
                }
                let a = expand_tabs(&self.decode(&t[s..ms.max(s).min(end)])).len();
                let b = expand_tabs(&self.decode(&t[s..me.min(end).max(s)])).len().max(a + 1);
                Some((a, b))
            });
            let scols = self.selection_range().and_then(|(ss, se)| {
                if se <= s || ss >= end {
                    return None;
                }
                let a = self.line_visual_col(&t[s..ss.max(s).min(end)]);
                let b = self.line_visual_col(&t[s..se.min(end).max(s)]).max(a + 1);
                Some((a, b))
            });
            let segments: Vec<(usize, usize)> = if self.wrap {
                let n = chars.len().div_ceil(cols).max(1);
                (sub..n)
                    .map(|k| (k * cols, ((k + 1) * cols).min(chars.len())))
                    .collect()
            } else {
                let a = self.hscroll.min(chars.len());
                vec![(a, (self.hscroll + cols).min(chars.len()))]
            };
            for (a, b) in segments {
                if row >= self.rows {
                    break;
                }
                let y = wd::y(&r) + row as f32 * rh;
                for (range, color) in [(scols, p.colors.selection_bg), (mcols, p.hl)] {
                    if let Some((sa, sb)) = range {
                        let x0 = sa.max(a);
                        let x1 = sb.min(if self.wrap { b } else { self.hscroll + cols });
                        if x1 > x0 {
                            let rx = wd::x(&r) + (x0 - a) as f32 * cw;
                            wd::fill_rect(window, rect(rx, y, (x1 - x0) as f32 * cw, rh), color);
                        }
                    }
                }
                if b > a {
                    let s: String = chars[a..b].iter().collect();
                    p.row(window, cx, &s, wd::x(&r), y, p.colors.viewer_text);
                }
                row += 1;
            }
            sub = 0;
            if next >= len || next == s {
                break;
            }
            s = next;
        }
        if len == 0 {
            p.row(window, cx, "(empty file)", wd::x(&r), wd::y(&r), p.colors.viewer_dim);
        }
    }

    fn paint_binary(&mut self, p: &Painter, window: &mut Window, cx: &mut gpui::App) {
        let data = self.raw.bytes();
        let bpr = self.bpr;
        let (r, cw, rh) = (p.r, p.cw, p.rh);
        for row in 0..self.rows {
            let off = self.top + row * bpr;
            if off >= data.len() {
                break;
            }
            let end = (off + bpr).min(data.len());
            let y = wd::y(&r) + row as f32 * rh;
            if let Some((ms, me)) = self.last_match {
                let a = ms.max(off);
                let b = me.min(end);
                if b > a {
                    let x = wd::x(&r) + (a - off) as f32 * cw;
                    wd::fill_rect(window, rect(x, y, (b - a) as f32 * cw, rh), p.hl);
                }
            }
            let s: String = data[off..end].iter().map(|b| self.char_table[*b as usize]).collect();
            p.row(window, cx, &s, wd::x(&r), y, p.colors.viewer_text);
        }
    }

    fn paint_hex(&mut self, p: &Painter, window: &mut Window, cx: &mut gpui::App) {
        let data = self.raw.bytes();
        let bpr = self.bpr;
        let half = bpr / 2;
        let hex_col = |j: usize| 10 + j * 3 + if j >= half { 1 } else { 0 };
        let asc_col = |j: usize| 10 + bpr * 3 + 2 + j;
        let (r, cw, rh) = (p.r, p.cw, p.rh);
        for row in 0..self.rows {
            let off = self.top + row * bpr;
            if off >= data.len() && !(off == 0 && data.is_empty()) {
                break;
            }
            let end = (off + bpr).min(data.len());
            let y = wd::y(&r) + row as f32 * rh;
            if let Some((ms, me)) = self.last_match {
                for i in ms.max(off)..me.min(end) {
                    let j = i - off;
                    for (c, w) in [(hex_col(j), 2.0), (asc_col(j), 1.0)] {
                        let x = wd::x(&r) + c as f32 * cw;
                        wd::fill_rect(window, rect(x, y, w * cw, rh), p.hl);
                    }
                }
            }
            let mut line = format!("{off:08X}  ");
            for j in 0..bpr {
                if j == half {
                    line.push(' ');
                }
                if off + j < end {
                    line.push_str(&format!("{:02X} ", data[off + j]));
                } else {
                    line.push_str("   ");
                }
            }
            line.push(' ');
            for b in &data[off..end] {
                line.push(self.char_table[*b as usize]);
            }
            p.row(window, cx, &line[..10], wd::x(&r), y, p.colors.viewer_dim);
            p.row(window, cx, &line[10..], wd::x(&r) + 10.0 * cw, y, p.colors.viewer_text);
            if data.is_empty() {
                break;
            }
        }
    }

    fn paint_image(&mut self, b: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App, colors: &Colors) {
        let Some(img) = &mut self.image else { return };
        if let Some(rx) = &img.rx {
            if let Ok(res) = rx.try_recv() {
                match res {
                    Ok((tex, size, orig)) => {
                        img.tex = Some(tex);
                        img.size = size;
                        img.orig = orig;
                    }
                    Err(e) => img.error = Some(e),
                }
                img.rx = None;
            }
        }
        let font = wd::ui_font();
        if let Some(e) = &img.error {
            let msg = format!("Cannot show image: {e}\nPress 1 for text, 3 for hex.");
            wd::text_centered(window, cx, &msg, b, &font, 14.0, colors.selected_text);
            return;
        }
        let Some(tex) = img.tex.clone() else {
            wd::text_centered(window, cx, "Loading image…", b, &font, 14.0, colors.viewer_dim);
            return;
        };
        let (tw, th) = (img.size[0].max(1) as f32, img.size[1].max(1) as f32);
        let scale = if img.zoom == 0.0 {
            (wd::w(&b) / tw).min(wd::h(&b) / th).min(1.0)
        } else {
            img.zoom * img.orig[0].max(1) as f32 / tw
        };
        // `paint_image` works in device pixels relative to the scale factor; the
        // image bounds below are logical pixels like everything else.
        let (w, h) = (tw * scale, th * scale);
        let r = rect(
            wd::x(&b) + (wd::w(&b) - w) / 2.0,
            wd::y(&b) + (wd::h(&b) - h) / 2.0,
            w,
            h,
        );
        wd::clipped(window, b, |window| {
            let _ = window.paint_image(r, r, Default::default(), tex, 0, false);
        });
        wd::stroke_rect(window, r, 1.0, colors.border);
    }
}

/// Font and geometry for painting one frame of text.
struct Painter {
    r: Bounds<Pixels>,
    font: gpui::Font,
    fs: f32,
    cw: f32,
    rh: f32,
    colors: Colors,
    hl: Hsla,
}

impl Painter {
    fn row(&self, window: &mut Window, cx: &mut gpui::App, s: &str, x: f32, y: f32, color: Hsla) {
        wd::text(window, cx, s, x, y, self.rh, &self.font, self.fs, color);
    }
}

/// (encoding, looks binary)
fn detect(head: &[u8]) -> (Enc, bool) {
    if head.starts_with(&[0xFF, 0xFE]) {
        return (Enc::Utf16Le, false);
    }
    if head.starts_with(&[0xFE, 0xFF]) {
        return (Enc::Utf16Be, false);
    }
    if head.is_empty() {
        return (Enc::Utf8, false);
    }
    let sample = &head[..head.len().min(4096)];
    let zeros_odd = sample.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
    let zeros_even = sample.iter().step_by(2).filter(|b| **b == 0).count();
    let half = sample.len() / 2;
    if half > 8 && zeros_odd * 10 > half * 4 && zeros_even * 20 < half {
        return (Enc::Utf16Le, false);
    }
    if half > 8 && zeros_even * 10 > half * 4 && zeros_odd * 20 < half {
        return (Enc::Utf16Be, false);
    }
    let binary = sample.contains(&0);
    let valid_utf8 = match std::str::from_utf8(head) {
        Ok(_) => true,
        // tolerate a multi-byte character cut at the end of the sample
        Err(e) => e.error_len().is_none() && e.valid_up_to() + 4 >= head.len(),
    };
    if valid_utf8 || binary {
        (Enc::Utf8, binary)
    } else {
        (default_legacy_encoding(), false)
    }
}

fn expand_tabs(s: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c == '\t' {
            let n = 8 - out.len() % 8;
            out.extend(std::iter::repeat_n(' ', n));
        } else if c.is_control() {
            out.push('.');
        } else {
            out.push(c);
        }
    }
    out
}

/// End of the visual line starting at `start`: (content end, next line start).
/// Lines longer than MAX_LINE bytes are broken (at a UTF-8 boundary).
fn line_end(t: &[u8], start: usize) -> (usize, usize) {
    let len = t.len();
    if start >= len {
        return (len, len);
    }
    let lim = (start + MAX_LINE).min(len);
    match memchr::memchr(b'\n', &t[start..lim]) {
        Some(i) => {
            let nl = start + i;
            let end = if nl > start && t[nl - 1] == b'\r' { nl - 1 } else { nl };
            (end, nl + 1)
        }
        None if lim >= len => (len, len),
        None => {
            let mut b = lim;
            let mut k = 0;
            while k < 3 && b > start + 1 && (t[b] & 0xC0) == 0x80 {
                b -= 1;
                k += 1;
            }
            (b, b)
        }
    }
}

/// Start of the visual line containing byte `pos`.
fn line_start_containing(t: &[u8], pos: usize) -> usize {
    let pos = pos.min(t.len());
    if pos == 0 {
        return 0;
    }
    let begin = match memchr::memrchr(b'\n', &t[..pos]) {
        Some(i) => i + 1,
        None => 0,
    };
    let mut s = begin;
    loop {
        let (_, next) = line_end(t, s);
        if next > pos || next >= t.len() || next == s {
            return s;
        }
        s = next;
    }
}

/// Files a viewer can step through with N / P: the regular files of a directory listing.
pub fn siblings_of(paths: &[PathBuf], current: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = paths.to_vec();
    if !v.iter().any(|p| p == current) {
        v.push(current.to_path_buf());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let t = b"abc\r\ndef\n\nxyz";
        assert_eq!(line_end(t, 0), (3, 5));
        assert_eq!(line_end(t, 5), (8, 9));
        assert_eq!(line_end(t, 9), (9, 10));
        assert_eq!(line_end(t, 10), (13, 13));
        assert_eq!(line_start_containing(t, 0), 0);
        assert_eq!(line_start_containing(t, 4), 0);
        assert_eq!(line_start_containing(t, 5), 5);
        assert_eq!(line_start_containing(t, 9), 9);
        assert_eq!(line_start_containing(t, 12), 10);
        assert_eq!(line_start_containing(t, 13), 10);
    }

    #[test]
    fn long_lines_break() {
        let t = vec![b'x'; MAX_LINE * 2 + 10];
        assert_eq!(line_end(&t, 0), (MAX_LINE, MAX_LINE));
        assert_eq!(line_start_containing(&t, MAX_LINE + 5), MAX_LINE);
        assert_eq!(line_start_containing(&t, t.len()), MAX_LINE * 2);
    }

    #[test]
    fn detection() {
        assert_eq!(detect(b"hello").0, Enc::Utf8);
        assert!(detect(b"MZ\x90\x00\x03\x00").1);
        assert_eq!(detect(&[0xFF, 0xFE, b'a', 0]).0, Enc::Utf16Le);
        let le: Vec<u8> = "hello world, this is text"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(detect(&le).0, Enc::Utf16Le);
    }

    #[test]
    fn tabs() {
        assert_eq!(expand_tabs("a\tb").len(), 9);
    }

    // ---------------------------------------------------------------- Viewer

    fn viewer_for(content: &[u8], name: &str) -> (tempfile::TempDir, Viewer) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(name);
        std::fs::write(&p, content).unwrap();
        let mut v = Viewer::new(1, p, vec![], 14.0, false);
        v.rows = 10;
        v.cols = 80;
        (d, v)
    }

    fn numbered_lines(n: usize) -> Vec<u8> {
        (0..n).map(|i| format!("line {i}\n")).collect::<String>().into_bytes()
    }

    fn top_line(v: &Viewer) -> String {
        let t = v.text();
        let (e, _) = line_end(t, v.top);
        String::from_utf8_lossy(&t[v.top..e]).into_owned()
    }

    #[test]
    fn only_text_mode_has_a_text_selection_cursor_region() {
        let (tmp, mut v) = viewer_for(b"hello", "cursor.txt");
        let b = rect(10.0, 20.0, 300.0, 200.0);
        let text = v.selectable_text_bounds(b).unwrap();
        assert_eq!(text, rect(14.0, 22.0, 282.0, 198.0));
        assert!(!text.contains(&point(px(300.0), px(30.0))), "scrollbar is excluded");

        v.set_mode(Mode::Binary);
        assert!(v.selectable_text_bounds(b).is_none());
        v.set_mode(Mode::Hex);
        assert!(v.selectable_text_bounds(b).is_none());
        v.set_mode(Mode::Image);
        assert!(v.selectable_text_bounds(b).is_none());
        drop(tmp);
    }

    #[test]
    fn opens_text_in_text_mode() {
        let (_d, v) = viewer_for(b"hello\nworld\n", "a.txt");
        assert_eq!(v.mode, Mode::Text);
        assert_eq!(v.enc, Enc::Utf8);
        assert!(v.error.is_none());
        assert_eq!(top_line(&v), "hello");
    }

    #[test]
    fn opens_binary_in_hex_and_images_in_image_mode() {
        let (_d, v) = viewer_for(b"MZ\x90\x00\x03\x00\x00\x00", "prog.exe");
        assert_eq!(v.mode, Mode::Hex);
        let (_d, mut v) = viewer_for(b"not really a png", "pic.png");
        assert_eq!(v.mode, Mode::Image);
        v.set_mode(Mode::Text);
        assert_eq!(v.mode, Mode::Text);
        assert_eq!(top_line(&v), "not really a png");
    }

    #[test]
    fn missing_file_reports_error() {
        let v = Viewer::new(1, PathBuf::from("/definitely/not/here.txt"), vec![], 14.0, false);
        assert!(v.error.is_some());
    }

    #[test]
    fn utf16_is_converted_for_text_mode() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("hi\nthere".encode_utf16().flat_map(|u| u.to_le_bytes()));
        let (_d, v) = viewer_for(&bytes, "u16.txt");
        assert_eq!(v.enc, Enc::Utf16Le);
        assert_eq!(v.text(), b"hi\nthere");
        assert_eq!(
            v.raw.bytes().len(),
            bytes.len(),
            "hex/binary modes still see the raw bytes"
        );
    }

    #[test]
    fn legacy_encodings_decode_lines() {
        let bytes = encoding_rs::WINDOWS_1250.encode("Příliš žluťoučký kůň").0.into_owned();
        let (_d, mut v) = viewer_for(&bytes, "cz.txt");
        assert!(v.enc.single_byte(), "invalid UTF-8 falls back to an 8-bit encoding");
        v.set_encoding(Enc::Win1250);
        assert_eq!(top_line(&v), String::from_utf8_lossy(&bytes));
        assert_eq!(v.decode(&bytes), "Příliš žluťoučký kůň");
    }

    #[test]
    fn scrolling_by_lines_pages_and_ends() {
        let (_d, mut v) = viewer_for(&numbered_lines(100), "n.txt");
        v.down(5);
        assert_eq!(top_line(&v), "line 5");
        v.end();
        assert_eq!(top_line(&v), "line 90", "End shows the last full page");
        v.down(1);
        assert_eq!(top_line(&v), "line 90", "cannot scroll past the end");
        v.up(1);
        assert_eq!(top_line(&v), "line 89");
        v.home();
        assert_eq!(top_line(&v), "line 0");
        v.up(3);
        assert_eq!(top_line(&v), "line 0");
        v.goto_fraction(0.5);
        assert!(top_line(&v).starts_with("line 4") || top_line(&v).starts_with("line 5"));
    }

    #[test]
    fn wrapped_lines_scroll_by_screen_rows() {
        let (_d, mut v) = viewer_for(b"abcdefghijklmnopqrstuvwxy\nnext\n", "w.txt");
        v.wrap = true;
        v.cols = 10;
        v.rows = 2;
        assert_eq!(v.line_rows(0), 3);
        v.down(1);
        assert_eq!((v.top, v.sub), (0, 1));
        v.down(1);
        assert_eq!((v.top, v.sub), (0, 2));
        v.down(1);
        assert_eq!((v.top, v.sub), (0, 2), "last page reached");
        v.top = 26; // "next"
        v.sub = 0;
        v.up(1);
        assert_eq!(
            (v.top, v.sub),
            (0, 2),
            "scrolling up enters the last row of the previous line"
        );
    }

    #[test]
    fn hex_mode_scrolls_by_rows() {
        let (_d, mut v) = viewer_for(&[0u8; 100], "zeros.bin");
        assert_eq!(v.mode, Mode::Hex);
        v.bpr = 16;
        v.rows = 4;
        v.end();
        assert_eq!(v.top, 48);
        v.home();
        v.down(10);
        assert_eq!(v.top, 48);
    }

    #[test]
    fn search_forward_and_backward() {
        let (_d, mut v) = viewer_for(b"foo bar foo baz foo\n", "s.txt");
        v.find_text = "foo".into();
        v.find(false);
        assert_eq!(v.last_match, Some((0, 3)));
        v.find(false);
        assert_eq!(v.last_match, Some((8, 11)));
        v.find(false);
        assert_eq!(v.last_match, Some((16, 19)));
        v.find(false);
        assert_eq!(v.last_match, Some((16, 19)), "no further match keeps the last one");
        assert!(v.status.contains("not found"));
        v.find(true);
        assert_eq!(v.last_match, Some((8, 11)));
    }

    #[test]
    fn search_case_and_hex() {
        let (_d, mut v) = viewer_for(b"foo bar\n", "s.txt");
        v.find_text = "BAR".into();
        v.find(false);
        assert_eq!(v.last_match, Some((4, 7)), "case-insensitive by default");
        v.last_match = None;
        v.find_case = true;
        v.find(false);
        assert_eq!(v.last_match, None);
        v.find_case = false;
        v.find_hex = true;
        v.find_text = "62 61 72".into();
        v.find(false);
        assert_eq!(v.last_match, Some((4, 7)));
        v.find_text = "6".into();
        v.last_match = None;
        v.find(false);
        assert!(v.status.contains("pairs"), "odd number of hex digits is rejected");
    }

    #[test]
    fn search_in_single_byte_encoding_ignores_case() {
        let bytes = encoding_rs::WINDOWS_1250.encode("Příliš žluťoučký kůň").0.into_owned();
        let (_d, mut v) = viewer_for(&bytes, "cz.txt");
        v.set_encoding(Enc::Win1250);
        v.find_text = "ŽLUŤOUČKÝ".into();
        v.find(false);
        assert_eq!(v.last_match, Some((7, 16)));
    }

    #[test]
    fn large_files_are_memory_mapped() {
        let content = numbered_lines(1_400_000);
        assert!(content.len() as u64 > SMALL_FILE);
        let (_d, mut v) = viewer_for(&content, "big.txt");
        assert!(matches!(v.raw, Data::Map(_)));
        v.end();
        assert_eq!(top_line(&v), "line 1399990");
        v.home();
        v.find_text = "line 1234567\n".into();
        v.find(false);
        let expected = String::from_utf8_lossy(&content).find("line 1234567\n").unwrap();
        assert_eq!(v.last_match.map(|m| m.0), Some(expected));
        assert_eq!(top_line(&v), "line 1234564", "match is shown with some context above");
    }

    #[test]
    fn next_and_previous_file() {
        let d = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .map(|n| {
                let p = d.path().join(n);
                std::fs::write(&p, n).unwrap();
                p
            })
            .collect();
        let mut v = Viewer::new(1, paths[1].clone(), paths.clone(), 14.0, false);
        v.sibling(1);
        assert_eq!(v.path, paths[2]);
        assert_eq!(v.text(), b"c.txt");
        v.sibling(1);
        assert_eq!(v.path, paths[2], "no wrap-around past the last file");
        v.sibling(-2);
        assert_eq!(v.path, paths[0]);
    }

    #[test]
    fn selected_text_returns_decoded_slice() {
        let (_d, mut v) = viewer_for(b"hello world\n", "a.txt");
        v.sel_anchor = Some(6);
        v.sel_head = Some(11);
        assert_eq!(v.selection_range(), Some((6, 11)));
        assert_eq!(v.selected_text().as_deref(), Some("world"));
        v.sel_head = Some(6);
        assert_eq!(v.selected_text(), None, "empty selection is ignored");
    }

    #[test]
    fn selected_text_uses_active_encoding() {
        let bytes = encoding_rs::WINDOWS_1250.encode("Příliš žluťoučký kůň").0.into_owned();
        let (_d, mut v) = viewer_for(&bytes, "cz.txt");
        v.set_encoding(Enc::Win1250);
        v.sel_anchor = Some(7);
        v.sel_head = Some(16);
        assert_eq!(v.selected_text().as_deref(), Some("žluťoučký"));
    }

    #[test]
    fn pointer_position_maps_to_text_offset() {
        let (_d, mut v) = viewer_for(b"abcd\nefgh\n", "p.txt");
        v.wrap = false;
        v.rows = 10;
        v.cols = 80;
        let r = rect(0.0, 0.0, 800.0, 200.0);
        let at = |x: f32, y: f32| point(px(x), px(y));
        assert_eq!(
            v.text_offset_from_pos(at(2.2, 0.1), r, 1.0, 1.0),
            Some(2),
            "first row uses horizontal position"
        );
        assert_eq!(
            v.text_offset_from_pos(at(1.0, 1.1), r, 1.0, 1.0),
            Some(6),
            "second row maps after newline"
        );
    }

    #[test]
    fn keys_switch_modes_scroll_and_close() {
        let (_d, mut v) = viewer_for(&numbered_lines(100), "n.txt");
        let k = |key| KeyPress {
            key,
            mods: crate::keys::Modifiers::NONE,
            text: None,
        };
        assert_eq!(v.key(&k(Key::Num3), false), ViewerKey::Handled);
        assert_eq!(v.mode, Mode::Hex);
        v.key(&k(Key::Num1), false);
        assert_eq!(v.mode, Mode::Text);
        v.key(&k(Key::ArrowDown), false);
        assert_eq!(top_line(&v), "line 1");
        v.key(&k(Key::W), false);
        assert!(v.wrap);
        v.key(&k(Key::F7), false);
        assert!(v.find_open);
        assert_eq!(
            v.key(&k(Key::Escape), true),
            ViewerKey::Handled,
            "Esc closes the find bar first"
        );
        assert!(!v.find_open);
        assert_eq!(v.key(&k(Key::Escape), false), ViewerKey::Close);
    }

    #[test]
    fn ctrl_c_copies_the_selection() {
        let (_d, mut v) = viewer_for(b"hello world\n", "a.txt");
        v.sel_anchor = Some(0);
        v.sel_head = Some(5);
        let ctrl_c = KeyPress {
            key: Key::C,
            mods: crate::keys::Modifiers::CTRL,
            text: None,
        };
        assert_eq!(v.key(&ctrl_c, false), ViewerKey::Copy("hello".into()));
        assert!(v.status.contains("5 byte"));
    }

    #[test]
    fn status_line_describes_mode() {
        let (_d, v) = viewer_for(b"abc\n", "a.txt");
        let s = v.status_text();
        assert!(s.contains("Text") && s.contains("UTF-8"), "{s}");
    }
}
