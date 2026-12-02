//! Aggregation: summary.json, comparison.csv, report.md and a self-contained report.html.
use crate::Res;
use crate::stats::{Metric, ratio_ci, summarize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// Newest raw file per (suite, config).
pub fn load(dir: &Path) -> Res<Vec<Metric>> {
    let mut files: Vec<_> = std::fs::read_dir(dir.join("raw"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut latest: BTreeMap<(String, String), Vec<Metric>> = BTreeMap::new();
    for f in files {
        let v: Value = serde_json::from_slice(&std::fs::read(&f)?)?;
        let mut ms: Vec<Metric> = serde_json::from_value(v["metrics"].clone())?;
        let valid = v["conditions"]["valid"].as_bool().unwrap_or(false);
        let commit = commit_of(&v);
        let run = v["timestamp"].as_str().unwrap_or("N/A").to_string();
        ms.iter_mut().for_each(|m| {
            m.valid = valid;
            m.commit = commit.clone();
            m.run = run.clone();
        });
        let mut by: BTreeMap<(String, String), Vec<Metric>> = BTreeMap::new();
        for m in ms {
            by.entry((m.suite.clone(), m.config.clone())).or_default().push(m);
        }
        latest.extend(by);
    }
    Ok(latest.into_values().flatten().collect())
}

/// Short commit of a raw run; "+dirty" when the tree had local changes, "N/A" when unknown.
fn commit_of(v: &Value) -> String {
    let Some(c) = v["git_commit"].as_str().map(str::trim).filter(|c| !c.is_empty()) else { return "N/A".into() };
    let short: String = c.chars().take(10).collect();
    if v["git_dirty"].as_bool() == Some(true) { format!("{short}+dirty") } else { short }
}

fn f(x: f64) -> String {
    if x.abs() >= 100.0 { format!("{x:.0}") } else { format!("{x:.2}") }
}
fn opt(x: Option<f64>) -> String {
    x.map(f).unwrap_or_else(|| "N/A".into())
}
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One custom metric against its native twin.
struct Pair {
    case: String,
    metric: String,
    config: String,
    commit: String,
    /// (median ratio, 95% CI low, high, verdict), or why the two were not compared.
    result: std::result::Result<(f64, f64, f64, &'static str), String>,
}

/// Every non-native metric that has a native twin. Two rows are compared only when both runs were valid
/// and were built from the same known commit; otherwise the pair is listed with the reason.
fn comparisons(ms: &[Metric]) -> Vec<Pair> {
    let mut out = vec![];
    for b in ms.iter().filter(|m| !m.config.starts_with("A-")) {
        let Some(a) = ms
            .iter()
            .find(|a| a.config.starts_with("A-") && a.suite == b.suite && a.case == b.case && a.metric == b.metric)
        else {
            continue;
        };
        let why = if !b.valid || !a.valid {
            Some(format!("busy machine during the {} run", if b.valid { "native" } else { "custom" }))
        } else if a.commit == "N/A" || b.commit == "N/A" {
            Some("commit of a run unknown".to_string())
        } else if a.commit != b.commit {
            Some(format!("different builds: native {}, custom {}", a.commit, b.commit))
        } else {
            None
        };
        let result = match why {
            Some(w) => Err(w),
            None => match ratio_ci(&a.samples, &b.samples) {
                Some((r, lo, hi)) => Ok((
                    r,
                    lo,
                    hi,
                    if hi < 1.0 {
                        "lower than native"
                    } else if lo > 1.0 {
                        "higher than native"
                    } else {
                        "inconclusive"
                    },
                )),
                None => Err("not enough samples".to_string()),
            },
        };
        out.push(Pair {
            case: format!("{}/{}", b.suite, b.case),
            metric: b.metric.clone(),
            config: b.config.clone(),
            commit: b.commit.clone(),
            result,
        });
    }
    out
}

pub fn write(dir: &Path) -> Res<()> {
    let ms = load(dir)?;
    let env: Value = std::fs::read(dir.join("environment.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let rows: Vec<Value> = ms.iter().map(|m| json!({"suite": m.suite, "config": m.config, "case": m.case, "metric": m.metric, "unit": m.unit, "na": m.na, "valid": m.valid, "commit": m.commit, "run": m.run, "note": m.note, "stats": summarize(&m.samples)})).collect();
    std::fs::write(
        dir.join("summary.json"),
        serde_json::to_string_pretty(&json!({"environment": env, "metrics": rows}))?,
    )?;
    let cmp = comparisons(&ms);
    let mut csv = String::from("\u{feff}case,metric,config,commit,median_ratio_vs_native,ci95_low,ci95_high,verdict\n");
    for c in &cmp {
        match &c.result {
            Ok((r, lo, hi, v)) => {
                writeln!(csv, "{},{},{},{},{r:.4},{lo:.4},{hi:.4},{v}", c.case, c.metric, c.config, c.commit)?
            }
            Err(w) => writeln!(csv, "{},{},{},{},,,,\"not compared: {w}\"", c.case, c.metric, c.config, c.commit)?,
        }
    }
    std::fs::write(dir.join("comparison.csv"), csv)?;

    let mut md = format!(
        "# Benchmark report\n\nEnvironment captured at Git `{}` | {} | {}. Each row below names the build it was measured on.\n\n",
        env["git_commit"].as_str().unwrap_or("N/A"),
        env["timestamp"].as_str().unwrap_or("N/A"),
        env["binary"].as_str().unwrap_or("N/A")
    );
    md.push_str("All latencies are software-estimated (no photon measurement). Outliers are counted, never removed. P95 needs n >= 20, P99 n >= 100.\n\n");
    md.push_str(
        "Native and custom rows are compared only when both runs were valid and built from the same commit.\n\n",
    );
    md.push_str("| Suite | Config | Build | Case | Metric | n | Median | 95% CI | Mean | SD | Min | Max | P95 | P99 | Outliers | Unit |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    let bad = ms.iter().filter(|m| !m.valid).count();
    let banner = if bad > 0 {
        format!(
            "{bad} of {} rows were measured on a busy machine. They are marked BUSY and excluded from comparisons.",
            ms.len()
        )
    } else {
        String::new()
    };
    let mut body = String::new();
    let mut suite = "";
    for m in &ms {
        if m.suite != suite {
            if !suite.is_empty() {
                body.push_str("</tbody></table></div>");
            }
            suite = &m.suite;
            write!(
                body,
                "<h2>{}</h2><div class=s><table><thead><tr><th>Config<th>Build<th>Case<th>Metric<th>Distribution (min, median, max)<th>n<th>Median<th>95% CI<th>P95<th>P99<th>SD<th>Outliers<th>Unit</tr></thead><tbody>",
                esc(suite)
            )?;
        }
        match summarize(&m.samples) {
            Some(s) => {
                writeln!(
                    md,
                    "| {} | {} | {} | {} | {} | {} | {} | {} – {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    m.suite,
                    m.config,
                    m.commit,
                    m.case,
                    m.metric,
                    s.n,
                    f(s.median),
                    f(s.median_ci95.0),
                    f(s.median_ci95.1),
                    f(s.mean),
                    f(s.sd),
                    f(s.min),
                    f(s.max),
                    opt(s.p95),
                    opt(s.p99),
                    s.outliers,
                    m.unit
                )?;
                let strip: String = m
                    .samples
                    .iter()
                    .map(|x| {
                        format!(
                            "<circle cx='{:.1}' cy='8' r='2.5'/>",
                            if s.max > 0.0 { x / s.max * 170.0 + 5.0 } else { 5.0 }
                        )
                    })
                    .collect();
                let med = if s.max > 0.0 { s.median / s.max * 170.0 + 5.0 } else { 5.0 };
                write!(
                    body,
                    "<tr title=\"{}\"><td>{}<td>{}<td>{}<td>{}<td><svg width=180 height=16 role=img aria-label='min {} median {} max {}'><g class=d>{strip}</g><rect class=m x='{med:.1}' y=1 width=2 height=14 /></svg><td>{}<td><b>{}</b><td>{} – {}<td>{}<td>{}<td>{}<td>{}<td>{}</tr>",
                    esc(&format!("{} (run {})", m.note, m.run)),
                    esc(&m.config),
                    esc(&m.commit),
                    esc(&m.case),
                    esc(&m.metric),
                    f(s.min),
                    f(s.median),
                    f(s.max),
                    s.n,
                    f(s.median),
                    f(s.median_ci95.0),
                    f(s.median_ci95.1),
                    opt(s.p95),
                    opt(s.p99),
                    f(s.sd),
                    s.outliers,
                    esc(&m.unit)
                )?;
            }
            None => {
                let why = m.na.as_deref().unwrap_or("no samples");
                writeln!(
                    md,
                    "| {} | {} | {} | {} | {} | 0 | N/A | {} | | | | | | | | |",
                    m.suite, m.config, m.commit, m.case, m.metric, why
                )?;
                write!(
                    body,
                    "<tr class=na><td>{}<td>{}<td>{}<td>{}<td colspan=9>N/A: {}</tr>",
                    esc(&m.config),
                    esc(&m.commit),
                    esc(&m.case),
                    esc(&m.metric),
                    esc(why)
                )?;
            }
        }
    }
    if !suite.is_empty() {
        body.push_str("</tbody></table></div>");
    }
    let mut c = String::new();
    if cmp.is_empty() {
        c.push_str("<p>No custom-configuration results with a matching native metric yet.</p>");
        md.push_str("\n## Native vs custom\n\nNo custom-configuration results with a matching native metric yet.\n");
    } else {
        md.push_str("\n## Native vs custom\n\nOnly pairs measured on the same build and a quiet machine are compared.\n\n| Case | Metric | Config | Build | Median ratio | 95% CI | Verdict |\n|---|---|---|---|---|---|---|\n");
        c.push_str("<p>Only pairs measured on the same build and a quiet machine are compared.</p><div class=s><table><thead><tr><th>Case<th>Metric<th>Config<th>Build<th>Median ratio vs native<th>95% CI<th>Verdict</tr></thead><tbody>");
        for x in &cmp {
            match &x.result {
                Ok((r, lo, hi, v)) => {
                    writeln!(
                        md,
                        "| {} | {} | {} | {} | {r:.3} | {lo:.3} – {hi:.3} | {v} |",
                        x.case, x.metric, x.config, x.commit
                    )?;
                    write!(
                        c,
                        "<tr><td>{}<td>{}<td>{}<td>{}<td>{r:.3}<td>{lo:.3} – {hi:.3}<td>{v}</tr>",
                        esc(&x.case),
                        esc(&x.metric),
                        esc(&x.config),
                        esc(&x.commit)
                    )?;
                }
                Err(w) => {
                    writeln!(
                        md,
                        "| {} | {} | {} | {} | N/A | | not compared: {w} |",
                        x.case, x.metric, x.config, x.commit
                    )?;
                    write!(
                        c,
                        "<tr class=na><td>{}<td>{}<td>{}<td>{}<td>N/A<td><td>not compared: {}</tr>",
                        esc(&x.case),
                        esc(&x.metric),
                        esc(&x.config),
                        esc(&x.commit),
                        esc(w)
                    )?;
                }
            }
        }
        c.push_str("</tbody></table></div>");
    }
    std::fs::write(dir.join("report.md"), md)?;
    let html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Vitrine benchmark</title><style>
:root{{--bg:#fbfbfd;--fg:#1d1d1f;--mut:#6e6e73;--line:#d9d9de;--acc:#0a66c2}}@media(prefers-color-scheme:dark){{:root{{--bg:#161618;--fg:#f2f2f4;--mut:#9a9aa0;--line:#34343a;--acc:#5aa9ff}}}}
body{{font:14px/1.5 'Segoe UI',sans-serif;background:var(--bg);color:var(--fg);max-width:1200px;margin:32px auto;padding:0 16px}}h1{{font-weight:600}}h2{{margin-top:36px;text-transform:capitalize}}
.s{{overflow-x:auto}}table{{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}}th,td{{text-align:left;padding:6px 10px;border-bottom:1px solid var(--line);white-space:nowrap}}th{{color:var(--mut);font-weight:500}}
.na td{{color:var(--mut);white-space:normal}}.d circle{{fill:var(--acc);opacity:.35}}.m{{fill:var(--fg)}}pre{{overflow:auto;border:1px solid var(--line);padding:12px;max-height:340px}}p{{max-width:75ch}}</style>
<h1>Vitrine benchmark report</h1><p>Latencies are software-estimated. Outliers are counted, never removed. Each dot is one sample on a zero-based axis scaled to that row's maximum; the bar marks the median. Hover a row for its conditions.</p>
<p><b>{banner}</b></p><h2>Native vs custom</h2>{c}{body}<h2>Environment</h2><pre>{}</pre></html>",
        esc(&serde_json::to_string_pretty(&env)?)
    );
    std::fs::write(dir.join("report.html"), html)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(config: &str, commit: &str, valid: bool, samples: &[f64]) -> Metric {
        Metric {
            suite: "dock".into(),
            config: config.into(),
            case: "open".into(),
            metric: "latency".into(),
            unit: "ms".into(),
            samples: samples.to_vec(),
            na: None,
            note: String::new(),
            valid,
            commit: commit.into(),
            run: "t".into(),
        }
    }

    #[test]
    fn pairs_only_same_valid_build() {
        let s: Vec<f64> = (0..30).map(|i| 10.0 + (i % 5) as f64).collect();
        let half: Vec<f64> = s.iter().map(|x| x / 2.0).collect();
        let same = comparisons(&[m("A-native", "abc", true, &s), m("C-performance", "abc", true, &half)]);
        assert!(matches!(same[0].result, Ok((r, _, _, "lower than native")) if (r - 0.5).abs() < 0.05));
        let other = comparisons(&[m("A-native", "abc", true, &s), m("C-performance", "def", true, &half)]);
        assert!(matches!(&other[0].result, Err(w) if w.contains("different builds")));
        let busy = comparisons(&[m("A-native", "abc", false, &s), m("C-performance", "abc", true, &half)]);
        assert!(matches!(&busy[0].result, Err(w) if w.contains("native")));
        let unknown = comparisons(&[m("A-native", "N/A", true, &s), m("C-performance", "N/A", true, &half)]);
        assert!(unknown[0].result.is_err());
    }

    #[test]
    fn commit_marks_local_changes() {
        assert_eq!(commit_of(&json!({"git_commit": "0123456789abcdef\n", "git_dirty": true})), "0123456789+dirty");
        assert_eq!(commit_of(&json!({"git_commit": "0123456789abcdef"})), "0123456789");
        assert_eq!(commit_of(&json!({})), "N/A");
    }
}
