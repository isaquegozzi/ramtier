mod bench;
mod cli;
mod config;
mod json;
mod model;
mod platform;
mod policy;
mod report;

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use bench::{
    BenchConfig, BenchProfile, maybe_run_in_cgroup_chamber, run_adaptive_benchmark,
    run_algo_shootout, run_benchmark, run_folio_benchmark, run_hold_mem_worker,
    run_page_store_benchmark, run_prefilter_benchmark, run_reclaim_benchmark,
};
use cli::{
    format_audit_json, print_adaptive_bench, print_algo_shootout, print_audit_human,
    print_audit_json, print_bench_human, print_bench_json, print_bench_markdown, print_completions,
    print_folio_bench, print_learned_profiles, print_outcomes, print_page_store_bench,
    print_prefilter_bench, print_reclaim_bench_human, print_reclaim_bench_markdown,
};
use config::{
    default_learned_state_path, load_policy_config, load_policy_config_from, sample_config_text,
};
use model::TierAction;
use platform::{host_daemon_platform, host_platform};
use policy::{
    AdaptiveScopeLearner, PolicyConfig, PolicyState, audit_system, generate_profile_text,
    plan_actions,
};
use report::render_html_report;

fn main() {
    if let Err(err) = run() {
        eprintln!("ramtier error: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        print_usage();
        return Ok(());
    };

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!("ramtier {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "audit" => {
            let platform = host_platform();
            let as_json = args.iter().any(|a| a == "--json");
            let snap = platform.snapshot()?;
            let findings = audit_system(&snap);
            let learner =
                default_learned_state_path().map(|p| AdaptiveScopeLearner::load_from_file(&p));
            if as_json {
                print_audit_json(&snap, &findings, learner.as_ref());
            } else {
                print_audit_human(&snap, &findings);
            }
            Ok(())
        }
        "stream" => {
            let platform = host_platform();
            let mut interval_secs = 3u64;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--interval" {
                    i += 1;
                    let val = args.get(i).ok_or("--interval requires seconds")?;
                    interval_secs = val.parse().map_err(|_| "invalid --interval")?;
                }
                i += 1;
            }
            let state_path = default_learned_state_path();
            let mut stdout = std::io::stdout().lock();
            loop {
                if let Ok(snap) = platform.snapshot() {
                    let findings = audit_system(&snap);
                    let learner = state_path
                        .as_deref()
                        .map(AdaptiveScopeLearner::load_from_file);
                    if writeln!(
                        stdout,
                        "{}",
                        format_audit_json(&snap, &findings, learner.as_ref())
                    )
                    .is_err()
                    {
                        break;
                    }
                    let _ = stdout.flush();
                }
                thread::sleep(Duration::from_secs(interval_secs.max(1)));
            }
            Ok(())
        }
        "learned" => {
            let learner = default_learned_state_path()
                .map(|p| AdaptiveScopeLearner::load_from_file(&p))
                .unwrap_or_default();
            print_learned_profiles(&learner);
            Ok(())
        }
        "completions" => {
            let shell = args
                .get(1)
                .map(|s| s.as_str())
                .ok_or("usage: ramtier completions bash|zsh|fish")?;
            print_completions(shell)
        }
        "report" => {
            let platform = host_platform();
            let mut out_path = PathBuf::from("ramtier-report.html");
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--out" {
                    i += 1;
                    let val = args.get(i).ok_or("--out requires file path")?;
                    out_path = PathBuf::from(val);
                }
                i += 1;
            }
            let snap = platform.snapshot()?;
            let findings = audit_system(&snap);
            let html = render_html_report(&snap, &findings);
            fs::write(&out_path, html).map_err(|e| format!("{}: {e}", out_path.display()))?;
            println!("Wrote interactive HTML report -> {}", out_path.display());
            Ok(())
        }
        "plan" => {
            let platform = host_platform();
            let (cfg, dry_run, _) = parse_policy_flags(&args[1..])?;
            let snap = platform.snapshot()?;
            let mut state = PolicyState {
                learner: default_learned_state_path()
                    .map(|p| AdaptiveScopeLearner::load_from_file(&p))
                    .unwrap_or_default(),
                ..Default::default()
            };
            let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
            let outcomes: Vec<_> = actions.iter().map(|a| platform.apply(a, dry_run)).collect();
            print_outcomes(&outcomes, dry_run);
            Ok(())
        }
        "daemon" => {
            let platform = host_daemon_platform();
            let (cfg, dry_run, interval_secs) = parse_policy_flags(&args[1..])?;
            let state_path = default_learned_state_path();
            let mut state = PolicyState {
                learner: state_path
                    .as_deref()
                    .map(AdaptiveScopeLearner::load_from_file)
                    .unwrap_or_default(),
                ..Default::default()
            };
            eprintln!(
                "ramtier v{} daemon starting (mode={}, user_only={}, interval={}s, mem_trigger={:.0}%, min_idle={}s, learned={})",
                env!("CARGO_PKG_VERSION"),
                if dry_run { "dry-run" } else { "apply" },
                cfg.user_only,
                interval_secs,
                cfg.mem_used_trigger_pct,
                cfg.min_idle_secs,
                state.learner.profiles.len()
            );
            loop {
                match platform.snapshot() {
                    Ok(snap) => {
                        let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
                        if !actions.is_empty() {
                            let mut outcomes = Vec::with_capacity(actions.len());
                            let mut learned_dirty = false;
                            for a in &actions {
                                let before_opt =
                                    if !dry_run && matches!(a, TierAction::ReclaimCgroup { .. }) {
                                        platform.snapshot().ok()
                                    } else {
                                        None
                                    };
                                let outcome = platform.apply(a, dry_run);
                                if outcome.applied
                                    && let (
                                        Some(before_snap),
                                        TierAction::ReclaimCgroup { scope_name, .. },
                                    ) = (before_opt, a)
                                    && let Ok(after_snap) = platform.snapshot()
                                {
                                    let raw_name =
                                        scope_name.split(" [").next().unwrap_or(scope_name);
                                    if let Some(fb) = state.learner.observe_reclaim(
                                        raw_name,
                                        &before_snap,
                                        &after_snap,
                                        Instant::now(),
                                    ) {
                                        learned_dirty = true;
                                        eprintln!(
                                            "  [LEARNER] {} -> orig +{} MiB, mem +{} MiB, ratio {:.2}:1, class={}, huge_pages=+{}, quarantined={}",
                                            fb.scope_name,
                                            fb.delta_orig_bytes / (1024 * 1024),
                                            fb.delta_mem_bytes / (1024 * 1024),
                                            fb.observed_ratio,
                                            fb.class.as_str(),
                                            fb.delta_huge_pages,
                                            fb.quarantined
                                        );
                                    }
                                }
                                outcomes.push(outcome);
                            }
                            if learned_dirty
                                && let Some(ref p) = state_path
                                && let Err(e) = state.learner.save_to_file(p)
                            {
                                eprintln!("  [LEARNER] persist failed: {e}");
                            }
                            print_outcomes(&outcomes, dry_run);
                        }
                    }
                    Err(e) => eprintln!("snapshot error: {e}"),
                }
                thread::sleep(Duration::from_secs(interval_secs));
            }
        }
        "profile" => {
            let platform = host_platform();
            let mut mode = "auto".to_string();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--mode" {
                    i += 1;
                    mode = args.get(i).ok_or("--mode requires value")?.clone();
                }
                i += 1;
            }
            if mode == "config" {
                print!("{}", sample_config_text());
                return Ok(());
            }
            let snap = platform.snapshot()?;
            let text = generate_profile_text(&snap, &mode)?;
            print!("{text}");
            Ok(())
        }
        "bench" => {
            let platform = host_platform();
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 256usize;
            let mut rounds = 3usize;
            let mut unsafe_allow_large = false;
            let mut cgroup_high_mb: Option<usize> = None;
            let mut cgroup_max_mb: Option<usize> = None;
            let mut in_chamber = false;
            let mut as_json = false;
            let mut as_markdown = false;
            let mut no_header = false;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires a value")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires a value")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--rounds" => {
                        i += 1;
                        let val = args.get(i).ok_or("--rounds requires a value")?;
                        rounds = val.parse().map_err(|_| "invalid --rounds")?;
                    }
                    "--cgroup-high-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--cgroup-high-mb requires MiB")?;
                        cgroup_high_mb = Some(val.parse().map_err(|_| "invalid --cgroup-high-mb")?);
                    }
                    "--cgroup-max-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--cgroup-max-mb requires MiB")?;
                        cgroup_max_mb = Some(val.parse().map_err(|_| "invalid --cgroup-max-mb")?);
                    }
                    "--in-chamber" => in_chamber = true,
                    "--unsafe-allow-large" => unsafe_allow_large = true,
                    "--json" => as_json = true,
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench flag: {other}")),
                }
                i += 1;
            }

            let cfg = BenchConfig {
                profile,
                size_mb,
                rounds,
                unsafe_allow_large,
                cgroup_high_mb,
                cgroup_max_mb,
                in_chamber,
            };

            let mut out_flags = Vec::new();
            if as_json {
                out_flags.push("--json");
            }
            if as_markdown {
                out_flags.push("--markdown");
            }
            if no_header {
                out_flags.push("--no-header");
            }

            if let Some(chamber_res) = maybe_run_in_cgroup_chamber(&cfg, &out_flags) {
                return chamber_res;
            }

            let res = run_benchmark(platform.as_ref(), &cfg)?;
            if as_json {
                print_bench_json(&res);
            } else if as_markdown {
                print_bench_markdown(&res, no_header);
            } else {
                print_bench_human(&res);
            }
            Ok(())
        }
        "bench-reclaim" => {
            let platform = host_platform();
            let mut profile = BenchProfile::Browser;
            let mut size_mb = 256usize;
            let mut reclaim_mb = 200usize;
            let mut as_markdown = false;
            let mut no_header = false;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires a value")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires a value")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--reclaim-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--reclaim-mb requires a value")?;
                        reclaim_mb = val.parse().map_err(|_| "invalid --reclaim-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench-reclaim flag: {other}")),
                }
                i += 1;
            }

            let res = run_reclaim_benchmark(platform.as_ref(), profile, size_mb, reclaim_mb)?;
            if as_markdown {
                print_reclaim_bench_markdown(&res, no_header);
            } else {
                print_reclaim_bench_human(&res);
            }
            Ok(())
        }
        "bench-algos" => {
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 32usize;
            let mut as_markdown = false;
            let mut no_header = false;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires a value")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires a value")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench-algos flag: {other}")),
                }
                i += 1;
            }

            let rows = run_algo_shootout(profile, size_mb)?;
            print_algo_shootout(&rows, as_markdown, no_header);
            Ok(())
        }
        "bench-adaptive" => {
            let platform = host_platform();
            let mut size_mb_each = 192usize;
            let mut as_markdown = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires MiB")?;
                        size_mb_each = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    other => return Err(format!("unknown bench-adaptive flag: {other}")),
                }
                i += 1;
            }
            let (naive, adaptive) = run_adaptive_benchmark(platform.as_ref(), size_mb_each)?;
            print_adaptive_bench(&naive, &adaptive, as_markdown);
            Ok(())
        }
        "bench-prefilter" => {
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 32usize;
            let mut as_markdown = false;
            let mut no_header = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires profile")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires MiB")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench-prefilter flag: {other}")),
                }
                i += 1;
            }
            let res = run_prefilter_benchmark(profile, size_mb)?;
            print_prefilter_bench(&res, as_markdown, no_header);
            Ok(())
        }
        "bench-store" => {
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 32usize;
            let mut as_markdown = false;
            let mut no_header = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires profile")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires MiB")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench-store flag: {other}")),
                }
                i += 1;
            }
            let rows = run_page_store_benchmark(profile, size_mb)?;
            print_page_store_bench(&rows, as_markdown, no_header);
            Ok(())
        }
        "bench-folios" => {
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 32usize;
            let mut as_markdown = false;
            let mut no_header = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires profile")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires MiB")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    "--markdown" => as_markdown = true,
                    "--no-header" => no_header = true,
                    other => return Err(format!("unknown bench-folios flag: {other}")),
                }
                i += 1;
            }
            let rows = run_folio_benchmark(profile, size_mb)?;
            print_folio_bench(&rows, as_markdown, no_header);
            Ok(())
        }
        "_hold-mem" => {
            let mut profile = BenchProfile::Browser;
            let mut size_mb = 256usize;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" => {
                        i += 1;
                        let val = args.get(i).ok_or("--profile requires a value")?;
                        profile = BenchProfile::from_str(val)?;
                    }
                    "--size-mb" => {
                        i += 1;
                        let val = args.get(i).ok_or("--size-mb requires a value")?;
                        size_mb = val.parse().map_err(|_| "invalid --size-mb")?;
                    }
                    _ => {}
                }
                i += 1;
            }
            run_hold_mem_worker(profile, size_mb)
        }
        "watch" => {
            let platform = host_platform();
            let mut interval_secs = 2u64;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--interval" {
                    i += 1;
                    let val = args.get(i).ok_or("--interval requires seconds")?;
                    interval_secs = val.parse().map_err(|_| "invalid --interval")?;
                }
                i += 1;
            }
            loop {
                let snap = platform.snapshot()?;
                let findings = audit_system(&snap);
                print!("\x1b[2J\x1b[H");
                print_audit_human(&snap, &findings);
                thread::sleep(Duration::from_secs(interval_secs.max(1)));
            }
        }
        other => Err(format!("unknown command '{other}' (run `ramtier --help`)")),
    }
}

fn parse_policy_flags(args: &[String]) -> Result<(PolicyConfig, bool, u64), String> {
    let mut cfg = load_policy_config();
    let mut j = 0;
    while j < args.len() {
        if args[j] == "--config" {
            let p = args.get(j + 1).ok_or("--config requires path")?;
            cfg = load_policy_config_from(&PathBuf::from(p))?;
            j += 2;
        } else {
            j += 1;
        }
    }

    let mut dry_run = true;
    let mut interval_secs = 5u64;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
            }
            "--dry-run" => dry_run = true,
            "--apply" => dry_run = false,
            "--user-only" => cfg.user_only = true,
            "--interval" => {
                i += 1;
                let val = args.get(i).ok_or("--interval requires seconds")?;
                interval_secs = val.parse().map_err(|_| "invalid --interval")?;
            }
            "--mem-trigger" => {
                i += 1;
                let val = args.get(i).ok_or("--mem-trigger requires percentage")?;
                cfg.mem_used_trigger_pct = val.parse().map_err(|_| "invalid --mem-trigger")?;
            }
            "--min-idle" => {
                i += 1;
                let val = args.get(i).ok_or("--min-idle requires seconds")?;
                cfg.min_idle_secs = val.parse().map_err(|_| "invalid --min-idle")?;
            }
            "--frag-threshold" => {
                i += 1;
                let val = args.get(i).ok_or("--frag-threshold requires percentage")?;
                cfg.zram_compact_frag_pct = val.parse().map_err(|_| "invalid --frag-threshold")?;
            }
            other => return Err(format!("unknown flag: {other}")),
        }
        i += 1;
    }

    Ok((cfg, dry_run, interval_secs.max(1)))
}

fn print_usage() {
    println!(
        "ramtier v{} — Proactive tiered RAM compression & desktop memory toolkit

USAGE:
  ramtier audit [--json]
      Inspect RAM, ZRAM, Zswap, MGLRU, mTHP, DAMON, PSI, refaults, compositor focus (Hyprland/Sway/i3/Niri), and cgroup v2 scopes.

  ramtier report [--out FILE]
      Generate a self-contained dark-mode HTML dashboard with live audit + SVG benchmark charts.

  ramtier stream [--interval SECS]
      Emit newline-delimited JSON snapshots for status bars / Quickshell plugins.

  ramtier plan [--config PATH] [--dry-run | --apply] [--user-only] [--mem-trigger PCT] [--min-idle SECS]
      Compute (or apply) one tick of proactive tiered memory actions.

  ramtier daemon [--config PATH] [--dry-run | --apply] [--user-only] [--interval SECS] [--mem-trigger PCT] [--min-idle SECS]
      Run continuously with persistent per-scope compressibility learning, safety exclusions, and PSI hysteresis.

  ramtier learned
      Show persisted per-app compressibility classifications (~/.local/state/ramtier/learned.tsv).

  ramtier profile [--mode auto|zram-2stage|zram-low-memory|zswap-disk|user-daemon|config]
      Generate tailored drop-in configuration snippets or a sample config.conf.

  ramtier bench [--profile mixed|browser|ai] [--size-mb N] [--rounds N] [--cgroup-high-mb M] [--cgroup-max-mb K] [--json | --markdown [--no-header]]
      Run a safe desktop memory benchmark (optionally inside an isolated cgroup v2 swap pressure chamber).

  ramtier bench-reclaim [--profile browser|mixed|ai] [--size-mb N] [--reclaim-mb R] [--markdown [--no-header]]
      Live rootless proof-of-concept: execute real cgroup v2 memory.reclaim and measure net DRAM freed + wake-up.

  ramtier bench-adaptive [--size-mb N] [--markdown]
      Live rootless A/B proof: Naive Reclaim vs. Closed-Loop Adaptive Reclaim on simultaneous browser + ai-local scopes.

  ramtier bench-prefilter [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Microbenchmark the fast 4 KiB page entropy pre-filter (ns/page, GiB/s scan speed, zstd CPU saved).

  ramtier bench-store [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Benchmark the portable pure-Rust TieredPageStore (Redox OS / FreeBSD prototype) with bit-exact verification.

  ramtier bench-folios [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Compare 4 KiB vs. 16/64 KiB Monolithic vs. Entropy-Gated Large Folio compression (LZ4 & 10-bit LUT Huffman).

  ramtier bench-algos [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Compare installed compressors (lzop, lz4, zstd -1/-3/-6) with strict independent 4 KiB page ratios.

  ramtier completions <bash|zsh|fish>
      Generate shell completion script.

  ramtier watch [--interval SECS]
      Live terminal dashboard of memory tiers and top app scopes.

  ramtier --version | -V
      Print version information.",
        env!("CARGO_PKG_VERSION")
    );
}
