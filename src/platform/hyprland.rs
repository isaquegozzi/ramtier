use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::parse_json;
use crate::model::{HyprWindow, HyprlandState};

/// Live event-driven Hyprland focus tracker connected to `.socket2.sock`.
/// Tracks exact per-PID last-focused timestamps so the daemon can distinguish
/// recently alt-tabbed windows from genuinely idle background scopes.
#[derive(Clone, Default)]
pub struct HyprlandFocusTracker {
    last_focused_by_pid: Arc<Mutex<HashMap<u32, Instant>>>,
    started_at: Option<Instant>,
}

impl HyprlandFocusTracker {
    pub fn spawn() -> Self {
        let tracker = Self {
            last_focused_by_pid: Arc::new(Mutex::new(HashMap::new())),
            started_at: Some(Instant::now()),
        };

        let map = Arc::clone(&tracker.last_focused_by_pid);
        thread::spawn(move || {
            loop {
                if let Some((req_sock, ev_sock)) = find_socket_paths() {
                    // Seed current active window on connect.
                    record_active_pid(&req_sock, &map);

                    if let Ok(stream) = UnixStream::connect(&ev_sock) {
                        let reader = BufReader::new(stream);
                        for line in reader.lines() {
                            let Ok(ev) = line else { break };
                            if ev.starts_with("activewindowv2>>")
                                || ev.starts_with("activewindow>>")
                                || ev.starts_with("workspacev2>>")
                                || ev.starts_with("focusedmon>>")
                            {
                                record_active_pid(&req_sock, &map);
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_secs(3));
            }
        });

        tracker
    }

    pub fn idle_secs_for_pids(&self, pids: &[u32], now: Instant) -> Option<u64> {
        let guard = self.last_focused_by_pid.lock().ok()?;
        let mut newest: Option<Instant> = None;
        for pid in pids {
            if let Some(&ts) = guard.get(pid) {
                newest = Some(match newest {
                    Some(cur) => cur.max(ts),
                    None => ts,
                });
            }
        }
        if let Some(ts) = newest {
            Some(now.saturating_duration_since(ts).as_secs())
        } else {
            // Never focused since daemon started: idle at least as long as tracker uptime.
            self.started_at
                .map(|s| now.saturating_duration_since(s).as_secs())
        }
    }
}

fn record_active_pid(req_sock: &PathBuf, map: &Arc<Mutex<HashMap<u32, Instant>>>) {
    if let Ok(raw) = ipc_request(req_sock, "j/activewindow")
        && let Ok(val) = parse_json(&raw)
        && let Some(pid) = val.get("pid").and_then(|v| v.as_i64())
        && pid > 0
        && let Ok(mut guard) = map.lock()
    {
        guard.insert(pid as u32, Instant::now());
    }
}

pub fn query_hyprland() -> Option<HyprlandState> {
    let (sock, _) = find_socket_paths()?;

    let mut state = HyprlandState::default();

    if let Ok(raw) = ipc_request(&sock, "j/activewindow")
        && let Ok(val) = parse_json(&raw)
    {
        if let Some(pid) = val.get("pid").and_then(|v| v.as_i64())
            && pid > 0
        {
            state.active_window_pid = Some(pid as u32);
        }
        state.active_window_class = val
            .get("class")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
    }

    if let Ok(raw) = ipc_request(&sock, "j/monitors")
        && let Ok(val) = parse_json(&raw)
        && let Some(monitors) = val.as_array()
    {
        let mut active_ws = HashSet::new();
        for m in monitors {
            if let Some(id) = m
                .get("activeWorkspace")
                .and_then(|w| w.get("id"))
                .and_then(|v| v.as_i64())
            {
                active_ws.insert(id);
            }
        }
        state.active_workspace_ids = active_ws;
    }

    if let Ok(raw) = ipc_request(&sock, "j/clients")
        && let Ok(val) = parse_json(&raw)
        && let Some(clients) = val.as_array()
    {
        for c in clients {
            let pid = c.get("pid").and_then(|v| v.as_i64()).unwrap_or(0);
            if pid <= 0 {
                continue;
            }
            let class = c
                .get("class")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let workspace_id = c
                .get("workspace")
                .and_then(|w| w.get("id"))
                .and_then(|v| v.as_i64())
                .unwrap_or(-1);
            let hidden = c.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
            let focus_history_id = c
                .get("focusHistoryID")
                .and_then(|v| v.as_i64())
                .unwrap_or(i64::MAX);
            state.windows.push(HyprWindow {
                pid: pid as u32,
                class,
                workspace_id,
                hidden,
                focus_history_id,
            });
        }
    }

    Some(state)
}

fn find_socket_paths() -> Option<(PathBuf, PathBuf)> {
    if let Ok(sig) = env::var("HYPRLAND_INSTANCE_SIGNATURE")
        && !sig.is_empty()
    {
        if let Ok(runtime) = env::var("XDG_RUNTIME_DIR") {
            let dir = PathBuf::from(runtime).join("hypr").join(&sig);
            let s1 = dir.join(".socket.sock");
            if s1.exists() {
                return Some((s1, dir.join(".socket2.sock")));
            }
        }
        let dir = PathBuf::from("/tmp/hypr").join(&sig);
        let s1 = dir.join(".socket.sock");
        if s1.exists() {
            return Some((s1, dir.join(".socket2.sock")));
        }
    }

    // Fallback for root/systemd daemon: scan /run/user/*/hypr/*/.socket.sock
    let entries = fs::read_dir("/run/user").ok()?;
    for uid_entry in entries.flatten() {
        let hypr_dir = uid_entry.path().join("hypr");
        let Ok(instances) = fs::read_dir(hypr_dir) else {
            continue;
        };
        for inst in instances.flatten() {
            let dir = inst.path();
            let s1 = dir.join(".socket.sock");
            if s1.exists() {
                return Some((s1, dir.join(".socket2.sock")));
            }
        }
    }
    None
}

fn ipc_request(sock: &PathBuf, cmd: &str) -> Result<String, String> {
    let mut stream = UnixStream::connect(sock).map_err(|e| e.to_string())?;
    let timeout = Some(Duration::from_millis(300));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    stream
        .write_all(cmd.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}
