mod bench;
mod cli;
mod json;
mod model;
mod platform;
mod policy;

use std::env;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use bench::{BenchConfig, BenchProfile, run_benchmark};
use cli::{
    print_audit_human, print_audit_json, print_bench_human, print_bench_json, print_bench_markdown,
    print_outcomes,
};
use platform::MemoryPlatform;
use platform::linux::LinuxPlatform;
use policy::{PolicyConfig, PolicyState, audit_system, plan_actions};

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

    let platform = LinuxPlatform;

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "audit" => {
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
        "plan" => {
            let (cfg, dry_run, _) = parse_policy_flags(&args[1..])?;
            let snap = platform.snapshot()?;
            let mut state = PolicyState::default();
            let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
            let outcomes: Vec<_> = actions
                .iter()
                .map(|a| platform.apply(a, dry_run))
                .collect();
            print_outcomes(&outcomes, dry_run);
            Ok(())
        }
        "daemon" => {
            let (cfg, dry_run, interval_secs) = parse_policy_flags(&args[1..])?;
            let mut state = PolicyState::default();
            eprintln!(
                "ramtier daemon starting (mode={}, interval={}s, mem_trigger={:.0}%)",
                if dry_run { "dry-run" } else { "apply" },
                interval_secs,
                cfg.mem_used_trigger_pct
            );
            loop {
                match platform.snapshot() {
                    Ok(snap) => {
                        let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
                        if !actions.is_empty() {
                            let outcomes: Vec<_> = actions
                                .iter()
                                .map(|a| platform.apply(a, dry_run))
                                .collect();
                            print_outcomes(&outcomes, dry_run);
                        }
                    }
                    Err(e) => eprintln!("snapshot error: {e}"),
                }
                thread::sleep(Duration::from_secs(interval_secs));
            }
        }
        "bench" => {
            let mut profile = BenchProfile::Mixed;
            let mut size_mb = 256usize;
            let mut rounds = 3usize;
            let mut unsafe_allow_large = false;
            let mut as_json = false;
            let mut as_markdown = false;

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
                    "--unsafe-allow-large" => unsafe_allow_large = true,
                    "--json" => as_json = true,
                    "--markdown" => as_markdown = true,
                    other => return Err(format!("unknown bench flag: {other}")),
                }
                i += 1;
            }

            let res = run_benchmark(
                &platform,
                &BenchConfig {
                    profile,
                    size_mb,
                    rounds,
                    unsafe_allow_large,
                },
            )?;

            if as_json {
                print_bench_json(&res);
            } else if as_markdown {
                print_bench_markdown(&res);
            } else {
                print_bench_human(&res);
            }
            Ok(())
        }
        "watch" => {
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
        "ramtier — Proactive tiered RAM compression & desktop memory toolkit

USAGE:
  ramtier audit [--json]
      Inspect RAM, ZRAM, Zswap, MGLRU, DAMON, PSI, Hyprland focus, and cgroup v2 scopes.

  ramtier plan [--dry-run | --apply] [--mem-trigger PCT] [--frag-threshold PCT]
      Compute (or apply) one tick of proactive tiered memory actions.

  ramtier daemon [--dry-run | --apply] [--interval SECS] [--mem-trigger PCT]
      Run continuously with cooldowns, foreground protection, and PSI hysteresis.

  ramtier bench [--profile mixed|browser|ai] [--size-mb N] [--rounds N] [--json | --markdown]
      Run a safe, bounded desktop memory benchmark and capture kernel counter deltas.

  ramtier watch [--interval SECS]
      Live terminal dashboard of memory tiers and top app scopes."
    );
}
