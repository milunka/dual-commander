//! TEMPORARY (issue #4): copy, pack and unpack many small files with the app's
//! file operations and print the time per file. Remove before merging.
//! Usage: bench_issue4 <work dir> [files]
use dual_commander::notify::Notifier;
use dual_commander::ops::{self, OpKind, OpRequest};
use std::fs;
use std::path::PathBuf;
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let work = PathBuf::from(&args[1]);
    let n: usize = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(200);
    let _ = fs::remove_dir_all(&work);
    let src = work.join("src");
    for i in 0..n {
        let d = src.join(format!("d{}", i / 100));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(format!("f{i}.txt")), format!("file {i} ").repeat(50 + i % 300)).unwrap();
    }
    let c = run(OpKind::Copy, vec![src.clone()], work.join("copy"));
    let zip = work.join("a.zip");
    let p = run(
        OpKind::Pack {
            base: work.clone(),
            move_files: false,
        },
        vec![src.clone()],
        zip.clone(),
    );
    let u = run(OpKind::Unpack { separate_dirs: false }, vec![zip], work.join("unpacked"));
    let ms = |s: f64| s * 1e3 / n as f64;
    println!(
        "{n} files: copy {c:8.3}s ({:7.2} ms/file)  pack {p:8.3}s ({:7.2} ms/file)  unpack {u:8.3}s ({:7.2} ms/file)",
        ms(c),
        ms(p),
        ms(u)
    );
    let _ = fs::remove_dir_all(&work);
}
