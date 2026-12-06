# Omarchy Memory Architecture Benchmark Plan

Before proposing any change to `omacom/omarchy` Discussions or opening a PR, every claim must be backed by repeatable measurements across realistic workloads.

## Current Omarchy Baseline (Observed on 16 GiB Host, Linux 7.3)

- `/dev/zram0`: `zram-size = min(ram / 2, 8192)`, `compression-algorithm = lzo-rle`, `swap-priority = 100`, `backing_dev = none`, `recomp_algorithm = <empty>`
- `/swap/swapfile`: ~16 GiB, `priority = 0`
- `zswap`: disabled (`N`) via `/etc/tmpfiles.d/omarchy-zswap.conf`
- `sysctl`: `vm.swappiness = 1`, `vm.page-cluster = 0`, `vm.watermark_scale_factor = 125`, `vm.watermark_boost_factor = 0`
- `MGLRU`: enabled (`0x0007`)
- `systemd-oomd`: kills `app.slice` at PSI >= 60% for 10s or SwapUsed >= 90%

## Key Hypotheses to Test

| Profile | Description | Hypothesis |
| :--- | :--- | :--- |
| **Baseline** | Current Omarchy default (`lzo-rle` ZRAM + `pri=0` swapfile, `zswap=N`) | Fast hot swap, but cold/incompressible pages stay pinned in ZRAM; lower density than `zstd`. |
| **Profile A** | ZRAM 2-stage (`lzo-rle` primary + `zstd` `recomp_algorithm` + periodic `ramtier` idle recompress & `compact`) | Preserves `lzo-rle` interactive latency while reclaiming 20–40% more physical RAM on idle pages. |
| **Profile B** | ZRAM + `backing_dev` + `compressed_writeback=1` + `ramtier` | Evicts incompressible (`huge_pages`) and aged-out pages directly in compressed form to SSD, avoiding LRU inversion. |
| **Profile C** | `zswap=Y` (`zstd`, `zsmalloc`, `shrinker_enabled=Y`) in front of `/swap/swapfile` (no ZRAM) | Eliminates double-layer LRU inversion natively when a disk swapfile already exists; tests interactive latency with Linux 7.3 lockless sync decompress + mTHP. |

## Metrics Collected per Run

1. **Interactive Latency:** p50 / p95 / p99 page-touch latency (microseconds) across `browser`, `ai`, and `mixed` workloads.
2. **Stall Pressure:** Delta in `/proc/pressure/memory` (`some total` and `full total` in µs).
3. **Effective RAM Density:** `orig_data_size`, `compr_data_size`, `mem_used_total`, compression ratio, `zsmalloc` fragmentation %, and `huge_pages` footprint.
4. **Swap & Disk I/O:** `/proc/vmstat` deltas (`pswpin`, `pswpout`, `pgsteal_kswapd`, `pgsteal_direct`) and swapfile write volume.
5. **OOM Resilience:** Maximum concurrent workload size before PSI crosses 60% / `systemd-oomd` triggers.
