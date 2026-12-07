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

**Implemented & Next Steps:**
1. **Phase A (Implemented — `src/platform/freebsd.rs`):** Working `sysctl vm.stats.vm.*` & `swapinfo -k` telemetry parsers tested in CI, plus `#[cfg(target_os = "freebsd")]` backend.
2. **Phase B (Prototype Implemented — `crates/ramtier-ffi` & `examples/freebsd-mdcomp/`):** Executable C99 `md(4)`-style compressed swap pager linking `ramtier-ffi` (`ramtier_core.h`), demonstrating Tier-1 LZ4, Tier-2 10-bit LUT Canonical Huffman recompression, and Tier-3 incompressible-first eviction (verified in CI under `cc -std=c99 -Wall -Wextra -Werror`). Next step: port the pager loop into a FreeBSD kernel module (`md(4)` compression class or `vm_pager` using in-kernel OpenZFS `lz4`/`zstd`).

## 3. Redox OS (Clean-Slate Rust Microkernel Opportunity)

**Current Gap:** Redox OS is a microkernel OS written in Rust that does not yet implement RAM compression.

**Implemented & Next Steps:**
1. **Portable `#![no_std]` Engine (`crates/ramtier-core`):** Zero-dependency, `#![no_std]`, `#![forbid(unsafe_code)]` crate shipping the 300 ns entropy pre-filter (`--no-default-features` zero-alloc), Tier-1 LZ4, Tier-2 10-bit LUT Canonical Huffman (`FLAG_HUFF32` large-folio ready), and Tier-3 LRU eviction (`TieredPageStore`).
2. **Executable `memcomp:` Scheme Prototype (`crates/ramtier-redox`):** `#![no_std]` + `alloc` Redox OS scheme exposing `page/<id>`, `ctl` (`recompress`, `evict`), `stats`, and a transparent `BackingPager` fault-in path, unit-tested in CI.
3. **Next Step:** Wire `crates/ramtier-redox` directly to `redox_syscall::SchemeMut` inside a Redox OS QEMU image and benchmark against Redox's `kernel` memory manager.
