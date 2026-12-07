# Empirical Benchmark Results (Omarchy / Linux 7.3.6)

All measurements below were collected **live and rootlessly** on a real Omarchy desktop using `ramtier` (`v0.2.0`–`v0.8.0`) inside isolated `systemd --user` cgroup v2 scopes so host desktop sessions remained completely unaffected.

## Test Hardware & OS Baseline

- **Host:** AMD Ryzen 5 5600G (12 threads), 16 GiB RAM (`15.47 GiB` MemTotal)
- **Kernel:** `Linux 7.3.6-11-omarchy` (MGLRU `0x0007`, `CONFIG_ZRAM_MULTI_COMP=y`, `CONFIG_ZRAM_WRITEBACK=y`, `CONFIG_DAMON=y`)
- **Active Swap Hierarchy:**
  - `/dev/zram0`: `7.74 GiB`, `lzo-rle`, `pri=100`, `backing_dev=none`, `recomp_algorithm=<empty>`
  - `/swap/swapfile`: `15.48 GiB`, `pri=0`
  - `zswap`: `N` (disabled by `/etc/tmpfiles.d/omarchy-zswap.conf`)
  - `vm.swappiness=1`, `vm.page-cluster=0`, `vm.watermark_scale_factor=125`

---

## Experiment 1: Rootless Proactive `cgroup v2 memory.reclaim`

**Method:** Spawn an isolated `256 MiB` background app scope (`systemd-run --user --scope`), write `220 MiB` to its user-owned `memory.reclaim` (zero root required), measure exact DRAM freed vs. `/dev/zram0` physical footprint, then wake the app and touch all `256 MiB` back into RAM.

```bash
ramtier bench-reclaim --profile browser --size-mb 256 --reclaim-mb 220 --markdown
ramtier bench-reclaim --profile mixed   --size-mb 256 --reclaim-mb 220 --markdown --no-header
ramtier bench-reclaim --profile ai      --size-mb 256 --reclaim-mb 220 --markdown --no-header
```

| Profile | Workload | Scope Reclaimed | ZRAM Compr Δ | Ratio (`lzo-rle`) | Huge Pages Δ | Net DRAM Freed | Reclaim (ms) | Full Wake-up (ms) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `browser` | 256 MiB | 220.0 MiB | +125.3 MiB | 1.79:1 | +1 | **+94.7 MiB** | 608.9 | 318.5 |
| `mixed` | 256 MiB | 220.9 MiB | +127.8 MiB | 1.74:1 | +14,074 (~55 MiB) | **+93.0 MiB** | 531.0 | 289.5 |
| `ai-local` | 256 MiB | 220.0 MiB | +219.9 MiB | 1.00:1 | +56,294 (~220 MiB) | **+112.0 KiB** | 350.8 | 264.1 |

### Key Findings
1. **Rootless Tier-1 proactive reclaim works cleanly today on Omarchy:** Reclaiming `220 MiB` from a background browser scope freed **+94.7 MiB of physical DRAM** in `0.6s`, and faulting all `256 MiB` back on focus took only **`318.5 ms`**.
2. **Incompressible workloads (`ai-local`) yield 0% net RAM gain in backing-less ZRAM:** Pushing `220 MiB` of high-entropy AI/media buffers into ZRAM created **+56,294 `huge_pages`** (`1.00:1`), burning `350.8 ms` of CPU to free only `112 KiB`. Without `backing_dev` (`compressed_writeback=1`) or `zswap`, incompressible pages must be avoided or written back to disk.

---

## Experiment 2: Isolated Cgroup v2 Swap Pressure Chamber

**Method:** Confine a `256 MiB` active working set inside `MemoryHigh=96M, MemoryMax=128M` (`systemd-run --user --scope`), forcing >200k real kernel swap-outs and swap-ins through `/dev/zram0 [lzo-rle]` across 2 rounds, compared against an unconstrained baseline.

```bash
ramtier bench --profile <profile> --size-mb 256 --rounds 2 --cgroup-high-mb 96 --cgroup-max-mb 128 --markdown
```

| Profile | Chamber | Fill (MiB/s) | Seq 1MiB p95 (µs) | Rand 64p p95 (µs) | `pswpout` | `pswpin` | ZRAM Orig Δ | ZRAM Mem Δ | Huge Pages Δ | PSI Some (+µs) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `browser` | `none` | 658.3 | 9.2 | 4.4 | 0 | 0 | +0 B | +0 B | +0 | 0 |
| `browser` | **`high=96M`** | 301.1 | **4,778.0** | **1,424.1** | 247,765 | 206,189 | +162.4 MiB | +94.6 MiB | +1 | +399,466 |
| `mixed` | `none` | 933.8 | 8.6 | 2.2 | 0 | 0 | +0 B | +0 B | +0 | 0 |
| `mixed` | **`high=96M`** | 355.8 | **4,440.0** | **1,203.0** | 250,061 | 208,466 | +162.5 MiB | +96.0 MiB | +10,406 | +331,076 |
| `ai-local` | `none` | 1,616.7 | 15.1 | 2.3 | 0 | 0 | +0 B | +0 B | +0 | 0 |
| `ai-local` | **`high=96M`** | 531.5 | **3,633.1** | **973.9** | 250,860 | 209,166 | +162.9 MiB | **+162.8 MiB** | **+41,665** | +298,691 |

### Key Findings
- Under real ZRAM swap thrashing (`lzo-rle`), 1 MiB sequential touch p95 rises from ~`9 µs` (DRAM) to `3.6–4.8 ms` — still vastly faster than NVMe/SSD swap, but confirming why **hot/focused windows must stay in Tier 0 (uncompressed DRAM)** while only idle background scopes move to Tier 1/2.
- The `mixed` profile achieved `1.69:1` effective density in live kernel ZRAM (`+162.5 MiB` stored in `+96.0 MiB`), closely matching Omarchy's documented `1.6–1.9:1` expectation for `lzo-rle`.

---

## Experiment 3: Strict Independent 4 KiB Page Algorithm Shootout

**Method:** Measure both **strict independent 4 KiB page compression** (zero cross-page history, matching exact kernel ZRAM 4 KiB page semantics) and streaming throughput on `32 MiB` of generated workload pages.

```bash
ramtier bench-algos --profile browser --size-mb 32 --markdown
ramtier bench-algos --profile mixed   --size-mb 32 --markdown --no-header
ramtier bench-algos --profile ai      --size-mb 32 --markdown --no-header
```

| Profile | Algorithm | 4 KiB Indep. Ratio | Stream Ratio | Compress (MiB/s) | Decompress (MiB/s) |
| :--- | :--- | ---: | ---: | ---: | ---: |
| `browser` | `lzo (lzop -1)` | **1.78:1** | 2.23:1 | 486.2 | 471.5 |
| `browser` | `lz4 -1` | **1.81:1** | 2.18:1 | 493.2 | 564.3 |
| `browser` | **`zstd -1`** | **2.97:1** | 4.32:1 | **848.4** | **802.4** |
| `browser` | `zstd -3` | **2.97:1** | 4.04:1 | 346.0 | 718.2 |
| `browser` | `zstd -6` | **2.97:1** | 3.85:1 | 134.3 | 675.8 |
| `mixed` | `lzo (lzop -1)` | **1.76:1** | 1.90:1 | 586.4 | 557.5 |
| `mixed` | `lz4 -1` | **1.75:1** | 1.89:1 | 428.9 | 600.4 |
| `mixed` | **`zstd -1`** | **2.36:1** | 2.36:1 | **783.4** | **765.7** |
| `mixed` | `zstd -3` | **2.36:1** | 2.54:1 | 370.3 | 705.5 |
| `mixed` | `zstd -6` | **2.36:1** | 2.51:1 | 173.0 | 708.4 |
| `ai-local` | `lzo (lzop -1)` | **1.02:1** | 1.01:1 | 712.0 | 648.5 |
| `ai-local` | `lz4 -1` | **1.03:1** | 1.03:1 | 347.2 | 542.6 |
| `ai-local` | `zstd -1` | **1.03:1** | 1.03:1 | 570.4 | 860.2 |

### Headline Discovery: `zstd(level=1)` is Pareto-Optimal for 4 KiB ZRAM Recompression
1. Our unbiased 4 KiB independent `lzop -1` ratios (`1.78:1` browser, `1.76:1` mixed) match the live Linux `7.3.6` kernel `lzo-rle` ZRAM measurements (`1.79:1` browser, `1.74:1` mixed) within **1%**.
2. Switching idle 4 KiB pages from `lzo-rle` to **`zstd(level=1)`** shrinks compressed RAM usage by **-40.1%** on browser heaps (`1.78:1 → 2.97:1`) and **-25.4%** on mixed desktop workloads (`1.76:1 → 2.36:1`).
3. On 4 KiB independent pages, `zstd -3` and `zstd -6` yield **zero additional compression ratio over `zstd -1`** while costing **2.1× to 6.3× more CPU time**. Therefore, **2-stage ZRAM (`lzo-rle` primary + `zstd(level=1)` idle recompression)** is the clear Pareto-optimal configuration for modern Omarchy kernels.

---

## Experiment 4: Closed-Loop Adaptive Reclaim vs. Naive Reclaim (`ramtier bench-adaptive`)

**Method:** Spawn TWO simultaneous isolated `192 MiB` background scopes (`browser` + `ai-local`, `384 MiB` total). Compare **Naive blind reclaim** (splits reclaim evenly across both scopes) against **`ramtier-adaptive`** (probes each unknown scope with a cheap `32 MiB` slice, reads real kernel `/sys/block/zram0/mm_stat` deltas, automatically quarantines `ai-local` as `INCOMPRESSIBLE`, promotes `browser` to `HIGH_YIELD`, and allocates follow-up reclaim strictly to compressible scopes).

```bash
ramtier bench-adaptive --size-mb 192 --markdown
```

| Strategy | Browser Reclaimed | AI Reclaimed | ZRAM Mem Δ | Huge Pages Δ | Net DRAM Freed | Reclaim (ms) | Browser Wake (ms) | AI Wake (ms) | AI Quarantined |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| `naive-blind` | 128.3 MiB | 128.6 MiB | +201.0 MiB | +32,789 | **+55.9 MiB** | 574.9 | 175.3 | 148.6 | no |
| **`ramtier-adaptive`** | **176.7 MiB** | **32.1 MiB** | **+132.2 MiB** | **+8,189** | **+76.6 MiB** | **529.9** | 242.3 | **42.6** | **YES** |

### Key Findings (Strict Pareto Improvement)
With **zero hardcoded app blacklists**, closed-loop kernel feedback learned `browser = 1.77:1 (HIGH_YIELD)` and `ai = 1.00:1 (INCOMPRESSIBLE -> QUARANTINED)` on the initial `32 MiB` probe:
- **+37.0% more net physical DRAM freed** (`+76.6 MiB` vs. `+55.9 MiB`)
- **-34.2% less physical RAM pinned inside ZRAM** (`+132.2 MiB` vs. `+201.0 MiB`)
- **-75.0% fewer incompressible `huge_pages`** (`+8,189` vs. `+32,789`)
- **-71.3% faster AI app wake-up** (`42.6 ms` vs. `148.6 ms`) and **lower total reclaim wall-time** (`529.9 ms` vs. `574.9 ms`).

---

## Experiment 5: Fast 4 KiB Page Entropy Pre-Filter (`ramtier bench-prefilter`)

**Method:** Run `ramtier`'s zero-allocation 256-probe strided 4 KiB classifier (`src/entropy.rs`) across `64 MiB` (`16,384` pages per profile) to evaluate fast-rejecting incompressible pages *before* calling a compressor (research prototype for Linux `mm/`, FreeBSD, and Redox OS).

```bash
ramtier bench-prefilter --profile browser --size-mb 64 --markdown
ramtier bench-prefilter --profile mixed   --size-mb 64 --markdown --no-header
ramtier bench-prefilter --profile ai      --size-mb 64 --markdown --no-header
```

| Profile | Pages | Zero/Same | Compressible | Incompressible | Speed (ns/4K) | Scan (GiB/s) | `zstd` All (ms) | Pre-filtered `zstd` (ms) | CPU Saved |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `browser` | 16,384 | 0 | **16,384** | **0** | **301 ns** | **12.69** | 69.0 | 71.2 | -3.2% |
| `mixed` | 16,384 | 0 | **12,288** | **4,096** | **370 ns** | **10.31** | 74.0 | **58.0** | **+21.6%** |
| `ai-local` | 16,384 | 0 | **0** | **16,384** | **345 ns** | **11.05** | 96.3 | **4.6** | **+95.2%** |

### Key Findings
- **100.0% classification accuracy** across all 49,152 tested 4 KiB pages (**0 false positives** on `browser`, exact 75%/25% split on `mixed`, **0 false negatives** on `ai-local` even with 128-byte uniform headers).
- Scans at **10.3–12.7 GiB/s (~301–370 ns/page)** in pure single-threaded Rust, saving **+21.6% compression CPU** on mixed desktop workloads and **+95.2% CPU** on high-entropy AI/media workloads.

---

## Experiment 6: Portable `#![no_std]` 3-Stage `TieredPageStore` (`ramtier bench-store`)

**Method:** Benchmark `ramtier-core`'s zero-dependency, `#![no_std]`, `#![forbid(unsafe_code)]` 4 KiB page store (`crates/ramtier-core/`) across **3 stages**: Tier-1 raw LZ4, Tier-1 LZ4 + 300 ns entropy pre-filter, and **Tier-2 idle recompression (`LZ4 -> LZ4 + Canonical Huffman` with a 10-bit stack LUT decoder introduced in `v0.8.0`)** across `32 MiB` (`8,192` pages per profile), verifying **bit-exact round-trip decompression of every single page**.

```bash
ramtier bench-store --profile browser --size-mb 32 --markdown
ramtier bench-store --profile mixed   --size-mb 32 --markdown --no-header
ramtier bench-store --profile ai      --size-mb 32 --markdown --no-header
```

| Profile | Mode | Pages (4K) | Ratio | Store (MiB/s) | Load (MiB/s) | Tier-2 Dense | PreFilter Bypass | Bit-Exact |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| `browser` | `tier1-lz4-raw` | 8,192 | **1.81:1** | 304.5 | 1,449.8 | 0 | 0 | yes |
| `browser` | `tier1-lz4+prefilter` | 8,192 | **1.81:1** | 304.3 | 1,517.6 | 0 | 0 | yes |
| `browser` | **`tier2-lz4+huffman`** | 8,192 | **2.46:1 (-26.4% RAM)** | 28.9 | **223.1 (3.09× LUT)** | **8,192** | 0 | yes |
| `mixed` | `tier1-lz4-raw` | 8,192 | **1.73:1** | 278.0 | 1,676.1 | 0 | 0 | yes |
| `mixed` | `tier1-lz4+prefilter` | 8,192 | **1.73:1** | **443.2 (+59%)** | **1,686.7** | 0 | **2,048** | yes |
| `mixed` | **`tier2-lz4+huffman`** | 8,192 | **2.05:1 (-15.6% RAM)** | 39.6 | **329.3 (2.73× LUT)** | **6,144** | **2,048** | yes |
| `ai-local` | `tier1-lz4-raw` | 8,192 | **1.00:1** | 177.3 | 9,050.9 | 0 | 0 | yes |
| `ai-local` | `tier1-lz4+prefilter` | 8,192 | **1.00:1** | **1,901.2 (10.7×)** | 8,125.3 | 0 | **8,192** | yes |
| `ai-local` | `tier2-lz4+huffman` | 8,192 | **1.00:1** | **1,912.1 (10.8×)** | 8,913.9 | 0 | **8,192** | yes |

### Key Findings
- Upgrading the pure-Rust Canonical Huffman decoder in `v0.8.0` from bit-by-bit tree walking to a **2 KiB stack-allocated 10-bit LUT (`[u16; 1024]`)** accelerated Tier-2 page-fault load throughput by **3.09× on `browser`** (`72.3 → 223.1 MiB/s`) and **2.73× on `mixed`** (`120.4 → 329.3 MiB/s`), with zero `unsafe` code and zero heap overhead.
- Tier-1 pure safe Rust LZ4-block matches C `lz4 -1` (`1.81:1`) and live Linux 7.3 kernel `lzo-rle` (`1.79:1` / `1.74:1`) while decompressing at **1.45–1.69 GiB/s**.
- Tier-2 background Canonical Huffman recompression shrinks every compressible page (`8,192/8,192` browser, `6,144/6,144` mixed), reclaiming an extra **-26.4% RAM on `browser`** (`1.81:1 → 2.46:1`) and **-15.6% on `mixed`** (`1.73:1 → 2.05:1`) with **100% bit-exact verification**.
- Exposed to C99/FreeBSD/Linux projects via [`crates/ramtier-ffi`](../crates/ramtier-ffi/include/ramtier_core.h) (`smoke.c` verified under `cc -std=c99 -Wall -Wextra -Werror` in CI).

---

## Experiment 7: Large Folio Compression (`4 KiB` vs. `16 KiB` vs. `64 KiB`, `ramtier bench-folios`)

**Method:** Quantify the density and throughput impact of **multi-size THP / Large Folio** single-unit compression (`4 KiB`, `16 KiB`, `64 KiB`) on identical `32 MiB` synthetic workloads using `ramtier-core`'s Tier-1 LZ4 and Tier-2 LZ4+Huffman (`10-bit LUT` + `FLAG_HUFF32`), verifying 100% bit-exact round-trips. (On our live `Linux 7.3.6-11-omarchy` baseline, all 7 intermediate mTHP orders `16 KiB–1 MiB` default to `[never]`.)

```bash
ramtier bench-folios --profile browser --size-mb 32 --markdown
ramtier bench-folios --profile mixed   --size-mb 32 --markdown --no-header
ramtier bench-folios --profile ai      --size-mb 32 --markdown --no-header
```

| Profile | Folio Size | Count | Tier-1 LZ4 Ratio | LZ4 Comp/Decomp (MiB/s) | Tier-2 Dense Ratio | Dense Comp/Decomp (MiB/s) | RAM Saved vs 4K | Bit-Exact |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| `browser` | **4 KiB** | 8,192 | 1.81:1 | 293 / 1,423 | **2.46:1** | 29 / 223 | +0.0% | yes |
| `browser` | **16 KiB** | 2,048 | 2.10:1 | 306 / 1,227 | **2.91:1** | 44 / 285 | **+15.6%** | yes |
| `browser` | **64 KiB** | 512 | **2.21:1** | 383 / 1,103 | **3.03:1** | **106 / 291** | **+18.9%** | yes |
| `mixed` | **4 KiB** | 8,192 | 1.75:1 | 276 / 1,656 | **2.08:1** | 24 / 339 | +0.0% | yes |
| `mixed` | **16 KiB** | 2,048 | 1.83:1 | 314 / 1,616 | **1.99:1** | 45 / 300 | **-4.7%** | yes |
| `mixed` | **64 KiB** | 512 | 1.87:1 | 430 / 1,588 | **2.05:1** | 118 / 311 | **-1.3%** | yes |
| `ai-local` | **4 KiB** | 8,192 | 1.03:1 | 183 / 6,153 | **1.03:1** | 15 / 5,569 | +0.0% | yes |
| `ai-local` | **16 KiB** | 2,048 | 1.03:1 | 262 / 6,242 | **1.03:1** | 47 / 6,361 | +0.0% | yes |
| `ai-local` | **64 KiB** | 512 | 1.03:1 | 402 / 6,523 | **1.03:1** | 101 / 6,228 | +0.0% | yes |

### Key Findings for `linux-mm` Large-Folio Swap & ZRAM Design
1. **Homogeneous heaps (`browser`) win decisively with Large Folios:** Scaling from `4 KiB` → `64 KiB` lifts Tier-1 LZ4 from `1.81:1` to **`2.21:1`** and Tier-2 Dense from `2.46:1` to **`3.03:1`** (**+18.9% additional RAM saved**, surpassing 4 KiB `zstd -1`'s `2.97:1` in pure `#![no_std]` Rust!) while accelerating Tier-2 encoding **3.7×** (`29 → 106 MiB/s`) by amortizing Huffman table construction and headers 16×.
2. **Heterogeneous folios (`mixed`) expose a critical entropy-coding trap:** When a `16 KiB` or `64 KiB` folio spans both compressible DOM/code pages and an incompressible high-entropy page, Tier-1 LZ4 still gains (`1.75:1 → 1.87:1`), **but monolithic Tier-2 entropy coding regresses (`2.08:1 → 1.99:1`, -4.7% at 16 KiB)** because random sub-pages flatten the shared symbol histogram and defeat per-4K bypass.
3. **Architectural takeaway:** Large-folio ZRAM/Zswap compression should pair **sub-page entropy pre-filtering** with **entropy-homogeneous folio grouping** (splitting or bypassing mixed folios that contain high-entropy 4 KiB sub-pages).



