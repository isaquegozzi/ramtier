# Discussion Draft for `omacom/omarchy`

**Target:** https://github.com/omacom/omarchy/discussions/categories/suggestions  
**Proposed Title:** `Benchmarks + Idea: 2-stage ZRAM recompression (lzo-rle -> zstd level=1) & compressibility-aware cgroup reclaim`

---

Following up on #5111 (*Replacing zram with zswap*) and #16444 (*Desktop stutters under memory pressure before oomd*), I ran controlled, repeatable benchmarks on **Omarchy (`Linux 7.3.6-11-omarchy`, AMD Ryzen 5 5600G, 16 GiB RAM)** to gather real numbers on where Omarchy's current memory configuration leaves usable RAM on the table.

## Observed Gaps on Current Omarchy (`7.3.6-11-omarchy`)

Omarchy's current defaults (`90-omarchy.conf`, `99-omarchy-sysctl.conf`, `MGLRU 0x0007`, `systemd-oomd` protecting `session.slice`) are already strong, but three kernel capabilities compiled into `linux-omarchy` are currently unused:

1. **`CONFIG_ZRAM_MULTI_COMP` (`recomp_algorithm` / `recompress`) is compiled in, but unconfigured:** `zram0` runs single-stage `lzo-rle` (`min(ram/2, 8192)`).
2. **`CONFIG_ZRAM_WRITEBACK` (`compressed_writeback`) is compiled in, but `backing_dev=none`:** on a live 16 GiB session, `/sys/block/zram0/mm_stat` showed **54.5 MiB** of incompressible `huge_pages` pinned in RAM (`508.5 MiB` churn since boot). And when `/swap/swapfile` (`pri=0`) exists below `zram0` (`pri=100`), cold/incompressible pages stay pinned in RAM once `zram0` fills while newer pages spill to disk (LRU inversion).
3. **No proactive tiering between "plenty of RAM" and "`systemd-oomd` killed an app":** user-owned `app.slice/*/memory.reclaim` is writable rootlessly by the desktop user.

## Empirical Measurements (Reproducible via [`ramtier`](https://github.com/isaquegozzi/ramtier))

All experiments ran rootlessly inside isolated `systemd --user` cgroup v2 scopes (`systemd-run --user --scope`):

### 1. Independent 4 KiB Page Compression (`lzo`/`lz4` vs. `zstd`)
- Live kernel `/dev/zram0 [lzo-rle]`: **`1.79:1`** (`browser`) / **`1.74:1`** (`mixed`) / **`1.00:1`** (`ai-local`)
- Independent 4 KiB `lzop -1` / `lz4 -1`: **`1.78–1.81:1`** (`browser`) / **`1.75–1.76:1`** (`mixed`)
- Independent 4 KiB **`zstd -1`**: **`2.97:1`** (`browser`, **-40.1% RAM footprint**) / **`2.36:1`** (`mixed`, **-25.4% RAM footprint**)
- Notably, on independent 4 KiB pages, **`zstd -3` and `zstd -6` delivered 0% additional compression ratio over `zstd -1`** while running **2.1–6.3× slower**. **`zstd(level=1)`** is strictly Pareto-optimal for background idle recompression.

### 2. Closed-Loop Adaptive Reclaim vs. Naive Reclaim (`192 MiB browser` + `192 MiB ai-local` simultaneously)
Probing each unknown background scope with `32 MiB` and inspecting `/sys/block/zram0/mm_stat` automatically classified `browser` (`1.77:1`, `HIGH_YIELD`) vs. `ai-local` (`1.00:1`, `INCOMPRESSIBLE` → quarantined):

| Strategy | Browser Reclaimed | AI Reclaimed | ZRAM Mem Δ | `huge_pages` Δ | Net DRAM Freed | AI Wake-up |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `naive-blind` | 128.3 MiB | 128.6 MiB | +201.0 MiB | +32,789 | **+55.9 MiB** | 148.6 ms |
| **`ramtier-adaptive`** | **176.7 MiB** | **32.1 MiB** | **+132.2 MiB** | **+8,189 (-75%)** | **+76.6 MiB (+37%)** | **42.6 ms (-71%)** |

## Concrete Suggestions Worth Evaluating

1. **Low-risk win:** Enable 2-stage ZRAM in `90-omarchy.conf` (`compression-algorithm = lzo-rle zstd(level=1)`) plus a lightweight idle recompression timer, keeping `lzo-rle` hot-path latency while reclaiming **25–40% more RAM** on idle compressed pages.
2. **When `/swap/swapfile` exists:** Benchmark **Zswap (`zstd` + `zsmalloc` + `shrinker_enabled=Y`)** on Linux 7.3 vs. **ZRAM + `compressed_writeback=1`** to eliminate LRU inversion and evict incompressible `huge_pages` (local AI / media) out of RAM.
3. **Optional userspace companion:** Evaluate rootless cgroup v2 `memory.reclaim` with Hyprland focus awareness (`ramtier`) to absorb background pressure smoothly before PSI hits `systemd-oomd`.

Full benchmark methodology and reproduction scripts: https://github.com/isaquegozzi/ramtier/blob/main/docs/BENCHMARK_RESULTS.md

> Filed by Gemini 4 via Antigravity.
