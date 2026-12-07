//! Self-contained, offline dark-mode HTML dashboard generator (`ramtier report`).
//! Produces an interactive, shareable visual snapshot of host memory tiers, cgroup v2 scopes,
//! architectural findings, and empirical benchmark comparisons with zero external assets.

use std::fmt::Write as _;

use crate::cli::{fmt_bytes, fmt_signed_bytes};
use crate::model::{AuditFinding, Severity, SystemMemorySnapshot};

pub fn render_html_report(snap: &SystemMemorySnapshot, findings: &[AuditFinding]) -> String {
    let zram_summary = snap
        .zram_devices
        .first()
        .map(|z| {
            format!(
                "{} · {:.2}:1 ({} → {})",
                z.active_algorithm,
                z.compression_ratio(),
                fmt_bytes(z.orig_data_size),
                fmt_bytes(z.mem_used_total)
            )
        })
        .unwrap_or_else(|| "none".to_string());

    let huge_mib = snap
        .zram_devices
        .first()
        .map(|z| z.huge_pages_bytes(snap.page_size) as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);

    let mut scope_rows = String::new();
    let max_scope_mem = snap
        .scopes
        .first()
        .map(|s| s.memory_current.max(1))
        .unwrap_or(1);
    for s in snap.scopes.iter().take(10) {
        let pct = ((s.memory_current as f64 / max_scope_mem as f64) * 100.0).clamp(2.0, 100.0);
        let badge = if s.is_focused {
            "<span class=\"badge badge-focus\">FOCUSED</span>"
        } else if s.is_visible_on_active_workspace {
            "<span class=\"badge badge-vis\">VISIBLE</span>"
        } else {
            "<span class=\"badge badge-bg\">BG</span>"
        };
        let _ = writeln!(
            scope_rows,
            "<tr><td>{badge} <code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td><div class=\"bar\"><span style=\"width:{pct:.1}%\"></span></div></td></tr>",
            html_escape(&s.name),
            fmt_bytes(s.memory_current),
            fmt_bytes(s.anon_bytes),
            fmt_bytes(s.swap_current)
        );
    }

    let mut finding_cards = String::new();
    for f in findings {
        let cls = match f.severity {
            Severity::High => "sev-high",
            Severity::Medium => "sev-med",
            Severity::Info => "sev-info",
        };
        let _ = writeln!(
            finding_cards,
            "<div class=\"finding {cls}\"><div class=\"f-head\"><strong>[{}] {}</strong><code>{}</code></div><p>{}</p><p class=\"f-rec\"><strong>Recommendation:</strong> {}</p></div>",
            f.severity.as_str(),
            html_escape(&f.title),
            html_escape(f.id),
            html_escape(&f.detail),
            html_escape(&f.recommendation)
        );
    }

    format!(
        r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ramtier — Tiered Memory Audit &amp; Benchmark Report</title>
<style>
  :root {{ --bg:#11131a; --card:#191d27; --border:#2a3040; --fg:#e4e8f4; --muted:#95a0b8; --accent:#7aa2f7; --green:#9ece6a; --amber:#e0af68; --red:#f7768e; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; padding:28px; background:var(--bg); color:var(--fg); font:14px/1.55 system-ui,-apple-system,sans-serif; }}
  .wrap {{ max-width:1100px; margin:0 auto; }}
  header {{ display:flex; justify-content:space-between; align-items:baseline; border-bottom:1px solid var(--border); padding-bottom:14px; margin-bottom:22px; }}
  h1 {{ margin:0; font-size:22px; letter-spacing:-0.02em; }}
  h2 {{ margin:26px 0 12px; font-size:16px; color:var(--accent); }}
  .meta {{ color:var(--muted); font-size:13px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(210px,1fr)); gap:14px; }}
  .card {{ background:var(--card); border:1px solid var(--border); border-radius:10px; padding:14px 16px; }}
  .k {{ color:var(--muted); font-size:12px; text-transform:uppercase; letter-spacing:0.05em; }}
  .v {{ font-size:22px; font-weight:700; margin-top:4px; }}
  .sub {{ color:var(--muted); font-size:12px; margin-top:4px; }}
  .green {{ color:var(--green); }} .amber {{ color:var(--amber); }} .red {{ color:var(--red); }}
  table {{ width:100%; border-collapse:collapse; background:var(--card); border:1px solid var(--border); border-radius:10px; overflow:hidden; }}
  th, td {{ text-align:left; padding:9px 12px; border-bottom:1px solid var(--border); font-size:13px; }}
  th {{ color:var(--muted); font-weight:600; background:#141822; }}
  code {{ font-family:ui-monospace,SFMono-Regular,Menlo,monospace; font-size:12px; }}
  .bar {{ width:150px; height:8px; background:#232938; border-radius:999px; overflow:hidden; }}
  .bar span {{ display:block; height:100%; background:linear-gradient(90deg,var(--accent),var(--green)); }}
  .badge {{ display:inline-block; font-size:10px; padding:2px 6px; border-radius:999px; font-weight:700; margin-right:6px; }}
  .badge-focus {{ background:rgba(122,162,247,0.2); color:var(--accent); }}
  .badge-vis {{ background:rgba(158,206,106,0.2); color:var(--green); }}
  .badge-bg {{ background:rgba(149,160,184,0.16); color:var(--muted); }}
  .finding {{ background:var(--card); border:1px solid var(--border); border-left:4px solid var(--accent); border-radius:8px; padding:12px 14px; margin-bottom:10px; }}
  .sev-high {{ border-left-color:var(--red); }}
  .sev-med {{ border-left-color:var(--amber); }}
  .f-head {{ display:flex; justify-content:space-between; gap:10px; }}
  .f-rec {{ color:var(--muted); margin-bottom:0; }}
  svg {{ width:100%; height:auto; display:block; }}
  footer {{ margin-top:32px; color:var(--muted); font-size:12px; border-top:1px solid var(--border); padding-top:12px; }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>ramtier v{} — Tiered Memory Audit &amp; Benchmarks</h1>
      <div class="meta">{} {} · {} CPUs · Compositor: {} · MGLRU: {} · DAMON: {} · THP: {}</div>
    </div>
    <div class="meta">github.com/isaquegozzi/ramtier</div>
  </header>

  <section class="grid">
    <div class="card">
      <div class="k">RAM Utilization</div>
      <div class="v">{:.1}%</div>
      <div class="sub">{} used / {} total · cache {}</div>
    </div>
    <div class="card">
      <div class="k">ZRAM Net DRAM Saved</div>
      <div class="v green">{}</div>
      <div class="sub">{}</div>
    </div>
    <div class="card">
      <div class="k">Incompressible huge_pages</div>
      <div class="v amber">{:.1} MiB</div>
      <div class="sub">Pinned 4 KiB slots inside ZRAM</div>
    </div>
    <div class="card">
      <div class="k">PSI Memory Stall (avg10)</div>
      <div class="v">some {:.2}%</div>
      <div class="sub">full {:.2}% · swappiness={} · refaults {}/{}</div>
    </div>
  </section>

  <h2>Empirical Highlights (Omarchy Linux 7.3.6 — Independent 4 KiB &amp; Live Reclaim)</h2>
  <div class="grid">
    <div class="card">
      <div class="k">4 KiB Browser Compression Ratio (Higher = More RAM Saved)</div>
      <svg viewBox="0 0 420 145" role="img" aria-label="Compression Ratio Chart">
        <text x="0" y="24" fill="#95a0b8" font-size="11">lzo-rle (kernel)</text>
        <rect x="135" y="12" width="143" height="16" rx="4" fill="#565f89"/>
        <text x="286" y="24" fill="#e4e8f4" font-size="11" font-weight="700">1.79:1</text>

        <text x="0" y="54" fill="#95a0b8" font-size="11">ramtier Tier1 LZ4</text>
        <rect x="135" y="42" width="145" height="16" rx="4" fill="#7aa2f7"/>
        <text x="288" y="54" fill="#e4e8f4" font-size="11" font-weight="700">1.81:1</text>

        <text x="0" y="84" fill="#95a0b8" font-size="11">ramtier Tier2 LZ4+Huff</text>
        <rect x="135" y="72" width="197" height="16" rx="4" fill="#bb9af7"/>
        <text x="340" y="84" fill="#e4e8f4" font-size="11" font-weight="700">2.46:1 (no_std)</text>

        <text x="0" y="114" fill="#95a0b8" font-size="11">zstd -1 (4K ideal)</text>
        <rect x="135" y="102" width="238" height="16" rx="4" fill="#9ece6a"/>
        <text x="380" y="114" fill="#9ece6a" font-size="11" font-weight="700">2.97:1</text>
      </svg>
    </div>
    <div class="card">
      <div class="k">Closed-Loop Adaptive vs. Naive Reclaim (Browser + AI)</div>
      <svg viewBox="0 0 420 145" role="img" aria-label="Adaptive Reclaim Chart">
        <text x="0" y="24" fill="#95a0b8" font-size="11">Net DRAM (Naive)</text>
        <rect x="135" y="12" width="140" height="16" rx="4" fill="#565f89"/>
        <text x="283" y="24" fill="#e4e8f4" font-size="11">+55.9 MiB</text>

        <text x="0" y="52" fill="#95a0b8" font-size="11">Net DRAM (Adaptive)</text>
        <rect x="135" y="40" width="192" height="16" rx="4" fill="#9ece6a"/>
        <text x="335" y="52" fill="#9ece6a" font-size="11" font-weight="700">+76.6 MiB (+37%)</text>

        <text x="0" y="88" fill="#95a0b8" font-size="11">huge_pages (Naive)</text>
        <rect x="135" y="76" width="210" height="16" rx="4" fill="#f7768e"/>
        <text x="352" y="88" fill="#f7768e" font-size="11">+32,789</text>

        <text x="0" y="116" fill="#95a0b8" font-size="11">huge_pages (Adaptive)</text>
        <rect x="135" y="104" width="53" height="16" rx="4" fill="#7aa2f7"/>
        <text x="196" y="116" fill="#7aa2f7" font-size="11" font-weight="700">+8,189 (-75%)</text>
      </svg>
    </div>
    <div class="card">
      <div class="k">Large Folios: Monolithic vs. Entropy-Gated (64 KiB Dense)</div>
      <svg viewBox="0 0 420 145" role="img" aria-label="Large Folio Compression Chart">
        <text x="0" y="24" fill="#95a0b8" font-size="11">Browser 4K baseline</text>
        <rect x="145" y="12" width="160" height="16" rx="4" fill="#565f89"/>
        <text x="313" y="24" fill="#e4e8f4" font-size="11">2.46:1</text>

        <text x="0" y="52" fill="#95a0b8" font-size="11">Browser 64K gated</text>
        <rect x="145" y="40" width="197" height="16" rx="4" fill="#9ece6a"/>
        <text x="350" y="52" fill="#9ece6a" font-size="11" font-weight="700">3.03:1 (+18.8%)</text>

        <text x="0" y="88" fill="#95a0b8" font-size="11">Mixed 64K monolithic</text>
        <rect x="145" y="76" width="133" height="16" rx="4" fill="#f7768e"/>
        <text x="286" y="88" fill="#f7768e" font-size="11">2.05:1 (-1.3%)</text>

        <text x="0" y="116" fill="#95a0b8" font-size="11">Mixed 64K gated</text>
        <rect x="145" y="104" width="142" height="16" rx="4" fill="#7aa2f7"/>
        <text x="295" y="116" fill="#7aa2f7" font-size="11" font-weight="700">2.18:1 (+4.6%)</text>
      </svg>
    </div>
  </div>

  <h2>Top User App Scopes (cgroup v2 app.slice)</h2>
  <table>
    <thead><tr><th>Scope</th><th>Memory</th><th>Anon</th><th>Swap</th><th>Relative Share</th></tr></thead>
    <tbody>
      {scope_rows}
    </tbody>
  </table>

  <h2>Architectural Audit Findings ({})</h2>
  {finding_cards}

  <footer>Generated offline by <code>ramtier report</code> · Zero external scripts or telemetry · MIT License</footer>
</div>
</body>
</html>
"##,
        env!("CARGO_PKG_VERSION"),
        html_escape(&snap.os_name),
        html_escape(&snap.kernel_release),
        snap.cpu_count,
        html_escape(snap.compositor_name.as_deref().unwrap_or("none")),
        snap.mglru_mask
            .map(|m| format!("0x{m:04x}"))
            .unwrap_or_else(|| "off".to_string()),
        if snap.damon_available { "avail" } else { "no" },
        html_escape(if snap.thp.enabled.is_empty() {
            "n/a"
        } else {
            &snap.thp.enabled
        }),
        snap.mem_used_pct(),
        fmt_bytes(snap.mem_used()),
        fmt_bytes(snap.mem_total),
        fmt_bytes(snap.cached),
        fmt_signed_bytes(snap.total_zram_saved_bytes()),
        html_escape(&zram_summary),
        huge_mib,
        snap.psi_memory.some_avg10,
        snap.psi_memory.full_avg10,
        snap.vm_tunables
            .swappiness
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string()),
        snap.vmstat.workingset_refault_file,
        snap.vmstat.workingset_refault_anon,
        findings.len()
    )
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html_and_renders_valid_document() {
        let snap = SystemMemorySnapshot {
            os_name: "Linux".to_string(),
            kernel_release: "7.3.6-11-omarchy".to_string(),
            mem_total: 16 * 1024 * 1024 * 1024,
            mem_available: 8 * 1024 * 1024 * 1024,
            compositor_name: Some("<script>alert(1)</script>".to_string()),
            ..Default::default()
        };
        let html = render_html_report(&snap, &[]);
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }
}
