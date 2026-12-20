//! macOS parts of the file operations: APFS clones, extended attributes (Finder
//! tags and colour labels, the quarantine flag, resource forks) and the QoS
//! class of the worker threads.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// The extended attribute Gatekeeper reads: set on downloaded files.
const QUARANTINE: &CStr = c"com.apple.quarantine";

/// Create `dst` (which must not exist) as an APFS clone of `src`, as Finder
/// copies: no data is copied, and the clone gets the source's permissions,
/// timestamps and extended attributes. Fails on other file systems, across
/// volumes, and when `dst` exists; then a normal copy has to be made.
pub fn clone_file(src: &File, dst: &Path) -> io::Result<()> {
    let dst = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: a valid descriptor and a NUL-terminated path.
    let r = unsafe { libc::fclonefileat(src.as_raw_fd(), libc::AT_FDCWD, dst.as_ptr(), 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Give `dst` (a file or directory) the extended attributes of `src`, and drop
/// the ones `src` doesn't have. Goes on after an attribute that can't be set
/// (some are reserved to the system) and returns the first error.
pub fn copy_xattrs(src: &File, dst: &File) -> io::Result<()> {
    let names = list(src)?;
    let mut first_err = None;
    for old in list(dst)? {
        if !names.contains(&old) {
            // SAFETY: a valid descriptor and a NUL-terminated name.
            if unsafe { libc::fremovexattr(dst.as_raw_fd(), old.as_ptr(), 0) } != 0 {
                first_err.get_or_insert(io::Error::last_os_error());
            }
        }
    }
    for name in &names {
        if let Err(e) = get(src, name).and_then(|v| set(dst, name, &v)) {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

/// The quarantine flag of a file (a downloaded archive), if it has one.
pub fn quarantine(f: &File) -> Option<Vec<u8>> {
    get(f, QUARANTINE).ok()
}

/// Quarantine a file or directory unpacked from a quarantined archive, as
/// Archive Utility does, so Gatekeeper still checks what came from the download.
pub fn set_quarantine(f: &File, value: &[u8]) {
    let _ = set(f, QUARANTINE, value);
}

/// Run the calling thread at the "user initiated" QoS class, as Finder copies.
/// The default class lets the system put the thread's disk I/O behind other work.
pub fn set_user_initiated_qos() {
    // SAFETY: changes only the calling thread's scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
    }
}

/// Names of a file's extended attributes.
fn list(f: &File) -> io::Result<Vec<CString>> {
    loop {
        // SAFETY: a null buffer of size 0 asks for the size.
        let n = unsafe { libc::flistxattr(f.as_raw_fd(), std::ptr::null_mut(), 0, 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; n as usize];
        // SAFETY: the buffer is `buf.len()` bytes long.
        let m = unsafe { libc::flistxattr(f.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if m < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ERANGE) {
                continue; // an attribute was added meanwhile
            }
            return Err(e);
        }
        buf.truncate(m as usize);
        return Ok(buf
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|s| CString::new(s).ok())
            .collect());
    }
}

/// The value of one extended attribute.
fn get(f: &File, name: &CStr) -> io::Result<Vec<u8>> {
    loop {
        // SAFETY: a null buffer of size 0 asks for the size.
        let n = unsafe { libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u8; n as usize];
        // SAFETY: the buffer is `buf.len()` bytes long.
        let m = unsafe { libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0, 0) };
        if m < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ERANGE) {
                continue; // the value grew meanwhile
            }
            return Err(e);
        }
        buf.truncate(m as usize);
        return Ok(buf);
    }
}

fn set(f: &File, name: &CStr, value: &[u8]) -> io::Result<()> {
    // SAFETY: the value is `value.len()` bytes long.
    let r = unsafe { libc::fsetxattr(f.as_raw_fd(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn copy_xattrs_replaces_the_targets_attributes() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let (fa, fb) = (File::open(&a).unwrap(), File::open(&b).unwrap());
        set(&fa, c"com.example.tag", b"red").unwrap();
        set(&fa, c"com.example.empty", b"").unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        set(&fa, c"com.example.big", &big).unwrap();
        set(&fb, c"com.example.stale", b"old").unwrap();

        copy_xattrs(&fa, &fb).unwrap();
        let mut names = list(&fb).unwrap();
        names.sort();
        assert_eq!(names, [c"com.example.big", c"com.example.empty", c"com.example.tag"]);
        assert_eq!(get(&fb, c"com.example.tag").unwrap(), b"red");
        assert_eq!(get(&fb, c"com.example.empty").unwrap(), b"");
        assert_eq!(get(&fb, c"com.example.big").unwrap(), big);
    }

    #[test]
    fn clone_keeps_extended_attributes_and_refuses_existing_targets() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::write(&a, "data").unwrap();
        let fa = File::open(&a).unwrap();
        set(&fa, c"com.example.tag", b"blue").unwrap();
        // APFS (every Mac's system volume) clones; anything else must fail cleanly.
        if clone_file(&fa, &b).is_ok() {
            assert_eq!(fs::read_to_string(&b).unwrap(), "data");
            assert_eq!(get(&File::open(&b).unwrap(), c"com.example.tag").unwrap(), b"blue");
            assert!(clone_file(&fa, &b).is_err(), "an existing target is never replaced");
        } else {
            assert!(!b.exists());
        }
    }
}
