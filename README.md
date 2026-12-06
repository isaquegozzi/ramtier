# ramtier

**Closed-loop adaptive RAM compression, rootless cgroup v2 reclaim orchestration, and reproducible memory benchmarking for Linux desktops** — built first for [Omarchy](https://github.com/omacom/omarchy) / Arch Linux, supporting **Hyprland, Sway/i3, and Niri**, with a zero-dependency Rust core (~580 KiB binary, ~2 MiB RSS) and cross-OS blueprints for **FreeBSD** and **Redox OS**.

## Headline Empirical Results (`Linux 7.3.6-11-omarchy`, 16 GiB RAM)

All experiments were measured **live and rootlessly** inside isolated `systemd --user` cgroup v2 scopes (full tables & reproduction commands in [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md)):

| Experiment | Key Measured Result |
| :--- | :--- |
| **Closed-Loop Adaptive vs. Naive Reclaim** (`192 MiB browser + 192 MiB ai-local`) | Auto-learned `browser=1.77:1 (HIGH_YIELD)` & `ai=1.00:1 (QUARANTINED)` on a 32 MiB probe: **+37.0% more net DRAM freed** (`+76.6` vs `+55.9 MiB`), **-75.0% fewer `huge_pages`** (`+8.2k` vs `+32.8k`), **-71.3% faster AI wake-up** (`42.6` vs `148.6 ms`), zero app blacklists. |
| **Fast 4 KiB Entropy Pre-Filter** (`src/entropy.rs`, 49,152 pages) | **100.0% accuracy** (0 FP / 0 FN) at **301–370 ns/page (10.3–12.7 GiB/s)** — saves **+21.6% CPU** on mixed desktop workloads and **+95.2% CPU** on AI/media buffers. |
| **Portable Pure-Rust `TieredPageStore`** (`src/page_store.rs`, Redox/FreeBSD prototype) | Matches C `lz4`/kernel `lzo-rle` (`1.81:1` browser, `1.73:1` mixed), decompresses at **1.2–1.4 GiB/s**, and pre-filter boosts write speed **+78.2% on `mixed`** and **11.1× on `ai-local`** (100% bit-exact). |
| **Rootless Proactive `memory.reclaim`** (`256 MiB` background `browser` scope) | Reclaimed `220 MiB` → freed **+94.7 MiB net host DRAM** in `0.6s`; full 256 MiB wake-up took **`318.5 ms`** (zero root required). |
| **Strict Independent 4 KiB Page Compression** | `lzo`/`lz4` matched live kernel `lzo-rle` (`1.76–1.81:1`); **`zstd(level=1)`** reached **`2.97:1`** on `browser` (**-40.1% RAM**) and **`2.36:1`** on `mixed` (**-25.4% RAM**), matching `zstd -3/-6` in ratio at **2.1–6.3× speed**. |

## Features

- **`ramtier audit [--json]`** — Deep architectural audit of RAM, swap hierarchy, ZRAM (`mm_stat`, `recomp_algorithm`, `compressed_writeback`, `huge_pages`, fragmentation), Zswap, MGLRU, DAMON, PSI, multi-compositor focus (**Hyprland / Sway / i3 / Niri**), and rootless cgroup v2 scopes.
- **`ramtier daemon`** — Persistent **closed-loop per-scope compressibility learner** (`~/.local/state/ramtier/learned.tsv`), `~/.config/ramtier/config.conf`, built-in audio/compositor safety exclusions, event-driven Hyprland `.socket2.sock` focus tracker, and `--user-only` rootless mode.
- **`ramtier learned` & `ramtier completions <bash|zsh|fish>`** — Inspect persisted per-app profiles and generate shell completions; Arch/Omarchy [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) included.
- **Linux Desktops (Implemented):** Zero-dependency Rust CLI/daemon (`ramtier`), multi-compositor IPC (Hyprland / Sway / i3 / Niri), rootless `cgroup v2 memory.reclaim`, persistent closed-loop learner, and Omarchy Quickshell bar widget.
- **Portable `#![no_std]` Core (`crates/ramtier-core`):** Pure `no_std`, `#![forbid(unsafe_code)]` crate splitting the 300 ns/4K entropy pre-filter (`--no-default-features`, zero heap allocation) and the LZ4-block `TieredPageStore` (`BTreeMap`-backed, `alloc` feature) so **Redox OS (`memcomp:`)**, **FreeBSD**, and embedded/kernel prototypes can depend on it directly.
- **FreeBSD (`src/platform/freebsd.rs`):** Working `sysctl vm.stats.vm.*` & `swapinfo -k` telemetry parsers tested in CI, ready to pair with a future compressed `md(4)` or VM pager prototype.
- **`ramtier stream [--interval SECS]`** — Single-process NDJSON stream powering the native **Omarchy Quickshell bar plugin** (`contrib/omarchy-plugin/isaque.ramtier`).
- **`ramtier bench-adaptive`** — Live rootless A/B proof comparing Naive Reclaim vs. Closed-Loop Adaptive Reclaim on simultaneous `browser` + `ai-local` scopes.
- **`ramtier bench-prefilter`** — Microbenchmark for the 300 ns/4K page entropy pre-filter (`src/entropy.rs`).
- **`ramtier bench`** — Safe desktop memory benchmark with isolated cgroup v2 swap pressure chambers (`--cgroup-high-mb`, `--cgroup-max-mb`).
- **`ramtier bench-reclaim`** & **`ramtier bench-algos`** — Rootless `memory.reclaim` proof & strict independent 4 KiB compressor shootout.
- **`ramtier profile`** & **`ramtier watch`** — Tailored drop-in config generator and live terminal dashboard.

## Quick Start

```bash
# Build & install rootlessly (~/.local/bin/ramtier + user unit + Omarchy bar widget)
./install.sh

# 1. Read-only system audit
ramtier audit

# 2. Live A/B proof: Naive vs. Closed-Loop Adaptive Reclaim (rootless & safe)
ramtier bench-adaptive --size-mb 192

# 3. Fast 4 KiB page entropy pre-filter benchmark
ramtier bench-prefilter --profile mixed --size-mb 64

# 4. Isolated cgroup v2 swap pressure chamber (forces real kernel ZRAM swap safely)
ramtier bench --profile mixed --size-mb 256 --rounds 2 --cgroup-high-mb 96 --cgroup-max-mb 128

# 5. Generate tailored drop-in configs for your host
ramtier profile --mode auto
```

## Documentation

- [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md) — All 5 empirical experiments measured on `Linux 7.3.6-11-omarchy`.
- [`docs/OMARCHY_DISCUSSION_DRAFT.md`](docs/OMARCHY_DISCUSSION_DRAFT.md) — Ready-to-post upstream discussion draft for `omacom/omarchy`.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Four-tier memory model and module design.
- [`docs/CROSS_OS_RFC.md`](docs/CROSS_OS_RFC.md) — Blueprint for Linux `mm/`, FreeBSD, and Redox OS.
- [`contrib/omarchy-plugin/isaque.ramtier/`](contrib/omarchy-plugin/isaque.ramtier/) — Native theme-following Omarchy bar widget (`en` + `pt-BR`).
