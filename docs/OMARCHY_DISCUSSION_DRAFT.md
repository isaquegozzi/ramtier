# Discussion Draft for `omacom/omarchy`

**Target:** https://github.com/omacom/omarchy/discussions/categories/suggestions  
**Proposed Title:** `Idea + Benchmarks: 2-stage ZRAM recompression (lzo-rle -> zstd level=1) & eliminating ZRAM/swapfile LRU inversion`

---

## Context

Omarchy's current memory setup (`90-omarchy.conf` + `99-omarchy-sysctl.conf` + `systemd-oomd` protecting `session.slice`) is already well thought out. However, inspecting the `7.3.6-11-omarchy` kernel reveals three compiled-in kernel capabilities that are currently unused and leave substantial usable RAM on the table:

1. **`CONFIG_ZRAM_MULTI_COMP` (`recomp_algorithm` / `recompress`) is compiled in, but unconfigured:**
   `zram0` runs single-stage `lzo-rle` on >=12 GiB hosts (`min(ram/2, 8192)`).
2. **ZRAM + `/swap/swapfile` LRU inversion:**
   When hibernation/disk swap is configured (`/swap/swapfile` at `pri=0`) below `/dev/zram0` (`pri=100`, `backing_dev=none`), cold and incompressible `huge_pages` stay pinned in ZRAM indefinitely once `zram0` fills, forcing newer pages onto disk swap.
3. **`CONFIG_ZRAM_WRITEBACK` (`compressed_writeback`) is compiled in, but unused:**
   On a real 16 GiB Omarchy session, `/sys/block/zram0/mm_stat` showed **54.5 MiB** of incompressible `huge_pages` pinned in RAM (`508.5 MiB` churn since boot).

## Empirical Measurements (`Linux 7.3.6-11-omarchy`, Ryzen 5 5600G, 16 GiB)

Using an open-source, zero-dependency Rust benchmark & audit tool ([`ramtier`](https://github.com/isaquegozzi/ramtier)), I ran isolated rootless cgroup v2 experiments (`systemd-run --user --scope`):

1. **Strict independent 4 KiB page compression (`browser` & `mixed` desktop workloads):**
   - Live kernel `/dev/zram0 [lzo-rle]`: **`1.79:1`** (`browser`) / **`1.74:1`** (`mixed`)
   - Independent 4 KiB `lzop -1` / `lz4 -1`: **`1.78:1`** (`browser`) / **`1.76:1`** (`mixed`)
   - Independent 4 KiB **`zstd -1`**: **`2.97:1`** (`browser`, **-40.1% RAM footprint**) / **`2.36:1`** (`mixed`, **-25.4% RAM footprint**)
   - Notably, on 4 KiB pages **`zstd -3` and `zstd -6` gave 0% extra ratio over `zstd -1`** while running 2.1–6.3× slower — making `zstd(level=1)` the sweet spot for background idle recompression.

2. **Closed-loop adaptive reclaim vs. naive reclaim (`192 MiB browser` + `192 MiB ai-local` simultaneously):**
   - Probing each unknown background scope with `32 MiB` and inspecting `/sys/block/zram0/mm_stat` auto-classified `browser` (`1.77:1`, `HIGH_YIELD`) vs. `ai-local` (`1.00:1`, `INCOMPRESSIBLE -> QUARANTINED`).
   - Compared to naive blind reclaim, adaptive reclaim freed **+37.0% more net DRAM** (`+76.6` vs. `+55.9 MiB`), created **-75.0% fewer `huge_pages`** (`+8,189` vs. `+32,789`), pinned **-34.2% less RAM in ZRAM**, and cut AI app wake-up time by **-71.3%** (`42.6 ms` vs. `148.6 ms`) — all **rootlessly** via user-owned `app.slice/*/memory.reclaim`.
3. **Fast 4 KiB page entropy pre-filter (`ramtier bench-prefilter`):**
   - A 256-probe strided classifier runs at **301–370 ns/page (10.3–12.7 GiB/s)** with **100% accuracy** across 49,152 tested pages, cutting compression CPU time by **+21.6%** on mixed desktop workloads and **+95.2%** on incompressible AI/media buffers.

## Proposed Next Steps to Evaluate Upstream

1. **Low-risk win:** Enable secondary `zstd(level=1)` recompression in `90-omarchy.conf` (`compression-algorithm = lzo-rle zstd(level=1)`) paired with a lightweight idle recompression timer (or optional daemon), preserving `lzo-rle` hot-path latency while reclaiming 25–40% more RAM on idle compressed pages.
2. **When `/swap/swapfile` exists:** Benchmark **Zswap (`zstd`, `zsmalloc`, `shrinker_enabled=Y`)** on Linux 7.3 (which now includes `zs_free()` lock contention fixes, lockless on-stack sync decompression, and large-folio/mTHP support) vs. **ZRAM + `compressed_writeback`** to eliminate LRU inversion cleanly.

Happy to run full A/B boot-profile benchmarks and open a focused PR if there is interest!
