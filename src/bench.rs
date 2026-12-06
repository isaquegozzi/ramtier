use std::hint::black_box;
use std::time::Instant;

use crate::model::SystemMemorySnapshot;
use crate::platform::MemoryPlatform;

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
}

#[derive(Debug, Clone)]
pub struct BenchResult {
    pub profile: BenchProfile,
    pub size_mb: usize,
    pub rounds: usize,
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
    pub zram_huge_pages_delta: i64,
    pub zram_ratio_after: f64,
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

    // 1. Allocate & populate realistic pages.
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

    // Sample Shannon entropy on a deterministic subset of pages so users see compressibility.
    let est_entropy_bits_per_byte = sample_entropy(&buffer, num_pages);

    // 2. Sequential 256-page (1 MiB) stride touch latency across rounds.
    let chunk_pages = 256usize;
    let mut seq_lat_us = Vec::new();
    let mut rand_lat_us = Vec::new();
    let mut checksum = 0u64;

    for r in 0..cfg.rounds.max(1) {
        // Sequential pass (simulates switching back to a cold tab / scanning a working set).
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

        // Random batch-of-64 page touches (simulates interactive pointer-chasing / UI wakeups).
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

    let after = platform.snapshot()?;
    drop(buffer);

    let (seq_p50_us, seq_p95_us, seq_p99_us) = percentiles(&mut seq_lat_us);
    let (rand_p50_us, rand_p95_us, rand_p99_us) = percentiles(&mut rand_lat_us);

    let (zram_orig_delta, zram_compr_delta, zram_huge_delta, zram_ratio_after, active_zram_alg) =
        zram_deltas(&before, &after);

    Ok(BenchResult {
        profile: cfg.profile,
        size_mb: cfg.size_mb,
        rounds: cfg.rounds.max(1),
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
        zram_huge_pages_delta: zram_huge_delta,
        zram_ratio_after,
    })
}

fn zram_deltas(
    before: &SystemMemorySnapshot,
    after: &SystemMemorySnapshot,
) -> (i64, i64, i64, f64, String) {
    let b = before.zram_devices.first();
    let a = after.zram_devices.first();
    match (b, a) {
        (Some(bz), Some(az)) => (
            az.orig_data_size as i64 - bz.orig_data_size as i64,
            az.compr_data_size as i64 - bz.compr_data_size as i64,
            az.huge_pages as i64 - bz.huge_pages as i64,
            az.compression_ratio(),
            az.active_algorithm.clone(),
        ),
        (_, Some(az)) => (
            az.orig_data_size as i64,
            az.compr_data_size as i64,
            az.huge_pages as i64,
            az.compression_ratio(),
            az.active_algorithm.clone(),
        ),
        _ => (0, 0, 0, 0.0, "none".to_string()),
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
    let template = b"{\"node\":\"div\",\"class\":\"flex items-center gap-2\",\"tab\":0000,\"text\":\"Omarchy browser DOM state cache entry\"}\n";
    let mut pos = 0;
    while pos < page.len() {
        let take = template.len().min(page.len() - pos);
        page[pos..pos + take].copy_from_slice(&template[..take]);
        pos += take;
    }
    // Sprinkle small per-page dynamic state (IDs / pointers) so pages aren't identical.
    let id_bytes = (page_idx as u64 ^ rng.next()).to_le_bytes();
    for (i, b) in id_bytes.iter().enumerate() {
        page[(i * 97) % PAGE_SIZE] = *b;
    }
}

fn fill_structured_code_page(page: &mut [u8], page_idx: usize) {
    // Sparse pointer/struct table with lots of zero bytes (typical compiler/IDE AST heap).
    for (i, chunk) in page.chunks_exact_mut(8).enumerate() {
        if i % 3 == 0 {
            let val = ((page_idx as u64) << 16) | (i as u64);
            chunk.copy_from_slice(&val.to_le_bytes());
        } else {
            chunk.fill(0);
        }
    }
}

fn fill_ai_page(page: &mut [u8], rng: &mut XorShift64) {
    // High-entropy quantized weight / media buffer with small structured 128-byte header.
    page[..128].fill(0x20);
    for chunk in page[128..].chunks_exact_mut(8) {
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
        assert!(h_browser < 5.5, "browser entropy={h_browser}");
        assert!(h_ai > 7.5, "ai entropy={h_ai}");
    }
}
