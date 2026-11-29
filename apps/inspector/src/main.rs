//! Compatibility Inspector: `inspector [--out DIR]`, internally `inspector --probe ID`.
use compatibility::{Outcome, ProbeDef, Status};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(25);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--probe") {
        let id = args.get(i + 1).map(String::as_str).unwrap_or_default();
        if let Some(p) = compatibility::all().into_iter().find(|p| p.id == id) {
            println!("{}", serde_json::to_string(&compatibility::run(&p)).unwrap_or_default());
        }
        return;
    }
    let out =
        args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)).map(String::as_str).unwrap_or("reports");
    if let Err(e) = inspect(out) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn isolated(p: &ProbeDef) -> std::io::Result<Outcome> {
    let mut c = Command::new(std::env::current_exe()?)
        .args(["--probe", p.id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let t = Instant::now();
    let unverified = |e: String| Outcome { status: Status::Unverified, evidence: e, hresult: None };
    while c.try_wait()?.is_none() {
        if t.elapsed() > TIMEOUT {
            c.kill()?;
            c.wait()?;
            return Ok(unverified(format!("probe hung > {} s and was killed", TIMEOUT.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let o = c.wait_with_output()?;
    let parsed = String::from_utf8_lossy(&o.stdout).lines().find_map(|l| serde_json::from_str(l).ok());
    Ok(parsed.unwrap_or_else(|| {
        unverified(format!("probe crashed: {} {}", o.status, String::from_utf8_lossy(&o.stderr).trim()))
    }))
}

fn inspect(dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let (sys, hw) = (compatibility::profile::system(), compatibility::profile::hardware());
    let build = sys["build"].as_u64().unwrap_or(0) as u32;
    let mut rows = vec![];
    for p in compatibility::all() {
        let o = isolated(&p)?;
        println!("{:<12} {:<16} {}", format!("{:?}", o.status).to_uppercase(), p.id, o.evidence);
        rows.push((p, o));
    }
    let matrix: Vec<Value> = rows
        .iter()
        .map(|(p, o)| {
            json!({"id": p.id, "name": p.name, "min_build_documented": p.min_build, "build_meets_minimum": build >= p.min_build,
                "status": o.status, "evidence": o.evidence, "hresult": o.hresult, "fallback": p.fallback})
        })
        .collect();
    let save = |n: &str, v: &Value| -> Result<(), Box<dyn std::error::Error>> {
        Ok(std::fs::write(format!("{dir}/{n}"), serde_json::to_string_pretty(v)?)?)
    };
    save("system-profile.json", &sys)?;
    save("hardware-profile.json", &hw)?;
    save(
        "compatibility-matrix.json",
        &json!({"tool_version": env!("CARGO_PKG_VERSION"), "build": build, "features": matrix}),
    )?;
    let mut md = String::new();
    writeln!(md, "# Compatibility report (generated)\n")?;
    let s = |v: &Value| v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
    writeln!(
        md,
        "Windows: **{}** ({}), {} build {}.{}\n",
        s(&sys["product_name"]),
        s(&sys["family"]),
        s(&sys["display_version"]),
        build,
        sys["ubr"]
    )?;
    for a in hw["adapters"].as_array().into_iter().flatten() {
        writeln!(
            md,
            "- GPU: {} | VRAM {} MiB | WDDM {} | driver {}",
            s(&a["name"]),
            a["dedicated_vram"].as_u64().unwrap_or(0) >> 20,
            a["wddm_version"],
            s(&a["umd_driver_version"])
        )?;
    }
    writeln!(
        md,
        "- CPU: {} | feature level created: {}\n",
        s(&hw["cpu"]["model"]).trim(),
        s(&hw["d3d11_hardware_feature_level_created"])
    )?;
    for st in [Status::Supported, Status::Limited, Status::Fallback, Status::Unsupported, Status::Unverified] {
        let n = rows.iter().filter(|r| r.1.status == st).count();
        writeln!(md, "- {}: {n}", format!("{st:?}").to_uppercase())?;
    }
    writeln!(
        md,
        "\n| Feature | Min build (docs) | Status | Evidence from this machine | If not supported |\n|---|---|---|---|---|"
    )?;
    for (p, o) in &rows {
        let min = if p.min_build == 0 { "-".into() } else { p.min_build.to_string() };
        let hr = o.hresult.as_deref().map(|h| format!(" ({h})")).unwrap_or_default();
        writeln!(
            md,
            "| {} | {min} | {} | {}{hr} | {} |",
            p.name,
            format!("{:?}", o.status).to_uppercase(),
            o.evidence.replace('|', "/"),
            p.fallback
        )?;
    }
    std::fs::write(format!("{dir}/compatibility-report.md"), md)?;
    Ok(())
}
