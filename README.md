# ramtier

**Closed-loop adaptive RAM compression, rootless cgroup v2 reclaim orchestration, and reproducible memory benchmarking for Linux desktops** — built first for [Omarchy](https://github.com/omacom/omarchy) / Arch Linux, supporting **Hyprland, Sway/i3, and Niri**, with a zero-dependency `#![no_std]` Rust core (~700 KiB CLI binary, ~2 MiB RSS), C99 static/shared ABI (`ramtier-ffi`), and native cross-OS backends/prototypes for **FreeBSD** and **Redox OS**.

## Headline Empirical Results (`Linux 7.3.6-11-omarchy`, 16 GiB RAM)

All experiments were measured **live and rootlessly** inside isolated `systemd --user` cgroup v2 scopes (full tables & reproduction commands in [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md)):

| Experiment | Key Measured Result |
| :--- | :--- |
| **Closed-Loop Adaptive vs. Naive Reclaim** (`192 MiB browser + 192 MiB ai-local`) | Auto-learned `browser=1.77:1 (HIGH_YIELD)` & `ai=1.00:1 (QUARANTINED)` on a 32 MiB probe: **+37.0% more net DRAM freed** (`+76.6` vs `+55.9 MiB`), **-75.0% fewer `huge_pages`** (`+8.2k` vs `+32.8k`), **-71.3% faster AI wake-up** (`42.6` vs `148.6 ms`), zero app blacklists. |
| **Fast 4 KiB Entropy Pre-Filter** (`src/entropy.rs`, 49,152 pages) | **100.0% accuracy** (0 FP / 0 FN) at **301–370 ns/page (10.3–12.7 GiB/s)** — saves **+21.6% CPU** on mixed desktop workloads and **+95.2% CPU** on AI/media buffers. |
| **Portable `#![no_std]` 3-Stage `TieredPageStore`** (`crates/ramtier-core` + C ABI `crates/ramtier-ffi`) | Tier-1 LZ4 matches C `lz4`/kernel `lzo-rle` (`1.81:1` @ `1.52 GiB/s` load); **Tier-2 10-bit LUT Canonical Huffman** shrinks browser RAM an extra **-26.4%** (`2.46:1` @ `223 MiB/s`, **3.1× faster decode**); pre-filter accelerates `ai-local` **10.7×**; C99 FFI smoke-tested in CI. |
| **Entropy-Gated Large Folios (`4K` vs. `16/64 KiB`)** (`crates/ramtier-core/src/folio.rs`) | On `browser`, `64 KiB` boosts Tier-2 Dense from `2.46:1` → **`3.03:1`** (**+18.8% RAM saved**, **3.6× faster encode**); on `mixed`, sub-page entropy gating **flips monolithic `-4.7%/-1.3%` regressions into `+0.9%/+4.6%` gains** (`2.18:1`, **+42% faster decode**) and accelerates `ai-local` **46.8×** (`5,522 MiB/s`). |
| **Rootless Proactive `memory.reclaim`** (`256 MiB` background `browser` scope) | Reclaimed `220 MiB` → freed **+94.7 MiB net host DRAM** in `0.6s`; full 256 MiB wake-up took **`318.5 ms`** (zero root required). |
| **Strict Independent 4 KiB Page Compression** | `lzo`/`lz4` matched live kernel `lzo-rle` (`1.76–1.81:1`); **`zstd(level=1)`** reached **`2.97:1`** on `browser` (**-40.1% RAM**) and **`2.36:1`** on `mixed` (**-25.4% RAM**), matching `zstd -3/-6` in ratio at **2.1–6.3× speed**. |

## Features

- **`ramtier audit [--json]`** — Deep architectural audit of RAM, swap hierarchy, ZRAM (`mm_stat`, `recomp_algorithm`, `compressed_writeback`, `huge_pages`, fragmentation), Zswap, MGLRU, **mTHP orders**, **working-set refaults**, DAMON, PSI, multi-compositor focus (**Hyprland / Sway / i3 / Niri**), and rootless cgroup v2 scopes.
- **`ramtier daemon`** — Persistent **closed-loop per-scope compressibility learner** (`~/.local/state/ramtier/learned.tsv`), `~/.config/ramtier/config.conf`, built-in audio/compositor safety exclusions, event-driven Hyprland `.socket2.sock` focus tracker, and `--user-only` rootless mode.
- **`ramtier learned` & `ramtier completions <bash|zsh|fish>`** — Inspect persisted per-app profiles and generate shell completions; Arch/Omarchy [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) included.
- **Linux Desktops (Implemented):** Zero-dependency Rust CLI/daemon (`ramtier`), multi-compositor IPC (Hyprland / Sway / i3 / Niri), rootless `cgroup v2 memory.reclaim`, persistent closed-loop learner, and Omarchy Quickshell bar widget.
- **`ramtier report [--out FILE]`** — Generates a self-contained dark-mode HTML dashboard with live system audit, cgroup bars, and SVG benchmark charts.
- **Portable `#![no_std]` Core (`crates/ramtier-core`) & C99 FFI (`crates/ramtier-ffi`):** Pure `no_std`, `#![forbid(unsafe_code)]` 4-tier engine (300 ns pre-filter + LZ4 + Tier-2 10-bit LUT Canonical Huffman + `EntropyGatedFolio` Large Folio codec + incompressible-first LRU eviction) cross-checked on bare-metal `x86_64-unknown-none` in CI, plus `ramtier_core.h` static/shared library exposing both 4 KiB page stores and 16/64 KiB entropy-gated folios for **Redox OS**, **FreeBSD**, and C daemons.
- **Cross-OS Executable Prototypes & Native FreeBSD Dispatch:** [`crates/ramtier-redox`](crates/ramtier-redox/) (`#![no_std]` Redox OS `memcomp:` scheme supporting both `page/<id>` and `folio/<id>` Large Folios with transparent compressed backing faults), [`examples/freebsd-mdcomp/`](examples/freebsd-mdcomp/) (FreeBSD `md(4)`-style C99 compressed swap pager + 64 KiB entropy-gated folio test in CI), and native `FreeBsdPlatform` (`sysctl`/`swapinfo`) cross-checked for `x86_64-unknown-freebsd` in CI.
- **FreeBSD (`src/platform/freebsd.rs`):** Working `sysctl vm.stats.vm.*` & `swapinfo -k` telemetry parsers tested in CI, ready to pair with a future compressed `md(4)` or VM pager prototype.
- **`ramtier stream [--interval SECS]`** — Single-process NDJSON stream powering the native **Omarchy Quickshell bar plugin** (`contrib/omarchy-plugin/isaque.ramtier`).
- **`ramtier bench-adaptive`** — Live rootless A/B proof comparing Naive Reclaim vs. Closed-Loop Adaptive Reclaim on simultaneous `browser` + `ai-local` scopes.
- **`ramtier bench-folios`** — Compare `4 KiB` vs. `16 KiB` vs. `64 KiB` Large Folio single-unit compression (Tier-1 LZ4 and Tier-2 10-bit LUT LZ4+Huffman) with bit-exact verification.
- **`ramtier bench-prefilter`** — Microbenchmark for the 300 ns/4K page entropy pre-filter (`crates/ramtier-core/src/entropy.rs`).
- **`ramtier bench`** — Safe desktop memory benchmark with isolated cgroup v2 swap pressure chambers (`--cgroup-high-mb`, `--cgroup-max-mb`).
- **`ramtier bench-reclaim`** & **`ramtier bench-algos`** — Rootless `memory.reclaim` proof & strict independent 4 KiB compressor shootout.
- **`ramtier profile`** & **`ramtier watch`** — Tailored drop-in config generator and live terminal dashboard.

## Quick Start

### Option A — Prebuilt Release Tarballs (`linux-x86_64` & `linux-aarch64`)

Download the latest release bundle (`ramtier-v1.0.0-linux-{x86_64,aarch64}.tar.gz`) + `SHA256SUMS.txt` from [GitHub Releases](https://github.com/isaquegozzi/ramtier/releases) (includes `bin/ramtier`, `man1/ramtier.1`, `libramtier_ffi.{a,so}` + `ramtier_core.h`, systemd units, and the Omarchy bar widget).

### Option B — Build & Install from Source (Rootless)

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

- [`CHANGELOG.md`](CHANGELOG.md) — Release history from `v0.1.0` to `v1.0.0`.
- [`docs/BENCHMARK_RESULTS.md`](docs/BENCHMARK_RESULTS.md) — All 7 empirical experiments measured on `Linux 7.3.6-11-omarchy`.
- [`docs/ramtier.1`](docs/ramtier.1) — Unix manual page (`man ramtier`, installed by `PKGBUILD`).
- [`docs/OMARCHY_DISCUSSION_DRAFT.md`](docs/OMARCHY_DISCUSSION_DRAFT.md) — Empirical upstream discussion ([omacom/omarchy#22120](https://github.com/omacom/omarchy/discussions/22120)).
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Four-tier memory model and module design.
- [`docs/CROSS_OS_RFC.md`](docs/CROSS_OS_RFC.md) — Blueprint for Linux `mm/`, FreeBSD, and Redox OS.
- [`contrib/omarchy-plugin/isaque.ramtier/`](contrib/omarchy-plugin/isaque.ramtier/) — Native theme-following Omarchy bar widget (`en` + `pt-BR`).
