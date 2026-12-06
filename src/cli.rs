use crate::bench::BenchResult;
use crate::json::json_escape;
use crate::model::{ActionOutcome, AuditFinding, SystemMemorySnapshot, TierAction};

const KIB: f64 = 1024.0;
const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn fmt_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn fmt_signed_bytes(bytes: i64) -> String {
    let sign = if bytes >= 0 { "+" } else { "-" };
    format!("{sign}{}", fmt_bytes(bytes.unsigned_abs()))
}

pub fn print_audit_human(snap: &SystemMemorySnapshot, findings: &[AuditFinding]) {
    println!("=== ramtier system memory audit ===");
    println!(
        "OS / Kernel : {} {} ({} CPUs, load1m={:.2})",
        snap.os_name, snap.kernel_release, snap.cpu_count, snap.loadavg_1m
    );
    println!(
        "RAM         : {} used / {} total ({:.1}%), available={}, page-cache={}",
        fmt_bytes(snap.mem_used()),
        fmt_bytes(snap.mem_total),
        snap.mem_used_pct(),
        fmt_bytes(snap.mem_available),
        fmt_bytes(snap.cached)
    );
    println!(
        "Swap        : {} used / {} total | zram net RAM saved: {}",
        fmt_bytes(snap.swap_used()),
        fmt_bytes(snap.swap_total),
        fmt_signed_bytes(snap.total_zram_saved_bytes())
    );
    println!(
        "PSI Memory  : some avg10={:.2}% avg60={:.2}% (total={}ms) | full avg10={:.2}% (total={}ms)",
        snap.psi_memory.some_avg10,
        snap.psi_memory.some_avg60,
        snap.psi_memory.some_total_us / 1000,
        snap.psi_memory.full_avg10,
        snap.psi_memory.full_total_us / 1000
    );
    println!(
        "Subsystems  : MGLRU={} | DAMON={} (reclaim={}) | zswap={} (alg={}, pool={}%, accept={}%, shrinker={})",
        snap.mglru_mask
            .map(|m| format!("0x{m:04x}"))
            .unwrap_or_else(|| "off".to_string()),
        if snap.damon_available { "avail" } else { "no" },
        if snap.damon_reclaim_enabled { "on" } else { "off" },
        if !snap.zswap.present {
            "n/a"
        } else if snap.zswap.enabled {
            "ON"
        } else {
            "off"
        },
        if snap.zswap.compressor.is_empty() {
            "-"
        } else {
            &snap.zswap.compressor
        },
        snap.zswap.max_pool_percent,
        snap.zswap.accept_threshold_percent,
        if snap.zswap.shrinker_enabled { "Y" } else { "N" }
    );
    println!(
        "VM Tunables : swappiness={} | page-cluster={} | watermark_scale={} | watermark_boost={} | vfs_cache_pressure={}",
        opt_u32(snap.vm_tunables.swappiness),
        opt_u32(snap.vm_tunables.page_cluster),
        opt_u32(snap.vm_tunables.watermark_scale_factor),
        opt_u32(snap.vm_tunables.watermark_boost_factor),
        opt_u32(snap.vm_tunables.vfs_cache_pressure)
    );

    if !snap.swaps.is_empty() {
        println!("\n-- Swap Devices --");
        for s in &snap.swaps {
            println!(
                "  {:<24} {:<10} pri={:<4} used={:>9} / {:>9}",
                s.filename,
                s.kind,
                s.priority,
                fmt_bytes(s.used_bytes),
                fmt_bytes(s.size_bytes)
            );
        }
    }

    if !snap.zram_devices.is_empty() {
        println!("\n-- ZRAM Compression Tiers --");
        for z in &snap.zram_devices {
            println!(
                "  {} [{}] size={} | orig={} -> compr={} (ratio {:.2}:1, eff {:.2}:1) | mem_used={} (frag {:.1}%)",
                z.name,
                z.active_algorithm,
                fmt_bytes(z.disksize),
                fmt_bytes(z.orig_data_size),
                fmt_bytes(z.compr_data_size),
                z.compression_ratio(),
                z.effective_ratio(),
                fmt_bytes(z.mem_used_total),
                z.fragmentation_pct()
            );
            println!(
                "    recomp={} (kernel={}) | backing_dev={} | compressed_writeback={} (kernel={})",
                if z.recomp_algorithms.is_empty() {
                    "none".to_string()
                } else {
                    z.recomp_algorithms.join(", ")
                },
                yes_no(z.supports_recomp),
                z.backing_dev.as_deref().unwrap_or("none"),
                yes_no(z.compressed_writeback_enabled),
                yes_no(z.supports_compressed_writeback)
            );
            println!(
                "    huge_pages={} ({} now, {} since boot) | same_pages={} | compacted={}",
                z.huge_pages,
                fmt_bytes(z.huge_pages_bytes(snap.page_size)),
                fmt_bytes(z.huge_pages_since_bytes(snap.page_size)),
                z.same_pages,
                z.pages_compacted
            );
        }
    }

    if let Some(h) = &snap.hyprland {
        println!(
            "\n-- Compositor (Hyprland IPC) --\n  active_window={} (pid={}) | tracked_windows={} | active_workspaces={:?}",
            h.active_window_class.as_deref().unwrap_or("none"),
            h.active_window_pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".to_string()),
            h.windows.len(),
            h.active_workspace_ids
        );
    }

    if !snap.scopes.is_empty() {
        println!("\n-- Top User App Scopes (cgroup v2 app.slice) --");
        for s in snap.scopes.iter().take(8) {
            let tag = if s.is_focused {
                "FOCUSED"
            } else if s.is_visible_on_active_workspace {
                "VISIBLE"
            } else {
                "BG"
            };
            let cls = if s.window_classes.is_empty() {
                String::new()
            } else {
                format!(" ({})", s.window_classes.join(","))
            };
            println!(
                "  [{:<7}] {:<40} mem={:>9} anon={:>9} file={:>9} swap={:>9} pids={:<3}{}",
                tag,
                truncate(&s.name, 40),
                fmt_bytes(s.memory_current),
                fmt_bytes(s.anon_bytes),
                fmt_bytes(s.file_bytes),
                fmt_bytes(s.swap_current),
                s.pids.len(),
                cls
            );
        }
    }

    println!("\n-- Architectural Findings ({}) --", findings.len());
    if findings.is_empty() {
        println!("  No issues detected.");
    } else {
        for f in findings {
            println!("  [{}] {} ({})", f.severity.as_str(), f.title, f.id);
            println!("      Detail: {}", f.detail);
            println!("      Action: {}", f.recommendation);
        }
    }
}

pub fn print_audit_json(snap: &SystemMemorySnapshot, findings: &[AuditFinding]) {
    let mut zram_items = Vec::new();
    for z in &snap.zram_devices {
        zram_items.push(format!(
            "{{\"name\":{},\"algorithm\":{},\"disksize\":{},\"orig_data_size\":{},\"compr_data_size\":{},\"mem_used_total\":{},\"compression_ratio\":{:.3},\"fragmentation_pct\":{:.2},\"huge_pages\":{},\"huge_pages_bytes\":{},\"supports_recomp\":{},\"recomp_configured\":{},\"supports_compressed_writeback\":{},\"compressed_writeback_enabled\":{},\"backing_dev\":{}}}",
            json_escape(&z.name),
            json_escape(&z.active_algorithm),
            z.disksize,
            z.orig_data_size,
            z.compr_data_size,
            z.mem_used_total,
            z.compression_ratio(),
            z.fragmentation_pct(),
            z.huge_pages,
            z.huge_pages_bytes(snap.page_size),
            z.supports_recomp,
            !z.recomp_algorithms.is_empty(),
            z.supports_compressed_writeback,
            z.compressed_writeback_enabled,
            z.backing_dev
                .as_deref()
                .map(json_escape)
                .unwrap_or_else(|| "null".to_string())
        ));
    }

    let mut finding_items = Vec::new();
    for f in findings {
        finding_items.push(format!(
            "{{\"id\":{},\"severity\":{},\"title\":{},\"detail\":{},\"recommendation\":{}}}",
            json_escape(f.id),
            json_escape(f.severity.as_str()),
            json_escape(&f.title),
            json_escape(&f.detail),
            json_escape(&f.recommendation)
        ));
    }

    println!(
        "{{\"os\":{},\"kernel\":{},\"mem_total\":{},\"mem_available\":{},\"mem_used_pct\":{:.2},\"swap_total\":{},\"swap_used\":{},\"zram_net_saved_bytes\":{},\"psi_some_avg10\":{:.2},\"psi_full_avg10\":{:.2},\"zswap_enabled\":{},\"mglru_enabled\":{},\"damon_available\":{},\"hyprland_connected\":{},\"zram\":[{}],\"findings\":[{}]}}",
        json_escape(&snap.os_name),
        json_escape(&snap.kernel_release),
        snap.mem_total,
        snap.mem_available,
        snap.mem_used_pct(),
        snap.swap_total,
        snap.swap_used(),
        snap.total_zram_saved_bytes(),
        snap.psi_memory.some_avg10,
        snap.psi_memory.full_avg10,
        snap.zswap.enabled,
        snap.mglru_mask.unwrap_or(0) != 0,
        snap.damon_available,
        snap.hyprland.is_some(),
        zram_items.join(","),
        finding_items.join(",")
    );
}

pub fn print_outcomes(outcomes: &[ActionOutcome], dry_run: bool) {
    let mode = if dry_run { "DRY-RUN" } else { "APPLY" };
    if outcomes.is_empty() {
        println!("[{mode}] No tiered actions triggered for current thresholds/cooldowns.");
        return;
    }
    println!("[{mode}] Planned {} action(s):", outcomes.len());
    for o in outcomes {
        let status = if o.applied {
            "APPLIED"
        } else if dry_run {
            "DRY-RUN"
        } else {
            "FAILED"
        };
        match &o.action {
            TierAction::ReclaimCgroup {
                scope_name,
                bytes,
                reason,
                ..
            } => {
                println!(
                    "  - [{status}] RECLAIM_CGROUP {} -> {} | {} ({})",
                    scope_name,
                    fmt_bytes(*bytes),
                    reason,
                    o.message
                );
            }
            TierAction::MarkZramIdle {
                device,
                age_secs,
                reason,
            } => {
                println!(
                    "  - [{status}] MARK_ZRAM_IDLE {} age={}s | {} ({})",
                    device, age_secs, reason, o.message
                );
            }
            TierAction::RecompressZram {
                device,
                target,
                reason,
            } => {
                println!(
                    "  - [{status}] RECOMPRESS_ZRAM {} ({}) | {} ({})",
                    device, target, reason, o.message
                );
            }
            TierAction::WritebackZram {
                device,
                mode,
                reason,
            } => {
                println!(
                    "  - [{status}] WRITEBACK_ZRAM {} ({}) | {} ({})",
                    device, mode, reason, o.message
                );
            }
            TierAction::CompactZram { device, reason } => {
                println!(
                    "  - [{status}] COMPACT_ZRAM {} | {} ({})",
                    device, reason, o.message
                );
            }
        }
    }
}

pub fn print_bench_human(r: &BenchResult) {
    println!("=== ramtier benchmark result ===");
    println!(
        "Profile       : {} | Size: {} MiB | Rounds: {} | Entropy: {:.2} bits/byte",
        r.profile.as_str(),
        r.size_mb,
        r.rounds,
        r.est_entropy_bits_per_byte
    );
    println!(
        "System        : kernel={} | zram_alg={} | zswap={} | swappiness={}",
        r.kernel_release,
        r.active_zram_alg,
        if r.zswap_enabled { "ON" } else { "off" },
        opt_u32(r.swappiness)
    );
    println!("Fill Speed    : {:.1} MiB/s", r.fill_throughput_mib_s);
    println!(
        "Seq 1MiB Lat  : p50={:.1} us | p95={:.1} us | p99={:.1} us",
        r.seq_p50_us, r.seq_p95_us, r.seq_p99_us
    );
    println!(
        "Rand 64p Lat  : p50={:.1} us | p95={:.1} us | p99={:.1} us",
        r.rand_p50_us, r.rand_p95_us, r.rand_p99_us
    );
    println!(
        "PSI Delta     : some=+{} us | full=+{} us",
        r.psi_some_delta_us, r.psi_full_delta_us
    );
    println!(
        "VMStat Delta  : pswpin=+{} | pswpout=+{} | kswapd_steal=+{} | direct_steal=+{} | majfault=+{}",
        r.pswpin_delta,
        r.pswpout_delta,
        r.pgsteal_kswapd_delta,
        r.pgsteal_direct_delta,
        r.pgmajfault_delta
    );
    println!(
        "ZRAM Delta    : orig={} | compr={} | huge_pages={:+} | ratio_after={:.2}:1",
        fmt_signed_bytes(r.zram_orig_delta_bytes),
        fmt_signed_bytes(r.zram_compr_delta_bytes),
        r.zram_huge_pages_delta,
        r.zram_ratio_after
    );
}

pub fn print_bench_markdown(r: &BenchResult) {
    println!(
        "| Profile | Size | ZRAM Alg | Zswap | Fill (MiB/s) | Seq p95 (us) | Rand p95 (us) | PSI Some (+us) | Direct Steal | ZRAM Ratio |"
    );
    println!("| :--- | ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |");
    println!(
        "| `{}` | {} MiB | `{}` | {} | {:.1} | {:.1} | {:.1} | {} | {} | {:.2}:1 |",
        r.profile.as_str(),
        r.size_mb,
        r.active_zram_alg,
        if r.zswap_enabled { "ON" } else { "off" },
        r.fill_throughput_mib_s,
        r.seq_p95_us,
        r.rand_p95_us,
        r.psi_some_delta_us,
        r.pgsteal_direct_delta,
        r.zram_ratio_after
    );
}

pub fn print_bench_json(r: &BenchResult) {
    println!(
        "{{\"profile\":{},\"size_mb\":{},\"rounds\":{},\"kernel\":{},\"zram_alg\":{},\"zswap_enabled\":{},\"entropy_bits_per_byte\":{:.3},\"fill_mib_s\":{:.2},\"seq_p50_us\":{:.2},\"seq_p95_us\":{:.2},\"seq_p99_us\":{:.2},\"rand_p50_us\":{:.2},\"rand_p95_us\":{:.2},\"rand_p99_us\":{:.2},\"psi_some_delta_us\":{},\"psi_full_delta_us\":{},\"pswpin_delta\":{},\"pswpout_delta\":{},\"pgsteal_direct_delta\":{},\"zram_orig_delta_bytes\":{},\"zram_compr_delta_bytes\":{},\"zram_huge_pages_delta\":{},\"zram_ratio_after\":{:.3}}}",
        json_escape(r.profile.as_str()),
        r.size_mb,
        r.rounds,
        json_escape(&r.kernel_release),
        json_escape(&r.active_zram_alg),
        r.zswap_enabled,
        r.est_entropy_bits_per_byte,
        r.fill_throughput_mib_s,
        r.seq_p50_us,
        r.seq_p95_us,
        r.seq_p99_us,
        r.rand_p50_us,
        r.rand_p95_us,
        r.rand_p99_us,
        r.psi_some_delta_us,
        r.psi_full_delta_us,
        r.pswpin_delta,
        r.pswpout_delta,
        r.pgsteal_direct_delta,
        r.zram_orig_delta_bytes,
        r.zram_compr_delta_bytes,
        r.zram_huge_pages_delta,
        r.zram_ratio_after
    );
}

fn opt_u32(v: Option<u32>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string())
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
