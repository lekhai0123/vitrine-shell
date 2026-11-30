//! Times counting a folder with a number of walkers: walk FOLDER [WALKERS...]. Prints totals only.
use file_system::enumerate;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

fn run(root: PathBuf, n: usize) -> (u64, u64) {
    let todo = Mutex::new((vec![root], 0usize));
    let (ready, stop) = (Condvar::new(), AtomicBool::new(false));
    let (bytes, files) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(|| {
                loop {
                    let mut t = todo.lock().expect("lock");
                    let dir = loop {
                        if let Some(d) = t.0.pop() {
                            t.1 += 1;
                            break d;
                        }
                        if t.1 == 0 {
                            ready.notify_all();
                            return;
                        }
                        t = ready.wait(t).expect("wait");
                    };
                    drop(t);
                    let mut below = vec![];
                    let _ = enumerate(&dir, 1024, &stop, |v| {
                        for e in v.into_iter().filter(|e| !e.is_link()) {
                            if e.is_dir() {
                                below.push(dir.join(&e.name));
                            } else {
                                files.fetch_add(1, Relaxed);
                                bytes.fetch_add(e.size, Relaxed);
                            }
                        }
                        true
                    });
                    let mut t = todo.lock().expect("lock");
                    t.0.extend(below);
                    t.1 -= 1;
                    ready.notify_all();
                }
            });
        }
    });
    (files.load(Relaxed), bytes.load(Relaxed))
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let Some(root) = a.get(1) else { return };
    for n in a.iter().skip(2).filter_map(|x| x.parse().ok()) {
        let t = std::time::Instant::now();
        let (f, b) = run(root.into(), n);
        println!("{n:2} walkers: {:8.0} ms  {f} files  {:.1} GB", t.elapsed().as_secs_f64() * 1e3, b as f64 / 1e9);
    }
}
