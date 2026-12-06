pub mod compositor;
pub mod freebsd;
pub mod hyprland;
pub mod linux;
pub mod redox;

use crate::model::{ActionOutcome, SystemMemorySnapshot, TierAction};

/// Platform abstraction decoupling tiered memory policies from OS internals.
/// Linux is fully implemented; FreeBSD and Redox OS backends provide the cross-OS foundation.
pub trait MemoryPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String>;
    fn apply(&self, action: &TierAction, dry_run: bool) -> ActionOutcome;
}
