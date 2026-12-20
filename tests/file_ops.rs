//! Background file operations: copy, move, delete, pack, unpack, extract,
//! including the interactive overwrite / error questions.

mod common;

use common::*;
use dual_commander::notify::Notifier;
use dual_commander::ops::{self, Answer, OpKind, OpRequest, Question};
use std::fs;
use std::path::{Path, PathBuf};

struct Outcome {
    errors: Vec<String>,
    cancelled: bool,
    questions: Vec<Question>,
}

/// Run an operation to completion, answering every question with `answer`.
fn run(req: OpRequest, mut answer: impl FnMut(&Question) -> Answer) -> Outcome {
    let h = ops::start(1, req, 0, Notifier::noop());
    let mut questions = Vec::new();
    let start = std::time::Instant::now();
    loop {
        let (finished, q) = {
            let p = h.progress.lock().unwrap();
            (p.finished, p.question.clone())
        };
        if finished {
            break;
        }
        if let Some(q) = q {
            let a = answer(&q);
            questions.push(q);
            h.answer_tx.send(a).unwrap();
            // wait until the worker has taken the answer
            wait_until(20, "worker to take the answer", || {
                let p = h.progress.lock().unwrap();
                p.question.is_none() || p.finished
            });
        }
        assert!(start.elapsed().as_secs() < 30, "operation timed out");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let p = h.progress.lock().unwrap();
    Outcome {
        errors: p.errors.clone(),
        cancelled: p.cancelled,
        questions,
    }
}

fn no_questions(q: &Question) -> Answer {
    panic!("unexpected question: {} / {}", q.title, q.text)
}

fn req(kind: OpKind, sources: Vec<PathBuf>, dest: &Path) -> OpRequest {
    OpRequest {
        kind,
        sources,
        dest: dest.to_path_buf(),
    }
}

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dst = t.path().join("dst");
    tree(&src, &[("a.txt", "hello"), ("dir/x.txt", "x"), ("dir/sub/y.txt", "yy")]);
    fs::create_dir_all(&dst).unwrap();
    (t, src, dst)
}

#[test]
fn copy_file_into_directory_preserves_content_and_mtime() {
    let (_t, src, dst) = setup();
    let a = src.join("a.txt");
    let mtime = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let o = run(req(OpKind::Copy, vec![a.clone()], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(read(&dst.join("a.txt")), "hello");
    assert!(a.exists(), "copy keeps the source");
    let copied = fs::metadata(dst.join("a.txt")).unwrap().modified().unwrap();
    assert_eq!(copied, mtime, "modification time is preserved");
}

#[test]
fn copy_directory_recursively() {
    let (_t, src, dst) = setup();
    let o = run(req(OpKind::Copy, vec![src.join("dir")], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(read(&dst.join("dir/x.txt")), "x");
    assert_eq!(read(&dst.join("dir/sub/y.txt")), "yy");
}

#[test]
fn copy_single_file_to_new_name() {
    let (_t, src, dst) = setup();
    let target = dst.join("renamed.txt");
    run(req(OpKind::Copy, vec![src.join("a.txt")], &target), no_questions);
    assert_eq!(read(&target), "hello");
    assert_eq!(ls(&dst), ["renamed.txt"]);
}

#[test]
fn copy_multiple_into_missing_directory_creates_it() {
    let (_t, src, dst) = setup();
    let target = dst.join("new/deeper");
    let o = run(
        req(OpKind::Copy, vec![src.join("a.txt"), src.join("dir")], &target),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(ls(&target), ["a.txt", "dir"]);
}

#[test]
fn move_files_and_directories() {
    let (_t, src, dst) = setup();
    let o = run(
        req(OpKind::Move, vec![src.join("a.txt"), src.join("dir")], &dst),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(ls(&dst), ["a.txt", "dir"]);
    assert_eq!(read(&dst.join("dir/sub/y.txt")), "yy");
    assert!(ls(&src).is_empty(), "sources are gone after a move");
}

#[test]
fn move_directory_merges_into_existing_target() {
    let (_t, src, dst) = setup();
    write(&dst, "dir/existing.txt", "keep");
    let o = run(req(OpKind::Move, vec![src.join("dir")], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(ls(&dst.join("dir")), ["existing.txt", "sub", "x.txt"]);
    assert!(!src.join("dir").exists());
}

#[test]
fn overwrite_question_skip_keeps_target() {
    let (_t, src, dst) = setup();
    write(&dst, "a.txt", "old");
    let o = run(req(OpKind::Copy, vec![src.join("a.txt")], &dst), |_| Answer::Skip);
    assert_eq!(o.questions.len(), 1);
    assert_eq!(o.questions[0].title, "Overwrite?");
    assert!(o.questions[0].answers.contains(&Answer::OverwriteAll));
    assert_eq!(read(&dst.join("a.txt")), "old");
    assert!(!o.cancelled);
}

#[test]
fn overwrite_question_overwrite_replaces_target() {
    let (_t, src, dst) = setup();
    write(&dst, "a.txt", "old");
    run(req(OpKind::Copy, vec![src.join("a.txt")], &dst), |_| Answer::Overwrite);
    assert_eq!(read(&dst.join("a.txt")), "hello");
}

#[test]
fn overwrite_all_asks_only_once() {
    let (_t, src, dst) = setup();
    write(&dst, "dir/x.txt", "old x");
    write(&dst, "dir/sub/y.txt", "old y");
    let o = run(req(OpKind::Copy, vec![src.join("dir")], &dst), |_| Answer::OverwriteAll);
    assert_eq!(o.questions.len(), 1);
    assert_eq!(read(&dst.join("dir/x.txt")), "x");
    assert_eq!(read(&dst.join("dir/sub/y.txt")), "yy");
}

#[test]
fn cancel_from_question_cancels_operation() {
    let (_t, src, dst) = setup();
    write(&dst, "a.txt", "old");
    let o = run(
        req(OpKind::Copy, vec![src.join("a.txt"), src.join("dir")], &dst),
        |_| Answer::Cancel,
    );
    assert!(o.cancelled);
    assert_eq!(read(&dst.join("a.txt")), "old");
    assert!(!dst.join("dir").exists(), "nothing after the cancelled item is copied");
}

#[test]
fn copying_directory_into_itself_is_an_error() {
    let (_t, src, _dst) = setup();
    let dir = src.join("dir");
    let o = run(req(OpKind::Copy, vec![dir.clone()], &dir.join("sub")), |_| Answer::Skip);
    assert_eq!(o.questions.len(), 1);
    assert_eq!(o.questions[0].title, "Error");
    assert!(o.questions[0].text.contains("into itself"));
    assert!(!o.errors.is_empty());
    assert!(!dir.join("sub/dir").exists());
}

#[test]
fn copy_onto_itself_is_rejected() {
    let (_t, src, _dst) = setup();
    let a = src.join("a.txt");
    let o = run(req(OpKind::Copy, vec![a.clone()], &a), |_| Answer::Skip);
    assert!(o.questions[0].text.contains("onto itself"));
    assert_eq!(read(&a), "hello");
}

#[test]
fn delete_permanently_removes_trees() {
    let (_t, src, _dst) = setup();
    let o = run(
        req(
            OpKind::Delete { trash: false },
            vec![src.join("dir"), src.join("a.txt")],
            Path::new(""),
        ),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert!(ls(&src).is_empty());
}

#[cfg(unix)]
#[test]
fn delete_removes_symlink_not_target() {
    let (_t, src, dst) = setup();
    let link = dst.join("link");
    std::os::unix::fs::symlink(src.join("dir"), &link).unwrap();
    run(
        req(OpKind::Delete { trash: false }, vec![link.clone()], Path::new("")),
        no_questions,
    );
    assert!(fs::symlink_metadata(&link).is_err());
    assert!(src.join("dir/x.txt").exists(), "the link target must survive");
}

#[cfg(unix)]
#[test]
fn copy_preserves_permissions_and_symlinks() {
    use std::os::unix::fs::PermissionsExt;
    let (_t, src, dst) = setup();
    let script = write(&src, "run.sh", "#!/bin/sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
    std::os::unix::fs::symlink("a.txt", src.join("lnk")).unwrap();
    run(req(OpKind::Copy, vec![script, src.join("lnk")], &dst), no_questions);
    assert_eq!(
        fs::metadata(dst.join("run.sh")).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(fs::read_link(dst.join("lnk")).unwrap(), PathBuf::from("a.txt"));
}

#[test]
fn pack_and_unpack_roundtrip() {
    let (t, src, dst) = setup();
    let zip = t.path().join("out.zip");
    let o = run(
        req(
            OpKind::Pack {
                base: src.clone(),
                move_files: false,
            },
            vec![src.join("a.txt"), src.join("dir")],
            &zip,
        ),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert!(zip.is_file());
    assert!(src.join("a.txt").exists(), "pack without move keeps the originals");

    let o = run(
        req(OpKind::Unpack { separate_dirs: false }, vec![zip.clone()], &dst),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(read(&dst.join("a.txt")), "hello");
    assert_eq!(read(&dst.join("dir/sub/y.txt")), "yy");

    let other = t.path().join("other");
    run(
        req(OpKind::Unpack { separate_dirs: true }, vec![zip], &other),
        no_questions,
    );
    assert_eq!(
        read(&other.join("out/dir/x.txt")),
        "x",
        "separate_dirs unpacks into <archive name>/"
    );
}

#[test]
fn pack_and_move_deletes_originals() {
    let (t, src, _dst) = setup();
    let zip = t.path().join("moved.zip");
    run(
        req(
            OpKind::Pack {
                base: src.clone(),
                move_files: true,
            },
            vec![src.join("dir")],
            &zip,
        ),
        no_questions,
    );
    assert!(!src.join("dir").exists());
    let ix = dual_commander::listing::read_archive_index(&zip).unwrap();
    assert!(ix.items.iter().any(|i| i.path == "dir/sub/y.txt"));
}

#[test]
fn pack_over_existing_archive_asks() {
    let (t, src, _dst) = setup();
    let zip = t.path().join("exists.zip");
    fs::write(&zip, "not a zip").unwrap();
    let o = run(
        req(
            OpKind::Pack {
                base: src.clone(),
                move_files: false,
            },
            vec![src.join("a.txt")],
            &zip,
        ),
        |_| Answer::Cancel,
    );
    assert_eq!(o.questions[0].title, "Archive exists");
    assert_eq!(read(&zip), "not a zip");
}

#[test]
fn extract_subset_strips_panel_directory() {
    let (t, _src, dst) = setup();
    let zip = t.path().join("t.zip");
    make_zip(&zip, &[("a.txt", "1"), ("dir/b.txt", "2"), ("dir/sub/c.txt", "3")]);
    let kind = OpKind::Extract {
        archive: zip,
        inner: vec!["dir/sub".into()],
        strip: "dir".into(),
    };
    let o = run(req(kind, vec![], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(read(&dst.join("sub/c.txt")), "3");
    assert_eq!(ls(&dst), ["sub"], "only the selected entry is extracted");
}

#[test]
fn unpack_never_writes_outside_target() {
    let (t, _src, dst) = setup();
    let zip = t.path().join("evil.zip");
    make_zip(&zip, &[("../escaped.txt", "x"), ("ok.txt", "y")]);
    run(
        req(OpKind::Unpack { separate_dirs: false }, vec![zip], &dst),
        no_questions,
    );
    assert!(!t.path().join("escaped.txt").exists());
    assert_eq!(ls(&dst), ["ok.txt"]);
}

#[test]
fn extract_single_file_to_temp() {
    let t = tempfile::tempdir().unwrap();
    let zip = t.path().join("t.zip");
    make_zip(&zip, &[("dir/note.txt", "inside")]);
    let p = ops::extract_to_temp(&zip, "dir/note.txt").unwrap();
    assert_eq!(read(&p), "inside");
    assert!(ops::extract_to_temp(&zip, "missing.txt").is_err());
}

#[test]
fn copy_keeps_read_only_files_read_only_and_can_overwrite_them() {
    let (_t, src, dst) = setup();
    let a = src.join("a.txt");
    let mut perm = fs::metadata(&a).unwrap().permissions();
    perm.set_readonly(true);
    fs::set_permissions(&a, perm).unwrap();
    let o = run(req(OpKind::Copy, vec![a.clone()], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    let copy = dst.join("a.txt");
    assert!(fs::metadata(&copy).unwrap().permissions().readonly());
    assert_eq!(read(&copy), "hello");

    // Over the read-only copy (a new source with other content).
    let b = write(&src, "b/a.txt", "newer");
    let o = run(req(OpKind::Copy, vec![b], &dst), |_| Answer::Overwrite);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    assert_eq!(read(&copy), "newer");

    // Leave nothing read-only behind (Windows can't delete it).
    for p in [&a, &copy] {
        let mut perm = fs::metadata(p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(p, perm).unwrap();
    }
}

#[test]
fn copying_many_small_files_keeps_every_byte() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("many");
    let mut expected = Vec::new();
    for i in 0..300 {
        let content = format!("file {i} ").repeat(1 + i % 50);
        write(&src, &format!("d{}/f{i}.txt", i % 7), &content);
        expected.push((format!("d{}/f{i}.txt", i % 7), content));
    }
    let dst = t.path().join("dst");
    fs::create_dir_all(&dst).unwrap();
    let o = run(req(OpKind::Copy, vec![src], &dst), no_questions);
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    for (rel, content) in expected {
        assert_eq!(read(&dst.join("many").join(rel)), content);
    }
}

#[cfg(unix)]
#[test]
fn unpack_restores_permissions_and_times() {
    use std::os::unix::fs::PermissionsExt;
    let (t, src, dst) = setup();
    let script = write(&src, "bin/run.sh", "#!/bin/sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
    // Zip times have a two-second resolution.
    let mtime = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&script)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let zip = t.path().join("p.zip");
    let kind = OpKind::Pack {
        base: src.clone(),
        move_files: false,
    };
    run(req(kind, vec![src.join("bin")], &zip), no_questions);
    let o = run(
        req(OpKind::Unpack { separate_dirs: false }, vec![zip], &dst),
        no_questions,
    );
    assert!(o.errors.is_empty(), "{:?}", o.errors);
    let md = fs::metadata(dst.join("bin/run.sh")).unwrap();
    assert_eq!(md.permissions().mode() & 0o777, 0o750);
    assert_eq!(md.modified().unwrap(), mtime);
}

/// macOS: extended attributes (Finder tags and labels, the quarantine flag).
/// Checked with the system's `xattr` tool, independently of the app's code.
#[cfg(target_os = "macos")]
mod macos_xattrs {
    use super::*;
    use std::process::Command;

    const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";
    const FINDER_INFO: &str = "com.apple.FinderInfo";
    const QUARANTINE: &str = "com.apple.quarantine";
    /// A binary plist with the tag "Red" (colour 6), as Finder writes it.
    const RED_TAG: &str =
        "62706C6973743030A101555265640A36080A0000000000000101000000000000000200000000000000000000000000000010";
    /// Finder info with the red colour label.
    const RED_LABEL: &str = "0000000000000000000C00000000000000000000000000000000000000000000";
    const DOWNLOADED: &str = "0083;65f0a2b1;Safari;";

    fn xattr(args: &[&str], path: &Path) -> Option<String> {
        let out = Command::new("xattr").args(args).arg(path).output().expect("run xattr");
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn set_hex(path: &Path, name: &str, hex: &str) {
        assert!(
            xattr(&["-wx", name, hex], path).is_some(),
            "xattr -wx {name} {}",
            path.display()
        );
    }

    fn set(path: &Path, name: &str, value: &str) {
        assert!(
            xattr(&["-w", name, value], path).is_some(),
            "xattr -w {name} {}",
            path.display()
        );
    }

    /// The attribute's value (in hex), if the file has it.
    fn get(path: &Path, name: &str) -> Option<String> {
        xattr(&["-px", name], path)
    }

    /// Give `path` a Finder tag, a colour label, the quarantine flag and an attribute of our own.
    fn decorate(path: &Path) {
        set_hex(path, TAGS, RED_TAG);
        set_hex(path, FINDER_INFO, RED_LABEL);
        set(path, QUARANTINE, DOWNLOADED);
        set(path, "com.example.note", "kept");
    }

    fn assert_same_attrs(src: &Path, dst: &Path) {
        for name in [TAGS, FINDER_INFO, QUARANTINE, "com.example.note"] {
            let want = get(src, name);
            assert!(want.is_some(), "{} has {name}", src.display());
            assert_eq!(get(dst, name), want, "{name} of {}", dst.display());
        }
    }

    #[test]
    fn copy_keeps_extended_attributes_of_files_and_directories() {
        let (_t, src, dst) = setup();
        decorate(&src.join("a.txt"));
        decorate(&src.join("dir"));
        decorate(&src.join("dir/sub/y.txt"));
        let o = run(
            req(OpKind::Copy, vec![src.join("a.txt"), src.join("dir")], &dst),
            no_questions,
        );
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_same_attrs(&src.join("a.txt"), &dst.join("a.txt"));
        assert_same_attrs(&src.join("dir"), &dst.join("dir"));
        assert_same_attrs(&src.join("dir/sub/y.txt"), &dst.join("dir/sub/y.txt"));
        assert_eq!(read(&dst.join("dir/sub/y.txt")), "yy");
    }

    #[test]
    fn overwriting_gives_the_target_the_sources_attributes() {
        let (_t, src, dst) = setup();
        decorate(&src.join("a.txt"));
        let old = write(&dst, "a.txt", "old content");
        set(&old, "com.example.stale", "from the old file");
        let o = run(req(OpKind::Copy, vec![src.join("a.txt")], &dst), |_| Answer::Overwrite);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(read(&old), "hello");
        assert_same_attrs(&src.join("a.txt"), &old);
        assert_eq!(
            get(&old, "com.example.stale"),
            None,
            "the old file's attributes are gone"
        );
    }

    #[test]
    fn move_keeps_extended_attributes() {
        let (_t, src, dst) = setup();
        decorate(&src.join("a.txt"));
        let before = get(&src.join("a.txt"), TAGS);
        let o = run(req(OpKind::Move, vec![src.join("a.txt")], &dst), no_questions);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        assert_eq!(get(&dst.join("a.txt"), TAGS), before);
        assert!(get(&dst.join("a.txt"), QUARANTINE).is_some());
    }

    #[test]
    fn files_unpacked_from_a_quarantined_archive_are_quarantined() {
        let (t, _src, dst) = setup();
        let zip = t.path().join("download.zip");
        make_zip(&zip, &[("top.txt", "1"), ("App.app/Contents/MacOS/run", "2")]);
        set(&zip, QUARANTINE, DOWNLOADED);
        let flag = get(&zip, QUARANTINE).expect("the archive is quarantined");

        let o = run(
            req(OpKind::Unpack { separate_dirs: true }, vec![zip.clone()], &dst),
            no_questions,
        );
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        let out = dst.join("download");
        for rel in [
            "",
            "top.txt",
            "App.app",
            "App.app/Contents/MacOS",
            "App.app/Contents/MacOS/run",
        ] {
            assert_eq!(
                get(&out.join(rel), QUARANTINE).as_ref(),
                Some(&flag),
                "{rel:?} is quarantined"
            );
        }
        assert_eq!(
            get(&dst, QUARANTINE),
            None,
            "the existing target directory is left alone"
        );

        let tmp = ops::extract_to_temp(&zip, "top.txt").unwrap();
        assert_eq!(
            get(&tmp, QUARANTINE).as_ref(),
            Some(&flag),
            "files opened from the archive too"
        );

        // An archive that wasn't downloaded quarantines nothing.
        let local = t.path().join("local.zip");
        make_zip(&local, &[("plain.txt", "3")]);
        run(
            req(OpKind::Unpack { separate_dirs: false }, vec![local], &dst),
            no_questions,
        );
        assert_eq!(get(&dst.join("plain.txt"), QUARANTINE), None);
    }
}
