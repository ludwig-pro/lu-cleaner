// Benchmarks the explicit project roots used by scripts/bench_scan.py only.
mod walk;

use std::env;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread;

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() < 7
        || args[0] != "artifacts"
        || !args.ends_with(&[
            "--json".into(),
            "--min-size".into(),
            "0".into(),
            "--scan-mode".into(),
            "fast".into(),
        ])
    {
        return Err(io::Error::other(
            "expected artifacts ROOT... --json --min-size 0 --scan-mode fast",
        ));
    }
    let roots = &args[1..args.len() - 5];
    let results: Vec<_> = roots.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..roots.len().min(8) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(root) = roots.get(i) else { break };
                let project = Path::new(root);
                let result = if project.join("package.json").is_file() {
                    walk::measure(&project.join("node_modules"))
                } else {
                    Err(io::Error::other("missing package.json"))
                };
                results[i].set(result).ok().unwrap();
            });
        }
    });
    let items = results
        .into_iter()
        .map(|cell| {
            let s = cell.into_inner().unwrap()?;
            Ok(format!(
                r#"{{"size":{},"apparent":{},"freed":{},"files":{},"dirs":{},"newest_ns":{}}}"#,
                s.size, s.apparent, s.freed, s.files, s.dirs, s.newest_ns
            ))
        })
        .collect::<io::Result<Vec<_>>>()?;
    println!(r#"{{"items":[{}]}}"#, items.join(","));
    Ok(())
}
