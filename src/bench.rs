use std::env;
use std::fs;
use std::hint::black_box;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::model::SystemMemorySnapshot;
use crate::platform::MemoryPlatform;
use crate::platform::linux::{read_cgroup_usage, read_self_cgroup_memory};
use crate::policy::{AdaptiveScopeLearner, ScopeYieldClass};
use ramtier_core::entropy::{PageClass, fast_classify_page};
use ramtier_core::folio::{CompressedFolio, FolioTier, compress_folio_gated};
use ramtier_core::huffman::{huffman_compress, huffman_decompress};
use ramtier_core::page_store::{
    STORE_PAGE_SIZE, TieredPageStore, lz_compress_block, lz_decompress_block,
};

const PAGE_SIZE: usize = 4096;
const MIB: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchProfile {
    Browser,
    AiLocal,
    Mixed,
}

impl BenchProfile {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "browser" => Ok(Self::Browser),
            "ai" | "ai-local" => Ok(Self::AiLocal),
            "mixed" => Ok(Self::Mixed),
            other => Err(format!(
                "unknown profile '{other}' (expected: mixed, browser, ai)"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::AiLocal => "ai-local",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub profile: BenchProfile,
    pub size_mb: usize,
    pub rounds: usize,
    pub unsafe_allow_large: bool,
    pub cgroup_high_mb: Option<usize>,
    pub cgroup_max_mb: Option<usize>,
    pub in_chamber: bool,
}

#[derive(Debug, Clone)]
pub struct BenchResult {
    pub profile: BenchProfile,
    pub size_mb: usize,
    pub rounds: usize,
    pub cgroup_high_mb: Option<usize>,
    pub cgroup_mem_peak_bytes: u64,
    pub cgroup_swap_bytes: u64,
    pub kernel_release: String,
    pub active_zram_alg: String,
    pub zswap_enabled: bool,
    pub swappiness: Option<u32>,
    pub est_entropy_bits_per_byte: f64,
    pub fill_throughput_mib_s: f64,
    pub seq_p50_us: f64,
    pub seq_p95_us: f64,
    pub seq_p99_us: f64,
    pub rand_p50_us: f64,
    pub rand_p95_us: f64,
    pub rand_p99_us: f64,
    pub psi_some_delta_us: u64,
    pub psi_full_delta_us: u64,
    pub pswpin_delta: u64,
    pub pswpout_delta: u64,
    pub pgsteal_kswapd_delta: u64,
    pub pgsteal_direct_delta: u64,
    pub pgmajfault_delta: u64,
    pub zram_orig_delta_bytes: i64,
    pub zram_compr_delta_bytes: i64,
    pub zram_mem_delta_bytes: i64,
    pub zram_huge_pages_delta: i64,
    pub zram_ratio_after: f64,
}

/// If `--cgroup-high-mb` was specified (and we aren't already inside the chamber),
/// spawn ourselves inside an isolated `systemd-run --user --scope` cgroup v2 pressure chamber.
pub fn maybe_run_in_cgroup_chamber(
    cfg: &BenchConfig,
    extra_output_flags: &[&str],
) -> Option<Result<(), String>> {
    let high_mb = cfg.cgroup_high_mb?;
    if cfg.in_chamber {
        return None;
    }
    let max_mb = cfg
        .cgroup_max_mb
        .unwrap_or((high_mb * 4 / 3).max(high_mb + 32));
    let swap_max_mb = (cfg.size_mb * 2).max(512);
    let exe = match env::current_exe() {
        Ok(p) => p,
        Err(e) => return Some(Err(format!("cannot locate current executable: {e}"))),
    };

    let mut cmd = Command::new("systemd-run");
    cmd.args([
        "--user",
        "--scope",
        "--quiet",
        "-p",
        &format!("MemoryHigh={high_mb}M"),
        "-p",
        &format!("MemoryMax={max_mb}M"),
        "-p",
        &format!("MemorySwapMax={swap_max_mb}M"),
    ])
    .arg(exe)
    .args([
        "bench",
        "--in-chamber",
        "--profile",
        cfg.profile.as_str(),
        "--size-mb",
        &cfg.size_mb.to_string(),
        "--rounds",
        &cfg.rounds.to_string(),
        "--cgroup-high-mb",
        &high_mb.to_string(),
        "--cgroup-max-mb",
        &max_mb.to_string(),
    ]);

    if cfg.unsafe_allow_large {
        cmd.arg("--unsafe-allow-large");
    }
    for f in extra_output_flags {
        cmd.arg(f);
    }

    match cmd.status() {
        Ok(st) if st.success() => Some(Ok(())),
        Ok(st) => Some(Err(format!("cgroup chamber exited with {st}"))),
        Err(e) => Some(Err(format!("failed to launch systemd-run chamber: {e}"))),
    }
}

pub fn run_benchmark(
    platform: &dyn MemoryPlatform,
    cfg: &BenchConfig,
) -> Result<BenchResult, String> {
    let before = platform.snapshot()?;
    let max_safe_mb = ((before.mem_available / 2) / (MIB as u64)).max(64) as usize;
    if cfg.size_mb == 0 {
        return Err("size-mb must be > 0".to_string());
    }
    if cfg.size_mb > max_safe_mb && !cfg.unsafe_allow_large {
        return Err(format!(
            "requested {} MiB exceeds 50% of MemAvailable ({} MiB). Use a smaller --size-mb or pass --unsafe-allow-large intentionally.",
            cfg.size_mb, max_safe_mb
        ));
    }

    let total_bytes = cfg.size_mb * MIB;
    let num_pages = total_bytes / PAGE_SIZE;

    let fill_start = Instant::now();
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0x5EED_CAFE_1234_ABCD);
    for page_idx in 0..num_pages {
        let start = page_idx * PAGE_SIZE;
        let page = &mut buffer[start..start + PAGE_SIZE];
        fill_page(page, page_idx, cfg.profile, &mut rng);
    }
    let fill_secs = fill_start.elapsed().as_secs_f64().max(1e-6);
    let fill_throughput_mib_s = cfg.size_mb as f64 / fill_secs;
    let est_entropy_bits_per_byte = sample_entropy(&buffer, num_pages);

    let chunk_pages = 256usize;
    let mut seq_lat_us = Vec::new();
    let mut rand_lat_us = Vec::new();
    let mut checksum = 0u64;

    for r in 0..cfg.rounds.max(1) {
        let mut p = 0usize;
        while p < num_pages {
            let end = (p + chunk_pages).min(num_pages);
            let t = Instant::now();
            for idx in p..end {
                let off = idx * PAGE_SIZE + ((r * 64) % PAGE_SIZE);
                let val = buffer[off].wrapping_add(1);
                buffer[off] = val;
                checksum = checksum.wrapping_add(val as u64);
            }
            seq_lat_us.push(t.elapsed().as_secs_f64() * 1_000_000.0);
            p = end;
        }

        let batches = (num_pages / 64).clamp(64, 2048);
        for _ in 0..batches {
            let t = Instant::now();
            for _ in 0..64 {
                let idx = (rng.next() as usize) % num_pages;
                let off = idx * PAGE_SIZE + ((rng.next() as usize) % (PAGE_SIZE - 8));
                let v = buffer[off];
                checksum = checksum.wrapping_add(v as u64);
            }
            rand_lat_us.push(t.elapsed().as_secs_f64() * 1_000_000.0);
        }
    }
    black_box(checksum);

    let (cgroup_mem_peak_bytes, cgroup_swap_bytes) = read_self_cgroup_memory()
        .map(|(_, m, s)| (m, s))
        .unwrap_or((0, 0));

    let after = platform.snapshot()?;
    drop(buffer);

    let (seq_p50_us, seq_p95_us, seq_p99_us) = percentiles(&mut seq_lat_us);
    let (rand_p50_us, rand_p95_us, rand_p99_us) = percentiles(&mut rand_lat_us);

    let (
        zram_orig_delta,
        zram_compr_delta,
        zram_mem_delta,
        zram_huge_delta,
        zram_ratio_after,
        active_zram_alg,
    ) = zram_deltas(&before, &after);

    Ok(BenchResult {
        profile: cfg.profile,
        size_mb: cfg.size_mb,
        rounds: cfg.rounds.max(1),
        cgroup_high_mb: cfg.cgroup_high_mb,
        cgroup_mem_peak_bytes,
        cgroup_swap_bytes,
        kernel_release: after.kernel_release.clone(),
        active_zram_alg,
        zswap_enabled: after.zswap.enabled,
        swappiness: after.vm_tunables.swappiness,
        est_entropy_bits_per_byte,
        fill_throughput_mib_s,
        seq_p50_us,
        seq_p95_us,
        seq_p99_us,
        rand_p50_us,
        rand_p95_us,
        rand_p99_us,
        psi_some_delta_us: after
            .psi_memory
            .some_total_us
            .saturating_sub(before.psi_memory.some_total_us),
        psi_full_delta_us: after
            .psi_memory
            .full_total_us
            .saturating_sub(before.psi_memory.full_total_us),
        pswpin_delta: after.vmstat.pswpin.saturating_sub(before.vmstat.pswpin),
        pswpout_delta: after.vmstat.pswpout.saturating_sub(before.vmstat.pswpout),
        pgsteal_kswapd_delta: after
            .vmstat
            .pgsteal_kswapd
            .saturating_sub(before.vmstat.pgsteal_kswapd),
        pgsteal_direct_delta: after
            .vmstat
            .pgsteal_direct
            .saturating_sub(before.vmstat.pgsteal_direct),
        pgmajfault_delta: after
            .vmstat
            .pgmajfault
            .saturating_sub(before.vmstat.pgmajfault),
        zram_orig_delta_bytes: zram_orig_delta,
        zram_compr_delta_bytes: zram_compr_delta,
        zram_mem_delta_bytes: zram_mem_delta,
        zram_huge_pages_delta: zram_huge_delta,
        zram_ratio_after,
    })
}

/// Result of a live rootless cgroup v2 `memory.reclaim` proof-of-concept benchmark.
#[derive(Debug, Clone)]
pub struct ReclaimBenchResult {
    pub profile: BenchProfile,
    pub size_mb: usize,
    pub requested_reclaim_mb: usize,
    pub active_zram_alg: String,
    pub scope_ram_before: u64,
    pub scope_ram_after: u64,
    pub scope_swap_after: u64,
    pub zram_orig_delta: i64,
    pub zram_compr_delta: i64,
    pub zram_mem_delta: i64,
    pub zram_huge_delta: i64,
    pub reclaim_duration_ms: f64,
    pub wakeup_duration_ms: f64,
    pub wakeup_throughput_mib_s: f64,
}

impl ReclaimBenchResult {
    pub fn ram_reclaimed_from_scope(&self) -> u64 {
        self.scope_ram_before.saturating_sub(self.scope_ram_after)
    }

    pub fn net_host_dram_freed(&self) -> i64 {
        self.ram_reclaimed_from_scope() as i64 - self.zram_mem_delta.max(0)
    }

    pub fn delta_compression_ratio(&self) -> f64 {
        if self.zram_compr_delta <= 0 || self.zram_orig_delta <= 0 {
            return 0.0;
        }
        self.zram_orig_delta as f64 / self.zram_compr_delta as f64
    }
}

/// Live rootless experiment: spawns an isolated simulated background app scope, applies real
/// cgroup v2 `memory.reclaim`, measures physical DRAM freed into ZRAM, and measures wake-up latency.
pub fn run_reclaim_benchmark(
    platform: &dyn MemoryPlatform,
    profile: BenchProfile,
    size_mb: usize,
    reclaim_mb: usize,
) -> Result<ReclaimBenchResult, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let unit = format!("ramtier-reclaim-bench-{}", std::process::id());

    let mut child = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--unit", &unit])
        .arg(exe)
        .args([
            "_hold-mem",
            "--profile",
            profile.as_str(),
            "--size-mb",
            &size_mb.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("failed to spawn isolated systemd-run scope: {e}"))?;

    let mut child_stdin = child.stdin.take().ok_or("missing child stdin")?;
    let child_stdout = child.stdout.take().ok_or("missing child stdout")?;
    let mut reader = BufReader::new(child_stdout);

    let mut ready_line = String::new();
    reader
        .read_line(&mut ready_line)
        .map_err(|e| format!("failed reading worker READY line: {e}"))?;
    let cgroup_path_str = ready_line
        .trim()
        .strip_prefix("READY ")
        .ok_or_else(|| format!("unexpected worker output: '{ready_line}'"))?;
    let cgroup_path = PathBuf::from(cgroup_path_str);

    // Let counters settle briefly.
    thread::sleep(Duration::from_millis(80));

    let (scope_ram_before, _) = read_cgroup_usage(&cgroup_path)
        .ok_or_else(|| format!("cannot read cgroup usage at {}", cgroup_path.display()))?;
    let before = platform.snapshot()?;

    // Execute real rootless cgroup v2 memory.reclaim!
    let reclaim_bytes = (reclaim_mb as u64) * (MIB as u64);
    let t_reclaim = Instant::now();
    if let Err(e) = fs::write(
        cgroup_path.join("memory.reclaim"),
        format!("{reclaim_bytes}\n"),
    ) {
        // Kernel returns EAGAIN if partial reclaim occurred — still inspect real reclaimed amount.
        if e.raw_os_error() != Some(11) {
            let _ = child.kill();
            return Err(format!(
                "writing {}/memory.reclaim failed: {e}",
                cgroup_path.display()
            ));
        }
    }
    let reclaim_duration_ms = t_reclaim.elapsed().as_secs_f64() * 1000.0;

    let (scope_ram_after, scope_swap_after) =
        read_cgroup_usage(&cgroup_path).unwrap_or((scope_ram_before, 0));
    let after = platform.snapshot()?;

    // Wake the background app up and measure exact swap-in + touch latency.
    writeln!(child_stdin, "WAKE").map_err(|e| e.to_string())?;
    child_stdin.flush().map_err(|e| e.to_string())?;

    let mut woken_line = String::new();
    reader
        .read_line(&mut woken_line)
        .map_err(|e| format!("failed reading worker WOKEN line: {e}"))?;
    let _ = child.wait();

    let wakeup_us: u64 = woken_line
        .trim()
        .strip_prefix("WOKEN ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let wakeup_duration_ms = wakeup_us as f64 / 1000.0;
    let wakeup_throughput_mib_s = if wakeup_duration_ms > 0.0 {
        (size_mb as f64) / (wakeup_duration_ms / 1000.0)
    } else {
        0.0
    };

    let (zram_orig_delta, zram_compr_delta, zram_mem_delta, zram_huge_delta, _, active_zram_alg) =
        zram_deltas(&before, &after);

    Ok(ReclaimBenchResult {
        profile,
        size_mb,
        requested_reclaim_mb: reclaim_mb,
        active_zram_alg,
        scope_ram_before,
        scope_ram_after,
        scope_swap_after,
        zram_orig_delta,
        zram_compr_delta,
        zram_mem_delta,
        zram_huge_delta,
        reclaim_duration_ms,
        wakeup_duration_ms,
        wakeup_throughput_mib_s,
    })
}

/// Internal worker spawned inside an isolated scope by `run_reclaim_benchmark`.
pub fn run_hold_mem_worker(profile: BenchProfile, size_mb: usize) -> Result<(), String> {
    let total_bytes = size_mb * MIB;
    let num_pages = total_bytes / PAGE_SIZE;
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0xABCD_1234_5678_9EF0);
    for page_idx in 0..num_pages {
        let start = page_idx * PAGE_SIZE;
        fill_page(
            &mut buffer[start..start + PAGE_SIZE],
            page_idx,
            profile,
            &mut rng,
        );
    }

    let cgroup_path = read_self_cgroup_memory()
        .map(|(p, _, _)| p)
        .ok_or("could not resolve /proc/self/cgroup")?;
    println!("READY {}", cgroup_path.display());
    std::io::stdout().flush().map_err(|e| e.to_string())?;

    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;

    let t = Instant::now();
    let mut checksum = 0u64;
    for page_idx in 0..num_pages {
        let off = page_idx * PAGE_SIZE + 64;
        let v = buffer[off].wrapping_add(1);
        buffer[off] = v;
        checksum = checksum.wrapping_add(v as u64);
    }
    black_box(checksum);
    let elapsed_us = t.elapsed().as_micros() as u64;
    println!("WOKEN {elapsed_us} {checksum}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct AlgoBenchRow {
    pub profile: BenchProfile,
    pub algorithm: String,
    pub raw_bytes: usize,
    pub compressed_bytes: usize,
    pub page4k_ratio: f64,
    pub stream_ratio: f64,
    pub compress_mib_s: f64,
    pub decompress_mib_s: f64,
}

/// Compare installed compressors (lzop, lz4, zstd levels) on realistic desktop workload pages:
/// measures BOTH strict independent 4 KiB page ratios (matching kernel ZRAM semantics with zero
/// cross-page dictionary) AND streaming compression/decompression throughput.
pub fn run_algo_shootout(
    profile: BenchProfile,
    size_mb: usize,
) -> Result<Vec<AlgoBenchRow>, String> {
    let total_bytes = size_mb.clamp(4, 128) * MIB;
    let num_pages = total_bytes / PAGE_SIZE;
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0x1122_3344_5566_7788);
    for page_idx in 0..num_pages {
        let start = page_idx * PAGE_SIZE;
        fill_page(
            &mut buffer[start..start + PAGE_SIZE],
            page_idx,
            profile,
            &mut rng,
        );
    }

    type ToolSpec<'a> = (&'a str, &'a str, &'a [&'a str], &'a str, &'a [&'a str]);
    let specs: [ToolSpec<'_>; 5] = [
        (
            "lzo (lzop -1)",
            "lzop",
            &["-1", "-c"],
            "lzop",
            &["-d", "-c"],
        ),
        ("lz4 -1", "lz4", &["-1", "-c"], "lz4", &["-d", "-c"]),
        (
            "zstd -1",
            "zstd",
            &["-1", "-c", "-q"],
            "zstd",
            &["-d", "-c", "-q"],
        ),
        (
            "zstd -3",
            "zstd",
            &["-3", "-c", "-q"],
            "zstd",
            &["-d", "-c", "-q"],
        ),
        (
            "zstd -6",
            "zstd",
            &["-6", "-c", "-q"],
            "zstd",
            &["-d", "-c", "-q"],
        ),
    ];

    let sample_pages = num_pages.min(48);
    let mut rows = Vec::new();
    for (label, c_bin, c_args, d_bin, d_args) in specs {
        let Ok((compressed, comp_secs)) = pipe_through_tool(c_bin, c_args, &buffer) else {
            continue;
        };
        if compressed.is_empty() {
            continue;
        }
        let Ok((decompressed, decomp_secs)) = pipe_through_tool(d_bin, d_args, &compressed) else {
            continue;
        };
        if decompressed.len() != buffer.len() {
            continue;
        }

        // Measure strict independent 4 KiB page ratio (subtracting empty-frame container header).
        let hdr_len = pipe_through_tool(c_bin, c_args, &[])
            .map(|(v, _)| v.len())
            .unwrap_or(0);
        // Sample proportionally across 4-page blocks (preserving exact mixed 2:1:1 composition).
        let group_stride = ((num_pages / sample_pages).max(1) / 4).max(1) * 4;
        let mut page_compr_sum = 0usize;
        let mut sampled = 0usize;
        let mut group = 0usize;
        while group * group_stride + 3 < num_pages && sampled < sample_pages {
            let base = group * group_stride;
            for offset in 0..4 {
                if sampled >= sample_pages {
                    break;
                }
                let page_idx = base + offset;
                let page = &buffer[page_idx * PAGE_SIZE..(page_idx + 1) * PAGE_SIZE];
                if let Ok((out, _)) = pipe_through_tool(c_bin, c_args, page) {
                    let payload = out.len().saturating_sub(hdr_len).max(1);
                    page_compr_sum += payload.min(PAGE_SIZE);
                    sampled += 1;
                }
            }
            group += 1;
        }
        let page4k_ratio = if page_compr_sum > 0 && sampled > 0 {
            (sampled * PAGE_SIZE) as f64 / page_compr_sum as f64
        } else {
            total_bytes as f64 / compressed.len() as f64
        };

        let raw_mib = total_bytes as f64 / MIB as f64;
        rows.push(AlgoBenchRow {
            profile,
            algorithm: label.to_string(),
            raw_bytes: total_bytes,
            compressed_bytes: compressed.len(),
            page4k_ratio,
            stream_ratio: total_bytes as f64 / compressed.len() as f64,
            compress_mib_s: raw_mib / comp_secs.max(1e-6),
            decompress_mib_s: raw_mib / decomp_secs.max(1e-6),
        });
    }

    if rows.is_empty() {
        return Err("no supported compression CLIs found (lzop, lz4, zstd)".to_string());
    }
    Ok(rows)
}

#[derive(Debug, Clone)]
pub struct AdaptiveStrategyMetrics {
    pub strategy: String,
    pub browser_reclaimed_bytes: u64,
    pub ai_reclaimed_bytes: u64,
    pub zram_mem_delta_bytes: i64,
    pub zram_huge_pages_delta: i64,
    pub net_dram_freed_bytes: i64,
    pub reclaim_ms: f64,
    pub browser_wakeup_ms: f64,
    pub ai_wakeup_ms: f64,
    pub ai_quarantined: bool,
    pub learned_browser_ratio: Option<f64>,
    pub learned_ai_ratio: Option<f64>,
}

struct IsolatedApp {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    reader: BufReader<std::process::ChildStdout>,
    cgroup_path: PathBuf,
    scope_name: String,
}

impl IsolatedApp {
    fn spawn(profile: BenchProfile, size_mb: usize, tag: &str) -> Result<Self, String> {
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let unit = format!("ramtier-adapt-{tag}-{}", std::process::id());
        let mut child = Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--unit", &unit])
            .arg(exe)
            .args([
                "_hold-mem",
                "--profile",
                profile.as_str(),
                "--size-mb",
                &size_mb.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("failed spawning {tag} scope: {e}"))?;

        let stdin = child.stdin.take().ok_or("missing stdin")?;
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut ready = String::new();
        reader.read_line(&mut ready).map_err(|e| e.to_string())?;
        let path_str = ready
            .trim()
            .strip_prefix("READY ")
            .ok_or_else(|| format!("unexpected worker output: '{ready}'"))?;
        Ok(Self {
            child,
            stdin,
            reader,
            cgroup_path: PathBuf::from(path_str),
            scope_name: format!("{unit}.scope"),
        })
    }

    fn reclaim(&self, mb: usize) -> Result<f64, String> {
        let bytes = (mb as u64) * (MIB as u64);
        let t0 = Instant::now();
        if let Err(e) = fs::write(
            self.cgroup_path.join("memory.reclaim"),
            format!("{bytes}\n"),
        ) && e.raw_os_error() != Some(11)
        {
            return Err(format!("memory.reclaim failed on {}: {e}", self.scope_name));
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    }

    fn wake_and_wait(mut self) -> Result<f64, String> {
        writeln!(self.stdin, "WAKE").map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        self.reader
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        let _ = self.child.wait();
        let us: u64 = line
            .trim()
            .strip_prefix("WOKEN ")
            .and_then(|r| r.split_whitespace().next())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Ok(us as f64 / 1000.0)
    }
}

/// Live rootless A/B proof comparing Naive Reclaim vs. RamTier Closed-Loop Adaptive Reclaim
/// on two simultaneous background scopes (browser + ai-local).
pub fn run_adaptive_benchmark(
    platform: &dyn MemoryPlatform,
    size_mb_each: usize,
) -> Result<(AdaptiveStrategyMetrics, AdaptiveStrategyMetrics), String> {
    let size_mb_each = size_mb_each.clamp(96, 384);
    let naive_each_mb = (size_mb_each * 2) / 3; // e.g. 128 MiB each out of 192 MiB
    let probe_mb = 32usize;
    let adaptive_browser_followup_mb = size_mb_each.saturating_sub(probe_mb + 16);

    let naive = run_one_adaptive_strategy(
        platform,
        "naive-blind",
        size_mb_each,
        false,
        naive_each_mb,
        probe_mb,
        adaptive_browser_followup_mb,
    )?;

    // Let kernel free pages cleanly between runs.
    thread::sleep(Duration::from_millis(200));

    let adaptive = run_one_adaptive_strategy(
        platform,
        "ramtier-adaptive",
        size_mb_each,
        true,
        naive_each_mb,
        probe_mb,
        adaptive_browser_followup_mb,
    )?;

    Ok((naive, adaptive))
}

fn run_one_adaptive_strategy(
    platform: &dyn MemoryPlatform,
    label: &str,
    size_mb_each: usize,
    use_learner: bool,
    naive_each_mb: usize,
    probe_mb: usize,
    followup_mb: usize,
) -> Result<AdaptiveStrategyMetrics, String> {
    let browser = IsolatedApp::spawn(BenchProfile::Browser, size_mb_each, &format!("{label}-br"))?;
    let ai = IsolatedApp::spawn(BenchProfile::AiLocal, size_mb_each, &format!("{label}-ai"))?;
    thread::sleep(Duration::from_millis(100));

    let (br_ram_before, _) = read_cgroup_usage(&browser.cgroup_path).unwrap_or((0, 0));
    let (ai_ram_before, _) = read_cgroup_usage(&ai.cgroup_path).unwrap_or((0, 0));
    let snap_start = platform.snapshot()?;

    let mut reclaim_ms = 0.0;
    let mut ai_quarantined = false;
    let mut learned_browser_ratio = None;
    let mut learned_ai_ratio = None;

    if !use_learner {
        reclaim_ms += browser.reclaim(naive_each_mb)?;
        reclaim_ms += ai.reclaim(naive_each_mb)?;
    } else {
        let mut learner = AdaptiveScopeLearner::default();
        let now = Instant::now();

        // Step 1: Bounded 32 MiB probe on browser
        let s0 = platform.snapshot()?;
        reclaim_ms += browser.reclaim(probe_mb)?;
        let s1 = platform.snapshot()?;
        if let Some(fb) = learner.observe_reclaim(&browser.scope_name, &s0, &s1, now) {
            learned_browser_ratio = Some(fb.observed_ratio);
        }

        // Step 2: Bounded 32 MiB probe on ai-local
        let s2 = platform.snapshot()?;
        reclaim_ms += ai.reclaim(probe_mb)?;
        let s3 = platform.snapshot()?;
        if let Some(fb) = learner.observe_reclaim(&ai.scope_name, &s2, &s3, now) {
            learned_ai_ratio = Some(fb.observed_ratio);
            ai_quarantined = fb.quarantined;
        }

        // Step 3: Allocate follow-up reclaim ONLY to non-quarantined HighYield/Moderate scopes
        if !learner.is_quarantined(&browser.scope_name, now)
            && learner.class_of(&browser.scope_name) != ScopeYieldClass::Incompressible
        {
            reclaim_ms += browser.reclaim(followup_mb)?;
        }
        if !learner.is_quarantined(&ai.scope_name, now) {
            reclaim_ms += ai.reclaim(followup_mb)?;
        }
    }

    let (br_ram_after, _) = read_cgroup_usage(&browser.cgroup_path).unwrap_or((br_ram_before, 0));
    let (ai_ram_after, _) = read_cgroup_usage(&ai.cgroup_path).unwrap_or((ai_ram_before, 0));
    let snap_end = platform.snapshot()?;

    let (_, _, zram_mem_delta, zram_huge_delta, _, _) = zram_deltas(&snap_start, &snap_end);
    let browser_reclaimed_bytes = br_ram_before.saturating_sub(br_ram_after);
    let ai_reclaimed_bytes = ai_ram_before.saturating_sub(ai_ram_after);
    let total_reclaimed = browser_reclaimed_bytes + ai_reclaimed_bytes;
    let net_dram_freed_bytes = total_reclaimed as i64 - zram_mem_delta.max(0);

    let browser_wakeup_ms = browser.wake_and_wait()?;
    let ai_wakeup_ms = ai.wake_and_wait()?;

    Ok(AdaptiveStrategyMetrics {
        strategy: label.to_string(),
        browser_reclaimed_bytes,
        ai_reclaimed_bytes,
        zram_mem_delta_bytes: zram_mem_delta,
        zram_huge_pages_delta: zram_huge_delta,
        net_dram_freed_bytes,
        reclaim_ms,
        browser_wakeup_ms,
        ai_wakeup_ms,
        ai_quarantined,
        learned_browser_ratio,
        learned_ai_ratio,
    })
}

#[derive(Debug, Clone)]
pub struct PrefilterBenchResult {
    pub profile: BenchProfile,
    pub total_pages: usize,
    pub classified_zero: usize,
    pub classified_compressible: usize,
    pub classified_incompressible: usize,
    pub ns_per_page: f64,
    pub throughput_gib_s: f64,
    pub all_pages_zstd_ms: f64,
    pub filtered_zstd_ms: f64,
    pub cpu_time_saved_pct: f64,
}

/// Microbenchmark the fast 4 KiB page entropy pre-filter (kernel mm/ / FreeBSD / Redox research).
pub fn run_prefilter_benchmark(
    profile: BenchProfile,
    size_mb: usize,
) -> Result<PrefilterBenchResult, String> {
    let total_bytes = size_mb.clamp(8, 128) * MIB;
    let total_pages = total_bytes / PAGE_SIZE;
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0x7777_8888_9999_AAAA);
    for page_idx in 0..total_pages {
        let start = page_idx * PAGE_SIZE;
        fill_page(
            &mut buffer[start..start + PAGE_SIZE],
            page_idx,
            profile,
            &mut rng,
        );
    }

    let t0 = Instant::now();
    let mut zero = 0usize;
    let mut comp = 0usize;
    let mut incomp = 0usize;
    let mut compressible_buf = Vec::with_capacity(total_bytes);

    for page_idx in 0..total_pages {
        let page = &buffer[page_idx * PAGE_SIZE..(page_idx + 1) * PAGE_SIZE];
        match fast_classify_page(page).class {
            PageClass::SameOrZero => zero += 1,
            PageClass::Compressible => comp += 1,
            PageClass::Incompressible => incomp += 1,
        }
    }
    let classify_secs = t0.elapsed().as_secs_f64().max(1e-9);
    let ns_per_page = (classify_secs * 1e9) / (total_pages as f64);
    let throughput_gib_s = (total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) / classify_secs;

    // Build filtered buffer (skip incompressible pages) and compare zstd -1 time vs unfiltered.
    let t_filt = Instant::now();
    for page_idx in 0..total_pages {
        let page = &buffer[page_idx * PAGE_SIZE..(page_idx + 1) * PAGE_SIZE];
        if fast_classify_page(page).class != PageClass::Incompressible {
            compressible_buf.extend_from_slice(page);
        }
    }
    let filter_copy_ms = t_filt.elapsed().as_secs_f64() * 1000.0;

    let all_pages_zstd_ms = pipe_through_tool("zstd", &["-1", "-c", "-q"], &buffer)
        .map(|(_, s)| s * 1000.0)
        .unwrap_or(0.0);
    let filtered_zstd_ms = if compressible_buf.is_empty() {
        filter_copy_ms
    } else {
        pipe_through_tool("zstd", &["-1", "-c", "-q"], &compressible_buf)
            .map(|(_, s)| s * 1000.0 + (classify_secs * 1000.0))
            .unwrap_or(0.0)
    };

    let cpu_time_saved_pct = if all_pages_zstd_ms > 0.0 {
        ((all_pages_zstd_ms - filtered_zstd_ms) / all_pages_zstd_ms) * 100.0
    } else {
        0.0
    };

    Ok(PrefilterBenchResult {
        profile,
        total_pages,
        classified_zero: zero,
        classified_compressible: comp,
        classified_incompressible: incomp,
        ns_per_page,
        throughput_gib_s,
        all_pages_zstd_ms,
        filtered_zstd_ms,
        cpu_time_saved_pct,
    })
}

#[derive(Debug, Clone)]
pub struct PageStoreBenchResult {
    pub profile: BenchProfile,
    pub mode: String,
    pub pages: usize,
    pub effective_ratio: f64,
    pub store_mib_s: f64,
    pub load_mib_s: f64,
    pub compressed_pages: usize,
    pub dense_recompressed_pages: usize,
    pub bypass_prefilter_pages: usize,
    pub bypass_low_gain_pages: usize,
    pub verified_bit_exact: bool,
}

/// Benchmark the portable pure-Rust `#![no_std]` TieredPageStore across 3 stages:
/// 1) Tier-1 LZ4 raw (no pre-filter)
/// 2) Tier-1 LZ4 + 300ns entropy pre-filter
/// 3) Tier-2 idle recompression (`LZ4 -> LZ4 + Canonical Huffman`)
///
/// Verifies 100% bit-exact round-trip decompression of every 4 KiB page.
pub fn run_page_store_benchmark(
    profile: BenchProfile,
    size_mb: usize,
) -> Result<Vec<PageStoreBenchResult>, String> {
    let total_bytes = size_mb.clamp(4, 64) * MIB;
    let num_pages = total_bytes / STORE_PAGE_SIZE;
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0x5150_CAFE_BABE_0001);
    for page_idx in 0..num_pages {
        let start = page_idx * STORE_PAGE_SIZE;
        fill_page(
            &mut buffer[start..start + STORE_PAGE_SIZE],
            page_idx,
            profile,
            &mut rng,
        );
    }

    let tier1_raw = eval_page_store(&buffer, num_pages, profile, false, false)?;
    let tier1_pre = eval_page_store(&buffer, num_pages, profile, true, false)?;
    let tier2_dense = eval_page_store(&buffer, num_pages, profile, true, true)?;
    Ok(vec![tier1_raw, tier1_pre, tier2_dense])
}

fn eval_page_store(
    buffer: &[u8],
    num_pages: usize,
    profile: BenchProfile,
    use_prefilter: bool,
    run_tier2_recomp: bool,
) -> Result<PageStoreBenchResult, String> {
    let mut store = TieredPageStore::new(use_prefilter);
    let t_store = Instant::now();
    for page_idx in 0..num_pages {
        let start = page_idx * STORE_PAGE_SIZE;
        store.store_page(page_idx as u64, &buffer[start..start + STORE_PAGE_SIZE]);
    }
    if run_tier2_recomp {
        let _ = store.recompress_cold_pages(0);
    }
    let store_secs = t_store.elapsed().as_secs_f64().max(1e-9);

    let mut scratch = [0u8; STORE_PAGE_SIZE];
    let mut verified = true;
    let t_load = Instant::now();
    for page_idx in 0..num_pages {
        store.load_page(page_idx as u64, &mut scratch)?;
        let start = page_idx * STORE_PAGE_SIZE;
        if scratch != buffer[start..start + STORE_PAGE_SIZE] {
            verified = false;
            break;
        }
    }
    let load_secs = t_load.elapsed().as_secs_f64().max(1e-9);
    let mib = (num_pages * STORE_PAGE_SIZE) as f64 / MIB as f64;

    let mode = if run_tier2_recomp {
        "tier2-lz4+huffman"
    } else if use_prefilter {
        "tier1-lz4+prefilter"
    } else {
        "tier1-lz4-raw"
    };

    Ok(PageStoreBenchResult {
        profile,
        mode: mode.to_string(),
        pages: num_pages,
        effective_ratio: store.stats.effective_ratio(),
        store_mib_s: mib / store_secs,
        load_mib_s: mib / load_secs,
        compressed_pages: store.stats.compressed_pages,
        dense_recompressed_pages: store.stats.dense_recompressed_pages,
        bypass_prefilter_pages: store.stats.bypass_prefilter_pages,
        bypass_low_gain_pages: store.stats.bypass_low_gain_pages,
        verified_bit_exact: verified,
    })
}

#[derive(Debug, Clone)]
pub struct FolioBenchResult {
    pub profile: BenchProfile,
    pub folio_kib: usize,
    pub strategy: String,
    pub folio_count: usize,
    pub bypassed_4k_pages: usize,
    pub lz4_ratio: f64,
    pub lz4_comp_mib_s: f64,
    pub lz4_decomp_mib_s: f64,
    pub dense_ratio: f64,
    pub dense_comp_mib_s: f64,
    pub dense_decomp_mib_s: f64,
    pub dense_savings_vs_4k_pct: f64,
    pub verified_bit_exact: bool,
}

/// Compare 4 KiB baseline vs. 16 KiB & 64 KiB Monolithic vs. Sub-Page Entropy-Gated Large Folios.
/// Evaluates both Tier-1 LZ4 and Tier-2 LZ4+Canonical Huffman (10-bit LUT + FLAG_HUFF32)
/// with 100% bit-exact decompression verification on identical synthetic desktop memory.
pub fn run_folio_benchmark(
    profile: BenchProfile,
    size_mb: usize,
) -> Result<Vec<FolioBenchResult>, String> {
    let total_bytes = size_mb.clamp(4, 64) * MIB;
    let num_4k_pages = total_bytes / PAGE_SIZE;
    let mut buffer = vec![0u8; total_bytes];
    let mut rng = XorShift64::new(0xF011_0500_CAFE_0008);
    for page_idx in 0..num_4k_pages {
        let start = page_idx * PAGE_SIZE;
        fill_page(
            &mut buffer[start..start + PAGE_SIZE],
            page_idx,
            profile,
            &mut rng,
        );
    }

    let mib = total_bytes as f64 / MIB as f64;
    let mut rows = Vec::with_capacity(5);
    let mut baseline_4k_dense_bytes: Option<usize> = None;

    for folio_size in [4096usize, 16384usize, 65536usize] {
        let count = total_bytes / folio_size;
        let mut lz4_slots: Vec<Option<Vec<u8>>> = Vec::with_capacity(count);
        let mut lz4_stored_bytes = 0usize;

        let t_lz4_c = Instant::now();
        for i in 0..count {
            let chunk = &buffer[i * folio_size..(i + 1) * folio_size];
            let comp = lz_compress_block(chunk);
            if comp.len() < folio_size {
                lz4_stored_bytes += comp.len();
                lz4_slots.push(Some(comp));
            } else {
                lz4_stored_bytes += folio_size;
                lz4_slots.push(None);
            }
        }
        let lz4_comp_secs = t_lz4_c.elapsed().as_secs_f64().max(1e-9);

        let mut scratch = vec![0u8; folio_size];
        let mut verified = true;
        let t_lz4_d = Instant::now();
        for (i, slot) in lz4_slots.iter().enumerate() {
            let expected = &buffer[i * folio_size..(i + 1) * folio_size];
            match slot {
                Some(comp) => {
                    lz_decompress_block(comp, &mut scratch)?;
                    if scratch.as_slice() != expected {
                        verified = false;
                    }
                }
                None => {
                    scratch.copy_from_slice(expected);
                }
            }
        }
        let lz4_decomp_secs = t_lz4_d.elapsed().as_secs_f64().max(1e-9);

        enum DenseSlot {
            Raw,
            Lz4(Vec<u8>),
            Dense(Vec<u8>),
        }

        let mut dense_slots: Vec<DenseSlot> = Vec::with_capacity(count);
        let mut dense_stored_bytes = 0usize;
        let t_huff_c = Instant::now();
        for slot in lz4_slots {
            match slot {
                None => {
                    dense_stored_bytes += folio_size;
                    dense_slots.push(DenseSlot::Raw);
                }
                Some(lz4) => {
                    let huff = huffman_compress(&lz4);
                    if huff.len() < lz4.len() {
                        dense_stored_bytes += huff.len();
                        dense_slots.push(DenseSlot::Dense(huff));
                    } else {
                        dense_stored_bytes += lz4.len();
                        dense_slots.push(DenseSlot::Lz4(lz4));
                    }
                }
            }
        }
        let dense_comp_secs = lz4_comp_secs + t_huff_c.elapsed().as_secs_f64().max(1e-9);

        let t_dense_d = Instant::now();
        for (i, slot) in dense_slots.iter().enumerate() {
            let expected = &buffer[i * folio_size..(i + 1) * folio_size];
            match slot {
                DenseSlot::Raw => {
                    scratch.copy_from_slice(expected);
                }
                DenseSlot::Lz4(comp) => {
                    lz_decompress_block(comp, &mut scratch)?;
                    if scratch.as_slice() != expected {
                        verified = false;
                    }
                }
                DenseSlot::Dense(huff) => {
                    let lz4 = huffman_decompress(huff)?;
                    lz_decompress_block(&lz4, &mut scratch)?;
                    if scratch.as_slice() != expected {
                        verified = false;
                    }
                }
            }
        }
        let dense_decomp_secs = t_dense_d.elapsed().as_secs_f64().max(1e-9);

        let base_bytes = *baseline_4k_dense_bytes.get_or_insert(dense_stored_bytes);
        let dense_savings_vs_4k_pct =
            (1.0 - (dense_stored_bytes as f64 / base_bytes.max(1) as f64)) * 100.0;

        rows.push(FolioBenchResult {
            profile,
            folio_kib: folio_size / 1024,
            strategy: if folio_size == 4096 {
                "baseline-4k".to_string()
            } else {
                "monolithic".to_string()
            },
            folio_count: count,
            bypassed_4k_pages: 0,
            lz4_ratio: total_bytes as f64 / lz4_stored_bytes.max(1) as f64,
            lz4_comp_mib_s: mib / lz4_comp_secs,
            lz4_decomp_mib_s: mib / lz4_decomp_secs,
            dense_ratio: total_bytes as f64 / dense_stored_bytes.max(1) as f64,
            dense_comp_mib_s: mib / dense_comp_secs,
            dense_decomp_mib_s: mib / dense_decomp_secs,
            dense_savings_vs_4k_pct,
            verified_bit_exact: verified,
        });

        // For Large Folios (16 KiB, 64 KiB), also evaluate Sub-Page Entropy-Gated compression.
        if folio_size > 4096 {
            let mut gated_folios: Vec<CompressedFolio> = Vec::with_capacity(count);
            let mut g_lz4_stored = 0usize;
            let mut bypassed_4k = 0usize;

            let t_g_lz4_c = Instant::now();
            for i in 0..count {
                let chunk = &buffer[i * folio_size..(i + 1) * folio_size];
                let cf = compress_folio_gated(chunk, FolioTier::Tier1Lz4)?;
                g_lz4_stored += cf.stored_bytes();
                bypassed_4k += cf.bypass_subpage_count();
                gated_folios.push(cf);
            }
            let g_lz4_comp_secs = t_g_lz4_c.elapsed().as_secs_f64().max(1e-9);

            let mut g_verified = true;
            let t_g_lz4_d = Instant::now();
            for (i, cf) in gated_folios.iter().enumerate() {
                let expected = &buffer[i * folio_size..(i + 1) * folio_size];
                cf.decompress(&mut scratch)?;
                if scratch.as_slice() != expected {
                    g_verified = false;
                }
            }
            let g_lz4_decomp_secs = t_g_lz4_d.elapsed().as_secs_f64().max(1e-9);

            let mut g_dense_stored = 0usize;
            let t_g_up = Instant::now();
            for cf in &mut gated_folios {
                let _ = cf.upgrade_to_dense();
                g_dense_stored += cf.stored_bytes();
            }
            let g_dense_comp_secs = g_lz4_comp_secs + t_g_up.elapsed().as_secs_f64().max(1e-9);

            let t_g_dense_d = Instant::now();
            for (i, cf) in gated_folios.iter().enumerate() {
                let expected = &buffer[i * folio_size..(i + 1) * folio_size];
                cf.decompress(&mut scratch)?;
                if scratch.as_slice() != expected {
                    g_verified = false;
                }
            }
            let g_dense_decomp_secs = t_g_dense_d.elapsed().as_secs_f64().max(1e-9);

            let g_savings_vs_4k_pct =
                (1.0 - (g_dense_stored as f64 / base_bytes.max(1) as f64)) * 100.0;

            rows.push(FolioBenchResult {
                profile,
                folio_kib: folio_size / 1024,
                strategy: "entropy-gated".to_string(),
                folio_count: count,
                bypassed_4k_pages: bypassed_4k,
                lz4_ratio: total_bytes as f64 / g_lz4_stored.max(1) as f64,
                lz4_comp_mib_s: mib / g_lz4_comp_secs,
                lz4_decomp_mib_s: mib / g_lz4_decomp_secs,
                dense_ratio: total_bytes as f64 / g_dense_stored.max(1) as f64,
                dense_comp_mib_s: mib / g_dense_comp_secs,
                dense_decomp_mib_s: mib / g_dense_decomp_secs,
                dense_savings_vs_4k_pct: g_savings_vs_4k_pct,
                verified_bit_exact: g_verified,
            });
        }
    }

    Ok(rows)
}

fn pipe_through_tool(bin: &str, args: &[&str], input: &[u8]) -> Result<(Vec<u8>, f64), String> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;

    let t0 = Instant::now();
    let reader_handle = thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });

    stdin.write_all(input).map_err(|e| e.to_string())?;
    drop(stdin);

    let out = reader_handle.join().map_err(|_| "reader thread panicked")?;
    let status = child.wait().map_err(|e| e.to_string())?;
    let secs = t0.elapsed().as_secs_f64();
    if !status.success() {
        return Err(format!("{bin} exited with {status}"));
    }
    Ok((out, secs))
}

fn zram_deltas(
    before: &SystemMemorySnapshot,
    after: &SystemMemorySnapshot,
) -> (i64, i64, i64, i64, f64, String) {
    let b = before.zram_devices.first();
    let a = after.zram_devices.first();
    match (b, a) {
        (Some(bz), Some(az)) => (
            az.orig_data_size as i64 - bz.orig_data_size as i64,
            az.compr_data_size as i64 - bz.compr_data_size as i64,
            az.mem_used_total as i64 - bz.mem_used_total as i64,
            az.huge_pages as i64 - bz.huge_pages as i64,
            az.compression_ratio(),
            az.active_algorithm.clone(),
        ),
        (_, Some(az)) => (
            az.orig_data_size as i64,
            az.compr_data_size as i64,
            az.mem_used_total as i64,
            az.huge_pages as i64,
            az.compression_ratio(),
            az.active_algorithm.clone(),
        ),
        _ => (0, 0, 0, 0, 0.0, "none".to_string()),
    }
}

fn fill_page(page: &mut [u8], page_idx: usize, profile: BenchProfile, rng: &mut XorShift64) {
    match profile {
        BenchProfile::Browser => fill_browser_page(page, page_idx, rng),
        BenchProfile::AiLocal => fill_ai_page(page, rng),
        BenchProfile::Mixed => match page_idx % 4 {
            0 | 1 => fill_browser_page(page, page_idx, rng),
            2 => fill_structured_code_page(page, page_idx),
            _ => fill_ai_page(page, rng),
        },
    }
}

fn fill_browser_page(page: &mut [u8], page_idx: usize, rng: &mut XorShift64) {
    // Realistic heterogeneous browser heap: structured JSON/DOM fragments + variable strings + pointers.
    // Avoids trivially repeating identical 100-byte loops so compression ratios match real desktop apps (~2.5-4.5:1).
    let words: [&[u8]; 16] = [
        b"\"class\":\"flex-col\",",
        b"\"node\":\"section\",",
        b"\"href\":\"https://github.com/omacom/omarchy\",",
        b"\"aria-label\":\"workspace-panel\",",
        b"\"style\":\"padding:8px;margin:4px;\",",
        b"\"dataset\":{\"state\":\"idle\",\"tab\":",
        b"\"text\":\"Memory tier compression telemetry\",",
        b"\"children\":[null,null],",
        b"\"transform\":\"translate3d(0,0,0)\",",
        b"\"fontFamily\":\"JetBrainsMono\",",
        b"\"background\":\"#1e1e2e\",",
        b"\"foreground\":\"#cdd6f4\",",
        b"\"scrollTop\":1042,",
        b"\"boundingRect\":{\"w\":1920,\"h\":1080},",
        b"\"listeners\":[\"click\",\"wheel\"],",
        b"\"cacheKey\":\"sha256:",
    ];
    let mut pos = 0;
    let mut seq = page_idx as u64 ^ 0x9E37_79B9_7F4A_7C15;
    while pos < page.len() {
        seq = seq.wrapping_mul(6364136223846793005).wrapping_add(1);
        let w = words[(seq >> 60) as usize & 15];
        let take = w.len().min(page.len() - pos);
        page[pos..pos + take].copy_from_slice(&w[..take]);
        pos += take;
        if pos + 16 <= page.len() {
            let v = rng.next();
            let hex = format!("{:016x}", v);
            page[pos..pos + 16].copy_from_slice(hex.as_bytes());
            pos += 16;
        }
    }
}

fn fill_structured_code_page(page: &mut [u8], page_idx: usize) {
    for (i, chunk) in page.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        if i % 3 == 0 {
            let val = ((page_idx as u64) << 16) | (i as u64);
            chunk.copy_from_slice(&val.to_le_bytes());
        } else {
            chunk.fill(0);
        }
    }
}

fn fill_ai_page(page: &mut [u8], rng: &mut XorShift64) {
    page[..128].fill(0x20);
    for chunk in page[128..].as_chunks_mut::<8>().0 {
        chunk.copy_from_slice(&rng.next().to_le_bytes());
    }
}

fn sample_entropy(buf: &[u8], num_pages: usize) -> f64 {
    let mut counts = [0u64; 256];
    let step = (num_pages / 64).max(1);
    let mut total = 0u64;
    let mut p = 0;
    while p < num_pages {
        let start = p * PAGE_SIZE;
        for &b in &buf[start..start + PAGE_SIZE] {
            counts[b as usize] += 1;
            total += 1;
        }
        p += step;
    }
    if total == 0 {
        return 0.0;
    }
    let tf = total as f64;
    let mut h = 0.0;
    for c in counts {
        if c > 0 {
            let prob = c as f64 / tf;
            h -= prob * prob.log2();
        }
    }
    h
}

fn percentiles(samples: &mut [f64]) -> (f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let at = |pct: f64| -> f64 {
        let idx = (((samples.len() - 1) as f64) * pct).round() as usize;
        samples[idx.min(samples.len() - 1)]
    };
    (at(0.50), at(0.95), at(0.99))
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_profile_has_much_lower_entropy_than_ai_profile() {
        let mut rng = XorShift64::new(42);
        let mut b_buf = vec![0u8; 16 * PAGE_SIZE];
        let mut a_buf = vec![0u8; 16 * PAGE_SIZE];
        for i in 0..16 {
            fill_page(
                &mut b_buf[i * PAGE_SIZE..(i + 1) * PAGE_SIZE],
                i,
                BenchProfile::Browser,
                &mut rng,
            );
            fill_page(
                &mut a_buf[i * PAGE_SIZE..(i + 1) * PAGE_SIZE],
                i,
                BenchProfile::AiLocal,
                &mut rng,
            );
        }
        let h_browser = sample_entropy(&b_buf, 16);
        let h_ai = sample_entropy(&a_buf, 16);
        assert!(h_browser < 6.0, "browser entropy={h_browser}");
        assert!(h_ai > 7.5, "ai entropy={h_ai}");
    }
}
