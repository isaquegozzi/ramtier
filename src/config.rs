use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::policy::PolicyConfig;

const MIB: u64 = 1024 * 1024;

/// Latency-critical audio, compositor, shell, and desktop infrastructure scopes that
/// must never be proactively reclaimed.
pub const DEFAULT_EXCLUDED_SUBSTRINGS: &[&str] = &[
    "hyprland",
    "sway",
    "niri",
    "kwin",
    "gnome-shell",
    "waybar",
    "omarchy-shell",
    "quickshell",
    "pipewire",
    "wireplumber",
    "pulseaudio",
    "jackd",
    "systemd-oomd",
    "dbus",
    "xdg-desktop-portal",
    "polkit",
    "fcitx5",
    "sunshine",
];

pub fn default_config_paths() -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/etc/ramtier.conf")];
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        paths.push(PathBuf::from(xdg).join("ramtier").join("config.conf"));
    } else if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        paths.push(
            PathBuf::from(home)
                .join(".config")
                .join("ramtier")
                .join("config.conf"),
        );
    }
    paths
}

pub fn default_learned_state_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("ramtier").join("learned.tsv"));
    }
    let home = env::var("HOME").ok().filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("ramtier")
            .join("learned.tsv"),
    )
}

/// Load `PolicyConfig` merging `/etc/ramtier.conf` then `~/.config/ramtier/config.conf`.
pub fn load_policy_config() -> PolicyConfig {
    let mut cfg = PolicyConfig::default();
    for path in default_config_paths() {
        if let Ok(content) = fs::read_to_string(&path) {
            apply_config_str(&mut cfg, &content);
        }
    }
    cfg
}

pub fn load_policy_config_from(path: &Path) -> Result<PolicyConfig, String> {
    let mut cfg = PolicyConfig::default();
    let content = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    apply_config_str(&mut cfg, &content);
    Ok(cfg)
}

pub fn apply_config_str(cfg: &mut PolicyConfig, content: &str) {
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "mem_used_trigger_pct" => {
                if let Ok(n) = val.parse::<f64>() {
                    cfg.mem_used_trigger_pct = n.clamp(20.0, 98.0);
                }
            }
            "psi_some_trigger" => {
                if let Ok(n) = val.parse::<f64>() {
                    cfg.psi_some_trigger = n.clamp(0.5, 40.0);
                }
            }
            "psi_some_abort" => {
                if let Ok(n) = val.parse::<f64>() {
                    cfg.psi_some_abort = n.clamp(10.0, 95.0);
                }
            }
            "min_scope_anon_mib" => {
                if let Ok(n) = val.parse::<u64>() {
                    cfg.min_scope_anon_bytes = n.max(16) * MIB;
                }
            }
            "min_idle_secs" => {
                if let Ok(n) = val.parse::<u64>() {
                    cfg.min_idle_secs = n;
                }
            }
            "reclaim_fraction" => {
                if let Ok(n) = val.parse::<f64>() {
                    cfg.reclaim_fraction = n.clamp(0.05, 0.50);
                }
            }
            "max_reclaim_per_step_mib" => {
                if let Ok(n) = val.parse::<u64>() {
                    cfg.max_reclaim_per_step_bytes = n.clamp(8, 512) * MIB;
                }
            }
            "max_scopes_per_tick" => {
                if let Ok(n) = val.parse::<usize>() {
                    cfg.max_scopes_per_tick = n.clamp(1, 16);
                }
            }
            "reclaim_cooldown_secs" => {
                if let Ok(n) = val.parse::<u64>() {
                    cfg.reclaim_cooldown = Duration::from_secs(n.max(10));
                }
            }
            "zram_idle_age_secs" => {
                if let Ok(n) = val.parse::<u64>() {
                    cfg.zram_idle_age_secs = n.max(30);
                }
            }
            "zram_compact_frag_pct" => {
                if let Ok(n) = val.parse::<f64>() {
                    cfg.zram_compact_frag_pct = n.clamp(2.0, 40.0);
                }
            }
            "user_only" => {
                cfg.user_only = matches!(val.to_ascii_lowercase().as_str(), "true" | "1" | "yes");
            }
            "exclude_scopes" => {
                for item in val.split(',') {
                    let s = item.trim().to_ascii_lowercase();
                    if !s.is_empty() && !cfg.excluded_substrings.contains(&s) {
                        cfg.excluded_substrings.push(s);
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn sample_config_text() -> &'static str {
    "# ramtier configuration (~/.config/ramtier/config.conf or /etc/ramtier.conf)\n\
     # CLI flags always override values set here.\n\n\
     mem_used_trigger_pct = 70\n\
     psi_some_trigger = 5.0\n\
     psi_some_abort = 45.0\n\
     min_scope_anon_mib = 128\n\
     min_idle_secs = 120\n\
     reclaim_fraction = 0.15\n\
     max_reclaim_per_step_mib = 64\n\
     max_scopes_per_tick = 3\n\
     reclaim_cooldown_secs = 180\n\
     zram_idle_age_secs = 300\n\
     zram_compact_frag_pct = 8.0\n\
     user_only = true\n\n\
     # Additional comma-separated scope name substrings to never reclaim\n\
     # (pipewire, wireplumber, hyprland, sway, niri, omarchy-shell, dbus, etc. are excluded by default)\n\
     exclude_scopes = obs,reaper,ardour\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_value_config_and_appends_exclusions() {
        let mut cfg = PolicyConfig::default();
        apply_config_str(
            &mut cfg,
            "# comment\nmem_used_trigger_pct = 62.5\nmin_idle_secs = 240\nuser_only = true\nexclude_scopes = obs, daw\n",
        );
        assert!((cfg.mem_used_trigger_pct - 62.5).abs() < 1e-6);
        assert_eq!(cfg.min_idle_secs, 240);
        assert!(cfg.user_only);
        assert!(cfg.excluded_substrings.iter().any(|s| s == "obs"));
        assert!(cfg.excluded_substrings.iter().any(|s| s == "pipewire"));
    }
}
