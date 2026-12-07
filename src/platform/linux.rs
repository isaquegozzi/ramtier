use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::model::{
    ActionOutcome, CgroupScope, HyprlandState, PsiMemory, SwapEntry, SystemMemorySnapshot,
    ThpState, TierAction, VmStatCounters, VmTunables, ZramDeviceState, ZswapState,
};
use crate::platform::MemoryPlatform;
use crate::platform::compositor::query_compositor;
use crate::platform::hyprland::HyprlandFocusTracker;

pub struct LinuxPlatform {
    tracker: Option<HyprlandFocusTracker>,
}

impl LinuxPlatform {
    pub fn new() -> Self {
        Self { tracker: None }
    }

    pub fn with_hyprland_events() -> Self {
        Self {
            tracker: Some(HyprlandFocusTracker::spawn()),
        }
    }
}

impl Default for LinuxPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryPlatform for LinuxPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String> {
        let euid = detect_euid();
        let mut snap = SystemMemorySnapshot {
            os_name: "Linux".to_string(),
            kernel_release: read_trimmed("/proc/sys/kernel/osrelease")
                .unwrap_or_else(|| "unknown".to_string()),
            page_size: detect_page_size(),
            cpu_count: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            ..Default::default()
        };

        parse_meminfo(&mut snap)?;
        snap.swaps = parse_swaps();
        snap.zram_devices = read_zram_devices(euid);
        snap.zswap = read_zswap(
            snap.zswap.meminfo_zswap_bytes,
            snap.zswap.meminfo_zswapped_bytes,
        );
        snap.psi_memory = parse_psi_memory();
        snap.vmstat = parse_vmstat();
        snap.vm_tunables = read_vm_tunables();
        snap.mglru_mask = read_mglru_mask();
        snap.thp = read_thp_state();
        let (damon_avail, damon_reclaim) = read_damon_state();
        snap.damon_available = damon_avail;
        snap.damon_reclaim_enabled = damon_reclaim;
        snap.loadavg_1m = read_loadavg_1m();
        if let Some(comp) = query_compositor() {
            snap.compositor_name = Some(comp.name);
            snap.hyprland = Some(comp.state);
        }
        snap.scopes = read_app_scopes(snap.hyprland.as_ref(), self.tracker.as_ref(), euid);

        Ok(snap)
    }

    fn apply(&self, action: &TierAction, dry_run: bool) -> ActionOutcome {
        if dry_run {
            return ActionOutcome {
                action: action.clone(),
                applied: false,
                message: "dry-run: simulated (pass --apply to execute)".to_string(),
            };
        }

        let res = match action {
            TierAction::ReclaimCgroup {
                cgroup_path, bytes, ..
            } => fs::write(cgroup_path.join("memory.reclaim"), format!("{bytes}\n")),
            TierAction::MarkZramIdle {
                device, age_secs, ..
            } => fs::write(format!("/sys/block/{device}/idle"), format!("{age_secs}\n")),
            TierAction::RecompressZram { device, target, .. } => fs::write(
                format!("/sys/block/{device}/recompress"),
                format!("{target}\n"),
            ),
            TierAction::WritebackZram { device, mode, .. } => fs::write(
                format!("/sys/block/{device}/writeback"),
                format!("{mode}\n"),
            ),
            TierAction::CompactZram { device, .. } => {
                fs::write(format!("/sys/block/{device}/compact"), "1\n")
            }
        };

        match res {
            Ok(()) => ActionOutcome {
                action: action.clone(),
                applied: true,
                message: "applied".to_string(),
            },
            Err(e) => ActionOutcome {
                action: action.clone(),
                applied: false,
                message: format!("failed: {e}"),
            },
        }
    }
}

/// Read the current process's cgroup v2 memory & swap usage (useful for isolated chamber benchmarks).
pub fn read_self_cgroup_memory() -> Option<(PathBuf, u64, u64)> {
    let raw = fs::read_to_string("/proc/self/cgroup").ok()?;
    for line in raw.lines() {
        if let Some(rel) = line.strip_prefix("0::") {
            let trimmed = rel.trim().trim_start_matches('/');
            let dir = PathBuf::from("/sys/fs/cgroup").join(trimmed);
            let mem = read_trimmed(dir.join("memory.current"))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let swap = read_trimmed(dir.join("memory.swap.current"))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            return Some((dir, mem, swap));
        }
    }
    None
}

/// Read memory.current and memory.swap.current for a specific cgroup path.
pub fn read_cgroup_usage(path: &Path) -> Option<(u64, u64)> {
    let mem = read_trimmed(path.join("memory.current"))?
        .parse::<u64>()
        .ok()?;
    let swap = read_trimmed(path.join("memory.swap.current"))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    Some((mem, swap))
}

pub fn detect_euid() -> u32 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut cols = rest.split_whitespace();
                let _real = cols.next();
                if let Some(eff) = cols.next().and_then(|v| v.parse::<u32>().ok()) {
                    return eff;
                }
            }
        }
    }
    1000
}

/// Side-effect-free write-permission check via stat() only (never opens trigger files O_WRONLY).
pub fn is_writable_by_euid(path: &Path, euid: u32) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if euid == 0 {
        return true;
    }
    let mode = meta.mode();
    if meta.uid() == euid && (mode & 0o200 != 0) {
        return true;
    }
    (mode & 0o002) != 0
}

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn detect_page_size() -> u64 {
    if let Ok(smaps) = fs::read_to_string("/proc/self/smaps") {
        for line in smaps.lines() {
            if let Some(rest) = line.strip_prefix("KernelPageSize:")
                && let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                && kb > 0
            {
                return kb * 1024;
            }
        }
    }
    4096
}

fn parse_meminfo(snap: &mut SystemMemorySnapshot) -> Result<(), String> {
    let content = fs::read_to_string("/proc/meminfo").map_err(|e| e.to_string())?;
    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let kib = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let bytes = kib.saturating_mul(1024);
        match key {
            "MemTotal" => snap.mem_total = bytes,
            "MemFree" => snap.mem_free = bytes,
            "MemAvailable" => snap.mem_available = bytes,
            "Cached" => snap.cached = bytes,
            "Buffers" => snap.buffers = bytes,
            "Active(anon)" => snap.active_anon = bytes,
            "Inactive(anon)" => snap.inactive_anon = bytes,
            "Active(file)" => snap.active_file = bytes,
            "Inactive(file)" => snap.inactive_file = bytes,
            "Dirty" => snap.dirty = bytes,
            "SwapTotal" => snap.swap_total = bytes,
            "SwapFree" => snap.swap_free = bytes,
            "Zswap" => snap.zswap.meminfo_zswap_bytes = bytes,
            "Zswapped" => snap.zswap.meminfo_zswapped_bytes = bytes,
            _ => {}
        }
    }
    Ok(())
}

fn parse_swaps() -> Vec<SwapEntry> {
    let Ok(content) = fs::read_to_string("/proc/swaps") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let filename = cols[0].to_string();
        let kind = cols[1].to_string();
        let size_bytes = cols[2].parse::<u64>().unwrap_or(0).saturating_mul(1024);
        let used_bytes = cols[3].parse::<u64>().unwrap_or(0).saturating_mul(1024);
        let priority = cols[4].parse::<i32>().unwrap_or(0);
        let is_zram = filename.starts_with("/dev/zram");
        out.push(SwapEntry {
            filename,
            kind,
            size_bytes,
            used_bytes,
            priority,
            is_zram,
        });
    }
    out
}

fn read_zram_devices(euid: u32) -> Vec<ZramDeviceState> {
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("zram") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort();

    let mut devices = Vec::new();
    for name in names {
        let base = PathBuf::from("/sys/block").join(&name);
        let disksize = read_trimmed(base.join("disksize"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if disksize == 0 {
            continue;
        }

        let mut dev = ZramDeviceState {
            name,
            disksize,
            supports_recomp: base.join("recomp_algorithm").exists(),
            supports_compressed_writeback: base.join("compressed_writeback").exists(),
            compressed_writeback_enabled: read_trimmed(base.join("compressed_writeback"))
                .as_deref()
                == Some("1"),
            sysfs_writable: is_writable_by_euid(&base.join("compact"), euid),
            ..Default::default()
        };

        if let Some(alg_raw) = read_trimmed(base.join("comp_algorithm")) {
            let (active, avail) = parse_comp_algorithms(&alg_raw);
            dev.active_algorithm = active;
            dev.available_algorithms = avail;
        }

        if let Some(recomp_raw) = read_trimmed(base.join("recomp_algorithm")) {
            dev.recomp_algorithms = recomp_raw
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
        }

        if let Some(backing) = read_trimmed(base.join("backing_dev"))
            && !backing.is_empty()
            && backing != "none"
        {
            dev.backing_dev = Some(backing);
        }

        if let Some(mm) = read_trimmed(base.join("mm_stat")) {
            let nums: Vec<u64> = mm
                .split_whitespace()
                .filter_map(|t| t.parse::<u64>().ok())
                .collect();
            if nums.len() >= 7 {
                dev.orig_data_size = nums[0];
                dev.compr_data_size = nums[1];
                dev.mem_used_total = nums[2];
                dev.mem_limit = nums[3];
                dev.mem_used_max = nums[4];
                dev.same_pages = nums[5];
                dev.pages_compacted = nums[6];
            }
            if nums.len() >= 8 {
                dev.huge_pages = nums[7];
            }
            if nums.len() >= 9 {
                dev.huge_pages_since = nums[8];
            }
        }

        if let Some(bd) = read_trimmed(base.join("bd_stat")) {
            let nums: Vec<u64> = bd
                .split_whitespace()
                .filter_map(|t| t.parse::<u64>().ok())
                .collect();
            if nums.len() >= 3 {
                dev.bd_count_pages = nums[0];
                dev.bd_reads_pages = nums[1];
                dev.bd_writes_pages = nums[2];
            }
        }

        devices.push(dev);
    }
    devices
}

pub fn parse_comp_algorithms(raw: &str) -> (String, Vec<String>) {
    let mut active = String::new();
    let mut avail = Vec::new();
    for tok in raw.split_whitespace() {
        if let Some(stripped) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            active = stripped.to_string();
            avail.push(stripped.to_string());
        } else {
            avail.push(tok.to_string());
        }
    }
    (active, avail)
}

fn read_zswap(meminfo_zswap: u64, meminfo_zswapped: u64) -> ZswapState {
    let base = Path::new("/sys/module/zswap/parameters");
    if !base.exists() {
        return ZswapState::default();
    }
    ZswapState {
        present: true,
        enabled: read_trimmed(base.join("enabled")).as_deref() == Some("Y"),
        compressor: read_trimmed(base.join("compressor")).unwrap_or_default(),
        max_pool_percent: read_trimmed(base.join("max_pool_percent"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        accept_threshold_percent: read_trimmed(base.join("accept_threshold_percent"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        shrinker_enabled: read_trimmed(base.join("shrinker_enabled")).as_deref() == Some("Y"),
        meminfo_zswap_bytes: meminfo_zswap,
        meminfo_zswapped_bytes: meminfo_zswapped,
    }
}

pub fn parse_psi_str(content: &str) -> PsiMemory {
    let mut psi = PsiMemory::default();
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else {
            continue;
        };
        let mut avg10 = 0.0;
        let mut avg60 = 0.0;
        let mut avg300 = 0.0;
        let mut total = 0u64;
        for kv in parts {
            if let Some((k, v)) = kv.split_once('=') {
                match k {
                    "avg10" => avg10 = v.parse().unwrap_or(0.0),
                    "avg60" => avg60 = v.parse().unwrap_or(0.0),
                    "avg300" => avg300 = v.parse().unwrap_or(0.0),
                    "total" => total = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        match kind {
            "some" => {
                psi.some_avg10 = avg10;
                psi.some_avg60 = avg60;
                psi.some_avg300 = avg300;
                psi.some_total_us = total;
            }
            "full" => {
                psi.full_avg10 = avg10;
                psi.full_avg60 = avg60;
                psi.full_avg300 = avg300;
                psi.full_total_us = total;
            }
            _ => {}
        }
    }
    psi
}

fn parse_psi_memory() -> PsiMemory {
    fs::read_to_string("/proc/pressure/memory")
        .map(|s| parse_psi_str(&s))
        .unwrap_or_default()
}

pub fn parse_vmstat_str(content: &str) -> VmStatCounters {
    let mut st = VmStatCounters::default();
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let (Some(k), Some(v)) = (parts.next(), parts.next()) else {
            continue;
        };
        let n = v.parse::<u64>().unwrap_or(0);
        match k {
            "pswpin" => st.pswpin = n,
            "pswpout" => st.pswpout = n,
            "pgsteal_kswapd" => st.pgsteal_kswapd = n,
            "pgsteal_direct" => st.pgsteal_direct = n,
            "pgscan_kswapd" => st.pgscan_kswapd = n,
            "pgscan_direct" => st.pgscan_direct = n,
            "pgfault" => st.pgfault = n,
            "pgmajfault" => st.pgmajfault = n,
            "zswpin" => st.zswpin = n,
            "zswpout" => st.zswpout = n,
            "zswpwb" => st.zswpwb = n,
            "workingset_refault_anon" => st.workingset_refault_anon = n,
            "workingset_refault_file" => st.workingset_refault_file = n,
            "thp_swpout" => st.thp_swpout = n,
            "thp_swpout_fallback" => st.thp_swpout_fallback = n,
            _ => {}
        }
    }
    st
}

pub fn parse_vmstat() -> VmStatCounters {
    fs::read_to_string("/proc/vmstat")
        .map(|s| parse_vmstat_str(&s))
        .unwrap_or_default()
}

fn read_vm_tunables() -> VmTunables {
    VmTunables {
        swappiness: read_trimmed("/proc/sys/vm/swappiness").and_then(|s| s.parse().ok()),
        page_cluster: read_trimmed("/proc/sys/vm/page-cluster").and_then(|s| s.parse().ok()),
        watermark_scale_factor: read_trimmed("/proc/sys/vm/watermark_scale_factor")
            .and_then(|s| s.parse().ok()),
        watermark_boost_factor: read_trimmed("/proc/sys/vm/watermark_boost_factor")
            .and_then(|s| s.parse().ok()),
        vfs_cache_pressure: read_trimmed("/proc/sys/vm/vfs_cache_pressure")
            .and_then(|s| s.parse().ok()),
    }
}

fn read_mglru_mask() -> Option<u32> {
    let raw = read_trimmed("/sys/kernel/mm/lru_gen/enabled")?;
    let hex = raw.strip_prefix("0x").unwrap_or(&raw);
    u32::from_str_radix(hex, 16).ok()
}

pub fn parse_bracketed_option(raw: &str) -> String {
    for tok in raw.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            return inner.to_string();
        }
    }
    raw.trim().to_string()
}

fn read_thp_state() -> ThpState {
    let base = Path::new("/sys/kernel/mm/transparent_hugepage");
    if !base.exists() {
        return ThpState::default();
    }
    let enabled = read_trimmed(base.join("enabled"))
        .map(|s| parse_bracketed_option(&s))
        .unwrap_or_default();
    let defrag = read_trimmed(base.join("defrag"))
        .map(|s| parse_bracketed_option(&s))
        .unwrap_or_default();

    let mut orders: Vec<(u64, String)> = Vec::new();
    let mut mthp_sizes_present = 0usize;
    if let Ok(entries) = fs::read_dir(base) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(kb_str) = name
                .strip_prefix("hugepages-")
                .and_then(|s| s.strip_suffix("kB"))
            else {
                continue;
            };
            let Ok(kb) = kb_str.parse::<u64>() else {
                continue;
            };
            // Intermediate mTHP orders (< 2048kB classic PMD hugepage).
            if kb >= 2048 {
                continue;
            }
            let Some(mode_raw) = read_trimmed(entry.path().join("enabled")) else {
                continue;
            };
            if mode_raw.is_empty() {
                continue;
            }
            mthp_sizes_present += 1;
            let mode = parse_bracketed_option(&mode_raw);
            if !mode.is_empty() && mode != "never" {
                orders.push((kb, format!("{kb}kB={mode}")));
            }
        }
    }
    orders.sort_by_key(|(kb, _)| *kb);
    let active_mthp_sizes = orders.into_iter().map(|(_, s)| s).collect();

    ThpState {
        enabled,
        defrag,
        active_mthp_sizes,
        mthp_sizes_present,
    }
}

fn read_damon_state() -> (bool, bool) {
    let avail = Path::new("/sys/kernel/mm/damon").exists()
        || Path::new("/sys/module/damon_reclaim").exists();
    let enabled =
        read_trimmed("/sys/module/damon_reclaim/parameters/enabled").as_deref() == Some("Y");
    (avail, enabled)
}

fn read_loadavg_1m() -> f64 {
    read_trimmed("/proc/loadavg")
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn read_app_scopes(
    hypr: Option<&HyprlandState>,
    tracker: Option<&HyprlandFocusTracker>,
    euid: u32,
) -> Vec<CgroupScope> {
    let mut app_slice_dirs = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/fs/cgroup/user.slice") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(uid_str) = name
                .strip_prefix("user-")
                .and_then(|s| s.strip_suffix(".slice"))
            {
                let candidate = entry
                    .path()
                    .join(format!("user@{uid_str}.service"))
                    .join("app.slice");
                if candidate.is_dir() {
                    app_slice_dirs.push(candidate);
                }
            }
        }
    }

    let mut pid_windows: HashMap<u32, Vec<(String, bool, i64)>> = HashMap::new();
    let active_pid = hypr.and_then(|h| h.active_window_pid);
    if let Some(h) = hypr {
        for w in &h.windows {
            let visible = !w.hidden && h.active_workspace_ids.contains(&w.workspace_id);
            pid_windows.entry(w.pid).or_default().push((
                w.class.clone(),
                visible,
                w.focus_history_id,
            ));
        }
    }

    let now = Instant::now();
    let mut scopes = Vec::new();
    for dir in app_slice_dirs {
        let Ok(children) = fs::read_dir(&dir) else {
            continue;
        };
        for child in children.flatten() {
            let path = child.path();
            if !path.is_dir() {
                continue;
            }
            let name = child.file_name().to_string_lossy().to_string();
            if !(name.ends_with(".scope") || name.ends_with(".service")) {
                continue;
            }
            let memory_current = read_trimmed(path.join("memory.current"))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let swap_current = read_trimmed(path.join("memory.swap.current"))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);

            let mut anon_bytes = 0u64;
            let mut inactive_anon_bytes = 0u64;
            let mut file_bytes = 0u64;
            if let Ok(stat) = fs::read_to_string(path.join("memory.stat")) {
                for line in stat.lines() {
                    let mut p = line.split_whitespace();
                    let (Some(k), Some(v)) = (p.next(), p.next()) else {
                        continue;
                    };
                    let n = v.parse::<u64>().unwrap_or(0);
                    match k {
                        "anon" => anon_bytes = n,
                        "inactive_anon" => inactive_anon_bytes = n,
                        "file" => file_bytes = n,
                        _ => {}
                    }
                }
            }

            let pids: Vec<u32> = fs::read_to_string(path.join("cgroup.procs"))
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok())
                .collect();

            let mut is_focused = false;
            let mut is_visible = false;
            let mut classes = HashSet::new();
            let mut min_focus_id: Option<i64> = None;

            for pid in &pids {
                if active_pid == Some(*pid) {
                    is_focused = true;
                    is_visible = true;
                }
                if let Some(wins) = pid_windows.get(pid) {
                    for (cls, vis, fhid) in wins {
                        if !cls.is_empty() {
                            classes.insert(cls.clone());
                        }
                        if *vis {
                            is_visible = true;
                        }
                        min_focus_id = Some(match min_focus_id {
                            Some(cur) => cur.min(*fhid),
                            None => *fhid,
                        });
                    }
                }
            }

            let mut window_classes: Vec<String> = classes.into_iter().collect();
            window_classes.sort();

            let reclaim_path = path.join("memory.reclaim");
            let has_reclaim_knob = reclaim_path.exists();
            let reclaim_writable = has_reclaim_knob && is_writable_by_euid(&reclaim_path, euid);
            let idle_secs = if is_focused {
                Some(0)
            } else {
                tracker.and_then(|t| t.idle_secs_for_pids(&pids, now))
            };

            scopes.push(CgroupScope {
                name,
                has_reclaim_knob,
                reclaim_writable,
                idle_secs,
                path,
                memory_current,
                swap_current,
                anon_bytes,
                inactive_anon_bytes,
                file_bytes,
                pids,
                is_focused,
                is_visible_on_active_workspace: is_visible,
                window_classes,
                min_focus_history_id: min_focus_id,
            });
        }
    }

    scopes.sort_by_key(|a| std::cmp::Reverse(a.memory_current));
    scopes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comp_algorithm_brackets() {
        let (active, avail) = parse_comp_algorithms("[lzo-rle] lzo lz4 lz4hc zstd");
        assert_eq!(active, "lzo-rle");
        assert_eq!(avail, vec!["lzo-rle", "lzo", "lz4", "lz4hc", "zstd"]);
    }

    #[test]
    fn parses_psi_memory_lines() {
        let raw = "some avg10=12.50 avg60=3.10 avg300=0.40 total=123456\nfull avg10=1.25 avg60=0.50 avg300=0.10 total=7890\n";
        let psi = parse_psi_str(raw);
        assert!((psi.some_avg10 - 12.50).abs() < 1e-6);
        assert_eq!(psi.some_total_us, 123456);
        assert!((psi.full_avg10 - 1.25).abs() < 1e-6);
        assert_eq!(psi.full_total_us, 7890);
    }

    #[test]
    fn parses_thp_brackets_and_vmstat_refaults() {
        assert_eq!(
            parse_bracketed_option("always defer defer+madvise [madvise] never"),
            "madvise"
        );
        assert_eq!(
            parse_bracketed_option("always inherit madvise [never]"),
            "never"
        );
        let vm = parse_vmstat_str(
            "pswpin 10\npswpout 20\nworkingset_refault_anon 420\nworkingset_refault_file 150000\nthp_swpout 12\nthp_swpout_fallback 3\n",
        );
        assert_eq!(vm.pswpin, 10);
        assert_eq!(vm.pswpout, 20);
        assert_eq!(vm.workingset_refault_anon, 420);
        assert_eq!(vm.workingset_refault_file, 150000);
        assert_eq!(vm.thp_swpout, 12);
        assert_eq!(vm.thp_swpout_fallback, 3);
    }
}
