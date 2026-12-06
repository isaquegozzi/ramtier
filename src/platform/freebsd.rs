//! FreeBSD telemetry backend & cross-platform parsers.
//!
//! FreeBSD does not yet ship a native in-RAM compressed swap subsystem (zram/zswap equivalent)
//! in base. These parsers enable `ramtier audit` natively on FreeBSD via `sysctl` and `swapinfo`
//! while surfacing concrete metrics for future compressed `md(4)` / VM-compressor work.

use crate::model::{SwapEntry, SystemMemorySnapshot};

/// Parse `sysctl` key=value output (`vm.stats.vm.*`, `hw.pagesize`, `hw.ncpu`, `kern.osrelease`, `vm.loadavg`).
#[cfg_attr(not(any(target_os = "freebsd", test)), allow(dead_code))]
pub fn parse_freebsd_sysctl_kv(output: &str, snap: &mut SystemMemorySnapshot) {
    let mut page_size = 4096u64;
    let mut v_page_count = 0u64;
    let mut v_free_count = 0u64;
    let mut v_inactive_count = 0u64;
    let mut v_active_count = 0u64;
    let mut v_laundry_count = 0u64;

    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "kern.osrelease" => snap.kernel_release = val.to_string(),
            "hw.pagesize" => page_size = val.parse().unwrap_or(4096),
            "hw.ncpu" => snap.cpu_count = val.parse().unwrap_or(1),
            "vm.stats.vm.v_page_count" => v_page_count = val.parse().unwrap_or(0),
            "vm.stats.vm.v_free_count" => v_free_count = val.parse().unwrap_or(0),
            "vm.stats.vm.v_inactive_count" => v_inactive_count = val.parse().unwrap_or(0),
            "vm.stats.vm.v_active_count" => v_active_count = val.parse().unwrap_or(0),
            "vm.stats.vm.v_laundry_count" => v_laundry_count = val.parse().unwrap_or(0),
            "vm.loadavg" => {
                // Format: `{ 0.42 0.31 0.25 }`
                let cleaned = val.trim_matches(|c| c == '{' || c == '}' || c == ' ');
                if let Some(first) = cleaned.split_whitespace().next() {
                    snap.loadavg_1m = first.parse().unwrap_or(0.0);
                }
            }
            _ => {}
        }
    }

    snap.os_name = "FreeBSD".to_string();
    snap.page_size = page_size;
    snap.mem_total = v_page_count.saturating_mul(page_size);
    snap.mem_free = v_free_count.saturating_mul(page_size);
    snap.mem_available = v_free_count
        .saturating_add(v_inactive_count)
        .saturating_mul(page_size);
    snap.active_anon = v_active_count.saturating_mul(page_size);
    snap.inactive_anon = v_inactive_count
        .saturating_add(v_laundry_count)
        .saturating_mul(page_size);
}

/// Parse FreeBSD `swapinfo -k` output into OS-agnostic `SwapEntry` rows.
#[cfg_attr(not(any(target_os = "freebsd", test)), allow(dead_code))]
pub fn parse_freebsd_swapinfo(output: &str) -> Vec<SwapEntry> {
    let mut swaps = Vec::new();
    for line in output.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || cols[0] == "Total" {
            continue;
        }
        let size_kib = cols[1].parse::<u64>().unwrap_or(0);
        let used_kib = cols[2].parse::<u64>().unwrap_or(0);
        swaps.push(SwapEntry {
            filename: cols[0].to_string(),
            kind: "partition".to_string(),
            size_bytes: size_kib.saturating_mul(1024),
            used_bytes: used_kib.saturating_mul(1024),
            priority: 0,
            is_zram: false,
        });
    }
    swaps
}

#[cfg(target_os = "freebsd")]
pub struct FreeBsdPlatform;

#[cfg(target_os = "freebsd")]
impl crate::platform::MemoryPlatform for FreeBsdPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String> {
        use std::process::Command;

        let out = Command::new("sysctl")
            .args([
                "kern.osrelease",
                "hw.pagesize",
                "hw.ncpu",
                "vm.loadavg",
                "vm.stats.vm.v_page_count",
                "vm.stats.vm.v_free_count",
                "vm.stats.vm.v_inactive_count",
                "vm.stats.vm.v_active_count",
                "vm.stats.vm.v_laundry_count",
            ])
            .output()
            .map_err(|e| format!("failed to run sysctl: {e}"))?;

        let mut snap = SystemMemorySnapshot::default();
        parse_freebsd_sysctl_kv(&String::from_utf8_lossy(&out.stdout), &mut snap);

        if let Ok(sw) = Command::new("swapinfo").arg("-k").output() {
            snap.swaps = parse_freebsd_swapinfo(&String::from_utf8_lossy(&sw.stdout));
            snap.swap_total = snap.swaps.iter().map(|s| s.size_bytes).sum();
            let used: u64 = snap.swaps.iter().map(|s| s.used_bytes).sum();
            snap.swap_free = snap.swap_total.saturating_sub(used);
        }
        Ok(snap)
    }

    fn apply(
        &self,
        action: &crate::model::TierAction,
        _dry_run: bool,
    ) -> crate::model::ActionOutcome {
        crate::model::ActionOutcome {
            action: action.clone(),
            applied: false,
            message: "FreeBSD native RAM compression backend not yet implemented (see docs/CROSS_OS_RFC.md)".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_freebsd_sysctl_and_swapinfo() {
        let sysctl_sample = "\
kern.osrelease: 14.2-RELEASE
hw.pagesize: 4096
hw.ncpu: 8
vm.loadavg: { 0.75 0.50 0.40 }
vm.stats.vm.v_page_count: 4194304
vm.stats.vm.v_free_count: 524288
vm.stats.vm.v_inactive_count: 1048576
vm.stats.vm.v_active_count: 2097152
vm.stats.vm.v_laundry_count: 1024
";
        let mut snap = SystemMemorySnapshot::default();
        parse_freebsd_sysctl_kv(sysctl_sample, &mut snap);
        assert_eq!(snap.os_name, "FreeBSD");
        assert_eq!(snap.kernel_release, "14.2-RELEASE");
        assert_eq!(snap.cpu_count, 8);
        assert_eq!(snap.mem_total, 16 * 1024 * 1024 * 1024);
        assert_eq!(snap.mem_available, 6 * 1024 * 1024 * 1024);
        assert!((snap.loadavg_1m - 0.75).abs() < 1e-6);

        let swap_sample = "\
Device          1K-blocks     Used    Avail Capacity
/dev/nvd0p3       8388608   131072  8257536     2%
Total             8388608   131072  8257536     2%
";
        let swaps = parse_freebsd_swapinfo(swap_sample);
        assert_eq!(swaps.len(), 1);
        assert_eq!(swaps[0].filename, "/dev/nvd0p3");
        assert_eq!(swaps[0].size_bytes, 8 * 1024 * 1024 * 1024);
        assert_eq!(swaps[0].used_bytes, 128 * 1024 * 1024);
    }
}
