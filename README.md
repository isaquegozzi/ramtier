# ramtier

**Proactive tiered RAM compression, cgroup reclaim orchestration, and reproducible memory benchmarking for Linux desktops** — built first for [Omarchy](https://github.com/omacom/omarchy) / Arch Linux, with an OS-agnostic core designed to extend cleanly to other Linux desktops and operating systems.

## Why `ramtier`?

Modern Linux kernels (6.12–7.3+) already ship powerful memory-compression primitives:
- **`zram`** multi-stage recompression (`recomp_algorithm`, `recompress`) and **`compressed_writeback`**,
- **`zswap`** with `zsmalloc`, shrinker, large-folio/mTHP support, and lock-free synchronous decompression,
- **MGLRU** (`lru_gen`), **DAMON** (`DAMON_RECLAIM`), **PSI** (`/proc/pressure/memory`), and **cgroup v2 `memory.reclaim`**.

Yet desktop Linux distributions rarely orchestrate these primitives together. Between *"plenty of free RAM"* and *"OOM daemon killed your browser"*, cold pages stay trapped in fast ZRAM (causing LRU inversion against disk swapfiles), incompressible pages bloat compressed pools, and background apps are never proactively folded into compressed tiers before pressure spikes.

`ramtier` fills that gap with a **zero-dependency Rust binary** (~2 MiB RSS):
1. **`ramtier audit`** — Inspects RAM, swap hierarchy, ZRAM (`mm_stat`, `huge_pages`, fragmentation, recompression/writeback capabilities), Zswap, MGLRU, DAMON, PSI, cgroup v2 `app.slice` scopes, and Hyprland window focus to surface concrete architectural bottlenecks.
2. **`ramtier plan` / `ramtier daemon`** — Computes (default `--dry-run`) or applies (`--apply`) conservative, hysteresis-guarded tiered actions:
   - Tier 0 (Hot): Active window, `session.slice` (compositor), and clean working set stay untouched.
   - Tier 1 (Warm): Proactive cgroup v2 `memory.reclaim` on long-idle background scopes before PSI spikes.
   - Tier 2 (Cold): Background `zram` idle marking and secondary recompression (`lzo-rle`/`lz4` → `zstd`).
   - Tier 3 (Frozen / Incompressible): `compressed_writeback` of huge/incompressible or aged-out pages to backing storage, plus `zsmalloc` compaction when fragmented.
3. **`ramtier bench`** — Safe, bounded, reproducible desktop workload benchmark (`browser`, `ai`, `mixed`) measuring p50/p95/p99 touch latency, PSI stall deltas, ZRAM/vmstat deltas, and Markdown tables for upstream discussions.
4. **`ramtier watch`** — Live low-overhead terminal monitor for memory tiers and top scopes.

## Quick Start

```bash
cargo build --release

# 1. Read-only system audit (safe, no root required)
./target/release/ramtier audit

# 2. JSON output (great for Omarchy / Quickshell bar widgets)
./target/release/ramtier audit --json

# 3. Preview what the proactive policy would do right now (dry-run by default)
./target/release/ramtier plan

# 4. Run a safe userspace memory workload benchmark
./target/release/ramtier bench --profile mixed --size-mb 256 --rounds 3

# 5. Live terminal monitor
./target/release/ramtier watch --interval 2
```

## Safety Guarantees

- **Observe-first:** `plan` and `daemon` default to `--dry-run`. Mutating sysfs/cgroup writes only run when `--apply` is explicitly passed.
- **Compositor protection:** `session.slice` and the currently focused Hyprland window's cgroup are structurally excluded from proactive reclaim.
- **Anti-thrashing guards:** Per-scope cooldowns, bounded reclaim slices, and PSI upper cutoffs prevent `ramtier` from competing with foreground reclaim bursts.

## Project Layout

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Tiered memory model, Linux kernel interfaces, and portability plan (FreeBSD / Redox OS).
- [`docs/OMARCHY_BENCHMARK_PLAN.md`](docs/OMARCHY_BENCHMARK_PLAN.md) — Controlled A/B/C experiment matrix for `omacom/omarchy` discussions.
- [`contrib/omarchy/`](contrib/omarchy/) — Reference drop-in configs (`zram-generator` multi-comp & hardened `systemd` unit).
- [`scripts/bench-omarchy-matrix.sh`](scripts/bench-omarchy-matrix.sh) — Reproducible experiment harness for comparing Omarchy memory profiles.
