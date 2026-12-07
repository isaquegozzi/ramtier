use crate::bench::{
    AdaptiveStrategyMetrics, AlgoBenchRow, BenchResult, FolioBenchResult, PageStoreBenchResult,
    PrefilterBenchResult, ReclaimBenchResult,
};
use crate::json::json_escape;
use crate::model::{ActionOutcome, AuditFinding, SystemMemorySnapshot, TierAction};
use crate::policy::AdaptiveScopeLearner;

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
        if snap.damon_reclaim_enabled {
            "on"
        } else {
            "off"
        },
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
        if snap.zswap.shrinker_enabled {
            "Y"
        } else {
            "N"
        }
    );
    println!(
        "VM Tunables : swappiness={} | page-cluster={} | watermark_scale={} | watermark_boost={} | vfs_cache_pressure={}",
        opt_u32(snap.vm_tunables.swappiness),
        opt_u32(snap.vm_tunables.page_cluster),
        opt_u32(snap.vm_tunables.watermark_scale_factor),
        opt_u32(snap.vm_tunables.watermark_boost_factor),
        opt_u32(snap.vm_tunables.vfs_cache_pressure)
    );
    if !snap.thp.enabled.is_empty() || snap.thp.mthp_sizes_present > 0 {
        let mthp_desc = if snap.thp.active_mthp_sizes.is_empty() {
            format!(
                "none ({} intermediate orders available)",
                snap.thp.mthp_sizes_present
            )
        } else {
            snap.thp.active_mthp_sizes.join(", ")
        };
        println!(
            "THP / mTHP  : enabled={} | defrag={} | active_mthp={}",
            if snap.thp.enabled.is_empty() {
                "-"
            } else {
                &snap.thp.enabled
            },
            if snap.thp.defrag.is_empty() {
                "-"
            } else {
                &snap.thp.defrag
            },
            mthp_desc
        );
    }
    println!(
        "Refaults    : workingset_anon={} | workingset_file={} | thp_swpout={} (fallback={})",
        snap.vmstat.workingset_refault_anon,
        snap.vmstat.workingset_refault_file,
        snap.vmstat.thp_swpout,
        snap.vmstat.thp_swpout_fallback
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
                "  {} [{}] size={} | orig={} -> compr={} (ratio {:.2}:1, eff {:.2}:1) | mem_used={} (frag {:.1}%, writable={})",
                z.name,
                z.active_algorithm,
                fmt_bytes(z.disksize),
                fmt_bytes(z.orig_data_size),
                fmt_bytes(z.compr_data_size),
                z.compression_ratio(),
                z.effective_ratio(),
                fmt_bytes(z.mem_used_total),
                z.fragmentation_pct(),
                yes_no(z.sysfs_writable)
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
            "\n-- Compositor ({} IPC) --\n  active_window={} (pid={}) | tracked_windows={} | active_workspaces={:?}",
            snap.compositor_name.as_deref().unwrap_or("Wayland"),
            h.active_window_class.as_deref().unwrap_or("none"),
            h.active_window_pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".to_string()),
            h.windows.len(),
            h.active_workspace_ids
        );
    }

    if !snap.scopes.is_empty() {
        let writable_cnt = snap.scopes.iter().filter(|s| s.reclaim_writable).count();
        println!(
            "\n-- Top User App Scopes (cgroup v2 app.slice, {writable_cnt}/{} reclaim-writable) --",
            snap.scopes.len()
        );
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
                "  [{:<7}] {:<38} mem={:>9} anon={:>9} file={:>9} swap={:>9} pids={:<3}{}",
                tag,
                truncate(&s.name, 38),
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

pub fn format_audit_json(
    snap: &SystemMemorySnapshot,
    findings: &[AuditFinding],
    learner: Option<&AdaptiveScopeLearner>,
) -> String {
    let mut zram_items = Vec::new();
    for z in &snap.zram_devices {
        zram_items.push(format!(
            "{{\"name\":{},\"algorithm\":{},\"disksize\":{},\"orig_data_size\":{},\"compr_data_size\":{},\"mem_used_total\":{},\"compression_ratio\":{:.3},\"effective_ratio\":{:.3},\"fragmentation_pct\":{:.2},\"huge_pages\":{},\"huge_pages_bytes\":{},\"supports_recomp\":{},\"recomp_configured\":{},\"supports_compressed_writeback\":{},\"compressed_writeback_enabled\":{},\"sysfs_writable\":{},\"backing_dev\":{}}}",
            json_escape(&z.name),
            json_escape(&z.active_algorithm),
            z.disksize,
            z.orig_data_size,
            z.compr_data_size,
            z.mem_used_total,
            z.compression_ratio(),
            z.effective_ratio(),
            z.fragmentation_pct(),
            z.huge_pages,
            z.huge_pages_bytes(snap.page_size),
            z.supports_recomp,
            !z.recomp_algorithms.is_empty(),
            z.supports_compressed_writeback,
            z.compressed_writeback_enabled,
            z.sysfs_writable,
            z.backing_dev
                .as_deref()
                .map(json_escape)
                .unwrap_or_else(|| "null".to_string())
        ));
    }

    let mut scope_items = Vec::new();
    for s in snap.scopes.iter().take(5) {
        let state = if s.is_focused {
            "focused"
        } else if s.is_visible_on_active_workspace {
            "visible"
        } else {
            "bg"
        };
        scope_items.push(format!(
            "{{\"name\":{},\"state\":{},\"mem_bytes\":{},\"anon_bytes\":{},\"swap_bytes\":{},\"reclaim_writable\":{}}}",
            json_escape(&s.name),
            json_escape(state),
            s.memory_current,
            s.anon_bytes,
            s.swap_current,
            s.reclaim_writable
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

    let rootless_reclaim_scopes = snap.scopes.iter().filter(|s| s.reclaim_writable).count();
    let (learned_high, learned_incomp, learned_total) =
        learner.map(|l| l.summary_counts()).unwrap_or((0, 0, 0));
    let active_window = snap
        .hyprland
        .as_ref()
        .and_then(|h| h.active_window_class.as_deref())
        .map(json_escape)
        .unwrap_or_else(|| "null".to_string());

    format!(
        "{{\"os\":{},\"kernel\":{},\"mem_total\":{},\"mem_used\":{},\"mem_available\":{},\"mem_used_pct\":{:.2},\"cached_bytes\":{},\"swap_total\":{},\"swap_used\":{},\"zram_net_saved_bytes\":{},\"psi_some_avg10\":{:.2},\"psi_full_avg10\":{:.2},\"zswap_enabled\":{},\"mglru_enabled\":{},\"damon_available\":{},\"thp_enabled\":{},\"thp_defrag\":{},\"active_mthp_count\":{},\"workingset_refault_anon\":{},\"workingset_refault_file\":{},\"thp_swpout\":{},\"thp_swpout_fallback\":{},\"compositor\":{},\"hyprland_connected\":{},\"active_window\":{},\"rootless_reclaim_scopes\":{},\"learned_high_yield\":{},\"learned_incompressible\":{},\"learned_total\":{},\"zram\":[{}],\"top_scopes\":[{}],\"findings\":[{}]}}",
        json_escape(&snap.os_name),
        json_escape(&snap.kernel_release),
        snap.mem_total,
        snap.mem_used(),
        snap.mem_available,
        snap.mem_used_pct(),
        snap.cached,
        snap.swap_total,
        snap.swap_used(),
        snap.total_zram_saved_bytes(),
        snap.psi_memory.some_avg10,
        snap.psi_memory.full_avg10,
        snap.zswap.enabled,
        snap.mglru_mask.unwrap_or(0) != 0,
        snap.damon_available,
        json_escape(&snap.thp.enabled),
        json_escape(&snap.thp.defrag),
        snap.thp.active_mthp_sizes.len(),
        snap.vmstat.workingset_refault_anon,
        snap.vmstat.workingset_refault_file,
        snap.vmstat.thp_swpout,
        snap.vmstat.thp_swpout_fallback,
        snap.compositor_name
            .as_deref()
            .map(json_escape)
            .unwrap_or_else(|| "null".to_string()),
        snap.hyprland.is_some(),
        active_window,
        rootless_reclaim_scopes,
        learned_high,
        learned_incomp,
        learned_total,
        zram_items.join(","),
        scope_items.join(","),
        finding_items.join(",")
    )
}

pub fn print_audit_json(
    snap: &SystemMemorySnapshot,
    findings: &[AuditFinding],
    learner: Option<&AdaptiveScopeLearner>,
) {
    println!("{}", format_audit_json(snap, findings, learner));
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
    if let Some(high) = r.cgroup_high_mb {
        println!(
            "Chamber       : MemoryHigh={} MiB | cgroup mem={} | cgroup swap={}",
            high,
            fmt_bytes(r.cgroup_mem_peak_bytes),
            fmt_bytes(r.cgroup_swap_bytes)
        );
    }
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
        "ZRAM Delta    : orig={} | compr={} | mem_used={} | huge_pages={:+} | ratio_after={:.2}:1",
        fmt_signed_bytes(r.zram_orig_delta_bytes),
        fmt_signed_bytes(r.zram_compr_delta_bytes),
        fmt_signed_bytes(r.zram_mem_delta_bytes),
        r.zram_huge_pages_delta,
        r.zram_ratio_after
    );
}

pub fn print_bench_markdown(r: &BenchResult, no_header: bool) {
    if !no_header {
        println!(
            "| Profile | Size | Chamber | ZRAM Alg | Fill (MiB/s) | Seq p95 (us) | Rand p95 (us) | pswpout | pswpin | ZRAM Orig Δ | ZRAM Mem Δ | Huge Δ | PSI Some (+us) |"
        );
        println!(
            "| :--- | ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
        );
    }
    let chamber = r
        .cgroup_high_mb
        .map(|h| format!("high={h}M"))
        .unwrap_or_else(|| "none".to_string());
    println!(
        "| `{}` | {} MiB | `{}` | `{}` | {:.1} | {:.1} | {:.1} | {} | {} | {} | {} | {:+} | {} |",
        r.profile.as_str(),
        r.size_mb,
        chamber,
        r.active_zram_alg,
        r.fill_throughput_mib_s,
        r.seq_p95_us,
        r.rand_p95_us,
        r.pswpout_delta,
        r.pswpin_delta,
        fmt_signed_bytes(r.zram_orig_delta_bytes),
        fmt_signed_bytes(r.zram_mem_delta_bytes),
        r.zram_huge_pages_delta,
        r.psi_some_delta_us
    );
}

pub fn print_bench_json(r: &BenchResult) {
    println!(
        "{{\"profile\":{},\"size_mb\":{},\"rounds\":{},\"cgroup_high_mb\":{},\"cgroup_mem_bytes\":{},\"cgroup_swap_bytes\":{},\"kernel\":{},\"zram_alg\":{},\"zswap_enabled\":{},\"entropy_bits_per_byte\":{:.3},\"fill_mib_s\":{:.2},\"seq_p50_us\":{:.2},\"seq_p95_us\":{:.2},\"seq_p99_us\":{:.2},\"rand_p50_us\":{:.2},\"rand_p95_us\":{:.2},\"rand_p99_us\":{:.2},\"psi_some_delta_us\":{},\"psi_full_delta_us\":{},\"pswpin_delta\":{},\"pswpout_delta\":{},\"pgsteal_direct_delta\":{},\"zram_orig_delta_bytes\":{},\"zram_compr_delta_bytes\":{},\"zram_mem_delta_bytes\":{},\"zram_huge_pages_delta\":{},\"zram_ratio_after\":{:.3}}}",
        json_escape(r.profile.as_str()),
        r.size_mb,
        r.rounds,
        r.cgroup_high_mb
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".to_string()),
        r.cgroup_mem_peak_bytes,
        r.cgroup_swap_bytes,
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
        r.zram_mem_delta_bytes,
        r.zram_huge_pages_delta,
        r.zram_ratio_after
    );
}

pub fn print_reclaim_bench_human(r: &ReclaimBenchResult) {
    println!("=== ramtier rootless proactive memory.reclaim benchmark ===");
    println!(
        "Profile           : {} | Workload: {} MiB | Requested reclaim: {} MiB | ZRAM: {}",
        r.profile.as_str(),
        r.size_mb,
        r.requested_reclaim_mb,
        r.active_zram_alg
    );
    println!(
        "Scope RAM Before  : {} -> After: {} (Reclaimed: {})",
        fmt_bytes(r.scope_ram_before),
        fmt_bytes(r.scope_ram_after),
        fmt_bytes(r.ram_reclaimed_from_scope())
    );
    println!(
        "Scope Swap After  : {} | ZRAM orig Δ={} -> compr Δ={} (ratio {:.2}:1, mem_used Δ={}, huge_pages={:+})",
        fmt_bytes(r.scope_swap_after),
        fmt_signed_bytes(r.zram_orig_delta),
        fmt_signed_bytes(r.zram_compr_delta),
        r.delta_compression_ratio(),
        fmt_signed_bytes(r.zram_mem_delta),
        r.zram_huge_delta
    );
    println!(
        "Net Host DRAM Won : {} (reclaim took {:.1} ms)",
        fmt_signed_bytes(r.net_host_dram_freed()),
        r.reclaim_duration_ms
    );
    println!(
        "App Wake-up Cost  : {:.1} ms ({:.1} MiB/s full working-set touch)",
        r.wakeup_duration_ms, r.wakeup_throughput_mib_s
    );
}

pub fn print_reclaim_bench_markdown(r: &ReclaimBenchResult, no_header: bool) {
    if !no_header {
        println!(
            "| Profile | Workload | Scope Reclaimed | ZRAM Compr Δ | Ratio | Huge Pages Δ | Net DRAM Freed | Reclaim (ms) | Wake-up (ms) |"
        );
        println!("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    }
    println!(
        "| `{}` | {} MiB | {} | {} | {:.2}:1 | {:+} | **{}** | {:.1} | {:.1} |",
        r.profile.as_str(),
        r.size_mb,
        fmt_bytes(r.ram_reclaimed_from_scope()),
        fmt_signed_bytes(r.zram_mem_delta),
        r.delta_compression_ratio(),
        r.zram_huge_delta,
        fmt_signed_bytes(r.net_host_dram_freed()),
        r.reclaim_duration_ms,
        r.wakeup_duration_ms
    );
}

pub fn print_algo_shootout(rows: &[AlgoBenchRow], as_markdown: bool, no_header: bool) {
    if as_markdown {
        if !no_header {
            println!(
                "| Profile | Algorithm | 4 KiB Indep. Ratio | Stream Ratio | Raw | Stream Compr | Compress (MiB/s) | Decompress (MiB/s) |"
            );
            println!("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |");
        }
        for row in rows {
            println!(
                "| `{}` | `{}` | **{:.2}:1** | {:.2}:1 | {} | {} | {:.1} | {:.1} |",
                row.profile.as_str(),
                row.algorithm,
                row.page4k_ratio,
                row.stream_ratio,
                fmt_bytes(row.raw_bytes as u64),
                fmt_bytes(row.compressed_bytes as u64),
                row.compress_mib_s,
                row.decompress_mib_s
            );
        }
    } else {
        println!("=== ramtier independent 4 KiB page & stream algorithm shootout ===");
        for row in rows {
            println!(
                "  {:<8} {:<15} 4K-indep {:>5.2}:1 | stream {:>5.2}:1 ({:>8} -> {:>8}) | comp {:>7.1} MiB/s | decomp {:>7.1} MiB/s",
                row.profile.as_str(),
                row.algorithm,
                row.page4k_ratio,
                row.stream_ratio,
                fmt_bytes(row.raw_bytes as u64),
                fmt_bytes(row.compressed_bytes as u64),
                row.compress_mib_s,
                row.decompress_mib_s
            );
        }
    }
}

pub fn print_adaptive_bench(
    naive: &AdaptiveStrategyMetrics,
    adaptive: &AdaptiveStrategyMetrics,
    as_markdown: bool,
) {
    if as_markdown {
        println!(
            "| Strategy | Browser Reclaimed | AI Reclaimed | ZRAM Mem Δ | Huge Pages Δ | Net DRAM Freed | Reclaim (ms) | Browser Wake (ms) | AI Wake (ms) | AI Quarantined |"
        );
        println!("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |");
        for m in [naive, adaptive] {
            println!(
                "| `{}` | {} | {} | {} | {:+} | **{}** | {:.1} | {:.1} | {:.1} | {} |",
                m.strategy,
                fmt_bytes(m.browser_reclaimed_bytes),
                fmt_bytes(m.ai_reclaimed_bytes),
                fmt_signed_bytes(m.zram_mem_delta_bytes),
                m.zram_huge_pages_delta,
                fmt_signed_bytes(m.net_dram_freed_bytes),
                m.reclaim_ms,
                m.browser_wakeup_ms,
                m.ai_wakeup_ms,
                if m.ai_quarantined { "YES" } else { "no" }
            );
        }
    } else {
        println!("=== ramtier live A/B: Naive vs. Closed-Loop Adaptive Reclaim ===");
        for m in [naive, adaptive] {
            println!(
                "  [{}] browser={} ai={} | zram_mem={} huge={:+} | NET DRAM={} | reclaim={:.1}ms | wake(br={:.1}ms, ai={:.1}ms) | ai_quarantined={}",
                m.strategy,
                fmt_bytes(m.browser_reclaimed_bytes),
                fmt_bytes(m.ai_reclaimed_bytes),
                fmt_signed_bytes(m.zram_mem_delta_bytes),
                m.zram_huge_pages_delta,
                fmt_signed_bytes(m.net_dram_freed_bytes),
                m.reclaim_ms,
                m.browser_wakeup_ms,
                m.ai_wakeup_ms,
                m.ai_quarantined
            );
            if let (Some(br), Some(air)) = (m.learned_browser_ratio, m.learned_ai_ratio) {
                println!(
                    "      learned ratios on 32 MiB probes: browser={:.2}:1 (HIGH_YIELD), ai={:.2}:1 (INCOMPRESSIBLE -> QUARANTINED)",
                    br, air
                );
            }
        }
    }
}

pub fn print_prefilter_bench(r: &PrefilterBenchResult, as_markdown: bool, no_header: bool) {
    if as_markdown {
        if !no_header {
            println!(
                "| Profile | Pages | Zero/Same | Compressible | Incompressible | Speed (ns/4K) | Scan (GiB/s) | zstd All (ms) | Pre-filtered zstd (ms) | CPU Saved |"
            );
            println!("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
        }
        println!(
            "| `{}` | {} | {} | {} | {} | {:.0} ns | {:.2} | {:.1} | {:.1} | **{:+.1}%** |",
            r.profile.as_str(),
            r.total_pages,
            r.classified_zero,
            r.classified_compressible,
            r.classified_incompressible,
            r.ns_per_page,
            r.throughput_gib_s,
            r.all_pages_zstd_ms,
            r.filtered_zstd_ms,
            r.cpu_time_saved_pct
        );
    } else {
        println!(
            "  {:<8} pages={} (zero={}, comp={}, incomp={}) | {:.0} ns/page ({:.2} GiB/s) | zstd all={:.1}ms vs filtered={:.1}ms ({:+.1}%)",
            r.profile.as_str(),
            r.total_pages,
            r.classified_zero,
            r.classified_compressible,
            r.classified_incompressible,
            r.ns_per_page,
            r.throughput_gib_s,
            r.all_pages_zstd_ms,
            r.filtered_zstd_ms,
            r.cpu_time_saved_pct
        );
    }
}

pub fn print_page_store_bench(rows: &[PageStoreBenchResult], as_markdown: bool, no_header: bool) {
    if as_markdown {
        if !no_header {
            println!(
                "| Profile | Mode | Pages (4K) | Ratio | Store (MiB/s) | Load (MiB/s) | Tier-2 Dense | PreFilter Bypass | Bit-Exact |"
            );
            println!("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- |");
        }
        for r in rows {
            println!(
                "| `{}` | `{}` | {} | **{:.2}:1** | {:.1} | {:.1} | {} | {} | {} |",
                r.profile.as_str(),
                r.mode,
                r.pages,
                r.effective_ratio,
                r.store_mib_s,
                r.load_mib_s,
                r.dense_recompressed_pages,
                r.bypass_prefilter_pages,
                if r.verified_bit_exact { "yes" } else { "NO" }
            );
        }
    } else {
        for r in rows {
            println!(
                "  {:<8} {:<20} pages={} ratio={:.2}:1 | store={:>6.1} MiB/s | load={:>7.1} MiB/s | comp={} dense={} prefilter_skip={} low_gain={} bit_exact={}",
                r.profile.as_str(),
                r.mode,
                r.pages,
                r.effective_ratio,
                r.store_mib_s,
                r.load_mib_s,
                r.compressed_pages,
                r.dense_recompressed_pages,
                r.bypass_prefilter_pages,
                r.bypass_low_gain_pages,
                r.verified_bit_exact
            );
        }
    }
}

pub fn print_folio_bench(rows: &[FolioBenchResult], as_markdown: bool, no_header: bool) {
    if as_markdown {
        if !no_header {
            println!(
                "| Profile | Folio | Strategy | Bypassed 4K | Tier-1 LZ4 Ratio | LZ4 Comp/Decomp (MiB/s) | Tier-2 Dense Ratio | Dense Comp/Decomp (MiB/s) | RAM Saved vs 4K | Bit-Exact |"
            );
            println!("| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- |");
        }
        for r in rows {
            println!(
                "| `{}` | **{} KiB** | `{}` | {} | {:.2}:1 | {:.0} / {:.0} | **{:.2}:1** | {:.0} / {:.0} | {:+.1}% | {} |",
                r.profile.as_str(),
                r.folio_kib,
                r.strategy,
                r.bypassed_4k_pages,
                r.lz4_ratio,
                r.lz4_comp_mib_s,
                r.lz4_decomp_mib_s,
                r.dense_ratio,
                r.dense_comp_mib_s,
                r.dense_decomp_mib_s,
                r.dense_savings_vs_4k_pct,
                if r.verified_bit_exact { "yes" } else { "NO" }
            );
        }
    } else {
        for r in rows {
            println!(
                "  {:<8} {:>2} KiB {:<13} ({:>5} folios, bypass4k={:>4}) | LZ4 {:>5.2}:1 ({:>5.0}/{:>5.0} MiB/s) | Dense {:>5.2}:1 ({:>5.0}/{:>5.0} MiB/s) | vs 4K: {:>+5.1}% | bit_exact={}",
                r.profile.as_str(),
                r.folio_kib,
                r.strategy,
                r.folio_count,
                r.bypassed_4k_pages,
                r.lz4_ratio,
                r.lz4_comp_mib_s,
                r.lz4_decomp_mib_s,
                r.dense_ratio,
                r.dense_comp_mib_s,
                r.dense_decomp_mib_s,
                r.dense_savings_vs_4k_pct,
                r.verified_bit_exact
            );
        }
    }
}

pub fn print_learned_profiles(learner: &AdaptiveScopeLearner) {
    if learner.profiles.is_empty() {
        println!(
            "No learned scope profiles persisted yet (run `ramtier daemon --apply` to learn)."
        );
        return;
    }
    println!(
        "{:<34} {:<15} {:>8} {:>5} {:>10} {:>10} {:>8}",
        "SCOPE KEY", "CLASS", "RATIO", "OBS", "ORIG", "ZRAM MEM", "HUGE"
    );
    let mut keys: Vec<&String> = learner.profiles.keys().collect();
    keys.sort();
    for k in keys {
        let p = &learner.profiles[k];
        println!(
            "{:<34} {:<15} {:>7.2}x {:>5} {:>10} {:>10} {:>8}",
            truncate(k, 34),
            p.class.as_str(),
            p.ewma_ratio,
            p.observations,
            fmt_bytes(p.total_orig_bytes),
            fmt_bytes(p.total_mem_bytes),
            p.total_huge_pages
        );
    }
}

pub fn print_completions(shell: &str) -> Result<(), String> {
    match shell {
        "bash" => {
            println!(
                r#"_ramtier_completions() {{
    local cur="${{COMP_WORDS[COMP_CWORD]}}"
    local cmds="audit report stream plan daemon profile learned bench bench-reclaim bench-adaptive bench-prefilter bench-store bench-folios bench-algos completions watch help"
    if [[ ${{COMP_CWORD}} -eq 1 ]]; then
        COMPREPLY=( $(compgen -W "$cmds" -- "$cur") )
    fi
}}
complete -F _ramtier_completions ramtier"#
            );
            Ok(())
        }
        "zsh" => {
            println!(
                r#"#compdef ramtier
_ramtier() {{
    local -a commands
    commands=(
        'audit:Inspect RAM, ZRAM, Zswap, PSI, mTHP, compositor focus, and cgroup v2 scopes'
        'report:Generate offline dark-mode HTML memory audit & benchmark dashboard'
        'stream:Emit newline-delimited JSON snapshots'
        'plan:Preview or execute one proactive tiering tick'
        'daemon:Run continuous adaptive tiered memory daemon'
        'profile:Generate tailored Omarchy/Linux configs'
        'learned:Show persisted per-app compressibility profiles'
        'bench:Run desktop workload benchmark or cgroup pressure chamber'
        'bench-reclaim:Live rootless memory.reclaim proof-of-concept'
        'bench-adaptive:Live A/B Naive vs Closed-Loop Adaptive Reclaim'
        'bench-prefilter:Benchmark 300ns/4K page entropy pre-filter'
        'bench-store:Benchmark portable pure-Rust TieredPageStore'
        'bench-folios:Compare 4 KiB vs 16 KiB vs 64 KiB Large Folio compression'
        'bench-algos:Strict independent 4K page compressor shootout'
        'completions:Generate shell completion scripts'
        'watch:Live terminal dashboard'
    )
    _describe 'command' commands
}}
compdef _ramtier ramtier"#
            );
            Ok(())
        }
        "fish" => {
            println!(
                r#"complete -c ramtier -f
for cmd in audit report stream plan daemon profile learned bench bench-reclaim bench-adaptive bench-prefilter bench-store bench-folios bench-algos completions watch
    complete -c ramtier -n "__fish_use_subcommand" -a "$cmd"
end"#
            );
            Ok(())
        }
        other => Err(format!(
            "unsupported shell '{other}' (expected: bash, zsh, fish)"
        )),
    }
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
