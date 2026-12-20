//! Temporary benchmark for issue #4: copy / pack / unpack thousands of small files.
//! Usage: cargo run --release --example bench_ops -- <work dir on a real disk> [files]
use dual_commander::notify::Notifier;
use dual_commander::ops::{self, OpKind, OpRequest};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn run(kind: OpKind, sources: Vec<PathBuf>, dest: PathBuf) -> f64 {
    let t = Instant::now();
    let h = ops::start(1, OpRequest { kind, sources, dest }, 0, Notifier::noop());
    loop {
        {
            let p = h.progress.lock().unwrap();
            if p.finished {
                assert!(p.errors.is_empty(), "{:?}", p.errors);
                break;
            }
            assert!(p.question.is_none(), "{:?}", p.question);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    t.elapsed().as_secs_f64()
}

fn sh(cmd: &str, dir: &Path) -> f64 {
    let t = Instant::now();
    match std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .status()
    {
        Ok(st) if st.success() => {}
        _ => return f64::NAN,
    }
    t.elapsed().as_secs_f64()
}

fn files_of(src: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for d in fs::read_dir(src).unwrap().flatten() {
        for f in fs::read_dir(d.path()).unwrap().flatten() {
            v.push(f.path());
        }
    }
    v.sort();
    v
}

/// Copy every file with `f(src, dst)`, creating the directories first.
fn each(src: &Path, dst: &Path, files: &[PathBuf], mut f: impl FnMut(&Path, &Path)) -> f64 {
    let t = Instant::now();
    for s in files {
        let rel = s.strip_prefix(src).unwrap();
        let d = dst.join(rel);
        if let Some(p) = d.parent() {
            if !p.exists() {
                fs::create_dir_all(p).unwrap();
            }
        }
        f(s, &d);
    }
    t.elapsed().as_secs_f64()
}

#[derive(Clone, Copy)]
enum PackTo {
    File,
    Memory,
    Stream,
}

/// Same steps as `Worker::pack`, with a choice of writer and compression.
fn pack(work: &Path, files: &[PathBuf], to: PackTo, level: Option<i64>) -> f64 {
    use zip::write::SimpleFileOptions;
    fn add<W: Write + std::io::Seek>(
        z: &mut zip::ZipWriter<W>,
        work: &Path,
        files: &[PathBuf],
        level: Option<i64>,
        buf: &mut [u8],
    ) {
        for p in files {
            let md = fs::metadata(p).unwrap();
            let opts = match level {
                Some(l) => SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .compression_level(Some(l)),
                None => SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            }
            .large_file(md.len() >= u32::MAX as u64);
            let name = p.strip_prefix(work).unwrap().to_string_lossy().replace('\\', "/");
            z.start_file(name, opts).unwrap();
            let mut f = fs::File::open(p).unwrap();
            loop {
                let n = f.read(buf).unwrap();
                if n == 0 {
                    break;
                }
                z.write_all(&buf[..n]).unwrap();
            }
        }
    }
    let t = Instant::now();
    let out = work.join("p.zip");
    let mut buf = vec![0u8; 1 << 20];
    match to {
        PackTo::File => {
            let mut z = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(&out).unwrap()));
            add(&mut z, work, files, level, &mut buf);
            z.finish().unwrap();
        }
        PackTo::Memory => {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            add(&mut z, work, files, level, &mut buf);
            fs::write(&out, z.finish().unwrap().into_inner()).unwrap();
        }
        PackTo::Stream => {
            let mut z = zip::ZipWriter::new_stream(std::io::BufWriter::new(fs::File::create(&out).unwrap()));
            add(&mut z, work, files, level, &mut buf);
            z.finish().unwrap();
        }
    }
    let secs = t.elapsed().as_secs_f64();
    fs::remove_file(&out).unwrap();
    secs
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let work = PathBuf::from(&args[1]);
    let n: usize = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(3000);
    let _ = fs::remove_dir_all(&work);
    let src = work.join("src");
    for i in 0..n {
        let d = src.join(format!("d{}", i / 100));
        fs::create_dir_all(&d).unwrap();
        let body = format!("file {i} ").repeat(50 + i % 300);
        fs::write(d.join(format!("f{i}.txt")), body).unwrap();
    }
    if args.get(3).map(String::as_str) == Some("make") {
        return;
    }
    if args.get(3).map(String::as_str) == Some("quick") {
        let n = n as f64;
        let c = run(OpKind::Copy, vec![src.clone()], work.join("app_copy"));
        let p = run(
            OpKind::Pack {
                base: work.clone(),
                move_files: false,
            },
            vec![src.clone()],
            work.join("a.zip"),
        );
        println!(
            "quick: copy {c:7.3}s ({:6.1} ms/file)  pack {p:7.3}s ({:6.1} ms/file)  [{}]",
            c * 1e3 / n,
            p * 1e3 / n,
            ops::sched_diag()
        );
        let _ = fs::remove_dir_all(&work);
        return;
    }
    let files = files_of(&src);
    let _ = sh("sync", &work);
    println!("{n} files, {} OS", std::env::consts::OS);

    let r = |name: &str, secs: f64| println!("{name:<44} {secs:7.3}s  {:6.1} us/file", secs * 1e6 / n as f64);

    // --- the app's file operations
    r(
        "app copy (ops worker)",
        run(OpKind::Copy, vec![src.clone()], work.join("app_copy")),
    );
    r(
        "app pack (ops worker, deflate)",
        run(
            OpKind::Pack {
                base: work.clone(),
                move_files: false,
            },
            vec![src.clone()],
            work.join("a.zip"),
        ),
    );
    r(
        "app unpack (ops worker)",
        run(
            OpKind::Unpack { separate_dirs: false },
            vec![work.join("a.zip")],
            work.join("app_unz"),
        ),
    );
    r(
        "app move (same fs)",
        run(OpKind::Move, vec![work.join("app_copy")], work.join("app_moved")),
    );
    r(
        "app delete",
        run(
            OpKind::Delete { trash: false },
            vec![work.join("app_moved")],
            PathBuf::new(),
        ),
    );

    // --- pieces of the per-file work
    let t = Instant::now();
    for _ in 0..n {
        let mut b = vec![0u8; 1 << 20];
        b[0] = 1;
        std::hint::black_box(&b);
    }
    r("  1 MiB zeroed buffer alloc+free", t.elapsed().as_secs_f64());
    let t = Instant::now();
    for f in &files {
        let _ = fs::symlink_metadata(f);
    }
    r("  lstat", t.elapsed().as_secs_f64());
    let t = Instant::now();
    for f in &files {
        let _ = fs::symlink_metadata(f.with_extension("nope"));
    }
    r("  lstat (missing file)", t.elapsed().as_secs_f64());

    // --- copy variants
    r(
        "replica of ops::copy_file (1 MiB buf/file)",
        each(&src, &work.join("v1"), &files, |s, d| {
            let md = fs::symlink_metadata(s).unwrap();
            let _ = fs::symlink_metadata(d);
            let mut input = fs::File::open(s).unwrap();
            let _ = fs::metadata(d);
            let mut out = fs::File::create(d).unwrap();
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = input.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).unwrap();
            }
            out.set_modified(md.modified().unwrap()).unwrap();
            drop(out);
            fs::set_permissions(d, md.permissions()).unwrap();
        }),
    );
    let mut buf = vec![0u8; 1 << 20];
    r(
        "read/write, shared buffer, no extra stats",
        each(&src, &work.join("v2"), &files, |s, d| {
            let mut input = fs::File::open(s).unwrap();
            let md = input.metadata().unwrap();
            let mut out = fs::File::create(d).unwrap();
            loop {
                let n = input.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).unwrap();
            }
            out.set_modified(md.modified().unwrap()).unwrap();
            out.set_permissions(md.permissions()).unwrap();
        }),
    );
    r(
        "read/write only (no mtime, no chmod)",
        each(&src, &work.join("v3"), &files, |s, d| {
            let mut input = fs::File::open(s).unwrap();
            let mut out = fs::File::create(d).unwrap();
            loop {
                let n = input.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).unwrap();
            }
        }),
    );
    r(
        "std::fs::copy (+ set mtime)",
        each(&src, &work.join("v4"), &files, |s, d| {
            let md = fs::metadata(s).unwrap();
            fs::copy(s, d).unwrap();
            let _ = fs::File::options()
                .write(true)
                .open(d)
                .and_then(|f| f.set_modified(md.modified().unwrap()));
        }),
    );
    r(
        "std::fs::copy only",
        each(&src, &work.join("v5"), &files, |s, d| {
            fs::copy(s, d).unwrap();
        }),
    );

    r("std::fs::copy, 4 threads", {
        let t = Instant::now();
        let dst = work.join("v6");
        for d in fs::read_dir(&src).unwrap().flatten() {
            fs::create_dir_all(dst.join(d.file_name())).unwrap();
        }
        let chunks: Vec<Vec<PathBuf>> = (0..4)
            .map(|k| files.iter().skip(k).step_by(4).cloned().collect())
            .collect();
        std::thread::scope(|s| {
            for c in &chunks {
                let (src, dst) = (&src, &dst);
                s.spawn(move || {
                    for f in c {
                        fs::copy(f, dst.join(f.strip_prefix(src).unwrap())).unwrap();
                    }
                });
            }
        });
        t.elapsed().as_secs_f64()
    });

    // --- pack variants
    r(
        "pack replica: BufWriter<File> (as the app)",
        pack(&work, &files, PackTo::File, Some(6)),
    );
    r(
        "pack: whole zip in memory, one write",
        pack(&work, &files, PackTo::Memory, Some(6)),
    );
    r(
        "pack: stream writer (data descriptors)",
        pack(&work, &files, PackTo::Stream, Some(6)),
    );
    r("pack: deflate level 1", pack(&work, &files, PackTo::File, Some(1)));
    r("pack: stored (no compression)", pack(&work, &files, PackTo::File, None));

    // --- unpack: listing names only
    let t = Instant::now();
    {
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(work.join("a.zip")).unwrap())).unwrap();
        for i in 0..z.len() {
            let f = z.by_index(i).unwrap();
            std::hint::black_box(f.name().ok());
        }
    }
    r(
        "  unpack plan: by_index per entry (as the app)",
        t.elapsed().as_secs_f64(),
    );
    let t = Instant::now();
    {
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(work.join("a.zip")).unwrap())).unwrap();
        for i in 0..z.len() {
            let f = z.by_index_raw(i).unwrap();
            std::hint::black_box(f.name().ok());
        }
    }
    r("  unpack plan: by_index_raw per entry", t.elapsed().as_secs_f64());

    // --- reference tools
    if cfg!(target_os = "macos") {
        r("cp -R", sh("cp -R src t_cp", &work));
        r("cp -c -R (APFS clone)", sh("cp -c -R src t_cpc", &work));
        r("ditto", sh("ditto src t_ditto", &work));
        r("ditto -c -k (zip)", sh("ditto -c -k src t_ditto.zip", &work));
    } else if cfg!(windows) {
        r(
            "robocopy /E",
            sh("robocopy src t_robo /E /NFL /NDL /NJH /NJS >/dev/null; true", &work),
        );
    } else {
        r("cp -a", sh("cp -a src t_cp", &work));
    }
    if !cfg!(windows) {
        r("zip -qr", sh("zip -qr z.zip src", &work));
    }
    let _ = fs::remove_dir_all(&work);
}
