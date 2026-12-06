# Cross-OS Tiered RAM Compression RFC (Linux, FreeBSD, Redox OS)

While `ramtier` ships its first complete backend on **Linux**, its core tiering model (`src/model.rs`, `src/policy.rs`, `MemoryPlatform` trait) is intentionally decoupled so lessons and code translate across operating systems.

## 1. Linux (Implemented Today)

Linux already has mature in-kernel compression primitives (`zram`, `zswap`, `zsmalloc`, `MGLRU`, `DAMON`, `PSI`, `cgroup v2`), so `ramtier` focuses on **userspace orchestration** — closing the desktop gap between ChromeOS (`resourced`) / Android (`mmd`) and standard Linux distributions (Omarchy, Arch, Fedora, Ubuntu):

- **Rootless Tier 1 (`systemd --user`):** Uses user-owned `app.slice/*/memory.reclaim` + compositor focus events (`Hyprland .socket2.sock`) to gently compress cold background apps before PSI spikes.
- **System Tier 2/3 (`root` / `udev`):** Drives `zram` `idle` → `recompress` (`lzo-rle`/`lz4` → `zstd`), `compressed_writeback=1` (`huge` + `idle`), and `zsmalloc` `compact`.
- **Upstream `linux-mm` Frontier:** Feed real desktop telemetry toward:
  - Large-folio / mTHP compression in `zram` and `zswap`,
  - Fast entropy-based reject before attempting compression on incompressible AI/media pages,
  - Future hardware-assisted native compressed memory (**Meta CRAM**).

## 2. FreeBSD (High-Impact Native Subsystem Opportunity)

**Current Gap:** FreeBSD has no native `zram`/`zswap` equivalent in base. Past GSoC projects explored compressed `md(4)` / VM compression, but nothing landed in mainline.

**Proposed Design Path:**
1. **Phase A (Telemetry in `ramtier`):** Implement `src/platform/freebsd.rs` reading `sysctl vm.stats.vm.*`, `swapinfo`, ZFS ARC (`kstat.zfs.misc.arcstats.*`), and jail/rctl memory usage.
2. **Phase B (Compressed Swap Prototype):** Build a FreeBSD kernel module exposing either:
   - A compressed memory block device (`md(4)` compression class using in-kernel `lz4`/`zstd` already present for OpenZFS!), OR
   - A `vm_pager` compressed anonymous page store sitting ahead of `swap_pager` (analogous to Linux `zswap` / macOS XNU compressor) with automatic writeback of incompressible/cold pages.

## 3. Redox OS (Clean-Slate Rust Microkernel Opportunity)

**Current Gap:** Redox OS is a microkernel OS written in Rust that does not yet implement RAM compression.

**Proposed Design Path:**
1. Leverage Redox's microkernel **scheme** architecture to prototype a userspace/privileged **`memcomp:` compressed-page store** written in Rust.
2. Reuse `ramtier`'s four-tier heat classification + fast-entropy pre-filter (`lz4_flex` for Tier 1 warm pages, background `zstd` recompression for Tier 2 cold pages, backing disk spill for Tier 3 incompressible pages).
3. Keep `ramtier-core` `no_std`-friendly in future releases so policy heuristics can be shared directly with Redox system daemons.
