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
        ms.iter_mut().for_each(|m| m.valid = valid);
        let mut by: BTreeMap<(String, String), Vec<Metric>> = BTreeMap::new();
        for m in ms {
            by.entry((m.suite.clone(), m.config.clone())).or_default().push(m);
        }
        latest.extend(by);
    }
    Ok(latest.into_values().flatten().collect())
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

/// (case, metric, config, ratio, lo, hi, verdict) for every non-native config that has a native twin.
fn comparisons(ms: &[Metric]) -> Vec<(String, String, String, f64, f64, f64, &'static str)> {
    let mut out = vec![];
    for b in ms.iter().filter(|m| m.valid && !m.config.starts_with("A-")) {
        let Some(a) = ms
            .iter()
            .find(|a| a.config.starts_with("A-") && a.suite == b.suite && a.case == b.case && a.metric == b.metric)
        else {
            continue;
        };
        if let Some((r, lo, hi)) = ratio_ci(&a.samples, &b.samples) {
            let v = if hi < 1.0 {
                "lower than native"
            } else if lo > 1.0 {
                "higher than native"
            } else {
                "inconclusive"
            };
            out.push((format!("{}/{}", b.suite, b.case), b.metric.clone(), b.config.clone(), r, lo, hi, v));
        }
    }
    out
}

pub fn write(dir: &Path) -> Res<()> {
    let ms = load(dir)?;
    let env: Value = std::fs::read(dir.join("environment.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let rows: Vec<Value> = ms.iter().map(|m| json!({"suite": m.suite, "config": m.config, "case": m.case, "metric": m.metric, "unit": m.unit, "na": m.na, "valid": m.valid, "note": m.note, "stats": summarize(&m.samples)})).collect();
    std::fs::write(
        dir.join("summary.json"),
        serde_json::to_string_pretty(&json!({"environment": env, "metrics": rows}))?,
    )?;
    let cmp = comparisons(&ms);
    let mut csv = String::from("\u{feff}case,metric,config,median_ratio_vs_native,ci95_low,ci95_high,verdict\n");
    for c in &cmp {
        writeln!(csv, "{},{},{},{:.4},{:.4},{:.4},{}", c.0, c.1, c.2, c.3, c.4, c.5, c.6)?;
    }
    std::fs::write(dir.join("comparison.csv"), csv)?;

    let mut md = format!(
        "# Benchmark report\n\nGit `{}` | {} | {}\n\n",
        env["git_commit"].as_str().unwrap_or("N/A"),
        env["timestamp"].as_str().unwrap_or("N/A"),
        env["binary"].as_str().unwrap_or("N/A")
    );
    md.push_str("All latencies are software-estimated (no photon measurement). Outliers are counted, never removed. P95 needs n >= 20, P99 n >= 100.\n\n");
    md.push_str("| Suite | Config | Case | Metric | n | Median | 95% CI | Mean | SD | Min | Max | P95 | P99 | Outliers | Unit |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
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
                "<h2>{}</h2><div class=s><table><thead><tr><th>Config<th>Case<th>Metric<th>Distribution (min, median, max)<th>n<th>Median<th>95% CI<th>P95<th>P99<th>SD<th>Outliers<th>Unit</tr></thead><tbody>",
                esc(suite)
            )?;
        }
        match summarize(&m.samples) {
            Some(s) => {
                writeln!(
                    md,
                    "| {} | {} | {} | {} | {} | {} | {} – {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    m.suite,
                    m.config,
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
                    "<tr title=\"{}\"><td>{}<td>{}<td>{}<td><svg width=180 height=16 role=img aria-label='min {} median {} max {}'><g class=d>{strip}</g><rect class=m x='{med:.1}' y=1 width=2 height=14 /></svg><td>{}<td><b>{}</b><td>{} – {}<td>{}<td>{}<td>{}<td>{}<td>{}</tr>",
                    esc(&m.note),
                    esc(&m.config),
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
                    "| {} | {} | {} | {} | 0 | N/A | {} | | | | | | | | |",
                    m.suite, m.config, m.case, m.metric, why
                )?;
                write!(
                    body,
                    "<tr class=na><td>{}<td>{}<td>{}<td colspan=9>N/A: {}</tr>",
                    esc(&m.config),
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
        md.push_str("\n## Native vs custom\n\n| Case | Metric | Config | Median ratio | 95% CI | Verdict |\n|---|---|---|---|---|---|\n");
        c.push_str("<div class=s><table><thead><tr><th>Case<th>Metric<th>Config<th>Median ratio vs native<th>95% CI<th>Verdict</tr></thead><tbody>");
        for x in &cmp {
            writeln!(md, "| {} | {} | {} | {:.3} | {:.3} – {:.3} | {} |", x.0, x.1, x.2, x.3, x.4, x.5, x.6)?;
            write!(
                c,
                "<tr><td>{}<td>{}<td>{}<td>{:.3}<td>{:.3} – {:.3}<td>{}</tr>",
                esc(&x.0),
                esc(&x.1),
                esc(&x.2),
                x.3,
                x.4,
                x.5,
                x.6
            )?;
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
