use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use crate::json::parse_json;
use crate::model::{HyprWindow, HyprlandState};

pub fn query_hyprland() -> Option<HyprlandState> {
    let sock = find_socket_path()?;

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

fn find_socket_path() -> Option<PathBuf> {
    if let Ok(sig) = env::var("HYPRLAND_INSTANCE_SIGNATURE")
        && !sig.is_empty()
    {
        if let Ok(runtime) = env::var("XDG_RUNTIME_DIR") {
            let p = PathBuf::from(runtime)
                .join("hypr")
                .join(&sig)
                .join(".socket.sock");
            if p.exists() {
                return Some(p);
            }
        }
        let fallback = PathBuf::from("/tmp/hypr").join(&sig).join(".socket.sock");
        if fallback.exists() {
            return Some(fallback);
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
            let sock = inst.path().join(".socket.sock");
            if sock.exists() {
                return Some(sock);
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
