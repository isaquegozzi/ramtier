#[cfg_attr(target_os = "freebsd", allow(dead_code))]
pub mod compositor;
pub mod freebsd;
#[cfg_attr(target_os = "freebsd", allow(dead_code))]
pub mod hyprland;
#[cfg_attr(target_os = "freebsd", allow(dead_code))]
pub mod linux;
pub mod redox;

use crate::model::{ActionOutcome, SystemMemorySnapshot, TierAction};

/// Platform abstraction decoupling tiered memory policies from OS internals.
/// Linux and FreeBSD telemetry backends are natively compiled per target OS;
/// Redox OS ships its `#![no_std]` `memcomp:` scheme crate in `crates/ramtier-redox`.
pub trait MemoryPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String>;
    fn apply(&self, action: &TierAction, dry_run: bool) -> ActionOutcome;
}

/// Construct the native host telemetry/control platform for the compiled target OS.
pub fn host_platform() -> Box<dyn MemoryPlatform> {
    #[cfg(target_os = "freebsd")]
    {
        Box::new(freebsd::FreeBsdPlatform)
    }
    #[cfg(not(target_os = "freebsd"))]
    {
        Box::new(linux::LinuxPlatform::new())
    }
}

/// Construct the continuous daemon platform (with event-driven compositor tracking on Linux).
pub fn host_daemon_platform() -> Box<dyn MemoryPlatform> {
    #[cfg(target_os = "freebsd")]
    {
        Box::new(freebsd::FreeBsdPlatform)
    }
    #[cfg(not(target_os = "freebsd"))]
    {
        Box::new(linux::LinuxPlatform::with_hyprland_events())
    }
}
