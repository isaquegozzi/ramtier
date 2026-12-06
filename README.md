# ramtier

**Proactive tiered RAM compression, rootless cgroup v2 reclaim orchestration, and reproducible memory benchmarking for Linux desktops** — built first for [Omarchy](https://github.com/omacom/omarchy) / Arch Linux, with a zero-dependency Rust core (~570 KiB binary, ~2 MiB RSS) and a pluggable `MemoryPlatform` trait ready for other desktops and operating systems (FreeBSD / Redox OS).

## Headline Empirical Results (`Linux 7.3.6-11-omarchy`, 16 GiB RAM)

All results were measured **live and rootlessly** inside isolated `systemd --user` cgroup v2 chambers (see full data in [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md)):

| Experiment | Key Measured Result |
| :--- | :--- |
| **Rootless Proactive `memory.reclaim`** (`256 MiB` background `browser` scope) | Reclaimed `220 MiB` → freed **+94.7 MiB net physical DRAM** in `0.6s`; full 256 MiB wake-up took only **`318.5 ms`** (zero root required). |
| **Incompressible Workload Reality (`ai-local`)** | Reclaiming `220 MiB` of high-entropy AI/media buffers produced **+56,294 `huge_pages`** (`1.00:1`), freeing only **`112 KiB`** — proving empirically why incompressible pages must be avoided or evicted via `compressed_writeback` / `zswap`. |
| **Strict Independent 4 KiB Page Compression** | `lzo`/`lz4` matched live kernel `lzo-rle` (`1.76–1.81:1`), while **`zstd -1`** reached **`2.97:1`** on `browser` (**-40.1% RAM footprint**) and **`2.36:1`** on `mixed` (**-25.4% RAM footprint**). |
| **Pareto-Optimal Secondary Recompression** | On 4 KiB independent pages, **`zstd(level=1)` matched `zstd -3` and `zstd -6` in ratio** while running **2.1–6.3× faster** — making `lzo-rle` hot + `zstd(level=1)` idle recompression the optimal 2-stage ZRAM setup. |

## Features

- **`ramtier audit [--json]`** — Deep architectural audit of RAM, swap hierarchy, ZRAM (`mm_stat`, `recomp_algorithm`, `compressed_writeback`, `huge_pages`, fragmentation), Zswap, MGLRU, DAMON, PSI, Hyprland focus, and user-owned cgroup v2 scopes.
- **`ramtier stream [--interval SECS]`** — Continuous NDJSON telemetry stream powering the native **Omarchy Quickshell bar plugin** (`contrib/omarchy-plugin/isaque.ramtier`).
- **`ramtier plan` / `ramtier daemon`** — Event-driven Hyprland `.socket2.sock` focus tracker + four-tier proactive policy with hysteresis, cooldowns, incompressible backoff, and `--user-only` rootless mode (`--dry-run` by default; `--apply` to execute).
- **`ramtier profile`** — Generates tailored drop-in configs (`zram-2stage`, `zram-low-memory`, `zswap-disk`, `user-daemon`) based on live hardware telemetry.
- **`ramtier bench`** — Safe desktop memory benchmark supporting `--cgroup-high-mb` / `--cgroup-max-mb` isolated swap pressure chambers via `systemd-run --user --scope`.
- **`ramtier bench-reclaim`** — Live rootless A/B proof of proactive `cgroup v2 memory.reclaim` DRAM savings & wake-up latency.
- **`ramtier bench-algos`** — Strict independent 4 KiB page & streaming compressor comparison (`lzop`, `lz4`, `zstd -1/-3/-6`).
- **`ramtier watch`** — Live terminal monitor.

## Quick Start

```bash
cargo build --release

# 1. Read-only system audit (no root required)
./target/release/ramtier audit

# 2. Preview proactive tiered actions safely
./target/release/ramtier plan --dry-run

# 3. Run the live rootless memory.reclaim proof-of-concept
./target/release/ramtier bench-reclaim --profile browser --size-mb 256 --reclaim-mb 220

# 4. Run an isolated cgroup v2 swap pressure chamber safely
./target/release/ramtier bench --profile mixed --size-mb 256 --rounds 2 --cgroup-high-mb 96 --cgroup-max-mb 128

# 5. Compare independent 4 KiB page compression algorithms
./target/release/ramtier bench-algos --profile browser --size-mb 32

# 6. Generate tailored drop-in configs for your machine
./target/release/ramtier profile --mode auto
```

## Omarchy Shell Bar Widget

A native theme-following, i18n-enabled (`en` + `pt-BR`) Quickshell bar widget lives in [`contrib/omarchy-plugin/isaque.ramtier/`](contrib/omarchy-plugin/isaque.ramtier/). It runs a single `ramtier stream` process to display live ZRAM savings, compression ratio, PSI pressure, and a detailed popup card with top scopes and architectural findings.

## Documentation

- [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md) — Full measured data from `Linux 7.3.6-11-omarchy`.
- [`docs/OMARCHY_DISCUSSION_DRAFT.md`](docs/OMARCHY_DISCUSSION_DRAFT.md) — Ready-to-post upstream discussion draft for `omacom/omarchy`.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Four-tier memory model and module design.
- [`docs/CROSS_OS_RFC.md`](docs/CROSS_OS_RFC.md) — Blueprint for Linux `mm/`, FreeBSD, and Redox OS.
- [`contrib/omarchy/`](contrib/omarchy/) — Reference `zram-generator`, rootless `systemd --user`, and hardened system unit configs.
