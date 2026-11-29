//! Benchmark CLI. Run `benchmark help`.
mod dataset;
mod native;
mod report;
mod stats;

use serde_json::json;
use stats::Metric;
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Res<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Opts {
    pub sizes: Vec<usize>,
    pub search_size: usize,
    pub iterations: usize,
    pub seed: u64,
    pub duration_s: f64,
    pub index_wait_s: f64,
    pub out: PathBuf,
    pub data: PathBuf,
}

const HELP: &str = "benchmark <command> [options]
commands:
  inspect           write environment.json
  generate-dataset  create the seeded datasets
  baseline          native explorer + search + dock + idle, then report
  explorer | search | dock | idle     one native suite
  report            rebuild summary/comparison/report from raw data
  clean             delete generated datasets (marker-protected)
options: --profile quick|full|extended  --iterations N  --sizes 100,1000  --search-size N
         --seed N  --duration SECONDS  --index-wait SECONDS  --out DIR  --data DIR
not implemented yet: glass, stress, compare, all, --native/--custom, --preset (need the custom apps)";

fn parse(a: &[String]) -> Res<Opts> {
    let get = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).map(String::as_str);
    let (it, sizes, ss, dur): (_, &[usize], _, _) = match get("--profile").unwrap_or("quick") {
        "quick" => (10, &[100, 1000], 1000, 30.0),
        "full" => (30, &[100, 1000, 10_000, 100_000], 10_000, 600.0),
        "extended" => (100, &[100, 1000, 10_000, 100_000], 100_000, 1800.0),
        p => return Err(format!("unknown profile {p}").into()),
    };
    Ok(Opts {
        sizes: match get("--sizes") {
            Some(s) => s.split(',').map(str::parse).collect::<Result<_, _>>()?,
            None => sizes.to_vec(),
        },
        search_size: get("--search-size").map(str::parse).transpose()?.unwrap_or(ss),
        iterations: get("--iterations").map(str::parse).transpose()?.unwrap_or(it),
        seed: get("--seed").map(str::parse).transpose()?.unwrap_or(20_261_129),
        duration_s: get("--duration").map(str::parse).transpose()?.unwrap_or(dur),
        index_wait_s: get("--index-wait").map(str::parse).transpose()?.unwrap_or(180.0),
        out: get("--out").unwrap_or("benchmark-results").into(),
        data: std::path::absolute(get("--data").unwrap_or("bench-data"))?,
    })
}

fn sh(c: &str, a: &[&str]) -> Option<String> {
    let o = Command::new(c).args(a).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn environment(o: &Opts) -> Res<()> {
    let e = json!({
        "timestamp": sh("powershell.exe", &["-NoProfile", "-Command", "(Get-Date).ToString('o')"]),
        "app_version": env!("CARGO_PKG_VERSION"),
        "git_commit": sh("git", &["rev-parse", "HEAD"]),
        "git_dirty": sh("git", &["status", "--porcelain"]).map(|s| !s.is_empty()),
        "binary": if cfg!(debug_assertions) { "debug (do not publish)" } else { "release, thin LTO, crt-static" },
        "seed": o.seed, "iterations": o.iterations,
        "power_plan": sh("powercfg", &["/getactivescheme"]),
        "system": compatibility::profile::system(),
        "hardware": compatibility::profile::hardware(),
        "uncontrolled": ["user applications running in background", "no reboot or cache purge: warm cache only", "Windows Defender already disabled by existing policy (not changed by us)"],
    });
    Ok(std::fs::write(o.out.join("environment.json"), serde_json::to_string_pretty(&e)?)?)
}

fn save(o: &Opts, suite: &str, ms: &[Metric]) -> Res<()> {
    let ts = sh("powershell.exe", &["-NoProfile", "-Command", "(Get-Date).ToString('yyyyMMdd-HHmmss')"])
        .ok_or("no timestamp")?;
    let base = o.out.join("raw").join(format!("{ts}-{suite}-native"));
    std::fs::write(
        base.with_extension("json"),
        serde_json::to_string_pretty(
            &json!({"timestamp": ts, "git_commit": sh("git", &["rev-parse", "HEAD"]), "seed": o.seed, "metrics": ms}),
        )?,
    )?;
    let mut csv = String::from("\u{feff}suite,config,case,metric,unit,index,value\n");
    for m in ms {
        for (i, v) in m.samples.iter().enumerate() {
            csv += &format!("{},{},{},{},{},{i},{v}\n", m.suite, m.config, m.case, m.metric, m.unit);
        }
    }
    Ok(std::fs::write(base.with_extension("csv"), csv)?)
}

fn suite(o: &Opts, name: &str) -> Res<()> {
    let ms = match name {
        "explorer" => native::explorer(o)?,
        "search" => native::search(o)?,
        "dock" => native::taskbar(o)?,
        _ => native::idle(o)?,
    };
    save(o, name, &ms)?;
    for m in &ms {
        match stats::summarize(&m.samples) {
            Some(s) => println!(
                "  {:<28} {:<24} n={:<4} median {:>9.2} [{:.2}, {:.2}] {}",
                m.case, m.metric, s.n, s.median, s.median_ci95.0, s.median_ci95.1, m.unit
            ),
            None => println!("  {:<28} {:<24} N/A: {}", m.case, m.metric, m.na.as_deref().unwrap_or("")),
        }
    }
    Ok(())
}

fn search_root() -> Res<PathBuf> {
    Ok(Path::new(&std::env::var("USERPROFILE")?).join("VitrineBench"))
}

fn run() -> Res<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let cmd = a.first().map(String::as_str).unwrap_or("help");
    let o = parse(&a)?;
    std::fs::create_dir_all(o.out.join("raw"))?;
    match cmd {
        "inspect" => environment(&o),
        "generate-dataset" => {
            for &n in &o.sizes {
                let (d, m) = dataset::explorer(&o.data, n, o.seed)?;
                println!("{} fnv1a64={}", d.display(), m.fnv1a64);
            }
            Ok(())
        }
        "explorer" | "search" | "dock" | "idle" => {
            environment(&o)?;
            suite(&o, cmd)?;
            report::write(&o.out)
        }
        "baseline" => {
            environment(&o)?;
            for s in ["idle", "explorer", "dock", "search"] {
                // One failing suite must not lose the others.
                if let Err(e) = suite(&o, s) {
                    eprintln!("suite {s} failed: {e}");
                }
            }
            report::write(&o.out)
        }
        "report" => report::write(&o.out),
        "clean" => {
            for d in [o.data.clone(), search_root()?] {
                println!(
                    "{}: {}",
                    d.display(),
                    if dataset::clean(&d)? { "removed" } else { "not a benchmark directory, left untouched" }
                );
            }
            Ok(())
        }
        "help" | "--help" => {
            println!("{HELP}");
            Ok(())
        }
        c => Err(format!("unknown or unimplemented command '{c}'\n{HELP}").into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
