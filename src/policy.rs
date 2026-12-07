use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::DEFAULT_EXCLUDED_SUBSTRINGS;
use crate::model::{AuditFinding, Severity, SystemMemorySnapshot, TierAction};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

#[derive(Debug, Clone)]
pub struct PolicyConfig {
    pub mem_used_trigger_pct: f64,
    pub psi_some_trigger: f64,
    pub psi_some_abort: f64,
    pub min_scope_anon_bytes: u64,
    pub min_idle_secs: u64,
    pub reclaim_fraction: f64,
    pub max_reclaim_per_step_bytes: u64,
    pub max_scopes_per_tick: usize,
    pub reclaim_cooldown: Duration,
    pub zram_idle_age_secs: u64,
    pub zram_recomp_min_orig_bytes: u64,
    pub zram_compact_frag_pct: f64,
    pub zram_writeback_huge_min_bytes: u64,
    pub zram_op_cooldown: Duration,
    pub max_load_ratio_for_recomp: f64,
    pub user_only: bool,
    pub excluded_substrings: Vec<String>,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            mem_used_trigger_pct: 70.0,
            psi_some_trigger: 5.0,
            psi_some_abort: 45.0,
            min_scope_anon_bytes: 128 * MIB,
            min_idle_secs: 120,
            reclaim_fraction: 0.15,
            max_reclaim_per_step_bytes: 64 * MIB,
            max_scopes_per_tick: 3,
            reclaim_cooldown: Duration::from_secs(180),
            zram_idle_age_secs: 300,
            zram_recomp_min_orig_bytes: 256 * MIB,
            zram_compact_frag_pct: 8.0,
            zram_writeback_huge_min_bytes: 32 * MIB,
            zram_op_cooldown: Duration::from_secs(300),
            max_load_ratio_for_recomp: 0.65,
            user_only: false,
            excluded_substrings: DEFAULT_EXCLUDED_SUBSTRINGS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

impl PolicyConfig {
    pub fn is_scope_excluded(&self, scope_name: &str, window_classes: &[String]) -> bool {
        let lower = scope_name.to_ascii_lowercase();
        for pat in &self.excluded_substrings {
            if lower.contains(pat.as_str()) {
                return true;
            }
            if window_classes
                .iter()
                .any(|c| c.to_ascii_lowercase().contains(pat.as_str()))
            {
                return true;
            }
        }
        false
    }
}

/// Normalize transient systemd scope names by removing trailing numeric PID suffixes
/// so learned compressibility profiles persist across restarts (e.g. `app-chromium-4421.scope` -> `app-chromium`).
pub fn normalize_scope_key(scope_name: &str) -> String {
    let base = scope_name
        .split(" [")
        .next()
        .unwrap_or(scope_name)
        .trim()
        .trim_end_matches(".scope")
        .trim_end_matches(".service");

    // Strip trailing `-<digits>` (typical uwsm / systemd transient scope PID suffix).
    if let Some((prefix, suffix)) = base.rsplit_once('-')
        && !prefix.is_empty()
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        return prefix.to_ascii_lowercase();
    }
    base.to_ascii_lowercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeYieldClass {
    HighYield,
    Unknown,
    Moderate,
    Incompressible,
}

impl ScopeYieldClass {
    pub fn from_str(s: &str) -> Self {
        match s {
            "HIGH_YIELD" => Self::HighYield,
            "MODERATE" => Self::Moderate,
            "INCOMPRESSIBLE" => Self::Incompressible,
            _ => Self::Unknown,
        }
    }

    pub fn priority_rank(self) -> u8 {
        match self {
            Self::HighYield => 3,
            Self::Unknown => 2,
            Self::Moderate => 1,
            Self::Incompressible => 0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighYield => "HIGH_YIELD",
            Self::Unknown => "UNKNOWN",
            Self::Moderate => "MODERATE",
            Self::Incompressible => "INCOMPRESSIBLE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScopeYieldProfile {
    pub ewma_ratio: f64,
    pub observations: u32,
    pub total_orig_bytes: u64,
    pub total_mem_bytes: u64,
    pub total_huge_pages: u64,
    pub quarantined_until: Option<Instant>,
    pub updated_unix_secs: u64,
    pub class: ScopeYieldClass,
}

#[derive(Debug, Clone)]
pub struct ReclaimFeedback {
    pub scope_name: String,
    pub delta_orig_bytes: u64,
    pub delta_mem_bytes: u64,
    pub delta_huge_pages: u64,
    pub observed_ratio: f64,
    pub class: ScopeYieldClass,
    pub quarantined: bool,
}

/// Closed-loop per-scope compressibility learner.
/// Probes unknown scopes with bounded slices, measures real kernel ZRAM mm_stat deltas,
/// promotes high-yield scopes (browsers/IDEs), and automatically quarantines incompressible
/// scopes (local AI models, encrypted stores, media caches) when ZRAM has no backing_dev.
#[derive(Debug, Default)]
pub struct AdaptiveScopeLearner {
    pub profiles: HashMap<String, ScopeYieldProfile>,
}

impl AdaptiveScopeLearner {
    pub fn class_of(&self, scope_name: &str) -> ScopeYieldClass {
        let key = normalize_scope_key(scope_name);
        self.profiles
            .get(&key)
            .map(|p| p.class)
            .unwrap_or(ScopeYieldClass::Unknown)
    }

    pub fn is_quarantined(&self, scope_name: &str, now: Instant) -> bool {
        let key = normalize_scope_key(scope_name);
        self.profiles
            .get(&key)
            .and_then(|p| p.quarantined_until)
            .map(|until| now < until)
            .unwrap_or(false)
    }

    pub fn summary_counts(&self) -> (usize, usize, usize) {
        let mut high = 0;
        let mut incomp = 0;
        for p in self.profiles.values() {
            match p.class {
                ScopeYieldClass::HighYield => high += 1,
                ScopeYieldClass::Incompressible => incomp += 1,
                _ => {}
            }
        }
        (high, incomp, self.profiles.len())
    }

    pub fn load_from_file(path: &Path) -> Self {
        let mut learner = Self::default();
        let Ok(content) = fs::read_to_string(path) else {
            return learner;
        };
        let now_unix = unix_now_secs();
        let now_inst = Instant::now();
        let max_age_secs = 7 * 24 * 3600;

        for line in content.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 8 {
                continue;
            }
            let updated_unix_secs: u64 = cols[7].parse().unwrap_or(0);
            if now_unix.saturating_sub(updated_unix_secs) > max_age_secs {
                continue;
            }
            let class = ScopeYieldClass::from_str(cols[1]);
            let quarantined_until = if class == ScopeYieldClass::Incompressible {
                Some(now_inst + Duration::from_secs(1800))
            } else {
                None
            };
            learner.profiles.insert(
                cols[0].to_string(),
                ScopeYieldProfile {
                    ewma_ratio: cols[2].parse().unwrap_or(1.0),
                    observations: cols[3].parse().unwrap_or(1),
                    total_orig_bytes: cols[4].parse().unwrap_or(0),
                    total_mem_bytes: cols[5].parse().unwrap_or(0),
                    total_huge_pages: cols[6].parse().unwrap_or(0),
                    quarantined_until,
                    updated_unix_secs,
                    class,
                },
            );
        }
        learner
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = String::from(
            "# key\tclass\tewma_ratio\tobservations\ttotal_orig\ttotal_mem\ttotal_huge\tupdated_unix\n",
        );
        let mut keys: Vec<&String> = self.profiles.keys().collect();
        keys.sort();
        for k in keys {
            let p = &self.profiles[k];
            out.push_str(&format!(
                "{}\t{}\t{:.4}\t{}\t{}\t{}\t{}\t{}\n",
                k,
                p.class.as_str(),
                p.ewma_ratio,
                p.observations,
                p.total_orig_bytes,
                p.total_mem_bytes,
                p.total_huge_pages,
                p.updated_unix_secs
            ));
        }
        let tmp = path.with_extension("tsv.tmp");
        fs::write(&tmp, out).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn observe_reclaim(
        &mut self,
        scope_name: &str,
        before: &SystemMemorySnapshot,
        after: &SystemMemorySnapshot,
        now: Instant,
    ) -> Option<ReclaimFeedback> {
        let bz = before.zram_devices.first()?;
        let az = after.zram_devices.first()?;

        let delta_orig = az.orig_data_size.saturating_sub(bz.orig_data_size);
        let delta_mem = az.mem_used_total.saturating_sub(bz.mem_used_total);
        let delta_huge = az.huge_pages.saturating_sub(bz.huge_pages);

        if delta_orig < 4 * MIB {
            return None;
        }

        let observed_ratio = if delta_mem > 0 {
            delta_orig as f64 / delta_mem as f64
        } else {
            4.0
        };
        let huge_bytes = delta_huge.saturating_mul(after.page_size.max(4096));
        let huge_frac = huge_bytes as f64 / delta_orig as f64;
        let has_backing_dev = az.backing_dev.is_some();

        let key = normalize_scope_key(scope_name);
        let now_unix = unix_now_secs();
        let entry = self
            .profiles
            .entry(key.clone())
            .or_insert_with(|| ScopeYieldProfile {
                ewma_ratio: observed_ratio,
                observations: 0,
                total_orig_bytes: 0,
                total_mem_bytes: 0,
                total_huge_pages: 0,
                quarantined_until: None,
                updated_unix_secs: now_unix,
                class: ScopeYieldClass::Unknown,
            });

        entry.observations += 1;
        entry.ewma_ratio = if entry.observations == 1 {
            observed_ratio
        } else {
            0.6 * observed_ratio + 0.4 * entry.ewma_ratio
        };
        entry.total_orig_bytes += delta_orig;
        entry.total_mem_bytes += delta_mem;
        entry.total_huge_pages += delta_huge;
        entry.updated_unix_secs = now_unix;

        let mut quarantined = false;
        if !has_backing_dev && (entry.ewma_ratio < 1.15 || huge_frac > 0.65) {
            entry.class = ScopeYieldClass::Incompressible;
            entry.quarantined_until = Some(now + Duration::from_secs(1800));
            quarantined = true;
        } else if entry.ewma_ratio >= 1.50 {
            entry.class = ScopeYieldClass::HighYield;
            entry.quarantined_until = None;
        } else {
            entry.class = ScopeYieldClass::Moderate;
            entry.quarantined_until = None;
        }

        Some(ReclaimFeedback {
            scope_name: key,
            delta_orig_bytes: delta_orig,
            delta_mem_bytes: delta_mem,
            delta_huge_pages: delta_huge,
            observed_ratio,
            class: entry.class,
            quarantined,
        })
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Default)]
pub struct PolicyState {
    pub last_scope_reclaim: HashMap<String, Instant>,
    pub last_zram_recomp: HashMap<String, Instant>,
    pub last_zram_writeback: HashMap<String, Instant>,
    pub last_zram_compact: HashMap<String, Instant>,
    pub learner: AdaptiveScopeLearner,
}

/// Inspect a system snapshot and report concrete architectural memory findings.
pub fn audit_system(snap: &SystemMemorySnapshot) -> Vec<AuditFinding> {
    let mut findings = Vec::new();
    let has_zram = !snap.zram_devices.is_empty();
    let has_disk_swap = snap.has_disk_swap();

    if has_zram && snap.zswap.enabled {
        findings.push(AuditFinding {
            id: "DOUBLE_COMPRESSION",
            severity: Severity::High,
            title: "Both ZRAM and Zswap are active simultaneously".to_string(),
            detail: "Zswap intercepts pages before swap devices, causing double compression and distorted zramctl accounting.".to_string(),
            recommendation: "Choose either Zswap in front of disk swap OR ZRAM (with zswap disabled).".to_string(),
        });
    }

    for z in &snap.zram_devices {
        if z.backing_dev.is_none() && has_disk_swap {
            findings.push(AuditFinding {
                id: "ZRAM_DISK_LRU_INVERSION",
                severity: Severity::High,
                title: format!(
                    "{} has no backing_dev while disk swap exists (LRU inversion risk)",
                    z.name
                ),
                detail: format!(
                    "{} ({:.1} GiB, {}) sits at higher priority than disk swap without writeback. When {} fills, cold pages remain pinned in RAM while newer pages spill directly to slower disk swap.",
                    z.name,
                    z.disksize as f64 / GIB as f64,
                    z.active_algorithm,
                    z.name
                ),
                recommendation: "Benchmark either: (a) attaching a backing_dev with compressed_writeback=1 on ZRAM, or (b) switching to Zswap (zstd + zsmalloc + shrinker) in front of the existing swapfile.".to_string(),
            });
        }

        let is_fast_alg = matches!(z.active_algorithm.as_str(), "lzo-rle" | "lzo" | "lz4");
        if z.supports_recomp && z.recomp_algorithms.is_empty() && is_fast_alg {
            findings.push(AuditFinding {
                id: "ZRAM_RECOMP_UNUSED",
                severity: Severity::High,
                title: format!(
                    "{} uses single-stage '{}' while kernel supports multi-stage recompression",
                    z.name, z.active_algorithm
                ),
                detail: format!(
                    "Current ratio is {:.2}:1 ({:.1} MiB -> {:.1} MiB). Secondary recompression (recomp_algorithm) is compiled into kernel {} but unconfigured.",
                    z.compression_ratio(),
                    z.orig_data_size as f64 / MIB as f64,
                    z.compr_data_size as f64 / MIB as f64,
                    snap.kernel_release
                ),
                recommendation: "Configure secondary zstd(level=1) recompression (`compression-algorithm = lzo-rle zstd(level=1)`) and let ramtier recompress aged idle pages in the background to gain ~25-40% extra density without hurting hot-path latency.".to_string(),
            });
        }

        let huge_bytes = z.huge_pages_bytes(snap.page_size);
        let huge_since_bytes = z.huge_pages_since_bytes(snap.page_size);
        if huge_bytes >= 32 * MIB || huge_since_bytes >= 256 * MIB {
            findings.push(AuditFinding {
                id: "ZRAM_INCOMPRESSIBLE_PAGES",
                severity: if z.backing_dev.is_none() {
                    Severity::Medium
                } else {
                    Severity::Info
                },
                title: format!(
                    "{} holds {:.1} MiB of incompressible huge_pages ({:.1} MiB since boot)",
                    z.name,
                    huge_bytes as f64 / MIB as f64,
                    huge_since_bytes as f64 / MIB as f64
                ),
                detail: "Pages that do not compress (media, encrypted buffers, quantized AI weights) occupy full 4 KiB slots in RAM inside zram without density benefit.".to_string(),
                recommendation: if z.supports_compressed_writeback {
                    "Kernel supports compressed_writeback; pairing a backing device lets ramtier evict 'huge' incompressible pages out of RAM while keeping highly compressible pages fast in ZRAM.".to_string()
                } else {
                    "Consider writeback for huge pages or using Zswap with shrinker enabled.".to_string()
                },
            });
        }

        let frag = z.fragmentation_pct();
        if frag >= 8.0 && z.mem_used_total >= 128 * MIB {
            findings.push(AuditFinding {
                id: "ZRAM_FRAGMENTATION",
                severity: Severity::Medium,
                title: format!("{} zsmalloc overhead/fragmentation is {:.1}%", z.name, frag),
                detail: format!(
                    "Compressed data is {:.1} MiB but allocator uses {:.1} MiB total.",
                    z.compr_data_size as f64 / MIB as f64,
                    z.mem_used_total as f64 / MIB as f64
                ),
                recommendation: "Trigger periodic compaction (`/sys/block/zram0/compact`) during idle CPU windows.".to_string(),
            });
        }
    }

    if snap.mglru_mask.unwrap_or(0) == 0 {
        findings.push(AuditFinding {
            id: "MGLRU_DISABLED",
            severity: Severity::Medium,
            title: "Multi-Gen LRU (MGLRU) is not active".to_string(),
            detail: "MGLRU significantly improves working-set estimation and reduces desktop refaults under memory pressure.".to_string(),
            recommendation: "Enable MGLRU via /sys/kernel/mm/lru_gen/enabled (0x0007).".to_string(),
        });
    }

    if snap.damon_available && !snap.damon_reclaim_enabled {
        findings.push(AuditFinding {
            id: "DAMON_AVAILABLE",
            severity: Severity::Info,
            title: "Kernel DAMON proactive reclaim is available but inactive".to_string(),
            detail: "DAMON can track cold physical memory regions with minimal CPU overhead and proactively reclaim them before direct-reclaim stalls.".to_string(),
            recommendation: "Evaluate DAMON_RECLAIM or cgroup-targeted ramtier proactive reclaim for desktop background workloads.".to_string(),
        });
    }

    if snap.vmstat.workingset_refault_file >= 131_072 {
        let refault_mib = (snap
            .vmstat
            .workingset_refault_file
            .saturating_mul(snap.page_size.max(4096))) as f64
            / MIB as f64;
        let low_swap_note = if snap.vm_tunables.swappiness.unwrap_or(60) <= 10 {
            " Low vm.swappiness forces the kernel to evict executable/file cache aggressively before swapping cold anonymous pages."
        } else {
            ""
        };
        findings.push(AuditFinding {
            id: "WORKINGSET_FILE_REFAULTS",
            severity: Severity::Medium,
            title: format!(
                "High file-cache working-set refaults ({} pages / {:.0} MiB since boot)",
                snap.vmstat.workingset_refault_file, refault_mib
            ),
            detail: format!(
                "Recently evicted executable and file-backed pages are faulting back in from disk.{low_swap_note}"
            ),
            recommendation: "Enable proactive background anonymous reclaim (`ramtier daemon --user-only --apply`) or raise vm.swappiness when fast ZRAM is available so clean executable code stays resident.".to_string(),
        });
    }

    if snap.thp.mthp_sizes_present > 0 && snap.thp.active_mthp_sizes.is_empty() {
        findings.push(AuditFinding {
            id: "MTHP_INTERMEDIATE_OFF",
            severity: Severity::Info,
            title: format!(
                "Intermediate mTHP orders (16 KiB–1 MiB) are all disabled ({} orders present)",
                snap.thp.mthp_sizes_present
            ),
            detail: format!(
                "Global THP is '{}' (defrag='{}'), while all intermediate multi-size THP orders are set to 'never'. Larger contiguous folios (16–64 KiB) reduce TLB misses and can improve multi-page swap/ZRAM compression density.",
                snap.thp.enabled, snap.thp.defrag
            ),
            recommendation: "Measure 4 KiB vs. 16 KiB vs. 64 KiB compression ratios on synthetic desktop heaps with `ramtier bench-folios`.".to_string(),
        });
    }

    let writable_bg = snap
        .scopes
        .iter()
        .filter(|s| s.reclaim_writable && !s.is_focused && !s.is_visible_on_active_workspace)
        .count();
    let bg_reclaimable: Vec<_> = snap
        .scopes
        .iter()
        .filter(|s| {
            s.has_reclaim_knob
                && !s.is_focused
                && !s.is_visible_on_active_workspace
                && s.anon_bytes >= 128 * MIB
        })
        .collect();
    if !bg_reclaimable.is_empty() {
        let total_bg_mib: f64 = bg_reclaimable
            .iter()
            .map(|s| s.anon_bytes as f64 / MIB as f64)
            .sum();
        findings.push(AuditFinding {
            id: "PROACTIVE_BG_SCOPES",
            severity: Severity::Info,
            title: format!(
                "{} background app scopes hold {:.1} MiB of anonymous RAM eligible for proactive tiering",
                bg_reclaimable.len(),
                total_bg_mib
            ),
            detail: format!(
                "With cgroup v2 memory.reclaim ({writable_bg} background scopes writable rootless!) + compositor focus awareness, hidden apps can be gently folded into compressed RAM before PSI spikes."
            ),
            recommendation: "Run `ramtier daemon --user-only --apply` (rootless) or preview with `ramtier plan --dry-run`.".to_string(),
        });
    }

    findings
}

/// Compute bounded, hysteresis-protected tiered memory actions for the current tick.
pub fn plan_actions(
    snap: &SystemMemorySnapshot,
    cfg: &PolicyConfig,
    state: &mut PolicyState,
    now: Instant,
) -> Vec<TierAction> {
    let mut actions = Vec::new();

    if snap.psi_memory.some_avg10 >= cfg.psi_some_abort {
        return actions;
    }

    // Guard: if ZRAM has no backing_dev and is already saturated with incompressible huge_pages (>35%),
    // halve proactive reclaim slices so we don't burn CPU moving incompressible AI/media data into RAM-backed ZRAM.
    let zram_high_incompressible = snap.zram_devices.iter().any(|z| {
        if z.backing_dev.is_some() || z.orig_data_size < 128 * MIB {
            return false;
        }
        let huge_bytes = z.huge_pages_bytes(snap.page_size);
        (huge_bytes as f64 / z.orig_data_size as f64) > 0.35
    });
    let effective_fraction = if zram_high_incompressible {
        cfg.reclaim_fraction * 0.5
    } else {
        cfg.reclaim_fraction
    };

    // Tier 1: Targeted cgroup v2 proactive reclaim on hidden/unfocused background app scopes.
    let mem_pressure = snap.mem_used_pct() >= cfg.mem_used_trigger_pct
        || snap.psi_memory.some_avg10 >= cfg.psi_some_trigger;

    if mem_pressure {
        let mut candidates: Vec<_> = snap
            .scopes
            .iter()
            .filter(|s| {
                if !s.has_reclaim_knob || s.is_focused || s.is_visible_on_active_workspace {
                    return false;
                }
                if cfg.is_scope_excluded(&s.name, &s.window_classes) {
                    return false;
                }
                if cfg.user_only && !s.reclaim_writable {
                    return false;
                }
                if s.anon_bytes < cfg.min_scope_anon_bytes {
                    return false;
                }
                if let Some(idle) = s.idle_secs
                    && idle < cfg.min_idle_secs
                {
                    return false;
                }
                if state.learner.is_quarantined(&s.name, now) {
                    return false;
                }
                if let Some(last) = state.last_scope_reclaim.get(&s.name)
                    && now.duration_since(*last) < cfg.reclaim_cooldown
                {
                    return false;
                }
                true
            })
            .collect();

        candidates.sort_by(|a, b| {
            let yield_a = state.learner.class_of(&a.name).priority_rank();
            let yield_b = state.learner.class_of(&b.name).priority_rank();
            let idle_a = a.idle_secs.unwrap_or(0);
            let idle_b = b.idle_secs.unwrap_or(0);
            let fa = a.min_focus_history_id.unwrap_or(i64::MAX);
            let fb = b.min_focus_history_id.unwrap_or(i64::MAX);
            yield_b
                .cmp(&yield_a)
                .then_with(|| idle_b.cmp(&idle_a))
                .then_with(|| fb.cmp(&fa))
                .then_with(|| b.inactive_anon_bytes.cmp(&a.inactive_anon_bytes))
                .then_with(|| b.anon_bytes.cmp(&a.anon_bytes))
        });

        for scope in candidates.into_iter().take(cfg.max_scopes_per_tick) {
            let basis = if scope.inactive_anon_bytes >= 32 * MIB {
                scope.inactive_anon_bytes
            } else {
                scope.anon_bytes
            };
            let yield_class = state.learner.class_of(&scope.name);
            let max_step = if yield_class == ScopeYieldClass::Unknown {
                // Cheap 32 MiB probe on first encounter so incompressible apps are caught early.
                cfg.max_reclaim_per_step_bytes.min(32 * MIB)
            } else {
                cfg.max_reclaim_per_step_bytes
            };
            let target = ((basis as f64) * effective_fraction) as u64;
            let bytes = target.clamp(8 * MIB, max_step);

            let label = if scope.window_classes.is_empty() {
                scope.name.clone()
            } else {
                format!("{} [{}]", scope.name, scope.window_classes.join(","))
            };

            let idle_note = scope
                .idle_secs
                .map(|s| format!(", idle {s}s"))
                .unwrap_or_default();

            actions.push(TierAction::ReclaimCgroup {
                scope_name: label,
                cgroup_path: scope.path.clone(),
                bytes,
                reason: format!(
                    "background scope (anon {:.0} MiB, inactive {:.0} MiB{}) under {:.1}% RAM / PSI {:.2}%",
                    scope.anon_bytes as f64 / MIB as f64,
                    scope.inactive_anon_bytes as f64 / MIB as f64,
                    idle_note,
                    snap.mem_used_pct(),
                    snap.psi_memory.some_avg10
                ),
            });
            state.last_scope_reclaim.insert(scope.name.clone(), now);
        }
    }

    if cfg.user_only {
        return actions;
    }

    let load_ratio = snap.loadavg_1m / (snap.cpu_count.max(1) as f64);
    let cpu_has_headroom = load_ratio <= cfg.max_load_ratio_for_recomp;

    for z in &snap.zram_devices {
        // Tier 2: Background ZRAM recompression when secondary algorithm is configured and CPU is calm.
        let recomp_ready = state
            .last_zram_recomp
            .get(&z.name)
            .map(|t| now.duration_since(*t) >= cfg.zram_op_cooldown)
            .unwrap_or(true);

        if cpu_has_headroom
            && recomp_ready
            && !z.recomp_algorithms.is_empty()
            && z.orig_data_size >= cfg.zram_recomp_min_orig_bytes
        {
            actions.push(TierAction::MarkZramIdle {
                device: z.name.clone(),
                age_secs: cfg.zram_idle_age_secs,
                reason: format!(
                    "mark entries idle >={}s before secondary recompression",
                    cfg.zram_idle_age_secs
                ),
            });
            actions.push(TierAction::RecompressZram {
                device: z.name.clone(),
                target: "type=idle".to_string(),
                reason: format!(
                    "recompress idle {} pages ({:.0} MiB orig, ratio {:.2}:1) with CPU load ratio {:.2}",
                    z.name,
                    z.orig_data_size as f64 / MIB as f64,
                    z.compression_ratio(),
                    load_ratio
                ),
            });
            state.last_zram_recomp.insert(z.name.clone(), now);
        }

        // Tier 3: Evict incompressible huge_pages or aged entries to backing_dev if attached.
        let wb_ready = state
            .last_zram_writeback
            .get(&z.name)
            .map(|t| now.duration_since(*t) >= cfg.zram_op_cooldown)
            .unwrap_or(true);

        if wb_ready && z.backing_dev.is_some() {
            let huge_bytes = z.huge_pages_bytes(snap.page_size);
            if huge_bytes >= cfg.zram_writeback_huge_min_bytes {
                actions.push(TierAction::WritebackZram {
                    device: z.name.clone(),
                    mode: "huge".to_string(),
                    reason: format!(
                        "evict {:.1} MiB of incompressible huge_pages to backing_dev (compressed_writeback={})",
                        huge_bytes as f64 / MIB as f64,
                        z.compressed_writeback_enabled
                    ),
                });
                state.last_zram_writeback.insert(z.name.clone(), now);
            } else if z.fill_pct() >= 75.0 {
                actions.push(TierAction::WritebackZram {
                    device: z.name.clone(),
                    mode: "idle".to_string(),
                    reason: format!(
                        "{} is {:.1}% full; flush aged idle pages to backing_dev",
                        z.name,
                        z.fill_pct()
                    ),
                });
                state.last_zram_writeback.insert(z.name.clone(), now);
            }
        }

        // Allocator hygiene: compact zsmalloc when fragmentation exceeds threshold.
        let compact_ready = state
            .last_zram_compact
            .get(&z.name)
            .map(|t| now.duration_since(*t) >= cfg.zram_op_cooldown)
            .unwrap_or(true);

        if cpu_has_headroom
            && compact_ready
            && z.mem_used_total >= 128 * MIB
            && z.fragmentation_pct() >= cfg.zram_compact_frag_pct
        {
            actions.push(TierAction::CompactZram {
                device: z.name.clone(),
                reason: format!(
                    "zsmalloc overhead at {:.1}% (threshold {:.1}%)",
                    z.fragmentation_pct(),
                    cfg.zram_compact_frag_pct
                ),
            });
            state.last_zram_compact.insert(z.name.clone(), now);
        }
    }

    actions
}

/// Generate tailored, non-destructive Omarchy/Linux configuration snippets based on live hardware telemetry.
pub fn generate_profile_text(snap: &SystemMemorySnapshot, mode: &str) -> Result<String, String> {
    let ram_gib = (snap.mem_total as f64 / GIB as f64).round() as u64;
    let has_disk_swap = snap.has_disk_swap();
    let supports_recomp = snap.zram_devices.iter().any(|z| z.supports_recomp);

    let effective_mode = if mode == "auto" {
        if has_disk_swap && ram_gib >= 12 {
            "zram-2stage"
        } else if ram_gib <= 8 {
            "zram-low-memory"
        } else {
            "zram-2stage"
        }
    } else {
        mode
    };

    match effective_mode {
        "zram-2stage" => Ok(format!(
            "# Recommended Profile: 2-Stage ZRAM (Host: {ram_gib} GiB RAM, kernel {}, multi-comp={supports_recomp})\n\
             # File: /etc/systemd/zram-generator.conf.d/95-ramtier-zram-recomp.conf\n\
             [zram0]\n\
             zram-size = {}\n\
             compression-algorithm = lzo-rle zstd(level=1)\n\
             swap-priority = 100\n\
             options = discard=pages\n\n\
             # Pair with:\n\
             # 1) Rootless user daemon for Tier 1 background app reclaim:\n\
             #    ramtier daemon --user-only --apply --interval 5\n\
             # 2) Optional system daemon (root) for Tier 2/3 idle zstd recompression & zsmalloc compact:\n\
             #    ramtier daemon --apply --interval 15\n",
            snap.kernel_release,
            if ram_gib <= 8 {
                "ram"
            } else {
                "min(ram / 2, 8192)"
            }
        )),
        "zram-low-memory" => Ok(format!(
            "# Recommended Profile: Low-Memory 2-Stage ZRAM (Host: {ram_gib} GiB RAM)\n\
             # File: /etc/systemd/zram-generator.conf.d/95-ramtier-low-memory.conf\n\
             [zram0]\n\
             zram-size = ram\n\
             compression-algorithm = lz4 zstd(level=1)\n\
             swap-priority = 100\n\
             options = discard=pages\n\n\
             # File: /etc/sysctl.d/zz-ramtier-low-memory.conf\n\
             vm.swappiness=100\n\
             vm.page-cluster=0\n"
        )),
        "zswap-disk" => Ok(format!(
            "# Recommended Profile: Zswap + Existing Disk Swapfile (Host: {ram_gib} GiB RAM, disk_swap={has_disk_swap})\n\
             # Eliminates ZRAM/swapfile LRU inversion by making compressed RAM an LRU cache in front of disk swap.\n\
             # 1) Disable zram0 via empty override /etc/systemd/zram-generator.conf.d/99-disable-zram.conf:\n\
             #    [zram0]\n\
             #    zram-size = 0\n\
             # 2) Enable zswap via /etc/tmpfiles.d/99-ramtier-zswap.conf:\n\
             w /sys/module/zswap/parameters/enabled - - - - Y\n\
             w /sys/module/zswap/parameters/compressor - - - - zstd\n\
             w /sys/module/zswap/parameters/max_pool_percent - - - - 25\n\
             w /sys/module/zswap/parameters/shrinker_enabled - - - - Y\n\n\
             # 3) Keep vm.swappiness tuned for desktop (e.g. 60 for general desktop, 10-20 for local-AI heavy hosts).\n"
        )),
        "user-daemon" => Ok("# Rootless Tier 1 Proactive Reclaim (No root required!)\n\
             # Install user unit to ~/.config/systemd/user/ramtier.service and run:\n\
             #   systemctl --user enable --now ramtier.service\n\
             [Unit]\n\
             Description=ramtier rootless proactive background app memory reclaim\n\
             After=graphical-session.target\n\n\
             [Service]\n\
             Type=simple\n\
             ExecStart=%h/.local/bin/ramtier daemon --user-only --apply --interval 5\n\
             Restart=on-failure\n\
             RestartSec=5\n\
             Nice=10\n\
             MemoryMax=24M\n\n\
             [Install]\n\
             WantedBy=graphical-session.target\n"
            .to_string()),
        other => Err(format!(
            "unknown profile mode '{other}' (expected: auto, zram-2stage, zram-low-memory, zswap-disk, user-daemon)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CgroupScope, SwapEntry, ZramDeviceState};
    use std::path::PathBuf;

    fn sample_omarchy_snapshot() -> SystemMemorySnapshot {
        let mut snap = SystemMemorySnapshot {
            os_name: "Linux".to_string(),
            kernel_release: "7.3.6-11-omarchy".to_string(),
            page_size: 4096,
            mem_total: 16 * GIB,
            mem_available: 3 * GIB,
            cpu_count: 12,
            loadavg_1m: 1.5,
            mglru_mask: Some(7),
            damon_available: true,
            ..Default::default()
        };
        snap.swaps.push(SwapEntry {
            filename: "/swap/swapfile".to_string(),
            kind: "file".to_string(),
            size_bytes: 16 * GIB,
            used_bytes: 0,
            priority: 0,
            is_zram: false,
        });
        snap.zram_devices.push(ZramDeviceState {
            name: "zram0".to_string(),
            disksize: 8 * GIB,
            active_algorithm: "lzo-rle".to_string(),
            supports_recomp: true,
            supports_compressed_writeback: true,
            orig_data_size: 1400 * MIB,
            compr_data_size: 490 * MIB,
            mem_used_total: 550 * MIB,
            huge_pages: 14000,
            huge_pages_since: 130000,
            ..Default::default()
        });
        snap.scopes.push(CgroupScope {
            name: "app-focused.scope".to_string(),
            path: PathBuf::from("/tmp/focused"),
            anon_bytes: 900 * MIB,
            inactive_anon_bytes: 300 * MIB,
            has_reclaim_knob: true,
            reclaim_writable: true,
            is_focused: true,
            is_visible_on_active_workspace: true,
            idle_secs: Some(0),
            ..Default::default()
        });
        snap.scopes.push(CgroupScope {
            name: "app-recent-bg.scope".to_string(),
            path: PathBuf::from("/tmp/recent"),
            anon_bytes: 500 * MIB,
            inactive_anon_bytes: 200 * MIB,
            has_reclaim_knob: true,
            reclaim_writable: true,
            is_focused: false,
            is_visible_on_active_workspace: false,
            idle_secs: Some(20), // Too fresh (< 120s)!
            ..Default::default()
        });
        snap.scopes.push(CgroupScope {
            name: "app-bg-browser.scope".to_string(),
            path: PathBuf::from("/tmp/bg"),
            anon_bytes: 800 * MIB,
            inactive_anon_bytes: 400 * MIB,
            has_reclaim_knob: true,
            reclaim_writable: true,
            is_focused: false,
            is_visible_on_active_workspace: false,
            idle_secs: Some(360),
            min_focus_history_id: Some(5),
            window_classes: vec!["chromium".to_string()],
            ..Default::default()
        });
        snap
    }

    #[test]
    fn audit_flags_omarchy_gaps() {
        let mut snap = sample_omarchy_snapshot();
        snap.thp.enabled = "madvise".to_string();
        snap.thp.defrag = "madvise".to_string();
        snap.thp.mthp_sizes_present = 7;
        snap.vmstat.workingset_refault_file = 200_000;
        snap.vm_tunables.swappiness = Some(1);
        let findings = audit_system(&snap);
        let ids: Vec<&str> = findings.iter().map(|f| f.id).collect();
        assert!(ids.contains(&"ZRAM_DISK_LRU_INVERSION"));
        assert!(ids.contains(&"ZRAM_RECOMP_UNUSED"));
        assert!(ids.contains(&"ZRAM_INCOMPRESSIBLE_PAGES"));
        assert!(ids.contains(&"ZRAM_FRAGMENTATION"));
        assert!(ids.contains(&"WORKINGSET_FILE_REFAULTS"));
        assert!(ids.contains(&"MTHP_INTERMEDIATE_OFF"));
    }

    #[test]
    fn planner_protects_focused_and_recently_unfocused_scopes() {
        let snap = sample_omarchy_snapshot();
        let cfg = PolicyConfig::default();
        let mut state = PolicyState::default();
        let t0 = Instant::now();

        let actions = plan_actions(&snap, &cfg, &mut state, t0);
        assert!(actions.iter().any(|a| matches!(
            a,
            TierAction::ReclaimCgroup { scope_name, .. } if scope_name.contains("app-bg-browser.scope")
        )));
        assert!(!actions.iter().any(|a| matches!(
            a,
            TierAction::ReclaimCgroup { scope_name, .. } if scope_name.contains("app-focused.scope")
        )));
        assert!(!actions.iter().any(|a| matches!(
            a,
            TierAction::ReclaimCgroup { scope_name, .. } if scope_name.contains("app-recent-bg.scope")
        )));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, TierAction::CompactZram { .. }))
        );

        let actions2 = plan_actions(&snap, &cfg, &mut state, t0 + Duration::from_secs(10));
        assert!(actions2.is_empty());
    }

    #[test]
    fn user_only_mode_skips_root_zram_actions() {
        let snap = sample_omarchy_snapshot();
        let cfg = PolicyConfig {
            user_only: true,
            ..Default::default()
        };
        let mut state = PolicyState::default();
        let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
        assert!(!actions.is_empty());
        assert!(
            actions
                .iter()
                .all(|a| matches!(a, TierAction::ReclaimCgroup { .. }))
        );
    }

    #[test]
    fn planner_aborts_during_high_psi_thrash() {
        let mut snap = sample_omarchy_snapshot();
        snap.psi_memory.some_avg10 = 55.0;
        let cfg = PolicyConfig::default();
        let mut state = PolicyState::default();
        let actions = plan_actions(&snap, &cfg, &mut state, Instant::now());
        assert!(actions.is_empty());
    }

    #[test]
    fn learner_quarantines_incompressible_and_promotes_high_yield_scopes() {
        let before = sample_omarchy_snapshot();
        let mut after_ai = before.clone();
        // Simulate reclaiming 32 MiB of incompressible AI pages -> 32 MiB mem + 8192 huge pages
        after_ai.zram_devices[0].orig_data_size += 32 * MIB;
        after_ai.zram_devices[0].mem_used_total += 32 * MIB;
        after_ai.zram_devices[0].huge_pages += 8192;

        let mut learner = AdaptiveScopeLearner::default();
        let t0 = Instant::now();
        let fb_ai = learner
            .observe_reclaim("app-ollama.scope", &before, &after_ai, t0)
            .expect("feedback");
        assert_eq!(fb_ai.class, ScopeYieldClass::Incompressible);
        assert!(fb_ai.quarantined);
        assert!(learner.is_quarantined("app-ollama.scope", t0 + Duration::from_secs(60)));

        let mut after_browser = before.clone();
        // Simulate reclaiming 32 MiB of browser pages -> 16 MiB mem + 0 huge pages (2.0:1)
        after_browser.zram_devices[0].orig_data_size += 32 * MIB;
        after_browser.zram_devices[0].mem_used_total += 16 * MIB;

        let fb_br = learner
            .observe_reclaim("app-browser.scope", &before, &after_browser, t0)
            .expect("feedback");
        assert_eq!(fb_br.class, ScopeYieldClass::HighYield);
        assert!(!fb_br.quarantined);

        // Verify normalized key persists across transient PID changes and round-trips to disk.
        assert_eq!(
            normalize_scope_key("app-chromium-12345.scope"),
            "app-chromium"
        );
        let tmp_path =
            std::env::temp_dir().join(format!("ramtier-test-learned-{}.tsv", std::process::id()));
        learner.save_to_file(&tmp_path).expect("save tsv");
        let reloaded = AdaptiveScopeLearner::load_from_file(&tmp_path);
        let _ = fs::remove_file(&tmp_path);
        assert_eq!(
            reloaded.class_of("app-ollama-9999.scope"),
            ScopeYieldClass::Incompressible
        );
        assert_eq!(
            reloaded.class_of("app-browser-7777.scope"),
            ScopeYieldClass::HighYield
        );
    }

    #[test]
    fn default_safety_exclusions_protect_audio_and_compositor() {
        let cfg = PolicyConfig::default();
        assert!(cfg.is_scope_excluded("pipewire.service", &[]));
        assert!(cfg.is_scope_excluded("app-custom.scope", &["omarchy-shell".to_string()]));
        assert!(!cfg.is_scope_excluded("app-chromium-1234.scope", &["chromium".to_string()]));
    }
}
