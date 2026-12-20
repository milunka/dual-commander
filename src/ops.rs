//! Background file operations (copy, move, delete, pack, unpack) with progress
//! reporting, cancellation and interactive questions (overwrite? error?).

use crate::notify::Notifier;
use crate::util;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

#[derive(Clone, Debug)]
pub enum OpKind {
    Copy,
    Move,
    Delete {
        trash: bool,
    },
    /// Pack sources (relative to `base`) into a zip archive at `dest`.
    Pack {
        base: PathBuf,
        move_files: bool,
    },
    /// Unpack the zip archives in `sources` into `dest`.
    Unpack {
        separate_dirs: bool,
    },
    /// Extract `inner` paths (files or dirs) from `archive` into `dest`.
    /// `strip` is the archive directory the panel shows (removed from target paths).
    Extract {
        archive: PathBuf,
        inner: Vec<String>,
        strip: String,
    },
}

#[derive(Clone, Debug)]
pub struct OpRequest {
    pub kind: OpKind,
    pub sources: Vec<PathBuf>,
    /// Target directory, target file name (single copy/move), archive path (pack).
    pub dest: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    Overwrite,
    OverwriteAll,
    OverwriteOlder,
    Skip,
    SkipAll,
    Retry,
    Cancel,
}

impl Answer {
    pub fn label(self) -> &'static str {
        match self {
            Answer::Yes => "Yes",
            Answer::Overwrite => "Overwrite",
            Answer::OverwriteAll => "Overwrite All",
            Answer::OverwriteOlder => "Overwrite All Older",
            Answer::Skip => "Skip",
            Answer::SkipAll => "Skip All",
            Answer::Retry => "Retry",
            Answer::Cancel => "Cancel",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub answers: Vec<Answer>,
}

#[derive(Default, Debug)]
pub struct Progress {
    pub title: String,
    pub current: String,
    pub target: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub file_bytes: u64,
    pub file_done: u64,
    pub total_files: u64,
    pub done_files: u64,
    pub finished: bool,
    pub cancelled: bool,
    pub errors: Vec<String>,
    pub question: Option<Question>,
    pub scanning: bool,
    /// TEMP (issue #4 benchmark): how long the worker ran.
    pub elapsed: Option<std::time::Duration>,
    /// TEMP (issue #4 benchmark): scheduling state of the worker thread (macOS).
    pub diag: String,
}

/// TEMP (issue #4 benchmark): QoS class, darwin-background state and I/O policy
/// of the calling thread and process (macOS only).
pub fn sched_diag() -> String {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn qos_class_self() -> u32;
            fn getpriority(which: i32, who: u32) -> i32;
            fn getiopolicy_np(iotype: i32, scope: i32) -> i32;
        }
        unsafe {
            format!(
                "qos=0x{:02x} bg(thread)={} bg(proc)={} iopol(thread)={} iopol(proc)={}",
                qos_class_self(),
                getpriority(3, 0),
                getpriority(4, 0),
                getiopolicy_np(0, 1),
                getiopolicy_np(0, 0)
            )
        }
    }
    #[cfg(not(target_os = "macos"))]
    String::new()
}

pub struct OpHandle {
    pub id: u64,
    pub title: String,
    pub progress: Arc<Mutex<Progress>>,
    pub cancel: Arc<AtomicBool>,
    pub answer_tx: Sender<Answer>,
    pub background: bool,
    pub started: Instant,
    pub kind: OpKind,
    /// Which panel side started it (selection gets cleared there when done).
    pub source_side: usize,
}

pub fn start(id: u64, req: OpRequest, source_side: usize, notifier: Notifier) -> OpHandle {
    let title = match &req.kind {
        OpKind::Copy => "Copy",
        OpKind::Move => "Move",
        OpKind::Delete { trash: true } => "Delete (to trash)",
        OpKind::Delete { trash: false } => "Delete",
        OpKind::Pack { .. } => "Pack",
        OpKind::Unpack { .. } => "Unpack",
        OpKind::Extract { .. } => "Extract",
    }
    .to_string();
    let progress = Arc::new(Mutex::new(Progress {
        title: title.clone(),
        scanning: true,
        ..Default::default()
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel();
    let kind = req.kind.clone();
    let mut w = Worker {
        p: progress.clone(),
        cancel: cancel.clone(),
        rx,
        notifier,
        overwrite: OverwriteMode::Ask,
        skip_errors: false,
        last_repaint: Instant::now(),
    };
    std::thread::Builder::new()
        .name("file-op".into())
        .spawn(move || {
            let t0 = Instant::now();
            let start_diag = sched_diag();
            w.run(req);
            {
                let mut p = w.p.lock().unwrap();
                p.diag = format!("start[{start_diag}] end[{}]", sched_diag());
                p.elapsed = Some(t0.elapsed());
                p.finished = true;
                p.cancelled = w.cancelled();
            }
            w.notifier.notify();
        })
        .expect("spawn worker thread");
    OpHandle {
        id,
        title,
        progress,
        cancel,
        answer_tx: tx,
        background: false,
        started: Instant::now(),
        kind,
        source_side,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OverwriteMode {
    Ask,
    All,
    SkipAll,
    Older,
}

/// Result of a single item operation.
#[derive(PartialEq, Eq)]
enum Res {
    Ok,
    Skipped,
    Abort,
}

struct Worker {
    p: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Answer>,
    notifier: Notifier,
    overwrite: OverwriteMode,
    skip_errors: bool,
    last_repaint: Instant,
}

impl Worker {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn repaint(&mut self) {
        if self.last_repaint.elapsed().as_millis() > 40 {
            self.last_repaint = Instant::now();
            self.notifier.notify();
        }
    }

    fn ask(&mut self, q: Question) -> Answer {
        self.p.lock().unwrap().question = Some(q);
        self.notifier.notify();
        let a = self.rx.recv().unwrap_or(Answer::Cancel);
        self.p.lock().unwrap().question = None;
        if a == Answer::Cancel {
            self.cancel.store(true, Ordering::Relaxed);
        }
        a
    }

    /// Report a retryable error. `Res::Ok` means "retry".
    fn error(&mut self, msg: String) -> Res {
        if self.skip_errors {
            self.p.lock().unwrap().errors.push(msg);
            return Res::Skipped;
        }
        let a = self.ask(Question {
            title: "Error".into(),
            text: msg.clone(),
            answers: vec![Answer::Retry, Answer::Skip, Answer::SkipAll, Answer::Cancel],
        });
        match a {
            Answer::Retry => Res::Ok, // caller interprets Ok from error() as "retry"
            Answer::SkipAll => {
                self.skip_errors = true;
                self.p.lock().unwrap().errors.push(msg);
                Res::Skipped
            }
            Answer::Cancel => Res::Abort,
            _ => {
                self.p.lock().unwrap().errors.push(msg);
                Res::Skipped
            }
        }
    }

    /// Report a non-retryable error: Skip / Skip all / Cancel.
    fn fail(&mut self, msg: String) -> Res {
        if self.skip_errors {
            self.p.lock().unwrap().errors.push(msg);
            return Res::Skipped;
        }
        let a = self.ask(Question {
            title: "Error".into(),
            text: msg.clone(),
            answers: vec![Answer::Skip, Answer::SkipAll, Answer::Cancel],
        });
        self.p.lock().unwrap().errors.push(msg);
        match a {
            Answer::SkipAll => {
                self.skip_errors = true;
                Res::Skipped
            }
            Answer::Cancel => Res::Abort,
            _ => Res::Skipped,
        }
    }

    fn set_current(&mut self, src: &Path, dst: Option<&Path>, size: u64) {
        let mut p = self.p.lock().unwrap();
        p.current = src.to_string_lossy().into_owned();
        p.target = dst.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        p.file_bytes = size;
        p.file_done = 0;
    }

    fn add_bytes(&mut self, n: u64) {
        {
            let mut p = self.p.lock().unwrap();
            p.done_bytes += n;
            p.file_done += n;
        }
        self.repaint();
    }

    fn file_done(&mut self) {
        self.p.lock().unwrap().done_files += 1;
        self.repaint();
    }

    fn run(&mut self, req: OpRequest) {
        match req.kind.clone() {
            OpKind::Copy | OpKind::Move => {
                let is_move = matches!(req.kind, OpKind::Move);
                self.copy_move(&req.sources, &req.dest, is_move);
            }
            OpKind::Delete { trash } => self.delete(&req.sources, trash),
            OpKind::Pack { base, move_files } => self.pack(&req.sources, &base, &req.dest, move_files),
            OpKind::Unpack { separate_dirs } => self.unpack(&req.sources, &req.dest, separate_dirs),
            OpKind::Extract { archive, inner, strip } => self.extract(&archive, &inner, &strip, &req.dest),
        }
    }

    // ---------------------------------------------------------------- scanning

    fn scan(&mut self, sources: &[PathBuf]) {
        let (mut bytes, mut files) = (0u64, 0u64);
        let mut stack: Vec<PathBuf> = sources.to_vec();
        while let Some(p) = stack.pop() {
            if self.cancelled() {
                break;
            }
            let Ok(md) = fs::symlink_metadata(&p) else { continue };
            if md.is_dir() {
                if let Ok(rd) = fs::read_dir(&p) {
                    for de in rd.flatten() {
                        stack.push(de.path());
                    }
                }
            } else {
                bytes += md.len();
                files += 1;
            }
        }
        let mut p = self.p.lock().unwrap();
        p.total_bytes = bytes;
        p.total_files = files;
        p.scanning = false;
    }

    // ---------------------------------------------------------------- copy / move

    fn copy_move(&mut self, sources: &[PathBuf], dest: &Path, is_move: bool) {
        self.scan(sources);
        // Single source and a destination that is not an existing directory => copy/rename to that name.
        let rename_to_dest = sources.len() == 1 && !dest.is_dir();
        if !rename_to_dest && !dest.exists() {
            if let Err(e) = fs::create_dir_all(dest) {
                self.p
                    .lock()
                    .unwrap()
                    .errors
                    .push(format!("Cannot create {}: {e}", dest.display()));
                return;
            }
        }
        for src in sources {
            if self.cancelled() {
                break;
            }
            let target = if rename_to_dest {
                dest.to_path_buf()
            } else {
                dest.join(src.file_name().unwrap_or_default())
            };
            if self.copy_entry(src, &target, is_move) == Res::Abort {
                break;
            }
        }
    }

    fn decide_overwrite(&mut self, src: &Path, dst: &Path) -> Res {
        let smd = fs::metadata(src).ok();
        let dmd = fs::metadata(dst).ok();
        let st = smd.as_ref().and_then(|m| m.modified().ok());
        let dt = dmd.as_ref().and_then(|m| m.modified().ok());
        match self.overwrite {
            OverwriteMode::All => return Res::Ok,
            OverwriteMode::SkipAll => return Res::Skipped,
            OverwriteMode::Older => {
                return if st > dt { Res::Ok } else { Res::Skipped };
            }
            OverwriteMode::Ask => {}
        }
        let fmt = |m: &Option<fs::Metadata>, t: Option<SystemTime>| {
            format!(
                "{} bytes, {}",
                util::format_thousands(m.as_ref().map(|m| m.len()).unwrap_or(0)),
                util::format_time(t, "%d.%m.%Y %H:%M:%S")
            )
        };
        let text = format!(
            "File already exists. Overwrite?\n\nTarget:  {}\n         {}\n\nWith:    {}\n         {}",
            dst.display(),
            fmt(&dmd, dt),
            src.display(),
            fmt(&smd, st)
        );
        let a = self.ask(Question {
            title: "Overwrite?".into(),
            text,
            answers: vec![
                Answer::Overwrite,
                Answer::OverwriteAll,
                Answer::OverwriteOlder,
                Answer::Skip,
                Answer::SkipAll,
                Answer::Cancel,
            ],
        });
        match a {
            Answer::Overwrite => Res::Ok,
            Answer::OverwriteAll => {
                self.overwrite = OverwriteMode::All;
                Res::Ok
            }
            Answer::OverwriteOlder => {
                self.overwrite = OverwriteMode::Older;
                if st > dt {
                    Res::Ok
                } else {
                    Res::Skipped
                }
            }
            Answer::SkipAll => {
                self.overwrite = OverwriteMode::SkipAll;
                Res::Skipped
            }
            Answer::Cancel => Res::Abort,
            _ => Res::Skipped,
        }
    }

    fn copy_entry(&mut self, src: &Path, dst: &Path, is_move: bool) -> Res {
        if self.cancelled() {
            return Res::Abort;
        }
        if src == dst {
            if is_move {
                return Res::Ok;
            }
            return self.fail(format!("Cannot copy a file onto itself:\n{}", src.display()));
        }
        let md = loop {
            match fs::symlink_metadata(src) {
                Ok(m) => break m,
                Err(e) => match self.error(format!("Cannot read {}: {e}", src.display())) {
                    Res::Ok => continue,
                    other => return other,
                },
            }
        };

        if md.is_dir() {
            if dst.starts_with(src) {
                return self.fail(format!("Cannot copy a directory into itself:\n{}", src.display()));
            }
            if is_move && !dst.exists() && fs::rename(src, dst).is_ok() {
                // Fast path: same file system.
                let (b, f, _) = crate::listing::dir_size(dst, &|| false);
                self.p.lock().unwrap().done_files += f;
                self.add_bytes(b);
                return Res::Ok;
            }
            loop {
                match fs::create_dir_all(dst) {
                    Ok(()) => break,
                    Err(e) => match self.error(format!("Cannot create directory {}: {e}", dst.display())) {
                        Res::Ok => continue,
                        other => return other,
                    },
                }
            }
            let children: Vec<PathBuf> = match fs::read_dir(src) {
                Ok(rd) => rd.flatten().map(|d| d.path()).collect(),
                Err(e) => return self.fail(format!("Cannot read directory {}: {e}", src.display())),
            };
            let mut all_ok = true;
            for c in children {
                let t = dst.join(c.file_name().unwrap_or_default());
                match self.copy_entry(&c, &t, is_move) {
                    Res::Ok => {}
                    Res::Skipped => all_ok = false,
                    Res::Abort => return Res::Abort,
                }
            }
            if let Ok(m) = md.modified() {
                let _ = fs::File::open(dst).and_then(|f| f.set_modified(m));
            }
            if is_move && all_ok {
                if let Err(e) = fs::remove_dir(src) {
                    return self.fail(format!("Cannot remove directory {}: {e}", src.display()));
                }
            }
            return if all_ok { Res::Ok } else { Res::Skipped };
        }

        // File or symlink
        self.set_current(src, Some(dst), md.len());
        if fs::symlink_metadata(dst).is_ok() {
            match self.decide_overwrite(src, dst) {
                Res::Ok => {}
                Res::Skipped => {
                    self.add_bytes(md.len());
                    self.file_done();
                    return Res::Skipped;
                }
                Res::Abort => return Res::Abort,
            }
            if fs::symlink_metadata(dst).map(|m| m.is_dir()).unwrap_or(false) {
                return self.fail(format!("Cannot overwrite a directory with a file:\n{}", dst.display()));
            }
        }

        if is_move {
            // Rename overwrites on Unix; on Windows remove the target first.
            if cfg!(windows) && dst.exists() {
                let _ = fs::remove_file(dst);
            }
            if fs::rename(src, dst).is_ok() {
                self.add_bytes(md.len());
                self.file_done();
                return Res::Ok;
            }
        }

        #[cfg(unix)]
        if md.file_type().is_symlink() {
            let r = (|| -> std::io::Result<()> {
                let target = fs::read_link(src)?;
                if fs::symlink_metadata(dst).is_ok() {
                    fs::remove_file(dst)?;
                }
                std::os::unix::fs::symlink(target, dst)?;
                if is_move {
                    fs::remove_file(src)?;
                }
                Ok(())
            })();
            self.file_done();
            return match r {
                Ok(()) => Res::Ok,
                Err(e) => self.fail(format!("Cannot copy link {}: {e}", src.display())),
            };
        }

        loop {
            match self.copy_file(src, dst, &md) {
                Ok(true) => break,
                Ok(false) => return Res::Abort, // cancelled
                Err(e) => match self.error(format!("Cannot copy {}\nto {}:\n{e}", src.display(), dst.display())) {
                    Res::Ok => {
                        let mut p = self.p.lock().unwrap();
                        p.done_bytes = p.done_bytes.saturating_sub(p.file_done);
                        p.file_done = 0;
                        continue;
                    }
                    other => return other,
                },
            }
        }
        self.file_done();
        if is_move {
            if let Err(e) = fs::remove_file(src) {
                return self.fail(format!("Copied, but cannot delete source {}: {e}", src.display()));
            }
        }
        Res::Ok
    }

    /// Copy file contents with progress. Ok(false) = cancelled.
    fn copy_file(&mut self, src: &Path, dst: &Path, md: &fs::Metadata) -> std::io::Result<bool> {
        let mut input = fs::File::open(src)?;
        // Make a read-only target writable before overwriting it.
        if let Ok(dmd) = fs::metadata(dst) {
            let mut perm = dmd.permissions();
            if perm.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = fs::set_permissions(dst, perm);
            }
        }
        let mut out = fs::File::create(dst)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if self.cancelled() {
                drop(out);
                let _ = fs::remove_file(dst);
                return Ok(false);
            }
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            self.add_bytes(n as u64);
        }
        if let Ok(m) = md.modified() {
            let _ = out.set_modified(m);
        }
        drop(out);
        let _ = fs::set_permissions(dst, md.permissions());
        Ok(true)
    }

    // ---------------------------------------------------------------- delete

    fn delete(&mut self, sources: &[PathBuf], trash: bool) {
        if trash {
            self.p.lock().unwrap().total_files = sources.len() as u64;
            self.p.lock().unwrap().scanning = false;
            for src in sources {
                if self.cancelled() {
                    break;
                }
                self.set_current(src, None, 0);
                match trash::delete(src) {
                    Ok(()) => self.file_done(),
                    Err(e) => {
                        let a = self.ask(Question {
                            title: "Cannot move to trash".into(),
                            text: format!("{}\n\n{e}\n\nDelete it permanently instead?", src.display()),
                            answers: vec![Answer::Yes, Answer::Skip, Answer::Cancel],
                        });
                        match a {
                            Answer::Yes => {
                                if self.delete_tree(src) == Res::Abort {
                                    break;
                                }
                            }
                            Answer::Cancel => break,
                            _ => {}
                        }
                        self.file_done();
                    }
                }
            }
            return;
        }
        self.scan(sources);
        for src in sources {
            if self.cancelled() || self.delete_tree(src) == Res::Abort {
                break;
            }
        }
    }

    fn delete_tree(&mut self, path: &Path) -> Res {
        if self.cancelled() {
            return Res::Abort;
        }
        let Ok(md) = fs::symlink_metadata(path) else {
            return Res::Ok;
        };
        if md.is_dir() {
            let children: Vec<PathBuf> = fs::read_dir(path)
                .map(|rd| rd.flatten().map(|d| d.path()).collect())
                .unwrap_or_default();
            let mut ok = true;
            for c in children {
                match self.delete_tree(&c) {
                    Res::Abort => return Res::Abort,
                    Res::Skipped => ok = false,
                    Res::Ok => {}
                }
            }
            if !ok {
                return Res::Skipped;
            }
            loop {
                match fs::remove_dir(path) {
                    Ok(()) => return Res::Ok,
                    Err(e) => match self.error(format!("Cannot delete directory {}: {e}", path.display())) {
                        Res::Ok => continue,
                        other => return other,
                    },
                }
            }
        }
        self.set_current(path, None, md.len());
        loop {
            let r = if md.file_type().is_symlink() && cfg!(windows) {
                fs::remove_dir(path).or_else(|_| fs::remove_file(path))
            } else {
                fs::remove_file(path)
            };
            match r {
                Ok(()) => break,
                Err(e) => {
                    // Read-only files on Windows: clear the flag and retry once.
                    let mut perm = md.permissions();
                    if perm.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        if fs::set_permissions(path, perm).is_ok() && fs::remove_file(path).is_ok() {
                            break;
                        }
                    }
                    match self.error(format!("Cannot delete {}: {e}", path.display())) {
                        Res::Ok => continue,
                        other => return other,
                    }
                }
            }
        }
        self.add_bytes(md.len());
        self.file_done();
        Res::Ok
    }

    // ---------------------------------------------------------------- pack (zip)

    fn pack(&mut self, sources: &[PathBuf], base: &Path, archive: &Path, move_files: bool) {
        use zip::write::SimpleFileOptions;
        self.scan(sources);
        if archive.exists() {
            let a = self.ask(Question {
                title: "Archive exists".into(),
                text: format!("{}\nalready exists. Overwrite it?", archive.display()),
                answers: vec![Answer::Overwrite, Answer::Cancel],
            });
            if a != Answer::Overwrite {
                return;
            }
        }
        let file = match fs::File::create(archive) {
            Ok(f) => f,
            Err(e) => {
                self.p
                    .lock()
                    .unwrap()
                    .errors
                    .push(format!("Cannot create {}: {e}", archive.display()));
                return;
            }
        };
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let mut files: Vec<(PathBuf, String, bool)> = Vec::new(); // (path, name in zip, is_dir)
        let mut stack: Vec<PathBuf> = sources.to_vec();
        while let Some(p) = stack.pop() {
            if p == archive {
                continue;
            }
            let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            match fs::symlink_metadata(&p) {
                Ok(md) if md.is_dir() => {
                    files.push((p.clone(), format!("{rel}/"), true));
                    if let Ok(rd) = fs::read_dir(&p) {
                        let mut kids: Vec<PathBuf> = rd.flatten().map(|d| d.path()).collect();
                        kids.sort();
                        kids.reverse();
                        stack.extend(kids);
                    }
                }
                Ok(_) => files.push((p.clone(), rel, false)),
                Err(e) => self.p.lock().unwrap().errors.push(format!("{}: {e}", p.display())),
            }
        }
        let mut buf = vec![0u8; 1 << 20];
        for (path, name, is_dir) in &files {
            if self.cancelled() {
                break;
            }
            let md = fs::metadata(path).ok();
            let mut opts = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .large_file(md.as_ref().map(|m| m.len() >= u32::MAX as u64).unwrap_or(false));
            if let Some(t) = md.as_ref().and_then(|m| m.modified().ok()).and_then(to_zip_time) {
                opts = opts.last_modified_time(t);
            }
            #[cfg(unix)]
            if let Some(m) = &md {
                use std::os::unix::fs::PermissionsExt;
                opts = opts.unix_permissions(m.permissions().mode() & 0o7777);
            }
            if *is_dir {
                if let Err(e) = zip.add_directory(name.clone(), opts) {
                    self.p.lock().unwrap().errors.push(format!("{name}: {e}"));
                }
                continue;
            }
            self.set_current(path, Some(archive), md.as_ref().map(|m| m.len()).unwrap_or(0));
            let r = (|| -> Result<bool, String> {
                zip.start_file(name.clone(), opts).map_err(|e| e.to_string())?;
                let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
                loop {
                    if self.cancelled() {
                        return Ok(false);
                    }
                    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    zip.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    self.add_bytes(n as u64);
                }
                Ok(true)
            })();
            match r {
                Ok(true) => self.file_done(),
                Ok(false) => break,
                Err(e) => self.p.lock().unwrap().errors.push(format!("{}: {e}", path.display())),
            }
        }
        if let Err(e) = zip.finish() {
            self.p
                .lock()
                .unwrap()
                .errors
                .push(format!("Cannot finish archive: {e}"));
            return;
        }
        if self.cancelled() {
            let _ = fs::remove_file(archive);
            return;
        }
        if move_files && self.p.lock().unwrap().errors.is_empty() {
            for s in sources {
                self.delete_tree(s);
            }
        }
    }

    // ---------------------------------------------------------------- unpack / extract

    fn unpack(&mut self, archives: &[PathBuf], dest: &Path, separate_dirs: bool) {
        for a in archives {
            if self.cancelled() {
                break;
            }
            let target = if separate_dirs {
                dest.join(util::split_ext(&util::file_name_string(a)).0)
            } else {
                dest.to_path_buf()
            };
            self.extract_zip(a, &target, &|name: &str| Some(name.to_string()));
        }
    }

    fn extract(&mut self, archive: &Path, inner: &[String], strip: &str, dest: &Path) {
        let prefix = if strip.is_empty() {
            String::new()
        } else {
            format!("{strip}/")
        };
        let wanted: Vec<String> = inner.to_vec();
        let filter = move |name: &str| -> Option<String> {
            let hit = wanted.iter().any(|w| name == w || name.starts_with(&format!("{w}/")));
            if !hit {
                return None;
            }
            Some(name.strip_prefix(&prefix).unwrap_or(name).to_string())
        };
        self.extract_zip(archive, dest, &filter);
    }

    /// Extract the entries of `archive` for which `map` returns a relative target path.
    fn extract_zip(&mut self, archive: &Path, dest: &Path, map: &dyn Fn(&str) -> Option<String>) {
        let f = match fs::File::open(archive) {
            Ok(f) => f,
            Err(e) => {
                self.p
                    .lock()
                    .unwrap()
                    .errors
                    .push(format!("{}: {e}", archive.display()));
                return;
            }
        };
        let mut zip = match zip::ZipArchive::new(std::io::BufReader::new(f)) {
            Ok(z) => z,
            Err(e) => {
                self.p
                    .lock()
                    .unwrap()
                    .errors
                    .push(format!("{}: {e}", archive.display()));
                return;
            }
        };
        // Plan
        let mut plan: Vec<(usize, PathBuf, bool, u64)> = Vec::new();
        for i in 0..zip.len() {
            let Ok(file) = zip.by_index(i) else { continue };
            let Ok(name) = file.name() else { continue };
            let name = name.replace('\\', "/").trim_matches('/').to_string();
            if name.is_empty() || name.split('/').any(|c| c == "..") {
                continue;
            }
            let Some(rel) = map(&name) else { continue };
            if rel.is_empty() || Path::new(&rel).is_absolute() || rel.split('/').any(|c| c == "..") {
                continue;
            }
            plan.push((i, dest.join(&rel), file.is_dir(), file.size()));
        }
        {
            let mut p = self.p.lock().unwrap();
            p.total_bytes += plan.iter().map(|x| x.3).sum::<u64>();
            p.total_files += plan.iter().filter(|x| !x.2).count() as u64;
            p.scanning = false;
        }
        let mut buf = vec![0u8; 1 << 20];
        for (i, target, is_dir, size) in plan {
            if self.cancelled() {
                break;
            }
            if is_dir {
                if let Err(e) = fs::create_dir_all(&target) {
                    self.p.lock().unwrap().errors.push(format!("{}: {e}", target.display()));
                }
                continue;
            }
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            self.set_current(
                &PathBuf::from(format!("{} [{}]", archive.display(), i)),
                Some(&target),
                size,
            );
            if target.exists() {
                match self.decide_overwrite_zip(&target) {
                    Res::Ok => {}
                    Res::Skipped => {
                        self.add_bytes(size);
                        self.file_done();
                        continue;
                    }
                    Res::Abort => break,
                }
            }
            let r = (|| -> Result<bool, String> {
                let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
                let mtime = crate::listing::zip_time(file.last_modified());
                let mode = file.unix_mode();
                let mut out = fs::File::create(&target).map_err(|e| e.to_string())?;
                loop {
                    if self.cancelled() {
                        drop(out);
                        let _ = fs::remove_file(&target);
                        return Ok(false);
                    }
                    let n = file.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    self.add_bytes(n as u64);
                }
                if let Some(t) = mtime {
                    let _ = out.set_modified(t);
                }
                #[cfg(unix)]
                if let Some(m) = mode {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(m & 0o7777));
                }
                #[cfg(not(unix))]
                let _ = mode;
                Ok(true)
            })();
            match r {
                Ok(true) => self.file_done(),
                Ok(false) => break,
                Err(e) => self.p.lock().unwrap().errors.push(format!("{}: {e}", target.display())),
            }
        }
    }

    fn decide_overwrite_zip(&mut self, dst: &Path) -> Res {
        match self.overwrite {
            OverwriteMode::All | OverwriteMode::Older => return Res::Ok,
            OverwriteMode::SkipAll => return Res::Skipped,
            OverwriteMode::Ask => {}
        }
        let a = self.ask(Question {
            title: "Overwrite?".into(),
            text: format!("File already exists. Overwrite?\n\n{}", dst.display()),
            answers: vec![
                Answer::Overwrite,
                Answer::OverwriteAll,
                Answer::Skip,
                Answer::SkipAll,
                Answer::Cancel,
            ],
        });
        match a {
            Answer::Overwrite => Res::Ok,
            Answer::OverwriteAll => {
                self.overwrite = OverwriteMode::All;
                Res::Ok
            }
            Answer::SkipAll => {
                self.overwrite = OverwriteMode::SkipAll;
                Res::Skipped
            }
            Answer::Cancel => Res::Abort,
            _ => Res::Skipped,
        }
    }
}

fn to_zip_time(t: SystemTime) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let dt: chrono::DateTime<chrono::Local> = t.into();
    zip::DateTime::from_date_and_time(
        dt.year().clamp(1980, 2107) as u16,
        dt.month() as u8,
        dt.day() as u8,
        dt.hour() as u8,
        dt.minute() as u8,
        dt.second() as u8,
    )
    .ok()
}

/// Extract a single archive entry to a temporary file (for viewing/editing). Blocking.
pub fn extract_to_temp(archive: &Path, inner: &str) -> Result<PathBuf, String> {
    let f = fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join(format!("dual-commander-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = file.name().map_err(|e| e.to_string())?.replace('\\', "/");
        if name.trim_matches('/') != inner {
            continue;
        }
        let fname = inner.rsplit('/').next().unwrap_or(inner);
        let target = dir.join(fname);
        let mut out = fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
        return Ok(target);
    }
    Err(format!("{inner} not found in archive"))
}

/// Remove the temp directory used by [`extract_to_temp`].
pub fn cleanup_temp() {
    let dir = std::env::temp_dir().join(format!("dual-commander-{}", std::process::id()));
    let _ = fs::remove_dir_all(dir);
}
