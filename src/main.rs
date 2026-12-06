mod bench;
mod cli;
mod entropy;
mod json;
mod model;
mod platform;
mod policy;

use std::env;
use std::io::Write;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use bench::{
    BenchConfig, BenchProfile, maybe_run_in_cgroup_chamber, run_adaptive_benchmark,
    run_algo_shootout, run_benchmark, run_hold_mem_worker, run_prefilter_benchmark,
    run_reclaim_benchmark,
};
use cli::{
    format_audit_json, print_adaptive_bench, print_algo_shootout, print_audit_human,
    print_audit_json, print_bench_human, print_bench_json, print_bench_markdown, print_outcomes,
    print_prefilter_bench, print_reclaim_bench_human, print_reclaim_bench_markdown,
};
use model::TierAction;
use platform::MemoryPlatform;
use platform::linux::LinuxPlatform;
use policy::{PolicyConfig, PolicyState, audit_system, generate_profile_text, plan_actions};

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
        "audit" => {
            let platform = LinuxPlatform::new();
            let as_json = args.iter().any(|a| a == "--json");
            let snap = platform.snapshot()?;
            let findings = audit_system(&snap);
            if as_json {
                print_audit_json(&snap, &findings);
            } else {
                print_audit_human(&snap, &findings);
            }
            Ok(())
        }
        "stream" => {
            let platform = LinuxPlatform::new();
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
            let mut stdout = std::io::stdout().lock();
            loop {
                if let Ok(snap) = platform.snapshot() {
                    let findings = audit_system(&snap);
                    if writeln!(stdout, "{}", format_audit_json(&snap, &findings)).is_err() {
                        break;
                    }
                    let _ = stdout.flush();
                }
                thread::sleep(Duration::from_secs(interval_secs.max(1)));
            }
            Ok(())
        }
        "plan" => {
            let platform = LinuxPlatform::new();
            let (cfg, dry_run, _) = parse_policy_flags(&args[1..])?;
            let snap = platform.snapshot()?;
            let mut state = PolicyState::default();
            let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
            let outcomes: Vec<_> = actions.iter().map(|a| platform.apply(a, dry_run)).collect();
            print_outcomes(&outcomes, dry_run);
            Ok(())
        }
        "daemon" => {
            let platform = LinuxPlatform::with_hyprland_events();
            let (cfg, dry_run, interval_secs) = parse_policy_flags(&args[1..])?;
            let mut state = PolicyState::default();
            eprintln!(
                "ramtier daemon starting (mode={}, user_only={}, interval={}s, mem_trigger={:.0}%, min_idle={}s)",
                if dry_run { "dry-run" } else { "apply" },
                cfg.user_only,
                interval_secs,
                cfg.mem_used_trigger_pct,
                cfg.min_idle_secs
            );
            loop {
                match platform.snapshot() {
                    Ok(snap) => {
                        let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
                        if !actions.is_empty() {
                            let mut outcomes = Vec::with_capacity(actions.len());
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
                            print_outcomes(&outcomes, dry_run);
                        }
                    }
                    Err(e) => eprintln!("snapshot error: {e}"),
                }
                thread::sleep(Duration::from_secs(interval_secs));
            }
        }
        "profile" => {
            let platform = LinuxPlatform::new();
            let mut mode = "auto".to_string();
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--mode" {
                    i += 1;
                    mode = args.get(i).ok_or("--mode requires value")?.clone();
                }
                i += 1;
            }
            let snap = platform.snapshot()?;
            let text = generate_profile_text(&snap, &mode)?;
            print!("{text}");
            Ok(())
        }
        "bench" => {
            let platform = LinuxPlatform::new();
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

            let res = run_benchmark(&platform, &cfg)?;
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
            let platform = LinuxPlatform::new();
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

            let res = run_reclaim_benchmark(&platform, profile, size_mb, reclaim_mb)?;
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
            let platform = LinuxPlatform::new();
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
            let (naive, adaptive) = run_adaptive_benchmark(&platform, size_mb_each)?;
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
            let platform = LinuxPlatform::new();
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
    let mut cfg = PolicyConfig::default();
    let mut dry_run = true;
    let mut interval_secs = 5u64;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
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
        "ramtier v0.3.0 — Proactive tiered RAM compression & desktop memory toolkit

USAGE:
  ramtier audit [--json]
      Inspect RAM, ZRAM, Zswap, MGLRU, DAMON, PSI, compositor focus (Hyprland/Sway/i3/Niri), and cgroup v2 scopes.

  ramtier stream [--interval SECS]
      Emit newline-delimited JSON snapshots for status bars / Quickshell plugins.

  ramtier plan [--dry-run | --apply] [--user-only] [--mem-trigger PCT] [--min-idle SECS]
      Compute (or apply) one tick of proactive tiered memory actions.

  ramtier daemon [--dry-run | --apply] [--user-only] [--interval SECS] [--mem-trigger PCT] [--min-idle SECS]
      Run continuously with closed-loop per-scope compressibility learning, compositor focus tracking, and PSI hysteresis.

  ramtier profile [--mode auto|zram-2stage|zram-low-memory|zswap-disk|user-daemon]
      Generate tailored drop-in configuration snippets for the detected host.

  ramtier bench [--profile mixed|browser|ai] [--size-mb N] [--rounds N] [--cgroup-high-mb M] [--cgroup-max-mb K] [--json | --markdown [--no-header]]
      Run a safe desktop memory benchmark (optionally inside an isolated cgroup v2 swap pressure chamber).

  ramtier bench-reclaim [--profile browser|mixed|ai] [--size-mb N] [--reclaim-mb R] [--markdown [--no-header]]
      Live rootless proof-of-concept: spawn an isolated scope, execute real cgroup v2 memory.reclaim,
      measure net DRAM freed into ZRAM, and time full working-set wake-up latency.

  ramtier bench-adaptive [--size-mb N] [--markdown]
      Live rootless A/B proof: Naive Reclaim vs. Closed-Loop Adaptive Reclaim on simultaneous browser + ai-local scopes.

  ramtier bench-prefilter [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Microbenchmark the fast 4 KiB page entropy pre-filter (ns/page, GiB/s scan speed, zstd CPU saved).

  ramtier bench-algos [--profile mixed|browser|ai] [--size-mb N] [--markdown [--no-header]]
      Compare installed compressors (lzop, lz4, zstd -1/-3/-6) with strict independent 4 KiB page ratios.

  ramtier watch [--interval SECS]
      Live terminal dashboard of memory tiers and top app scopes."
    );
}
