# Changelog

All notable changes to `ramtier` are documented in this file.

## [1.0.0] - 2026-12-07

### Added
- **C99 Large Folio ABI (`crates/ramtier-ffi`)**: Exposed `RamtierFolio`, `RamtierFolioInfo`, `ramtier_folio_compress`, `ramtier_folio_upgrade_dense`, `ramtier_folio_decompress`, `ramtier_folio_info`, and `ramtier_folio_free` in `ramtier_core.h`, verified under `cc -std=c99 -Wall -Wextra -Werror` (`smoke.c`).
- **FreeBSD `md(4)` Prototype Phase 4 (`examples/freebsd-mdcomp`)**: Exercises 64 KiB sub-page entropy-gated Large Folio compression, in-place Tier-2 dense upgrade, and bit-exact round-trip verification from C99.
- **Redox OS `memcomp:` Large Folios (`crates/ramtier-redox`)**: Added `folio/<id>` scheme paths supporting 16/64 KiB entropy-gated folios, `ctl` `"recompress"` upgrades across pages and folios, and `stats` accounting (`folios=`, `folio_stored_bytes=`).
- **Automated Multi-Arch Release Pipeline (`.github/workflows/release.yml`)**: Builds and verifies `linux-x86_64` and `linux-aarch64` release bundles (CLI binary, `ramtier.1` man page, `libramtier_ffi.{a,so}` + `ramtier_core.h`, Omarchy systemd units & Quickshell plugin) with `SHA256SUMS.txt`.
- **`ramtier --version` / `-V` / `version`** subcommand wired dynamically to `CARGO_PKG_VERSION`.

## [0.9.0] - 2026-12-07

### Added
- **Sub-Page Entropy-Gated Large Folio Codec (`crates/ramtier-core/src/folio.rs`)**: Solves heterogeneous Large Folio entropy regression by pre-classifying each 4 KiB sub-page in ~300 ns (`SameByte`, `Packed`, `BypassRaw`), flipping `mixed` 16/64 KiB density from `-4.7%/-1.3%` regressions to `+0.9%/+4.6%` gains (`2.18:1`, `+42%` faster decode) while accelerating `ai-local` 64 KiB encoding **46.8×** (`5,522 MiB/s`).
- **Native FreeBSD Host Dispatch (`src/platform/mod.rs`)** + CI cross-compilation checks for both **bare-metal `#![no_std]` (`x86_64-unknown-none`)** and **FreeBSD (`x86_64-unknown-freebsd`)**.
- **Large Folio SVG Chart** inside offline `ramtier report` HTML dashboard.

## [0.8.0] - 2026-12-07

### Added
- **10-bit Stack LUT Canonical Huffman Decoder (`crates/ramtier-core/src/huffman.rs`)** + `FLAG_HUFF32` (>64 KiB payloads): Accelerated Tier-2 page-fault decompression **3.09×** (`72.3 → 223.1 MiB/s` on `browser`, `120.4 → 329.3 MiB/s` on `mixed`).
- **mTHP & Working-Set Refault Telemetry**: Audits `/sys/kernel/mm/transparent_hugepage/hugepages-*kB`, `workingset_refault_{anon,file}`, and `thp_swpout` in `audit`, JSON, and HTML reports.
- **`ramtier bench-folios`** (Experiment 7: 4 KiB vs. 16 KiB vs. 64 KiB Large Folio benchmarks).
- **End-to-End CLI Integration Tests (`tests/cli_integration.rs`)** and Unix manual page (`docs/ramtier.1`) installed by `packaging/arch/PKGBUILD`.

## [0.7.0] - 2026-12-07

### Added
- Redesigned Omarchy Quickshell bar widget (`contrib/omarchy-plugin/isaque.ramtier`) with 4-card layout, segmented tier bar, 60s sparkline, collapsible Audit Insights accordion, Top 3 App Scopes, and 1-click HTML Report / Plan actions (`en` + `pt-BR`).
- `ramtier report` offline dark-mode HTML + SVG dashboard, `crates/ramtier-redox` `memcomp:` scheme prototype, and `examples/freebsd-mdcomp/` C99 prototype.

## [0.5.0] - [0.6.0] - 2026-12-06

### Added
- Extracted zero-dependency `#![no_std]` `#![forbid(unsafe_code)]` workspace crate `crates/ramtier-core` (300 ns entropy pre-filter, Tier-1 LZ4, Tier-2 Canonical Huffman, Tier-3 incompressible-first LRU eviction) and C99 ABI `crates/ramtier-ffi`.
- Multi-compositor focus tracking (**Hyprland**, **Sway/i3**, **Niri**), persistent closed-loop learner (`learned.tsv`), `config.conf` + built-in safety exclusions, shell completions, and Arch `PKGBUILD`.

## [0.1.0] - [0.4.0] - 2026-12-06

### Added
- Initial Linux telemetry audit, 4-tier planner, rootless `cgroup v2 memory.reclaim` chambers (`bench`, `bench-reclaim`, `bench-algos`, `bench-adaptive`, `bench-prefilter`), and empirical Omarchy baseline benchmarks (`omacom/omarchy#22120`).
