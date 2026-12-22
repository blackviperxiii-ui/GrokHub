//! TLS transport for `nyx-hub`: self-signed X.509 certificates (`rcgen`),
//! SHA-256 certificate fingerprints, and a `rustls` / `tokio-rustls` front that
//! decrypts LAN/Tailscale traffic and forwards it to the loopback `tiny_http`
//! server, matching `src-tauri/src/remote_tls.rs`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{oneshot, Semaphore};
use tokio_rustls::TlsAcceptor;

/// Folder under the config dir with `cert.pem` and `key.pem`.
pub const DIR: &str = "hub-tls";
/// TLS connections at once; past this a new one is closed.
const MAX_CONNECTIONS: usize = 64;
/// How many of those one address may hold, so one device can't take them all.
const MAX_PER_PEER: usize = 16;
/// A connection is closed after this long with no whole request waiting and
/// nothing sent back.
const IDLE: Duration = Duration::from_secs(60);
/// A client that hasn't finished the handshake by then is dropped.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// Default loopback SANs included when generating a hub certificate.
pub fn default_hosts() -> Vec<String> {
    vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ]
}

/// SANs for a hub certificate in `config_dir`; only probes the LAN adapter IP
/// when `allowLanListeners` is opted in.
pub fn default_hosts_for(config_dir: &Path) -> Vec<String> {
    let mut hosts = default_hosts();
    if nyx_core::fleet_lan::lan_bind_allowed(config_dir) {
        if let Some(ip) = nyx_core::live_primary_ip() {
            if !hosts.contains(&ip) {
                hosts.push(ip);
            }
        }
    }
    hosts
}

/// The certificate and its private key, as PEM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cert {
    pub cert_pem: String,
    pub key_pem: String,
}

impl Cert {
    /// A new self-signed certificate for `hosts` (names or IP addresses).
    pub fn make(hosts: &[String]) -> Result<Cert, String> {
        let made = rcgen::generate_simple_self_signed(hosts.to_vec())
            .map_err(|e| format!("Couldn't make the hub TLS certificate: {e}"))?;
        Ok(Cert {
            cert_pem: made.cert.pem(),
            key_pem: made.signing_key.serialize_pem(),
        })
    }

    /// An ephemeral self-signed certificate for loopback tests.
    pub fn ephemeral() -> Result<Cert, String> {
        Cert::make(&[
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ])
    }

    /// Load the persisted certificate from `config_dir/hub-tls/`, or create
    /// and save one once (the key readable by the user only). Keeps the same
    /// certificate across IP changes so paired peers' pinned fingerprints
    /// remain valid.
    pub fn load_or_make(config_dir: &Path, hosts: &[String]) -> Result<Cert, String> {
        let dir = config_dir.join(DIR);
        let saved = (|| {
            let cert = Cert {
                cert_pem: std::fs::read_to_string(dir.join("cert.pem")).ok()?,
                key_pem: std::fs::read_to_string(dir.join("key.pem")).ok()?,
            };
            cert.der().ok().map(|_| cert)
        })();
        if let Some(cert) = saved {
            return Ok(cert);
        }
        let cert = Cert::make(hosts)?;
        let save = |e: std::io::Error| format!("Couldn't save the hub TLS certificate: {e}");
        std::fs::create_dir_all(&dir).map_err(save)?;
        nyx_core::state::write_private_synced(&dir.join("key.pem"), cert.key_pem.as_bytes())
            .map_err(|e| format!("Couldn't save the hub TLS certificate: {e}"))?;
        std::fs::write(dir.join("cert.pem"), &cert.cert_pem).map_err(save)?;
        Ok(cert)
    }

    pub fn der(&self) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
        let cert = CertificateDer::from_pem_slice(self.cert_pem.as_bytes())
            .map_err(|e| format!("Bad hub TLS certificate: {e}"))?;
        let key = PrivateKeyDer::from_pem_slice(self.key_pem.as_bytes())
            .map_err(|e| format!("Bad hub TLS key: {e}"))?;
        Ok((cert, key))
    }

    /// SHA-256 of the leaf certificate, formatted as `AB:CD:…`.
    pub fn fingerprint(&self) -> Result<String, String> {
        let (cert, _) = self.der()?;
        Ok(nyx_core::http::cert_sha256_fingerprint(cert.as_ref()))
    }

    fn server_config(&self) -> Result<Arc<ServerConfig>, String> {
        let (cert, key) = self.der()?;
        // Workspace policy uses ring rather than aws-lc-rs.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|e| format!("Bad hub TLS certificate: {e}"))?;
        Ok(Arc::new(config))
    }
}

/// The TLS front, serving until stopped or dropped.
pub struct Front {
    pub port: u16,
    pub fingerprint: String,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Front {
    /// Stop the TLS listener and wait for its runtime thread to exit, freeing the port.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The connections each address has open.
type Peers = Arc<Mutex<HashMap<IpAddr, usize>>>;

struct PeerSlot {
    peers: Peers,
    ip: IpAddr,
}

impl PeerSlot {
    fn take(peers: &Peers, ip: IpAddr, most: usize) -> Option<Self> {
        let mut open = peers.lock().unwrap_or_else(|e| e.into_inner());
        let held = open.get(&ip).copied().unwrap_or(0);
        if held >= most {
            return None;
        }
        open.insert(ip, held + 1);
        Some(Self {
            peers: Arc::clone(peers),
            ip,
        })
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut open = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        match open.get_mut(&self.ip) {
            Some(held) if *held > 1 => *held -= 1,
            _ => {
                open.remove(&self.ip);
            }
        }
    }
}

async fn pass(out: &mut (impl AsyncWrite + Unpin), bytes: &[u8], idle: Duration) -> bool {
    let sent = tokio::time::timeout(idle, async {
        out.write_all(bytes).await?;
        out.flush().await
    });
    matches!(sent.await, Ok(Ok(())))
}

fn ends_head(seen: &mut usize, bytes: &[u8]) -> bool {
    for &byte in bytes {
        *seen = match (*seen, byte) {
            (0 | 2, b'\r') | (1 | 3, b'\n') => *seen + 1,
            (_, b'\r') => 1,
            _ => 0,
        };
        if *seen == 4 {
            *seen = 0;
            return true;
        }
    }
    false
}

async fn pump<F, B>(front: F, back: B, idle: Duration)
where
    F: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut front_in, mut front_out) = tokio::io::split(front);
    let (mut back_in, mut back_out) = tokio::io::split(back);
    let mut up = vec![0u8; 16 * 1024];
    let mut down = vec![0u8; 16 * 1024];
    let mut sending = true;
    let mut awaiting = false;
    const AWAITING_CAP: Duration = Duration::from_secs(600);
    let mut head = 0;
    let mut quiet_from = tokio::time::Instant::now();
    loop {
        let wait_for = if awaiting {
            idle.max(AWAITING_CAP)
        } else {
            idle
        };
        tokio::select! {
            read = front_in.read(&mut up), if sending => match read {
                Ok(0) => {
                    sending = false;
                    if back_out.shutdown().await.is_err() {
                        break;
                    }
                }
                Ok(n) => {
                    if !awaiting && ends_head(&mut head, &up[..n]) {
                        awaiting = true;
                        quiet_from = tokio::time::Instant::now();
                    }
                    if !pass(&mut back_out, &up[..n], idle).await {
                        break;
                    }
                }
                Err(_) => break,
            },
            read = back_in.read(&mut down) => match read {
                Ok(n) if n > 0 => {
                    awaiting = false;
                    head = 0;
                    if !pass(&mut front_out, &down[..n], idle).await {
                        break;
                    }
                    quiet_from = tokio::time::Instant::now();
                }
                _ => break,
            },
            () = tokio::time::sleep_until(quiet_from + wait_for) => break,
        }
    }
    let _ = tokio::time::timeout(idle.min(Duration::from_secs(5)), front_out.shutdown()).await;
}

/// Accepts TLS on `bind` and passes each decrypted connection to `inner`.
/// Binds before it returns, so a port in use is an error here.
pub fn serve(bind: SocketAddr, inner: SocketAddr, cert: &Cert) -> Result<Front, String> {
    let fingerprint = cert.fingerprint()?;
    let acceptor = TlsAcceptor::from(cert.server_config()?);
    let listener = std::net::TcpListener::bind(bind)
        .map_err(|e| format!("Hub TLS couldn't start on port {}: {e}", bind.port()))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|e| e.to_string())?;
    let (stop, mut stopped) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("nyx-hub-tls".into())
        .spawn(move || {
            runtime.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
                let peers = Peers::default();
                loop {
                    let (sock, peer) = tokio::select! {
                        _ = &mut stopped => return,
                        accepted = listener.accept() => match accepted {
                            Ok(accepted) => accepted,
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                        },
                    };
                    let Some(place) = PeerSlot::take(&peers, peer.ip(), MAX_PER_PEER) else {
                        continue;
                    };
                    let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                        continue;
                    };
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let _held = (slot, place);
                        let Ok(Ok(tls)) =
                            tokio::time::timeout(HANDSHAKE, acceptor.accept(sock)).await
                        else {
                            return;
                        };
                        let Ok(back) = tokio::net::TcpStream::connect(inner).await else {
                            return;
                        };
                        pump(tls, back, IDLE).await;
                    });
                }
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(Front {
        port,
        fingerprint,
        stop: Some(stop),
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};

    #[test]
    fn cert_persists_across_loads_and_computes_sha256_fingerprint() {
        let dir = std::env::temp_dir().join(format!("nyx-hub-tls-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = Cert::load_or_make(&dir, &["localhost".into(), "127.0.0.1".into()]).unwrap();
        let again = Cert::load_or_make(&dir, &["localhost".into(), "10.0.0.9".into()]).unwrap();
        assert_eq!(first, again, "hub cert must stay stable for pinned peers");
        let fp = first.fingerprint().unwrap();
        assert_eq!(fp.len(), 32 * 3 - 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(DIR).join("key.pem"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tls_front_forwards_tls_and_rejects_plaintext_http() {
        let inner = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let inner_addr = inner.local_addr().unwrap();
        std::thread::spawn(move || {
            for sock in inner.incoming().flatten() {
                let mut sock = sock;
                let mut buf = [0u8; 256];
                let _ = sock.read(&mut buf);
                let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let cert = Cert::ephemeral().unwrap();
        let front = serve(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            inner_addr,
            &cert,
        )
        .unwrap();
        let port = front.port;

        // Plaintext HTTP on the TLS port is rejected.
        let mut plain = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        plain
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = write!(plain, "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let mut got = Vec::new();
        let _ = plain.read_to_end(&mut got);
        assert!(!String::from_utf8_lossy(&got).contains("200 OK"));

        // Pinned TLS succeeds.
        let agent =
            nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), &front.fingerprint)
                .unwrap();
        let resp = agent
            .get(&format!("https://127.0.0.1:{port}/v1/health"))
            .call()
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.into_string().unwrap(), "ok");

        // Mismatched fingerprint fails closed.
        let wrong_fp = "00:".repeat(31) + "00";
        let wrong_agent =
            nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), &wrong_fp).unwrap();
        assert!(wrong_agent
            .get(&format!("https://127.0.0.1:{port}/v1/health"))
            .call()
            .is_err());

        drop(front);
    }
}
