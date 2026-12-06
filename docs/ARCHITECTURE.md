# ramtier Architecture

## Design Goal

Maximize effective usable RAM and desktop responsiveness **without** writing fragile out-of-tree kernel modules on Linux, while keeping a clean platform trait boundary so future backends can target other operating systems or kernel-level experiments.

## Four-Tier Memory Model

```
+-------------------------------------------------------------------+
| Tier 0: Hot / Interactive (Uncompressed DRAM)                     |
| - Compositor (session.slice / Hyprland)                           |
| - Focused window & recently active scopes                         |
| - Hot clean executable page cache                                 |
+-------------------------------------------------------------------+
                              |
                              v  (idle grace elapsed + mild pressure)
+-------------------------------------------------------------------+
| Tier 1: Warm Compressed (Fast ZRAM: lzo-rle / lz4, or Zswap)      |
| - Targeted cgroup v2 `memory.reclaim` on background app scopes    |
| - Low decompression latency when switching back to a tab/window   |
+-------------------------------------------------------------------+
                              |
                              v  (CPU idle + ZRAM entry aged)
+-------------------------------------------------------------------+
| Tier 2: Cold High-Density (ZRAM Recompression: zstd)              |
| - Uses `CONFIG_ZRAM_MULTI_COMP` (`recomp_algorithm` + `recompress`)|
| - Gains ~30-50% extra density without paying zstd latency upfront |
+-------------------------------------------------------------------+
                              |
                              v  (incompressible huge_pages or aged)
+-------------------------------------------------------------------+
| Tier 3: Frozen / Incompressible Overflow (Disk Backing)           |
| - `compressed_writeback=1` on ZRAM backing_dev OR Zswap shrinker  |
| - Eliminates LRU inversion & evicts incompressible pages from RAM |
+-------------------------------------------------------------------+
```

## Module Breakdown

- `src/model.rs` — Platform-independent structs (`SystemMemorySnapshot`, `ZramDeviceState`, `CgroupScope`, `WindowActivity`, `AuditFinding`, `TierAction`).
- `src/platform/mod.rs` — `MemoryPlatform` trait decoupling policy from OS details.
- `src/platform/linux.rs` — Reads `/proc/meminfo`, `/proc/swaps`, `/proc/vmstat`, `/proc/pressure/memory`, `/sys/block/zram*/`, `/sys/module/zswap/parameters/`, `/sys/kernel/mm/lru_gen/enabled`, `/sys/kernel/mm/damon/`, and cgroup v2 `app.slice` scopes.
- `src/platform/hyprland.rs` — Zero-dependency Unix socket client for Hyprland IPC (`j/activewindow`, `j/clients`, `j/workspaces`) mapping live window PIDs to their systemd cgroup scopes so hidden/unfocused apps can be aged safely.
- `src/policy.rs` — Pure, unit-tested decision engine:
  - System audit diagnostics (detects LRU inversion, single-stage compression waste, incompressible `huge_pages` footprint, `zsmalloc` fragmentation, missing proactive reclaim).
  - Tiered action planner with hysteresis, cooldowns, and foreground protection.
- `src/bench.rs` — Bounded, reproducible workload generator simulating browser tabs, local AI tensors/buffers, and mixed desktop workloads, capturing latency percentiles (p50/p95/p99) and kernel counter deltas.

## Multi-OS & Upstream Roadmap

1. **Linux Desktops (Now):** Full `LinuxBackend` (Hyprland first; pluggable focus providers for Sway/Niri/GNOME/KDE later).
2. **Omarchy Upstream:** Publish controlled benchmark data comparing default ZRAM vs. 2-stage ZRAM recompression vs. Zswap+swapfile in `omacom/omarchy` Discussions, plus optional Quickshell bar widget backed by `ramtier audit --json`.
3. **Linux Kernel `mm/` (Medium-Term):** Feed real desktop traces back into upstream areas: large-folio/mTHP compression, entropy-based fast-reject before compression, and DAMON desktop presets.
4. **Other OSes (Long-Term):**
   - **FreeBSD:** Currently lacks a native in-RAM compressed swap layer (`zram`/`zswap` equivalent); `ramtier` telemetry/bench workloads can inform a native VM compressor or compressed `md(4)` prototype.
   - **Redox OS (Rust):** Microkernel without RAM compression today — the Rust core and compression-tier policy concepts map directly to a native Redox memory-compression service.
