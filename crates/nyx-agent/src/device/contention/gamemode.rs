//! Feral GameMode's `ClientCount`, asked of the session bus directly. The
//! call never starts the daemon: a GameMode nobody runs has no clients.

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_millis(200);
const MAX_MESSAGE: usize = 64 * 1024;
const NO_AUTO_START: u8 = 0x2;
const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;

/// Clients holding GameMode on, or `None` when it isn't running.
pub(super) fn client_count() -> Option<i32> {
    let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().or_else(|| {
        let dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
        Some(format!("unix:path={dir}/bus"))
    })?;
    client_count_at(&addr)
}

fn socket(address: &str) -> Option<SocketAddr> {
    address.split(';').find_map(|entry| {
        let opts = entry.strip_prefix("unix:")?;
        opts.split(',').find_map(|opt| match opt.split_once('=')? {
            ("path", p) => SocketAddr::from_pathname(p).ok(),
            ("abstract", p) => SocketAddr::from_abstract_name(p.as_bytes()).ok(),
            _ => None,
        })
    })
}

pub(super) fn client_count_at(address: &str) -> Option<i32> {
    let mut bus = UnixStream::connect_addr(&socket(address)?).ok()?;
    bus.set_read_timeout(Some(TIMEOUT)).ok()?;
    bus.set_write_timeout(Some(TIMEOUT)).ok()?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() }.to_string();
    let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    bus.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())
        .ok()?;
    if !line(&mut bus)?.starts_with("OK ") {
        return None;
    }
    bus.write_all(b"BEGIN\r\n").ok()?;
    let hello = call(
        1,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        &[],
    );
    bus.write_all(&hello).ok()?;
    reply(&mut bus, 1)?;
    let get = call(
        2,
        "com.feralinteractive.GameMode",
        "/com/feralinteractive/GameMode",
        "org.freedesktop.DBus.Properties",
        "Get",
        &["com.feralinteractive.GameMode", "ClientCount"],
    );
    bus.write_all(&get).ok()?;
    variant_i32(&reply(&mut bus, 2)?)
}

fn line(r: &mut impl Read) -> Option<String> {
    let mut out = Vec::new();
    let mut b = [0u8];
    while !out.ends_with(b"\r\n") {
        if out.len() > 512 {
            return None;
        }
        r.read_exact(&mut b).ok()?;
        out.push(b[0]);
    }
    String::from_utf8(out).ok()
}

fn pad(buf: &mut Vec<u8>, to: usize) {
    buf.resize(buf.len().next_multiple_of(to), 0);
}

fn string(buf: &mut Vec<u8>, s: &str) {
    pad(buf, 4);
    buf.extend((s.len() as u32).to_le_bytes());
    buf.extend(s.as_bytes());
    buf.push(0);
}

fn field(buf: &mut Vec<u8>, code: u8, sig: u8, value: &str) {
    pad(buf, 8);
    buf.extend([code, 1, sig, 0]);
    string(buf, value);
}

/// A little-endian method call taking strings, flagged to start no service.
fn call(serial: u32, dest: &str, path: &str, iface: &str, member: &str, args: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    for a in args {
        string(&mut body, a);
    }
    let mut msg = vec![b'l', METHOD_CALL, NO_AUTO_START, 1];
    msg.extend((body.len() as u32).to_le_bytes());
    msg.extend(serial.to_le_bytes());
    msg.extend(0u32.to_le_bytes());
    field(&mut msg, 1, b'o', path);
    field(&mut msg, 2, b's', iface);
    field(&mut msg, 3, b's', member);
    field(&mut msg, 6, b's', dest);
    if !args.is_empty() {
        pad(&mut msg, 8);
        msg.extend([8, 1, b'g', 0, args.len() as u8]);
        msg.extend(std::iter::repeat_n(b's', args.len()));
        msg.push(0);
    }
    let fields = (msg.len() - 16) as u32;
    msg[12..16].copy_from_slice(&fields.to_le_bytes());
    pad(&mut msg, 8);
    msg.extend(body);
    msg
}

/// The body of the answer to `serial`; `None` on an error answer.
fn reply(r: &mut impl Read, serial: u32) -> Option<Vec<u8>> {
    for _ in 0..32 {
        let mut head = [0u8; 16];
        r.read_exact(&mut head).ok()?;
        if head[0] != b'l' {
            return None;
        }
        let word =
            |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let body_len = word(4) as usize;
        let fields_len = word(12) as usize;
        if body_len > MAX_MESSAGE || fields_len > MAX_MESSAGE {
            return None;
        }
        let mut rest = vec![0u8; fields_len.next_multiple_of(8) + body_len];
        r.read_exact(&mut rest).ok()?;
        let (fields, body) = rest.split_at(fields_len.next_multiple_of(8));
        if reply_to(&fields[..fields_len]) != Some(serial) {
            continue;
        }
        return match head[1] {
            METHOD_RETURN => Some(body.to_vec()),
            ERROR => None,
            _ => continue,
        };
    }
    None
}

fn reply_to(fields: &[u8]) -> Option<u32> {
    let mut at = 0;
    while at + 4 <= fields.len() {
        let code = fields[at];
        let sig_len = fields[at + 1] as usize;
        let sig = *fields.get(at + 2)?;
        at += 3 + sig_len;
        match sig {
            b's' | b'o' => {
                at = at.next_multiple_of(4);
                let n = u32::from_le_bytes(fields.get(at..at + 4)?.try_into().ok()?) as usize;
                at = at.checked_add(5 + n)?;
            }
            b'u' => {
                at = at.next_multiple_of(4);
                let v = u32::from_le_bytes(fields.get(at..at + 4)?.try_into().ok()?);
                if code == 5 {
                    return Some(v);
                }
                at += 4;
            }
            b'g' => {
                let n = *fields.get(at)? as usize;
                at += 2 + n;
            }
            _ => return None,
        }
        at = at.next_multiple_of(8);
    }
    None
}

/// A variant holding an `i32` or `u32`.
fn variant_i32(body: &[u8]) -> Option<i32> {
    if body.first() != Some(&1) || !matches!(body.get(1), Some(b'i' | b'u')) {
        return None;
    }
    Some(i32::from_le_bytes(body.get(4..8)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn answer(serial: u32, kind: u8, sig: &str, body: &[u8]) -> Vec<u8> {
        let mut msg = vec![b'l', kind, 0, 1];
        msg.extend((body.len() as u32).to_le_bytes());
        msg.extend((100 + serial).to_le_bytes());
        msg.extend(0u32.to_le_bytes());
        field(&mut msg, 7, b's', ":1.4");
        pad(&mut msg, 8);
        msg.extend([5, 1, b'u', 0]);
        msg.extend(serial.to_le_bytes());
        pad(&mut msg, 8);
        msg.extend([8, 1, b'g', 0, sig.len() as u8]);
        msg.extend(sig.as_bytes());
        msg.push(0);
        let fields = (msg.len() - 16) as u32;
        msg[12..16].copy_from_slice(&fields.to_le_bytes());
        pad(&mut msg, 8);
        msg.extend(body);
        msg
    }

    fn take(s: &mut UnixStream) -> Vec<u8> {
        let mut head = [0u8; 16];
        s.read_exact(&mut head).unwrap();
        let body = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
        let fields = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
        let mut rest = vec![0u8; fields.next_multiple_of(8) + body];
        s.read_exact(&mut rest).unwrap();
        [head.to_vec(), rest].concat()
    }

    fn ask(name: &str, kind: u8, body: Vec<u8>) -> Option<i32> {
        let sock = format!("nyx-gamemode-{name}-{}", std::process::id());
        let listener =
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(&sock).unwrap()).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            assert!(line(&mut s).unwrap().starts_with("\0AUTH EXTERNAL "));
            s.write_all(b"OK 1234\r\n").unwrap();
            assert_eq!(line(&mut s).unwrap(), "BEGIN\r\n");
            take(&mut s);
            s.write_all(&answer(1, METHOD_RETURN, "s", &[0; 8]))
                .unwrap();
            let get = take(&mut s);
            assert_eq!(get[2], NO_AUTO_START);
            assert!(get.ends_with(b"ClientCount\0"));
            s.write_all(&answer(2, kind, "v", &body)).unwrap();
        });
        let got = client_count_at(&format!("unix:abstract={sock}"));
        server.join().unwrap();
        got
    }

    #[test]
    fn game_mode_client_count_comes_back_from_the_bus() {
        let mut body = vec![1, b'i', 0, 0];
        body.extend(2i32.to_le_bytes());
        assert_eq!(ask("on", METHOD_RETURN, body), Some(2));
        assert_eq!(ask("off", ERROR, Vec::new()), None);
    }
}
