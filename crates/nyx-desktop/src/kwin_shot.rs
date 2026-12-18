//! KWin `org.kde.KWin.ScreenShot2` capture. The pipe is an input fd: KWin writes
//! ARGB32-premultiplied pixels while the call is in flight, so the reader runs
//! alongside the D-Bus method.

use std::collections::HashMap;
use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

use nyx_core::desktop_mcp::{argb32_premul_to_rgba, parse_screenshot2_metadata, ScreenShot2Meta};
use zbus::{Fd, OwnedVariant, Variant};

const PATH: &str = "/org/kde/KWin/ScreenShot2";
const DESTINATIONS: &[&str] = &["org.kde.KWin", "org.kde.KWin.ScreenShot2"];
const PIXEL_CAP: usize = 80 * 1024 * 1024;

#[zbus::proxy(
    interface = "org.kde.KWin.ScreenShot2",
    default_service = "org.kde.KWin",
    default_path = "/org/kde/KWin/ScreenShot2"
)]
trait ScreenShot2 {
    fn capture_screen(
        &self,
        name: &str,
        options: HashMap<&str, Variant<'_>>,
        pipe: Fd<'_>,
    ) -> zbus::Result<HashMap<String, OwnedVariant>>;

    fn capture_workspace(
        &self,
        options: HashMap<&str, Variant<'_>>,
        pipe: Fd<'_>,
    ) -> zbus::Result<HashMap<String, OwnedVariant>>;
}

/// `org.kde.KWin` owns the screenshot interface. Skip the probe when there is
/// no session bus so CI never tries to start one.
pub(crate) fn kwin_running() -> bool {
    if bus_address().is_none() {
        return false;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let found = zbus::block_on(async {
            let conn = zbus::Connection::session().await.ok()?;
            name_is_owned(&conn, "org.kde.KWin").await
        });
        let _ = tx.send(found.unwrap_or(false));
    });
    rx.recv_timeout(Duration::from_millis(400)).unwrap_or(false)
}

/// `screen` is one output name. `None` captures the whole workspace.
pub(crate) fn capture(screen: Option<&str>) -> Result<(Vec<u8>, ScreenShot2Meta), String> {
    zbus::block_on(capture_async(screen))
}

async fn capture_async(screen: Option<&str>) -> Result<(Vec<u8>, ScreenShot2Meta), String> {
    let conn = session_bus().await?;
    let proxy = screenshot_proxy(&conn).await?;
    let options = shot_options();
    let (reader, writer) = std::io::pipe().map_err(|err| format!("screenshot pipe: {err}"))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_pipe(reader));
    });
    let meta = if let Some(name) = screen {
        proxy.capture_screen(name, options, Fd::from(&writer)).await
    } else {
        proxy.capture_workspace(options, Fd::from(&writer)).await
    };
    drop(writer);
    let pixels = match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err("ScreenShot2 pipe timed out.".into()),
    };
    let meta = meta.map_err(|err| format!("ScreenShot2: {err}"))?;
    let value = dbus_meta(&meta);
    let parsed = parse_screenshot2_metadata(&value)?;
    let rgba = argb32_premul_to_rgba(&pixels, parsed.width, parsed.height, parsed.stride)?;
    Ok((rgba, parsed))
}

fn bus_address() -> Option<String> {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    if addr.trim().is_empty() {
        None
    } else {
        Some(addr)
    }
}

async fn session_bus() -> Result<zbus::Connection, String> {
    if bus_address().is_none() {
        return Err("No D-Bus session bus.".into());
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(zbus::block_on(async {
            zbus::Connection::session()
                .await
                .map_err(|err| format!("D-Bus session bus: {err}"))
        }));
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => result,
        Err(_) => Err("D-Bus session bus timed out.".into()),
    }
}

async fn screenshot_proxy<'a>(
    conn: &'a zbus::Connection,
) -> Result<ScreenShot2Proxy<'a>, String> {
    for dest in DESTINATIONS {
        if name_is_owned(conn, dest).await != Some(true) {
            continue;
        }
        return ScreenShot2Proxy::builder(conn)
            .destination(*dest)
            .path(PATH)
            .build()
            .await
            .map_err(|err| format!("ScreenShot2: {err}"));
    }
    Err("KWin ScreenShot2 is not on the session bus.".into())
}

async fn name_is_owned(conn: &zbus::Connection, dest: &str) -> Option<bool> {
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    let name: zbus::names::BusName<'_> = dest.try_into().ok()?;
    dbus.name_has_owner(name).await.ok()
}

fn shot_options() -> HashMap<&'static str, Variant<'static>> {
    let mut options = HashMap::new();
    options.insert("native-resolution", Variant::Bool(true));
    options
}

fn read_pipe(mut reader: std::io::PipeReader) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|err| format!("ScreenShot2 pipe: {err}"))?;
        if n == 0 {
            return Ok(buf);
        }
        if buf.len().saturating_add(n) > PIXEL_CAP {
            return Err("ScreenShot2 image is larger than 80 MiB.".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn dbus_meta(map: &HashMap<String, OwnedVariant>) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    for (key, value) in map {
        if let Some(json) = dbus_json(value) {
            obj.insert(key.clone(), json);
        }
    }
    serde_json::Value::Object(obj)
}

fn dbus_json(value: &OwnedVariant) -> Option<serde_json::Value> {
    let flat = match &**value {
        Variant::Variant(inner) => inner.as_ref(),
        other => other,
    };
    match flat {
        Variant::Bool(v) => Some(serde_json::Value::Bool(*v)),
        Variant::U8(v) => Some(serde_json::json!(*v)),
        Variant::U16(v) => Some(serde_json::json!(*v)),
        Variant::U32(v) => Some(serde_json::json!(*v)),
        Variant::U64(v) => Some(serde_json::json!(*v)),
        Variant::I16(v) => Some(serde_json::json!(*v)),
        Variant::I32(v) => Some(serde_json::json!(*v)),
        Variant::I64(v) => Some(serde_json::json!(*v)),
        Variant::F64(v) => Some(serde_json::json!(*v)),
        Variant::Str(v) => Some(serde_json::Value::String(v.to_string())),
        _ => None,
    }
}
