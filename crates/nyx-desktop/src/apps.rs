//! Hermes #1 and #5 OS routes for path A: open an app, focus a window, list
//! windows, and the trash / Recycle Bin (Spike-1b).
//!
//! Linux: `gtk-launch` (then `gio launch`) for a desktop id, EWMH over the
//! existing X11 connection for focus and the window list, and a one-shot KWin
//! script on KDE Wayland. Windows: `ShellExecuteW` plus `SetForegroundWindow`,
//! and `SHFileOperationW` with undo for the Recycle Bin. No UIA (D3).
//! Window geometry (card 12): X11 `GetGeometry` and `_NET_MOVERESIZE_WINDOW`,
//! a one-shot KWin script to set it on KDE Wayland (reading needs X11), and
//! `GetWindowRect` / `SetWindowPos` on Windows.
//! The harness gate runs before any of these (`harness_gate::precheck`).

#[cfg(not(any(target_os = "linux", windows)))]
use std::path::PathBuf;

use nyx_core::desktop_mcp::DesktopWindows;
#[cfg(not(any(target_os = "linux", windows)))]
use nyx_core::desktop_mcp::{WindowGeom, WindowPrint, APPS_MSG, GEOMETRY_MSG, TRASH_MSG};
#[cfg(any(target_os = "linux", windows))]
use nyx_core::desktop_mcp::{WindowPrint, WindowRow};

/// First window (in list order) whose title holds `want`, any case.
#[cfg(any(target_os = "linux", windows, test))]
pub(crate) fn pick_title<'a>(
    titles: impl IntoIterator<Item = &'a str>,
    want: &str,
) -> Option<&'a str> {
    let want = want.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    titles
        .into_iter()
        .find(|t| t.to_lowercase().contains(&want))
}

/// Did `open_app` or `focus_window` change the desktop? A new window, a gone
/// one, or a different focused window counts.
pub(crate) fn windows_changed(before: &DesktopWindows, after: &DesktopWindows) -> bool {
    let mut a = before.titles.clone();
    let mut b = after.titles.clone();
    a.sort();
    b.sort();
    a != b || before.active != after.active
}

#[cfg(target_os = "linux")]
pub(crate) use linux::{
    focus_window, list_windows, open_app, set_window_geometry, trash, window_geometry, window_print,
};
#[cfg(windows)]
pub(crate) use win::{
    focus_window, list_windows, no_recycle_bin, open_app, set_window_geometry, trash,
    window_geometry, window_print,
};

/// `\\?\Volume{GUID}\` → `{GUID}`, the volume's key under Explorer's
/// `BitBucket\Volume`.
#[cfg(any(windows, test))]
pub(crate) fn volume_guid(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(r"\\?\Volume")?;
    let guid = rest.strip_suffix('\\').unwrap_or(rest);
    (guid.starts_with('{') && guid.ends_with('}') && guid.len() == 38).then_some(guid)
}

/// A fixed volume's Recycle Bin is off when the shell can't query it, a
/// policy in any hive turns recycling off (`NoRecycleFiles`; a user `0`
/// doesn't hide a machine `1`), or the volume is set to delete right away
/// (`NukeOnDelete`).
#[cfg(any(windows, test))]
pub(crate) fn recycle_bin_off(policies: &[Option<u32>], nuke: Option<u32>, query_ok: bool) -> bool {
    !query_ok || policies.iter().flatten().any(|&v| v != 0) || nuke.is_some_and(|v| v != 0)
}

/// Outside Windows a trash move with no trash fails instead of deleting.
#[cfg(not(windows))]
pub(crate) fn no_recycle_bin(_path: &std::path::Path) -> bool {
    false
}

/// Windows `SHFileOperationW` wants backslashes. Chat and Pulse often emit
/// forward-slash paths (`C:/Users/...`); normalize before the Recycle Bin call.
pub(crate) fn win_trash_path(path: &std::path::Path) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive && raw.contains('/') {
        std::path::PathBuf::from(raw.replace('/', "\\"))
    } else {
        path.to_path_buf()
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn open_app(_app: &str) -> Result<(), String> {
    Err(APPS_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn focus_window(_title: &str) -> Result<String, String> {
    Err(APPS_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn list_windows() -> Result<DesktopWindows, String> {
    Err(APPS_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn window_print() -> Result<WindowPrint, String> {
    Err(APPS_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn trash(_paths: &[PathBuf]) -> Result<(), String> {
    Err(TRASH_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn window_geometry(_title: &str) -> Result<WindowGeom, String> {
    Err(GEOMETRY_MSG.into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn set_window_geometry(_title: &str, _geom: &WindowGeom) -> Result<String, String> {
    Err(GEOMETRY_MSG.into())
}

/// The KWin script body that moves and resizes the first window whose
/// caption holds `title` (any case).
#[cfg(target_os = "linux")]
pub(crate) fn kwin_geometry_script(
    title: &str,
    g: &nyx_core::desktop_mcp::WindowGeom,
) -> Result<String, String> {
    let want = serde_json::to_string(&title.to_lowercase()).map_err(|e| e.to_string())?;
    Ok(format!(
        "const want = {want};\n\
         let found = false;\n\
         const list = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
         for (const w of list) {{\n\
           if ((w.caption || \"\").toLowerCase().includes(want)) {{\n\
             w.frameGeometry = {{ x: {}, y: {}, width: {}, height: {} }};\n\
             found = true;\n\
             break;\n\
           }}\n\
         }}\n",
        g.x, g.y, g.width, g.height
    ))
}

/// The D-Bus interface a KWin script answers on.
#[cfg(target_os = "linux")]
const KWIN_REPLY_IFACE: &str = "org.grokhub.KWinReply";

/// The last line of a KWin script: send `found` back to `service` (this
/// connection's unique name).
#[cfg(target_os = "linux")]
fn kwin_reply_line(service: &str) -> String {
    let service = serde_json::to_string(service).unwrap_or_default();
    format!("callDBus({service}, \"/grokhub/kwin\", \"{KWIN_REPLY_IFACE}\", \"done\", found);\n")
}

/// The KWin script that lists the windows for [`parse_kwin_windows`].
#[cfg(target_os = "linux")]
fn kwin_windows_script(service: &str) -> String {
    let service = serde_json::to_string(service).unwrap_or_default();
    format!(
        "const list = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
         const act = (\"activeWindow\" in workspace ? workspace.activeWindow : workspace.activeClient) || null;\n\
         const titles = list.filter(w => w.normalWindow).map(w => w.caption || \"\");\n\
         const active = act ? ((act.resourceClass || \"\") + \" \" + (act.caption || \"\")).trim() : \"\";\n\
         callDBus({service}, \"/grokhub/kwin\", \"{KWIN_REPLY_IFACE}\", \"windows\", JSON.stringify({{ titles, active }}));\n"
    )
}

/// The window list a KWin script sent back.
#[cfg(target_os = "linux")]
fn parse_kwin_windows(json: &str) -> Option<DesktopWindows> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let titles = v["titles"]
        .as_array()?
        .iter()
        .filter_map(|t| t.as_str())
        .map(str::to_string)
        .collect();
    Some(DesktopWindows {
        titles,
        active: v["active"].as_str()?.to_string(),
    })
}

/// The KWin script that lists visible windows with geometry and stacking.
#[cfg(target_os = "linux")]
fn kwin_print_script(service: &str) -> String {
    let service = serde_json::to_string(service).unwrap_or_default();
    format!(
        "const list = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
         const act = (\"activeWindow\" in workspace ? workspace.activeWindow : workspace.activeClient) || null;\n\
         const windows = [];\n\
         for (let i = 0; i < list.length; i++) {{\n\
           const w = list[i];\n\
           if (!w.normalWindow || w.minimized) continue;\n\
           const g = w.frameGeometry || w.geometry || {{}};\n\
           windows.push({{\n\
             id: String(w.internalId || w.windowId || i),\n\
             title: w.caption || \"\",\n\
             class: w.resourceClass || \"\",\n\
             x: g.x || 0, y: g.y || 0, width: g.width || 0, height: g.height || 0,\n\
             z: (w.stackingOrder !== undefined ? w.stackingOrder : i)\n\
           }});\n\
         }}\n\
         const focused = act ? ((act.resourceClass || \"\") + \" \" + (act.caption || \"\")).trim() : \"\";\n\
         callDBus({service}, \"/grokhub/kwin\", \"{KWIN_REPLY_IFACE}\", \"print\", JSON.stringify({{ focused, windows }}));\n"
    )
}

#[cfg(target_os = "linux")]
fn parse_kwin_print(json: &str) -> Option<WindowPrint> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let windows = v["windows"]
        .as_array()?
        .iter()
        .map(|w| WindowRow {
            id: w["id"].as_str().unwrap_or("").to_string(),
            title: w["title"].as_str().unwrap_or("").to_string(),
            class: w["class"].as_str().unwrap_or("").to_string(),
            x: w["x"].as_i64().unwrap_or(0) as i32,
            y: w["y"].as_i64().unwrap_or(0) as i32,
            width: w["width"].as_u64().unwrap_or(0) as u32,
            height: w["height"].as_u64().unwrap_or(0) as u32,
            z: w["z"].as_i64().unwrap_or(0) as i32,
        })
        .collect();
    Some(WindowPrint {
        focused: v["focused"].as_str()?.to_string(),
        windows,
    })
}

/// What a KWin script's answer means. No answer (a KWin that never called
/// back) keeps the old behavior: the script ran, so it is taken as done.
#[cfg(target_os = "linux")]
fn kwin_outcome(found: Option<bool>, title: &str) -> Result<(), String> {
    match found {
        Some(false) => Err(format!("No window title has \"{title}\" in it.")),
        Some(true) | None => Ok(()),
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use nyx_core::desktop_mcp::{
        DesktopWindows, WindowGeom, WindowPrint, WindowRow, APPS_MSG, GEOMETRY_MSG, TRASH_MSG,
    };
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
    };
    use x11rb::rust_connection::RustConnection;

    const LAUNCH_WAIT: Duration = Duration::from_secs(5);

    fn x11_session() -> bool {
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let session = std::env::var("XDG_SESSION_TYPE").ok();
        !nyx_core::session_is_wayland(wayland.as_deref(), session.as_deref())
            && std::env::var_os("DISPLAY").is_some()
    }

    fn kde_wayland() -> bool {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        !x11_session() && nyx_core::desktop_mcp::current_desktop_is_kde(desktop.as_deref())
    }

    /// Run one launcher with no shell. `Ok(None)` when the program is missing.
    fn run(program: &str, args: &[&str]) -> Result<Option<()>, String> {
        let mut child = match nyx_core::proc_util::command(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{program}: {e}")),
        };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(Some(())),
                Ok(Some(_)) => {
                    let mut err = String::new();
                    if let Some(mut pipe) = child.stderr.take() {
                        let _ = std::io::Read::read_to_string(&mut pipe, &mut err);
                    }
                    let line = err.lines().next().unwrap_or("failed").trim().to_string();
                    return Err(format!("{program}: {line}"));
                }
                Ok(None) if start.elapsed() < LAUNCH_WAIT => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                // Still running: the launcher handed off and is waiting on the app.
                Ok(None) => return Ok(Some(())),
                Err(e) => return Err(format!("{program}: {e}")),
            }
        }
    }

    /// `{data dir}/applications/{id}.desktop` for each XDG data dir.
    pub(super) fn desktop_file(id: &str) -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local").join("share")));
        let dirs =
            std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        data_home
            .into_iter()
            .chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from))
            .map(|d| d.join("applications").join(format!("{id}.desktop")))
            .find(|p| p.is_file())
    }

    pub(crate) fn open_app(id: &str) -> Result<(), String> {
        if run("gtk-launch", &[id])?.is_some() {
            return Ok(());
        }
        let file = desktop_file(id).ok_or_else(|| format!("No app with the desktop id {id}."))?;
        let path = file.to_string_lossy().into_owned();
        match run("gio", &["launch", &path])? {
            Some(()) => Ok(()),
            None => Err("Install gtk-launch or gio to open apps.".into()),
        }
    }

    struct X11Windows {
        conn: RustConnection,
        root: Window,
        net_active: u32,
        rows: Vec<(Window, String, String)>,
        active: Window,
    }

    fn atom(conn: &RustConnection, name: &str) -> Result<u32, String> {
        Ok(conn
            .intern_atom(false, name.as_bytes())
            .map_err(|e| format!("X11: {e}"))?
            .reply()
            .map_err(|e| format!("X11: {e}"))?
            .atom)
    }

    fn prop_bytes(conn: &RustConnection, win: Window, prop: u32, ty: u32) -> Vec<u8> {
        conn.get_property(false, win, prop, ty, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default()
    }

    fn prop_windows(conn: &RustConnection, win: Window, prop: u32) -> Vec<Window> {
        conn.get_property(false, win, prop, AtomEnum::WINDOW, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn x11_windows() -> Result<X11Windows, String> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| format!("X11: {e}"))?;
        let root = conn.setup().roots[screen].root;
        let client_list = atom(&conn, "_NET_CLIENT_LIST")?;
        let net_active = atom(&conn, "_NET_ACTIVE_WINDOW")?;
        let net_name = atom(&conn, "_NET_WM_NAME")?;
        let utf8 = atom(&conn, "UTF8_STRING")?;
        let mut rows = Vec::new();
        for w in prop_windows(&conn, root, client_list) {
            let mut title =
                String::from_utf8_lossy(&prop_bytes(&conn, w, net_name, utf8)).into_owned();
            if title.is_empty() {
                title = String::from_utf8_lossy(&prop_bytes(
                    &conn,
                    w,
                    AtomEnum::WM_NAME.into(),
                    AtomEnum::STRING.into(),
                ))
                .into_owned();
            }
            let class = prop_bytes(&conn, w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into());
            let class = String::from_utf8_lossy(&class)
                .split('\0')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            rows.push((w, title, class));
        }
        let active = prop_windows(&conn, root, net_active)
            .first()
            .copied()
            .unwrap_or(0);
        Ok(X11Windows {
            conn,
            root,
            net_active,
            rows,
            active,
        })
    }

    fn as_list(x: &X11Windows) -> DesktopWindows {
        let active = x
            .rows
            .iter()
            .find(|(w, _, _)| *w == x.active)
            .map(|(_, t, c)| format!("{c} {t}").trim().to_string())
            .unwrap_or_default();
        DesktopWindows {
            titles: x.rows.iter().map(|(_, t, _)| t.clone()).collect(),
            active,
        }
    }

    pub(crate) fn list_windows() -> Result<DesktopWindows, String> {
        if kde_wayland() {
            return kwin_windows();
        }
        if !x11_session() {
            return Err(APPS_MSG.into());
        }
        x11_windows().map(|x| as_list(&x))
    }

    fn x11_rect(x: &X11Windows, win: Window) -> Option<(i32, i32, u32, u32)> {
        let geo = x.conn.get_geometry(win).ok()?.reply().ok()?;
        let at = x
            .conn
            .translate_coordinates(win, x.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some((
            i32::from(at.dst_x),
            i32::from(at.dst_y),
            geo.width.into(),
            geo.height.into(),
        ))
    }

    pub(crate) fn window_print() -> Result<WindowPrint, String> {
        if kde_wayland() {
            return kwin_print();
        }
        if !x11_session() {
            return Err(APPS_MSG.into());
        }
        let x = x11_windows()?;
        let stacking = atom(&x.conn, "_NET_CLIENT_LIST_STACKING")
            .ok()
            .map(|a| prop_windows(&x.conn, x.root, a))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| x.rows.iter().map(|(w, _, _)| *w).collect());
        let mut windows = Vec::new();
        for (z, win) in stacking.iter().enumerate() {
            let Some((_, title, class)) = x.rows.iter().find(|(w, _, _)| w == win) else {
                continue;
            };
            let (px, py, width, height) = x11_rect(&x, *win).unwrap_or((0, 0, 0, 0));
            windows.push(WindowRow {
                id: win.to_string(),
                title: title.clone(),
                class: class.clone(),
                x: px,
                y: py,
                width,
                height,
                z: z as i32,
            });
        }
        Ok(WindowPrint {
            focused: as_list(&x).active,
            windows,
        })
    }

    pub(crate) fn focus_window(title: &str) -> Result<String, String> {
        if kde_wayland() {
            return kwin_focus(title).map(|()| title.to_string());
        }
        if !x11_session() {
            return Err(APPS_MSG.into());
        }
        let x = x11_windows()?;
        let got = super::pick_title(x.rows.iter().map(|(_, t, _)| t.as_str()), title)
            .ok_or_else(|| format!("No window title has \"{title}\" in it."))?
            .to_string();
        let win = x
            .rows
            .iter()
            .find(|(_, t, _)| *t == got)
            .map(|(w, _, _)| *w)
            .unwrap_or(0);
        // EWMH: source 2 (pager) asks the window manager to raise and focus it.
        let ev = ClientMessageEvent::new(32, win, x.net_active, [2u32, 0, 0, 0, 0]);
        x.conn
            .send_event(
                false,
                x.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ev,
            )
            .map_err(|e| format!("X11: {e}"))?;
        x.conn.flush().map_err(|e| format!("X11: {e}"))?;
        Ok(got)
    }

    /// The window whose title holds `title`, with its full title.
    fn find_window(x: &X11Windows, title: &str) -> Result<(Window, String), String> {
        let got = super::pick_title(x.rows.iter().map(|(_, t, _)| t.as_str()), title)
            .ok_or_else(|| format!("No window title has \"{title}\" in it."))?
            .to_string();
        let win = x
            .rows
            .iter()
            .find(|(_, t, _)| *t == got)
            .map(|(w, _, _)| *w)
            .unwrap_or(0);
        Ok((win, got))
    }

    /// The client area's place on the root window and its size.
    pub(crate) fn window_geometry(title: &str) -> Result<WindowGeom, String> {
        if !x11_session() {
            return Err(GEOMETRY_MSG.into());
        }
        let x = x11_windows()?;
        let (win, _) = find_window(&x, title)?;
        let geo = x
            .conn
            .get_geometry(win)
            .map_err(|e| format!("X11: {e}"))?
            .reply()
            .map_err(|e| format!("X11: {e}"))?;
        let at = x
            .conn
            .translate_coordinates(win, x.root, 0, 0)
            .map_err(|e| format!("X11: {e}"))?
            .reply()
            .map_err(|e| format!("X11: {e}"))?;
        // `_NET_MOVERESIZE_WINDOW` places the frame's top-left, so report it
        // there too (client corner minus the left and top borders) and a
        // set of what get returned leaves the window where it was.
        let extents = atom(&x.conn, "_NET_FRAME_EXTENTS")?;
        let frame: Vec<u32> = x
            .conn
            .get_property(false, win, extents, AtomEnum::CARDINAL, 0, 4)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default();
        let (left, top) = match frame.as_slice() {
            [l, _, t, _] => (
                i32::try_from(*l).unwrap_or(0),
                i32::try_from(*t).unwrap_or(0),
            ),
            _ => (0, 0),
        };
        Ok(WindowGeom {
            x: i32::from(at.dst_x) - left,
            y: i32::from(at.dst_y) - top,
            width: geo.width.into(),
            height: geo.height.into(),
        })
    }

    pub(crate) fn set_window_geometry(title: &str, g: &WindowGeom) -> Result<String, String> {
        if kde_wayland() {
            let body = super::kwin_geometry_script(title, g)?;
            return kwin_script(&body, "geometry", title).map(|()| title.to_string());
        }
        if !x11_session() {
            return Err(GEOMETRY_MSG.into());
        }
        let x = x11_windows()?;
        let (win, got) = find_window(&x, title)?;
        let net_move = atom(&x.conn, "_NET_MOVERESIZE_WINDOW")?;
        // EWMH: gravity 0 (the window's own), x/y/width/height all set (bits
        // 8-11), source 2 (pager), so the window manager places the frame.
        let flags = (1u32 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (2 << 12);
        let ev = ClientMessageEvent::new(
            32,
            win,
            net_move,
            [flags, g.x as u32, g.y as u32, g.width, g.height],
        );
        x.conn
            .send_event(
                false,
                x.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ev,
            )
            .map_err(|e| format!("X11: {e}"))?;
        x.conn.flush().map_err(|e| format!("X11: {e}"))?;
        Ok(got)
    }

    /// KDE Wayland: load a one-line KWin script that activates the first
    /// window whose caption holds `title`, run it, and unload it.
    fn kwin_focus(title: &str) -> Result<(), String> {
        let want = serde_json::to_string(&title.to_lowercase()).map_err(|e| e.to_string())?;
        let body = format!(
            "const want = {want};\n\
             let found = false;\n\
             const list = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
             for (const w of list) {{\n\
               if ((w.caption || \"\").toLowerCase().includes(want)) {{\n\
                 if (\"activeWindow\" in workspace) {{ workspace.activeWindow = w; }} else {{ workspace.activeClient = w; }}\n\
                 found = true;\n\
                 break;\n\
               }}\n\
             }}\n"
        );
        kwin_script(&body, "focus", title)
    }

    /// Write a KWin script to a temp file, run it once and remove it. The
    /// script reports back over D-Bus whether a window matched `title`, so
    /// a title no window has is an error, not a quiet success.
    fn kwin_script(body: &str, what: &str, title: &str) -> Result<(), String> {
        let msg = kwin_ask(what, |me| format!("{body}{}", super::kwin_reply_line(me)))?;
        let found = msg.and_then(|m| m.body().deserialize::<bool>().ok());
        super::kwin_outcome(found, title)
    }

    /// KDE Wayland's windows: a KWin script sends the captions and the
    /// active window (`class caption`, as X11 reports it) back as JSON.
    fn kwin_windows() -> Result<DesktopWindows, String> {
        let msg = kwin_ask("windows", super::kwin_windows_script)?;
        msg.and_then(|m| m.body().deserialize::<String>().ok())
            .and_then(|json| super::parse_kwin_windows(&json))
            .ok_or_else(|| APPS_MSG.to_string())
    }

    fn kwin_print() -> Result<WindowPrint, String> {
        let msg = kwin_ask("print", super::kwin_print_script)?;
        msg.and_then(|m| m.body().deserialize::<String>().ok())
            .and_then(|json| super::parse_kwin_print(&json))
            .ok_or_else(|| APPS_MSG.to_string())
    }

    /// Run the script `build` makes for this connection's D-Bus name and
    /// wait briefly for its one call back. `None` when KWin never called.
    fn kwin_ask(
        what: &str,
        build: impl FnOnce(&str) -> String,
    ) -> Result<Option<zbus::Message>, String> {
        zbus::block_on(async {
            let conn = zbus::Connection::session()
                .await
                .map_err(|e| format!("KWin: {e}"))?;
            let me = conn
                .unique_name()
                .map(|n| n.to_string())
                .ok_or("KWin: no D-Bus name")?;
            static KWIN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = KWIN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("grokhub-{what}-{}-{seq}", std::process::id());
            let file = std::env::temp_dir().join(format!("{name}.js"));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut handle = opts.open(&file).map_err(|e| format!("KWin script: {e}"))?;
            if let Err(e) = std::io::Write::write_all(&mut handle, build(&me).as_bytes()) {
                drop(handle);
                let _ = std::fs::remove_file(&file);
                return Err(format!("KWin script: {e}"));
            }
            drop(handle);
            let reply = kwin_listen(&conn);
            let out = kwin_run(&conn, &file, &name).await;
            let _ = std::fs::remove_file(&file);
            let got = out
                .is_ok()
                .then(|| reply.recv_timeout(KWIN_REPLY_WAIT).ok())
                .flatten();
            // Closing the connection ends the listener when no answer came.
            let _ = conn.close().await;
            out.map(|()| got)
        })
    }

    const KWIN_REPLY_WAIT: Duration = Duration::from_secs(2);

    /// The first call a script makes back to this connection.
    fn kwin_listen(conn: &zbus::Connection) -> std::sync::mpsc::Receiver<zbus::Message> {
        use futures_util::StreamExt;

        let (tx, rx) = std::sync::mpsc::channel();
        let conn = conn.clone();
        std::thread::spawn(move || {
            zbus::block_on(async {
                let mut stream = zbus::MessageStream::from(&conn);
                while let Some(msg) = stream.next().await {
                    let Ok(msg) = msg else {
                        continue;
                    };
                    if msg
                        .header()
                        .interface()
                        .is_some_and(|i| i.as_str() == super::KWIN_REPLY_IFACE)
                    {
                        let _ = tx.send(msg);
                        return;
                    }
                }
            });
        });
        rx
    }

    async fn kwin_run(conn: &zbus::Connection, file: &Path, name: &str) -> Result<(), String> {
        let path = file.to_string_lossy().into_owned();
        let reply = conn
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "loadScript",
                &(path.as_str(), name),
            )
            .await
            .map_err(|e| format!("KWin: {e}"))?;
        let id: i32 = reply
            .body()
            .deserialize()
            .map_err(|e| format!("KWin: {e}"))?;
        // KWin 6 names the object /Scripting/Script{id}; KWin 5 used /{id}.
        let mut ran = false;
        for obj in [format!("/Scripting/Script{id}"), format!("/{id}")] {
            if conn
                .call_method(
                    Some("org.kde.KWin"),
                    obj.as_str(),
                    Some("org.kde.kwin.Script"),
                    "run",
                    &(),
                )
                .await
                .is_ok()
            {
                ran = true;
                break;
            }
        }
        let _ = conn
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "unloadScript",
                &(name,),
            )
            .await;
        if ran {
            Ok(())
        } else {
            Err(format!(
                "KWin did not run the {} script.",
                name.split('-').nth(1).unwrap_or("window")
            ))
        }
    }

    pub(crate) fn trash(paths: &[PathBuf]) -> Result<(), String> {
        let list: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let mut args: Vec<&str> = vec!["trash", "--"];
        args.extend(list.iter().map(String::as_str));
        if run("gio", &args)?.is_some() {
            return Ok(());
        }
        let mut args: Vec<&str> = vec!["--"];
        args.extend(list.iter().map(String::as_str));
        match run("trash-put", &args)? {
            Some(()) => Ok(()),
            None => Err(TRASH_MSG.into()),
        }
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use nyx_core::desktop_mcp::{DesktopWindows, WindowGeom, WindowPrint, WindowRow};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD,
    };
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, SHQueryRecycleBinW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
        FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW, SHQUERYRBINFO,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextW, IsIconic,
        IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
        SWP_NOZORDER, SW_RESTORE, SW_SHOWNORMAL,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn text_of(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    fn class_of(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `windows()` passes a live `&mut Vec<HWND>` as `lparam`, and
        // EnumWindows calls back synchronously while that borrow is held.
        let out = unsafe { &mut *(lparam as *mut Vec<HWND>) };
        // SAFETY: `hwnd` comes from EnumWindows for this callback.
        if unsafe { IsWindowVisible(hwnd) } != 0 && !text_of(hwnd).is_empty() {
            out.push(hwnd);
        }
        1
    }

    fn windows() -> Vec<HWND> {
        let mut out: Vec<HWND> = Vec::new();
        unsafe {
            EnumWindows(Some(collect), &mut out as *mut Vec<HWND> as LPARAM);
        }
        out
    }

    pub(crate) fn open_app(id: &str) -> Result<(), String> {
        // ShellExecute looks in the current folder first: an id that names a
        // plain file there would open the file (or the "Select an app"
        // chooser for one with no extension), never an app.
        if let Ok(cwd) = std::env::current_dir() {
            if let Some(why) = nyx_core::open_guard::app_name_refusal(id, &cwd) {
                return Err(why);
            }
        }
        let verb = wide("open");
        let file = wide(id);
        let code = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        // ShellExecute returns a value above 32 on success.
        if code > 32 {
            Ok(())
        } else {
            Err(format!("Windows could not open {id} (code {code})."))
        }
    }

    pub(crate) fn list_windows() -> Result<DesktopWindows, String> {
        let fg = unsafe { GetForegroundWindow() };
        let all = windows();
        let active = if fg.is_null() {
            String::new()
        } else {
            format!("{} {}", class_of(fg), text_of(fg))
        };
        Ok(DesktopWindows {
            titles: all.into_iter().map(text_of).collect(),
            active,
        })
    }

    fn cloaked(hwnd: HWND) -> bool {
        let mut cloaked: u32 = 0;
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
        };
        hr == 0 && cloaked != 0
    }

    pub(crate) fn window_print() -> Result<WindowPrint, String> {
        let fg = unsafe { GetForegroundWindow() };
        let focused = if fg.is_null() {
            String::new()
        } else {
            format!("{} {}", class_of(fg), text_of(fg))
        };
        let mut window_list = Vec::new();
        for (z, hwnd) in windows().into_iter().enumerate() {
            if unsafe { IsIconic(hwnd) } != 0 || cloaked(hwnd) {
                continue;
            }
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(hwnd, &mut rc) } == 0 {
                continue;
            }
            window_list.push(WindowRow {
                id: format!("{:p}", hwnd),
                title: text_of(hwnd),
                class: class_of(hwnd),
                x: rc.left,
                y: rc.top,
                width: (rc.right - rc.left).max(0) as u32,
                height: (rc.bottom - rc.top).max(0) as u32,
                z: z as i32,
            });
        }
        Ok(WindowPrint {
            focused,
            windows: window_list,
        })
    }

    /// The window whose title holds `title`, with its full title.
    fn find(title: &str) -> Result<(HWND, String), String> {
        let all: Vec<(HWND, String)> = windows().into_iter().map(|h| (h, text_of(h))).collect();
        let got = super::pick_title(all.iter().map(|(_, t)| t.as_str()), title)
            .ok_or_else(|| format!("No window title has \"{title}\" in it."))?
            .to_string();
        let hwnd = all
            .iter()
            .find(|(_, t)| *t == got)
            .map(|(h, _)| *h)
            .unwrap_or(std::ptr::null_mut());
        Ok((hwnd, got))
    }

    pub(crate) fn window_geometry(title: &str) -> Result<WindowGeom, String> {
        let (hwnd, got) = find(title)?;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rc) } == 0 {
            return Err(format!("Windows did not say where \"{got}\" is."));
        }
        Ok(WindowGeom {
            x: rc.left,
            y: rc.top,
            width: (rc.right - rc.left).max(0) as u32,
            height: (rc.bottom - rc.top).max(0) as u32,
        })
    }

    pub(crate) fn set_window_geometry(title: &str, g: &WindowGeom) -> Result<String, String> {
        let (hwnd, got) = find(title)?;
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let ok = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                g.x,
                g.y,
                g.width as i32,
                g.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if ok == 0 {
                return Err(format!("Windows did not move \"{got}\"."));
            }
        }
        Ok(got)
    }

    pub(crate) fn focus_window(title: &str) -> Result<String, String> {
        let (hwnd, got) = find(title)?;
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd) == 0 {
                return Err(format!("Windows did not bring \"{got}\" to the front."));
            }
        }
        Ok(got)
    }

    /// Only a fixed drive with recycling on has a Recycle Bin. On a network
    /// share, a removable or unknown drive, or a volume whose bin is turned
    /// off, `SHFileOperationW` with undo deletes for good (G2).
    pub(crate) fn no_recycle_bin(path: &std::path::Path) -> bool {
        use std::path::{Component, Prefix};
        let root = match path.components().next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:\\", d as char),
                _ => return true,
            },
            _ => return true,
        };
        let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
        // DRIVE_FIXED
        if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) != 3 } {
            return true;
        }
        let policies = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .map(|k| reg_dword(k, POLICY_KEY, "NoRecycleFiles"));
        let nuke = volume_name(&wide)
            .as_deref()
            .and_then(super::volume_guid)
            .and_then(|g| {
                reg_dword(
                    HKEY_CURRENT_USER,
                    &format!(r"{BIN_KEY}\{g}"),
                    "NukeOnDelete",
                )
            });
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        // SAFETY: a NUL-terminated root and an out-struct sized in cbSize.
        let query_ok = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) } == 0;
        super::recycle_bin_off(&policies, nuke, query_ok)
    }

    const POLICY_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    const BIN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume";

    /// `\\?\Volume{GUID}\` for a drive root such as `C:\`.
    fn volume_name(root: &[u16]) -> Option<String> {
        use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
        let mut buf = [0u16; 64];
        // SAFETY: a NUL-terminated root and a buffer of the length passed.
        let ok = unsafe {
            GetVolumeNameForVolumeMountPointW(root.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
        };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    /// A DWORD registry value, or None when unset or unreadable.
    fn reg_dword(root: HKEY, sub: &str, name: &str) -> Option<u32> {
        let sub = wide(sub);
        let name = wide(name);
        let mut data = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        // SAFETY: NUL-terminated strings and a DWORD out-buffer of `len` bytes.
        let status = unsafe {
            RegGetValueW(
                root,
                sub.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut data as *mut u32 as *mut core::ffi::c_void,
                &mut len,
            )
        };
        (status == 0).then_some(data)
    }

    /// Recycle Bin: `SHFileOperationW` delete with undo, no dialogs.
    pub(crate) fn trash(paths: &[PathBuf]) -> Result<(), String> {
        // A double-NUL-terminated list of NUL-separated paths.
        let mut from: Vec<u16> = Vec::new();
        for p in paths {
            from.extend(p.as_os_str().encode_wide());
            from.push(0);
        }
        from.push(0);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            // A file too big for the bin asks before it's deleted for good.
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOF_WANTNUKEWARNING) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        if code == 0 && op.fAnyOperationsAborted == 0 {
            Ok(())
        } else {
            Err(format!(
                "Windows could not move them to the Recycle Bin (code {code})."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_trash_path_turns_forward_slashes_into_backslashes() {
        assert_eq!(
            win_trash_path(std::path::Path::new(r"C:/Users/user/Downloads/a.zip")),
            std::path::PathBuf::from(r"C:\Users\user\Downloads\a.zip")
        );
        assert_eq!(
            win_trash_path(std::path::Path::new(r"C:\Users\user\Downloads\a.zip")),
            std::path::PathBuf::from(r"C:\Users\user\Downloads\a.zip")
        );
        assert_eq!(
            win_trash_path(std::path::Path::new("/home/user/Downloads/a.zip")),
            std::path::PathBuf::from("/home/user/Downloads/a.zip"),
            "Unix paths stay as they are"
        );
    }

    #[test]
    fn a_turned_off_recycle_bin_reads_as_none() {
        let guid = "{0a1b2c3d-1111-2222-3333-444455556666}";
        assert_eq!(volume_guid(&format!(r"\\?\Volume{guid}\")), Some(guid));
        assert_eq!(volume_guid(r"\\?\Volume{short}\"), None);
        assert_eq!(volume_guid(r"C:\"), None);
        assert!(
            !recycle_bin_off(&[None, None], None, true),
            "a normal fixed drive"
        );
        assert!(!recycle_bin_off(&[Some(0), Some(0)], Some(0), true));
        assert!(
            recycle_bin_off(&[None, None], Some(1), true),
            "volume set to delete right away"
        );
        assert!(
            recycle_bin_off(&[Some(1), None], None, true),
            "policy turns recycling off"
        );
        assert!(
            recycle_bin_off(&[Some(0), Some(1)], None, true),
            "a user 0 doesn't hide a machine 1"
        );
        assert!(
            recycle_bin_off(&[None, None], None, false),
            "the shell can't query the bin"
        );
    }

    #[test]
    fn pick_title_is_first_match_any_case() {
        let titles = ["GrokHub", "notes.txt — Kate", "Notes — Firefox"];
        assert_eq!(pick_title(titles, "NOTES"), Some("notes.txt — Kate"));
        assert_eq!(pick_title(titles, "firefox"), Some("Notes — Firefox"));
        assert_eq!(pick_title(titles, "  "), None);
        assert_eq!(pick_title(titles, "Dolphin"), None);
    }

    #[test]
    fn windows_changed_sees_new_gone_and_focus() {
        let before = DesktopWindows {
            titles: vec!["A".into(), "B".into()],
            active: "x A".into(),
        };
        let same = DesktopWindows {
            titles: vec!["B".into(), "A".into()],
            active: "x A".into(),
        };
        assert!(
            !windows_changed(&before, &same),
            "order alone is not a change"
        );
        let opened = DesktopWindows {
            titles: vec!["A".into(), "B".into(), "C".into()],
            active: "x A".into(),
        };
        assert!(windows_changed(&before, &opened));
        let focused = DesktopWindows {
            titles: vec!["A".into(), "B".into()],
            active: "y B".into(),
        };
        assert!(windows_changed(&before, &focused));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_kwin_geometry_script_matches_the_caption_and_sets_the_frame() {
        let g = nyx_core::desktop_mcp::WindowGeom {
            x: -20,
            y: 40,
            width: 800,
            height: 600,
        };
        let body = kwin_geometry_script("Notes \"draft\"", &g).unwrap();
        assert!(
            body.starts_with("const want = \"notes \\\"draft\\\"\";\n"),
            "{body}"
        );
        assert!(
            body.contains(
                "w.frameGeometry = { x: -20, y: 40, width: 800, height: 600 };\nfound = true;"
            ),
            "{body}"
        );
        assert!(body.contains("let found = false;"), "{body}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_kwin_script_says_whether_a_window_matched() {
        assert_eq!(
            kwin_reply_line(":1.42"),
            "callDBus(\":1.42\", \"/grokhub/kwin\", \"org.grokhub.KWinReply\", \"done\", found);\n"
        );
        assert_eq!(
            kwin_outcome(Some(false), "Notes"),
            Err("No window title has \"Notes\" in it.".to_string())
        );
        assert_eq!(kwin_outcome(Some(true), "Notes"), Ok(()));
        assert_eq!(
            kwin_outcome(None, "Notes"),
            Ok(()),
            "a KWin that never answers keeps the old behavior"
        );
        let list = kwin_windows_script(":1.7");
        assert!(list.contains("callDBus(\":1.7\", \"/grokhub/kwin\", \"org.grokhub.KWinReply\", \"windows\", JSON.stringify({ titles, active }));"), "{list}");
        assert_eq!(
            parse_kwin_windows(
                r#"{"titles":["Notes — Kate","Slack | general"],"active":"Slack Slack | general"}"#
            ),
            Some(DesktopWindows {
                titles: vec!["Notes — Kate".into(), "Slack | general".into()],
                active: "Slack Slack | general".into()
            })
        );
        assert_eq!(parse_kwin_windows("not json"), None);
        assert_eq!(
            parse_kwin_print(
                r#"{"focused":"Kate Notes","windows":[{"id":"1","title":"Notes","class":"kate","x":10,"y":20,"width":800,"height":600,"z":0}]}"#
            ),
            Some(nyx_core::desktop_mcp::WindowPrint {
                focused: "Kate Notes".into(),
                windows: vec![nyx_core::desktop_mcp::WindowRow {
                    id: "1".into(),
                    title: "Notes".into(),
                    class: "kate".into(),
                    x: 10,
                    y: 20,
                    width: 800,
                    height: 600,
                    z: 0,
                }],
            })
        );
        assert_eq!(parse_kwin_print("not json"), None);
        let src = include_str!("apps.rs").replace("\r\n", "\n");
        let focus = src
            .split("fn kwin_focus(")
            .nth(1)
            .and_then(|s| s.split("\n    }\n").next())
            .expect("kwin_focus");
        assert!(
            focus.contains("let found = false;") && focus.contains("found = true;"),
            "{focus}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_ids_resolve_under_xdg_data_dirs() {
        let root = crate::test_root("apps-xdg");
        let apps = root.join("share").join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(
            apps.join("org.example.Viewer.desktop"),
            "[Desktop Entry]\nName=Viewer\n",
        )
        .unwrap();
        let old_home = std::env::var_os("XDG_DATA_HOME");
        // SAFETY: tests run one at a time (nextest: a process each; cargo test:
        // RUST_TEST_THREADS=1), so no other thread touches the environment.
        unsafe { std::env::set_var("XDG_DATA_HOME", root.join("share")) };
        let found = linux::desktop_file("org.example.Viewer");
        let missing = linux::desktop_file("org.example.Nope");
        // SAFETY: same single-threaded test as the set_var above.
        match old_home {
            Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
        }
        assert_eq!(found, Some(apps.join("org.example.Viewer.desktop")));
        assert_eq!(missing, None);
        let _ = std::fs::remove_dir_all(root);
    }
}
