use std::collections::HashSet;
use std::path::PathBuf;

/// Core OS-agnostic memory telemetry snapshot.
#[derive(Debug, Clone, Default)]
pub struct SystemMemorySnapshot {
    pub os_name: String,
    pub kernel_release: String,
    pub page_size: u64,
    pub mem_total: u64,
    pub mem_free: u64,
    pub mem_available: u64,
    pub cached: u64,
    pub buffers: u64,
    pub active_anon: u64,
    pub inactive_anon: u64,
    pub active_file: u64,
    pub inactive_file: u64,
    pub dirty: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub swaps: Vec<SwapEntry>,
    pub zram_devices: Vec<ZramDeviceState>,
    pub zswap: ZswapState,
    pub psi_memory: PsiMemory,
    pub vmstat: VmStatCounters,
    pub vm_tunables: VmTunables,
    pub mglru_mask: Option<u32>,
    pub thp: ThpState,
    pub damon_available: bool,
    pub damon_reclaim_enabled: bool,
    pub loadavg_1m: f64,
    pub cpu_count: usize,
    pub scopes: Vec<CgroupScope>,
    pub compositor_name: Option<String>,
    pub hyprland: Option<HyprlandState>,
}

impl SystemMemorySnapshot {
    pub fn mem_used(&self) -> u64 {
        self.mem_total.saturating_sub(self.mem_available)
    }

    pub fn mem_used_pct(&self) -> f64 {
        if self.mem_total == 0 {
            return 0.0;
        }
        (self.mem_used() as f64 / self.mem_total as f64) * 100.0
    }

    pub fn swap_used(&self) -> u64 {
        self.swap_total.saturating_sub(self.swap_free)
    }

    pub fn has_disk_swap(&self) -> bool {
        self.swaps.iter().any(|s| !s.is_zram)
    }

    pub fn total_zram_saved_bytes(&self) -> i64 {
        self.zram_devices
            .iter()
            .map(|z| z.orig_data_size as i64 - z.mem_used_total as i64)
            .sum()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SwapEntry {
    pub filename: String,
    pub kind: String,
    pub size_bytes: u64,
    pub used_bytes: u64,
    pub priority: i32,
    pub is_zram: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ZramDeviceState {
    pub name: String,
    pub disksize: u64,
    pub active_algorithm: String,
    pub available_algorithms: Vec<String>,
    pub recomp_algorithms: Vec<String>,
    pub supports_recomp: bool,
    pub supports_compressed_writeback: bool,
    pub compressed_writeback_enabled: bool,
    pub sysfs_writable: bool,
    pub backing_dev: Option<String>,
    pub orig_data_size: u64,
    pub compr_data_size: u64,
    pub mem_used_total: u64,
    pub mem_limit: u64,
    pub mem_used_max: u64,
    pub same_pages: u64,
    pub pages_compacted: u64,
    pub huge_pages: u64,
    pub huge_pages_since: u64,
    pub bd_count_pages: u64,
    pub bd_reads_pages: u64,
    pub bd_writes_pages: u64,
}

impl ZramDeviceState {
    pub fn compression_ratio(&self) -> f64 {
        if self.compr_data_size == 0 {
            return 0.0;
        }
        self.orig_data_size as f64 / self.compr_data_size as f64
    }

    pub fn effective_ratio(&self) -> f64 {
        if self.mem_used_total == 0 {
            return 0.0;
        }
        self.orig_data_size as f64 / self.mem_used_total as f64
    }

    pub fn fragmentation_pct(&self) -> f64 {
        if self.mem_used_total == 0 || self.mem_used_total <= self.compr_data_size {
            return 0.0;
        }
        let overhead = self.mem_used_total - self.compr_data_size;
        (overhead as f64 / self.mem_used_total as f64) * 100.0
    }

    pub fn huge_pages_bytes(&self, page_size: u64) -> u64 {
        self.huge_pages.saturating_mul(page_size)
    }

    pub fn huge_pages_since_bytes(&self, page_size: u64) -> u64 {
        self.huge_pages_since.saturating_mul(page_size)
    }

    pub fn fill_pct(&self) -> f64 {
        if self.disksize == 0 {
            return 0.0;
        }
        (self.orig_data_size as f64 / self.disksize as f64) * 100.0
    }
}

#[derive(Debug, Clone, Default)]
pub struct ZswapState {
    pub present: bool,
    pub enabled: bool,
    pub compressor: String,
    pub max_pool_percent: u32,
    pub accept_threshold_percent: u32,
    pub shrinker_enabled: bool,
    pub meminfo_zswap_bytes: u64,
    pub meminfo_zswapped_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct PsiMemory {
    pub some_avg10: f64,
    pub some_avg60: f64,
    pub some_avg300: f64,
    pub some_total_us: u64,
    pub full_avg10: f64,
    pub full_avg60: f64,
    pub full_avg300: f64,
    pub full_total_us: u64,
}

#[derive(Debug, Clone, Default)]
pub struct VmStatCounters {
    pub pswpin: u64,
    pub pswpout: u64,
    pub pgsteal_kswapd: u64,
    pub pgsteal_direct: u64,
    pub pgscan_kswapd: u64,
    pub pgscan_direct: u64,
    pub pgfault: u64,
    pub pgmajfault: u64,
    pub zswpin: u64,
    pub zswpout: u64,
    pub zswpwb: u64,
    pub workingset_refault_anon: u64,
    pub workingset_refault_file: u64,
    pub thp_swpout: u64,
    pub thp_swpout_fallback: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ThpState {
    pub enabled: String,
    pub defrag: String,
    pub active_mthp_sizes: Vec<String>,
    pub mthp_sizes_present: usize,
}

#[derive(Debug, Clone, Default)]
pub struct VmTunables {
    pub swappiness: Option<u32>,
    pub page_cluster: Option<u32>,
    pub watermark_scale_factor: Option<u32>,
    pub watermark_boost_factor: Option<u32>,
    pub vfs_cache_pressure: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct CgroupScope {
    pub name: String,
    pub path: PathBuf,
    pub memory_current: u64,
    pub swap_current: u64,
    pub anon_bytes: u64,
    pub inactive_anon_bytes: u64,
    pub file_bytes: u64,
    pub pids: Vec<u32>,
    pub has_reclaim_knob: bool,
    pub is_focused: bool,
    pub is_visible_on_active_workspace: bool,
    pub reclaim_writable: bool,
    pub idle_secs: Option<u64>,
    pub window_classes: Vec<String>,
    pub min_focus_history_id: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct HyprlandState {
    pub active_window_pid: Option<u32>,
    pub active_window_class: Option<String>,
    pub active_workspace_ids: HashSet<i64>,
    pub windows: Vec<HyprWindow>,
}

#[derive(Debug, Clone, Default)]
pub struct HyprWindow {
    pub pid: u32,
    pub class: String,
    pub workspace_id: i64,
    pub hidden: bool,
    pub focus_history_id: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    High,
    Medium,
    Info,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::High => "HIGH",
            Severity::Medium => "MEDIUM",
            Severity::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuditFinding {
    pub id: &'static str,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierAction {
    ReclaimCgroup {
        scope_name: String,
        cgroup_path: PathBuf,
        bytes: u64,
        reason: String,
    },
    MarkZramIdle {
        device: String,
        age_secs: u64,
        reason: String,
    },
    RecompressZram {
        device: String,
        target: String,
        reason: String,
    },
    WritebackZram {
        device: String,
        mode: String,
        reason: String,
    },
    CompactZram {
        device: String,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct ActionOutcome {
    pub action: TierAction,
    pub applied: bool,
    pub message: String,
}
