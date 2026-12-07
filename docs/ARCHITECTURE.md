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

## Workspace & Module Breakdown

- **`crates/ramtier-core`** (`#![no_std]`, `#![forbid(unsafe_code)]`, zero external deps, verified on `x86_64-unknown-none` in CI):
  - `src/entropy.rs` — 256-probe strided 4 KiB entropy pre-filter (`--no-default-features`, zero-alloc, ~301–370 ns/page).
  - `src/huffman.rs` — Length-limited (<= 15-bit) Canonical Huffman with 2 KiB stack-allocated 10-bit LUT decoder and `FLAG_HUFF32` (>64 KiB) support.
  - `src/page_store.rs` — 4-tier `TieredPageStore` (`SameByte`, Tier-1 LZ4, Tier-2 LZ4+Huffman, Tier-3 incompressible-first LRU budget eviction).
  - `src/folio.rs` — Sub-page `EntropyGatedFolio` Large Folio codec (`16 KiB` / `64 KiB`+), segregating incompressible sub-pages before homogeneous compression.
- **`crates/ramtier-ffi`** — C99 static/shared ABI (`ramtier_core.h`) exposing both `RamtierStore` and `RamtierFolio`, verified in CI under `cc -std=c99 -Wall -Wextra -Werror` and exercised by `examples/freebsd-mdcomp/`.
- **`crates/ramtier-redox`** — `#![no_std]` Redox OS `memcomp:` scheme prototype supporting `page/<id>`, `folio/<id>`, `ctl`, `stats`, and transparent compressed `BackingPager` faults.
- **Root CLI & Daemon (`src/`)**:
  - `src/model.rs` — OS-agnostic memory snapshot (`SystemMemorySnapshot`, `ZramDeviceState`, `ThpState`, `VmStatCounters`, `CgroupScope`, `AuditFinding`, `TierAction`).
  - `src/platform/{mod,linux,freebsd,compositor,hyprland,redox}.rs` — `MemoryPlatform` trait with native target-OS dispatch (`LinuxPlatform` + multi-compositor IPC for Hyprland/Sway/i3/Niri; `FreeBsdPlatform` via `sysctl`/`swapinfo` cross-checked for `x86_64-unknown-freebsd` in CI).
  - `src/policy.rs` & `src/config.rs` — Architectural audit diagnostics (ZRAM LRU inversion, single-stage waste, huge_pages, fragmentation, mTHP orders, file working-set refaults), persistent closed-loop `AdaptiveScopeLearner` (`learned.tsv`), built-in audio/compositor exclusions, and hysteresis-guarded tier planner.
  - `src/bench.rs` & `src/report.rs` — Reproducible cgroup v2 chambers, live rootless A/B benchmarks, Large Folio benchmarks, and offline dark-mode HTML+SVG dashboard generator.

## Multi-OS Status (`v1.0.0`)

1. **Linux Desktops (Production-Ready):** Full `LinuxPlatform`, Hyprland/Sway/i3/Niri focus tracking, rootless `cgroup v2 memory.reclaim`, persistent closed-loop learner, offline HTML report, Arch `PKGBUILD`, man page, and native Omarchy Quickshell widget.
2. **Omarchy Upstream:** Empirical benchmarks published at [omacom/omarchy#22120](https://github.com/omacom/omarchy/discussions/22120).
3. **FreeBSD:** Native `FreeBsdPlatform` telemetry compiled for `x86_64-unknown-freebsd` in CI + executable C99 `examples/freebsd-mdcomp/` prototype (4 KiB store + 64 KiB entropy-gated Large Folio) linked against `libramtier_ffi.a`.
4. **Redox OS:** Pure `#![no_std]` `crates/ramtier-redox` `memcomp:` scheme supporting 4 KiB pages, 16/64 KiB Large Folios, and transparent compressed backing faults.
