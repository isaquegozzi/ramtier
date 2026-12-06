//! Multi-compositor focus provider for Linux desktops.
//!
//! Supports:
//! 1. Hyprland (Omarchy default) — `.socket.sock` + live `.socket2.sock` focus events
//! 2. Sway / i3 — native binary `i3-ipc` framing over `SWAYSOCK` / `I3SOCK`
//! 3. Niri — JSON-over-Unix-socket via `NIRI_SOCKET`
//! 4. Graceful fallback (`None`) on headless servers / GNOME / KDE (pure cgroup heuristics)

use std::collections::HashSet;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::json::{JsonValue, parse_json};
use crate::model::{HyprWindow, HyprlandState};
use crate::platform::hyprland::query_hyprland;

#[derive(Debug, Clone)]
pub struct CompositorQuery {
    pub name: String,
    pub state: HyprlandState,
}

pub fn query_compositor() -> Option<CompositorQuery> {
    if let Some(h) = query_hyprland() {
        return Some(CompositorQuery {
            name: "Hyprland".to_string(),
            state: h,
        });
    }
    if let Some(s) = query_sway_i3() {
        return Some(s);
    }
    if let Some(n) = query_niri() {
        return Some(n);
    }
    None
}

/// Native i3/Sway IPC (`i3-ipc` magic + u32 len + u32 type=4 GET_TREE).
fn query_sway_i3() -> Option<CompositorQuery> {
    let (name, sock_path) = if let Ok(p) = env::var("SWAYSOCK")
        && !p.is_empty()
    {
        ("Sway", p)
    } else if let Ok(p) = env::var("I3SOCK")
        && !p.is_empty()
    {
        ("i3", p)
    } else {
        return None;
    };

    let mut stream = UnixStream::connect(&sock_path).ok()?;
    let timeout = Some(Duration::from_millis(300));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);

    // Header: "i3-ipc" + payload_len(0) + msg_type(4 = GET_TREE)
    let mut header = [0u8; 14];
    header[..6].copy_from_slice(b"i3-ipc");
    header[6..10].copy_from_slice(&0u32.to_ne_bytes());
    header[10..14].copy_from_slice(&4u32.to_ne_bytes());
    stream.write_all(&header).ok()?;

    let mut resp_hdr = [0u8; 14];
    stream.read_exact(&mut resp_hdr).ok()?;
    if &resp_hdr[..6] != b"i3-ipc" {
        return None;
    }
    let payload_len = u32::from_ne_bytes(resp_hdr[6..10].try_into().ok()?) as usize;
    if payload_len == 0 || payload_len > 4 * 1024 * 1024 {
        return None;
    }
    let mut payload = vec![0u8; payload_len];
    stream.read_exact(&mut payload).ok()?;
    let text = String::from_utf8(payload).ok()?;
    let root = parse_json(&text).ok()?;

    let mut state = HyprlandState::default();
    walk_sway_tree(&root, -1, false, &mut state);
    Some(CompositorQuery {
        name: name.to_string(),
        state,
    })
}

fn walk_sway_tree(node: &JsonValue, ws_id: i64, ws_visible: bool, out: &mut HyprlandState) {
    let node_type = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let cur_ws = if node_type == "workspace" {
        node.get("num")
            .and_then(|v| v.as_i64())
            .or_else(|| node.get("id").and_then(|v| v.as_i64()))
            .unwrap_or(ws_id)
    } else {
        ws_id
    };
    let cur_vis = if node_type == "workspace" {
        let vis = node
            .get("visible")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if vis {
            out.active_workspace_ids.insert(cur_ws);
        }
        vis
    } else {
        ws_visible
    };

    if let Some(pid) = node.get("pid").and_then(|v| v.as_i64())
        && pid > 0
    {
        let focused = node
            .get("focused")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let class = node
            .get("app_id")
            .and_then(|v| v.as_str())
            .or_else(|| {
                node.get("window_properties")
                    .and_then(|wp| wp.get("class"))
                    .and_then(|v| v.as_str())
            })
            .unwrap_or("")
            .to_string();
        if focused {
            out.active_window_pid = Some(pid as u32);
            if !class.is_empty() {
                out.active_window_class = Some(class.clone());
            }
        }
        out.windows.push(HyprWindow {
            pid: pid as u32,
            class,
            workspace_id: cur_ws,
            hidden: !cur_vis,
            focus_history_id: if focused { 0 } else { 10 },
        });
    }

    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(|v| v.as_array()) {
            for child in children {
                walk_sway_tree(child, cur_ws, cur_vis, out);
            }
        }
    }
}

/// Native Niri IPC (`NIRI_SOCKET`, newline-delimited JSON `"Windows"\n`).
fn query_niri() -> Option<CompositorQuery> {
    let sock_path = env::var("NIRI_SOCKET").ok().filter(|s| !s.is_empty())?;
    let mut stream = UnixStream::connect(&sock_path).ok()?;
    let timeout = Some(Duration::from_millis(300));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    stream.write_all(b"\"Windows\"\n").ok()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let val = parse_json(line.trim()).ok()?;
    let wins = val
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(|w| w.as_array())?;

    let mut state = HyprlandState::default();
    let mut active_ws = HashSet::new();
    for w in wins {
        let pid = w.get("pid").and_then(|v| v.as_i64()).unwrap_or(0);
        if pid <= 0 {
            continue;
        }
        let focused = w
            .get("is_focused")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ws_id = w.get("workspace_id").and_then(|v| v.as_i64()).unwrap_or(-1);
        let class = w
            .get("app_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if focused {
            state.active_window_pid = Some(pid as u32);
            if !class.is_empty() {
                state.active_window_class = Some(class.clone());
            }
            if ws_id >= 0 {
                active_ws.insert(ws_id);
            }
        }
        state.windows.push(HyprWindow {
            pid: pid as u32,
            class,
            workspace_id: ws_id,
            hidden: false,
            focus_history_id: if focused { 0 } else { 10 },
        });
    }
    state.active_workspace_ids = active_ws;
    Some(CompositorQuery {
        name: "Niri".to_string(),
        state,
    })
}
