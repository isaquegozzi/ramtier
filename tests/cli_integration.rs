use std::fs;
use std::process::Command;

fn ramtier_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ramtier"))
}

#[test]
fn cli_help_shows_version_and_commands() {
    let out = ramtier_bin().arg("--help").output().expect("run --help");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ramtier v1.0.0"));
    assert!(stdout.contains("bench-folios"));
    assert!(stdout.contains("bench-store"));
    assert!(stdout.contains("report"));

    let ver = ramtier_bin()
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver.status.success());
    assert_eq!(String::from_utf8_lossy(&ver.stdout).trim(), "ramtier 1.0.0");
}

#[test]
fn cli_audit_json_emits_v08_telemetry() {
    let out = ramtier_bin()
        .args(["audit", "--json"])
        .output()
        .expect("run audit --json");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trimmed = stdout.trim();
    assert!(trimmed.starts_with('{') && trimmed.ends_with('}'));
    assert!(trimmed.contains("\"thp_enabled\""));
    assert!(trimmed.contains("\"workingset_refault_file\""));
    assert!(trimmed.contains("\"thp_swpout\""));
    assert!(trimmed.contains("\"zram\""));
    assert!(trimmed.contains("\"findings\""));
}

#[test]
fn cli_profile_config_and_completions() {
    let cfg = ramtier_bin()
        .args(["profile", "--mode", "config"])
        .output()
        .expect("run profile --mode config");
    assert!(cfg.status.success());
    let cfg_out = String::from_utf8_lossy(&cfg.stdout);
    assert!(cfg_out.contains("mem_used_trigger_pct"));
    assert!(cfg_out.contains("exclude_scopes ="));

    for shell in ["bash", "zsh", "fish"] {
        let comp = ramtier_bin()
            .args(["completions", shell])
            .output()
            .expect("run completions");
        assert!(comp.status.success(), "completions failed for {shell}");
        let s = String::from_utf8_lossy(&comp.stdout);
        assert!(s.contains("bench-folios"));
        assert!(s.contains("report"));
    }
}

#[test]
fn cli_fast_benchmarks_are_bit_exact() {
    let pre = ramtier_bin()
        .args(["bench-prefilter", "--profile", "mixed", "--size-mb", "4"])
        .output()
        .expect("run bench-prefilter");
    assert!(pre.status.success());
    assert!(String::from_utf8_lossy(&pre.stdout).contains("ns/page"));

    let store = ramtier_bin()
        .args(["bench-store", "--profile", "browser", "--size-mb", "4"])
        .output()
        .expect("run bench-store");
    assert!(store.status.success());
    let store_out = String::from_utf8_lossy(&store.stdout);
    assert!(store_out.contains("tier2-lz4+huffman"));
    assert!(store_out.contains("bit_exact=true"));

    let folios = ramtier_bin()
        .args(["bench-folios", "--profile", "browser", "--size-mb", "4"])
        .output()
        .expect("run bench-folios");
    assert!(folios.status.success());
    let folios_out = String::from_utf8_lossy(&folios.stdout);
    assert!(folios_out.contains("4 KiB"));
    assert!(folios_out.contains("16 KiB"));
    assert!(folios_out.contains("64 KiB"));
    assert!(folios_out.contains("entropy-gated"));
    assert!(folios_out.contains("bit_exact=true"));
}

#[test]
fn cli_report_writes_self_contained_html() {
    let tmp = std::env::temp_dir().join(format!("ramtier-e2e-report-{}.html", std::process::id()));
    let out = ramtier_bin()
        .args(["report", "--out", tmp.to_str().unwrap()])
        .output()
        .expect("run report");
    assert!(out.status.success());
    let html = fs::read_to_string(&tmp).expect("read generated report");
    let _ = fs::remove_file(&tmp);
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("ramtier v1.0.0"));
    assert!(html.contains("Large Folios: Monolithic vs. Entropy-Gated"));
    assert!(html.contains("THP:"));
    assert!(html.contains("refaults"));
}
