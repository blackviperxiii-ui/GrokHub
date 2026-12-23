//! The app's one HTTP client (LU-12). Call sites build an agent from [`Opts`]
//! here instead of naming the HTTP crate, so the crate can change in one place.
//!
//! Stages 1-4 put every call site in `crates/` on this facade, backed by
//! ureq 2. Stage 5 swaps the inside to ureq 3 (`~3.5`) and keeps what callers
//! see: the same defaults ([`Opts::default`] is still ureq 2's), the same
//! redirect counting, an error that keeps a 4xx/5xx answer's code, body and
//! `Retry-After` (ureq 3 runs with `http_status_as_error(false)`), the same
//! [`TransportKind`] for each failure and message text in ureq 2's shape, a
//! body read that times out as `io::ErrorKind::TimedOut`, and no env proxy
//! unless asked ([`Opts::proxy_from_env`], never for `public_only`). Each URL
//! is parsed as ureq 2 parsed it (WHATWG, the `url` crate) before ureq 3 sees
//! it, so the host dialed is the host the egress checks read. TLS is rustls
//! with the ring provider and the webpki roots.
//!
//! This is a factory, not a guard: every caller still runs its own egress
//! check (or loopback check) before it calls, and the Offline only scans
//! (`offline_guard.rs`, `egress_coverage.rs`) count each `agent` call at the
//! call site. `public_only` dials through [`crate::ssrf::public_only_resolve`],
//! which refuses private addresses and every host while Offline only is on.
//! `saved_host` dials only the one server [`with_saved_host`] names, which
//! may be on this computer or the user's own network.

use std::cell::RefCell;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use ureq::http::{Method, Uri};
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, LazyBuffers, NextTimeout,
    TcpConnector, Transport, TransportAdapter,
};

/// Bytes of an error answer's body kept on [`Error::Status`].
pub const STATUS_BODY_CAP: usize = 64 * 1024;

/// Most a body read with [`Response::into_string`] may be (ureq 2's limit).
const INTO_STRING_LIMIT: usize = 10 * 1024 * 1024;

/// Most addresses ureq 3 keeps from one lookup.
const MAX_ADDRS: usize = 16;

/// A resolver: `host:port` in, the addresses to dial out.
pub type Resolve = fn(&str) -> io::Result<Vec<SocketAddr>>;

/// How an agent dials and how long it waits. Not `PartialEq`: a resolver is a
/// function pointer, and those don't compare meaningfully.
#[derive(Clone, Copy, Debug)]
pub struct Opts {
    /// Time to open the connection, TLS handshake included.
    pub connect: Duration,
    /// Longest wait for any one read; `None` waits as long as `overall` allows.
    /// Each read starts the wait again, so a stream that keeps sending (SSE)
    /// is never cut by it, only one that goes quiet.
    pub read: Option<Duration>,
    /// Longest wait for any one write; `None` waits as long as `overall` allows.
    pub write: Option<Duration>,
    /// Whole request, connect to last body byte; `None` has no cap.
    pub overall: Option<Duration>,
    /// Redirect limit, counted as ureq 2 counts it: `0` hands the 3xx back as
    /// the answer; `n` follows up to `n - 1` and fails on the `n`th.
    pub redirects: u32,
    /// Dial public addresses only (and nothing while Offline only is on).
    pub public_only: bool,
    /// Dial through the proxy named in `ALL_PROXY`, `HTTPS_PROXY` or
    /// `HTTP_PROXY` (either case, first set wins), read when the agent is
    /// built. Ignored when `public_only`, `loopback_self_signed` or
    /// `saved_host` is set: see [`Opts::reads_env_proxy`].
    pub proxy_from_env: bool,
    /// Dial through this resolver instead of the system's. Ignored when
    /// `public_only`, `saved_host` or `loopback_self_signed` is set, which
    /// dial through their own.
    pub resolve: Option<Resolve>,
    /// For a game client's API on this machine whose certificate is
    /// self-signed: accept any certificate, but dial loopback addresses only
    /// and `https` only, so the relaxed check can't reach another host.
    /// `public_only` wins (it refuses loopback, so nothing is dialed).
    pub loopback_self_signed: bool,
    /// Dial only the server [`with_saved_host`] names around the call: one the
    /// user saved by hand (a SearXNG URL), which may be on this computer or
    /// their own network. Addresses [`crate::ssrf::saved_host_ip_refused`]
    /// names stay refused, and with Offline only on every address must be
    /// local. No env proxy and no relaxed certificate check; `public_only` wins.
    pub saved_host: bool,
}

impl Opts {
    /// Whether [`agent`] reads the env proxy: only when asked and none of
    /// `public_only`, `loopback_self_signed` or `saved_host` is set. A proxy is
    /// dialed instead of the target, so the target's address would never reach
    /// the resolver that checks it.
    pub const fn reads_env_proxy(&self) -> bool {
        self.proxy_from_env && !self.public_only && !self.loopback_self_signed && !self.saved_host
    }
}

impl Default for Opts {
    /// ureq 2's own defaults: 30 s connect, no read, write or overall cap,
    /// 5 redirects, the system resolver.
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(30),
            read: None,
            write: None,
            overall: None,
            redirects: 5,
            public_only: false,
            proxy_from_env: false,
            resolve: None,
            loopback_self_signed: false,
            saved_host: false,
        }
    }
}

/// An agent built from [`Opts`]. Cheap to clone; clones share connections.
#[derive(Clone)]
pub struct Agent {
    inner: ureq::Agent,
    redirects: u32,
}

/// SHA-256 fingerprint of a DER-encoded X.509 certificate, formatted as
/// uppercase colon-separated hex pairs (`AB:CD:…`).
pub fn cert_sha256_fingerprint(der: &[u8]) -> String {
    let hex = crate::model_download::sha256_hex(der).to_ascii_uppercase();
    hex.as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// Normalize a SHA-256 certificate fingerprint string into canonical
/// uppercase colon-separated hex pairs (`AB:CD:…`), returning `None` if invalid.
pub fn normalize_cert_fingerprint(raw: &str) -> Option<String> {
    let hex: String = raw
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-' && !c.is_ascii_whitespace())
        .collect();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex.to_ascii_uppercase();
    Some(
        upper
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// Build an agent. An env proxy is read only when [`Opts::reads_env_proxy`]
/// says so: a proxy would be dialed instead of the target and skip the
/// public-only resolver.
pub fn agent(opts: Opts) -> Agent {
    build_agent(opts, None)
}

/// Build an HTTPS-only agent that pins the server's leaf X.509 certificate to
/// `expected_fingerprint` (SHA-256) and verifies the TLS handshake signature.
/// Fails closed if `expected_fingerprint` is invalid or the server presents any
/// other certificate.
pub fn agent_pinned_tls(opts: Opts, expected_fingerprint: &str) -> Result<Agent, String> {
    let expected = normalize_cert_fingerprint(expected_fingerprint)
        .ok_or_else(|| "Invalid or missing pinned TLS certificate fingerprint.".to_string())?;
    let config = pinned_client_config(Some(expected), None)?;
    Ok(build_agent(opts, Some(config)))
}

/// Shared slot populated with the server certificate's SHA-256 fingerprint
/// during [`agent_capturing_tls`] handshakes.
pub type ObservedCertFingerprint = Arc<Mutex<Option<String>>>;

/// Build an HTTPS-only agent for initial `POST /v1/pair` or pre-pair discovery,
/// recording the server's leaf certificate SHA-256 fingerprint while verifying
/// its TLS handshake signature.
pub fn agent_capturing_tls(opts: Opts) -> Result<(Agent, ObservedCertFingerprint), String> {
    let observed = Arc::new(Mutex::new(None));
    let config = pinned_client_config(None, Some(Arc::clone(&observed)))?;
    Ok((build_agent(opts, Some(config)), observed))
}

fn pinned_client_config(
    expected_fingerprint: Option<String>,
    observed_fingerprint: Option<Arc<Mutex<Option<String>>>>,
) -> Result<Arc<ClientConfig>, String> {
    // Workspace policy uses ring rather than aws-lc-rs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let supported = provider.signature_verification_algorithms;
    let verifier = PinnedTlsVerifier {
        expected_fingerprint,
        observed_fingerprint,
        supported,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("Couldn't configure TLS client: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

// ureq 3.6 does not infer its provider from rustls' Cargo features. Supply
// ring per agent rather than installing a process-wide default.
fn ring_tls_config(disable_verification: bool) -> ureq::tls::TlsConfig {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .disable_verification(disable_verification)
        .build()
}

fn build_agent(opts: Opts, pinned_tls: Option<Arc<ClientConfig>>) -> Agent {
    let proxy = if pinned_tls.is_none() && opts.reads_env_proxy() {
        env_proxy()
    } else {
        None
    };
    let mut config = ureq::Agent::config_builder()
        // A 4xx/5xx comes back as a response, so its body and Retry-After
        // can be read; `answer` turns it into `Error::Status`.
        .http_status_as_error(false)
        // ureq 3 reads the env proxy by default; only `env_proxy` may set one.
        .proxy(proxy)
        .tls_config(ring_tls_config(false))
        // ureq 2 counted the first request as a hop: see `Opts::redirects`.
        .max_redirects(opts.redirects.saturating_sub(1))
        .timeout_connect(Some(opts.connect))
        .timeout_per_read(opts.read)
        .timeout_per_write(opts.write)
        .timeout_global(opts.overall);
    let resolve: Resolve = if opts.public_only {
        crate::ssrf::public_only_resolve
    } else if opts.saved_host {
        saved_host_resolve
    } else if opts.loopback_self_signed {
        if pinned_tls.is_none() {
            config = config.https_only(true).tls_config(ring_tls_config(true));
        }
        loopback_only_resolve
    } else {
        opts.resolve.unwrap_or(system_resolve)
    };
    let connector = match pinned_tls {
        Some(tls_config) => {
            config = config.https_only(true);
            ConnectorKind::PinnedTls(PinnedTlsConnector::new(tls_config))
        }
        None => ConnectorKind::Default(DefaultConnector::new()),
    };
    let inner = ureq::Agent::with_parts(config.build(), TagConnect(connector), FnResolver(resolve));
    Agent {
        inner,
        redirects: opts.redirects,
    }
}

/// The proxy named in the env, read as ureq 2 read it: the first of these
/// that is set and parses, and no `NO_PROXY`.
fn env_proxy() -> Option<ureq::Proxy> {
    [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ]
    .iter()
    .filter_map(|name| std::env::var(name).ok())
    .find_map(|v| ureq::Proxy::new(&v).ok())
}

/// The system resolver, as ureq 2 used it.
fn system_resolve(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    Ok(netloc.to_socket_addrs()?.collect())
}

/// Loopback addresses only: anything else is refused before it is dialed.
pub fn loopback_only_resolve(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let all = system_resolve(netloc)?;
    if all.iter().any(|a| !a.ip().is_loopback()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refused non-loopback address {netloc}"),
        ));
    }
    Ok(all)
}

/// The refusal a [`Opts::saved_host`] call ends with when it is pointed at
/// anything but the saved server, or the server's name leads to an address it
/// may not use.
pub const SAVED_HOST_REFUSED: &str = "not an address the saved server may use";

thread_local! {
    static SAVED_HOST: RefCell<Option<(String, u16)>> = const { RefCell::new(None) };
}

/// Run `f` with `url`'s host and port as the one server that
/// [`Opts::saved_host`] calls on this thread may dial. A URL that doesn't
/// parse names none, so those calls are refused.
pub fn with_saved_host<R>(url: &str, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<(String, u16)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            SAVED_HOST.with(|s| *s.borrow_mut() = before);
        }
    }
    let saved = url::Url::parse(url.trim())
        .ok()
        .and_then(|u| Some((plain_host(u.host_str()?), u.port_or_known_default()?)));
    let _restore = Restore(SAVED_HOST.with(|s| s.replace(saved)));
    f()
}

/// `url`'s host as a call made from it dials it: parsed the WHATWG way, as
/// [`Request`] sends a URL, so `attacker。example`, `attacker%2Eexample` and
/// `[FD00:0::5]` read as `attacker.example` and `fd00::5`. No brackets, no
/// trailing dot, lower case; `None` when the URL has no host.
pub fn dialed_host(url: &str) -> Option<String> {
    let url = url::Url::parse(url.trim()).ok()?;
    url.host_str().map(plain_host)
}

/// A host as the saved server is matched: no brackets, no trailing dot,
/// lower case.
fn plain_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// The saved server's addresses, and nothing else: see [`Opts::saved_host`].
fn saved_host_resolve(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let saved = SAVED_HOST.with(|s| s.borrow().clone());
    saved_addrs(saved.as_ref(), netloc, system_resolve)
}

/// [`saved_host_resolve`] with the saved server and the lookup passed in. Any
/// other host or port is refused before a lookup goes out. An address the
/// server may not use is dropped (an mDNS answer carries the host's `fe80::`
/// next to its LAN address), and with none left the call is refused. Only
/// the addresses kept are dialed, so a name can't change its answer between
/// the check and the dial.
fn saved_addrs(
    saved: Option<&(String, u16)>,
    netloc: &str,
    lookup: impl Fn(&str) -> io::Result<Vec<SocketAddr>>,
) -> io::Result<Vec<SocketAddr>> {
    let refused = |what: &str| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{what}: {SAVED_HOST_REFUSED}"),
        )
    };
    let (host, port) = netloc.rsplit_once(':').unwrap_or((netloc, ""));
    let host = plain_host(host);
    let port = port.parse::<u16>().ok();
    if saved.is_none_or(|(h, p)| *h != host || Some(*p) != port) {
        return Err(refused(&host));
    }
    crate::offline::check_host(&host)
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    let all = lookup(netloc)?;
    if all.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("dns failed for {host}: no addresses"),
        ));
    }
    let (dropped, all): (Vec<SocketAddr>, Vec<SocketAddr>) = all
        .into_iter()
        .partition(|a| crate::ssrf::saved_host_ip_refused(&host, a.ip()));
    if let (Some(bad), true) = (dropped.first(), all.is_empty()) {
        return Err(refused(&format!("{host} → {}", bad.ip())));
    }
    // Offline only: a local name that leads off the network stays home. A
    // dual-stack host may answer with a global IPv6 beside its LAN address,
    // so only the addresses off this network are dropped.
    let all = if crate::offline::enabled() {
        let local: Vec<SocketAddr> = all
            .into_iter()
            .filter(|a| crate::offline::ip_is_local(a.ip()))
            .collect();
        if local.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                *crate::offline::OFFLINE_MSG,
            ));
        }
        local
    } else {
        all
    };
    Ok(all)
}

/// A [`Resolve`] on ureq 3's resolver trait: `public_only_resolve` (the
/// public-only resolver), the saved-server one, the loopback-only one, a caller's own, or the
/// system's. It is asked for every name ureq dials, a proxy's included. A
/// failure carries ureq 2's `resolve dns name '…'` text and counts as
/// [`TransportKind::Dns`].
struct FnResolver(Resolve);

impl fmt::Debug for FnResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FnResolver")
    }
}

impl Resolver for FnResolver {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &ureq::config::Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
            return Err(ureq::Error::BadUri(shown_url(&uri.to_string())));
        };
        let port = match (authority.port_u16(), scheme) {
            (Some(port), _) => port,
            (None, "http") => 80,
            (None, "https") => 443,
            _ => return Err(ureq::Error::BadUri(format!("unknown scheme: {scheme}"))),
        };
        let netloc = format!("{}:{port}", authority.host());
        let addrs = (self.0)(&netloc)
            .map_err(|e| Fail::Dns(format!("resolve dns name '{netloc}': {e}")).into_ureq())?;
        let mut out = self.empty();
        for addr in addrs.into_iter().take(MAX_ADDRS) {
            out.push(addr);
        }
        if out.is_empty() {
            let host = authority.host();
            return Err(Fail::Dns(format!("No ip address for {host}")).into_ureq());
        }
        Ok(out)
    }
}

/// ureq 3's own connector chain (CONNECT proxy, TCP, rustls) or a pinned
/// self-signed TLS connector, with each failure to open the connection marked
/// as one, as ureq 2 reported it. A timeout keeps its own reason.
#[derive(Debug)]
struct TagConnect(ConnectorKind);

#[derive(Debug)]
enum ConnectorKind {
    Default(DefaultConnector),
    PinnedTls(PinnedTlsConnector),
}

impl Connector<()> for ConnectorKind {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        match self {
            ConnectorKind::Default(c) => c.connect(details, chained),
            ConnectorKind::PinnedTls(c) => c.connect(details, chained),
        }
    }
}

impl Connector<()> for TagConnect {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let open = self.0.connect(details, chained).map_err(|e| match e {
            ureq::Error::Timeout(_)
            | ureq::Error::ConnectProxyFailed(_)
            | ureq::Error::Other(_) => e,
            other => Fail::Connect(other).into_ureq(),
        })?;
        Ok(open.map(|inner| Box::new(StopAware::new(inner)) as Box<dyn Transport>))
    }
}

#[derive(Debug)]
struct PinnedTlsVerifier {
    expected_fingerprint: Option<String>,
    observed_fingerprint: Option<Arc<Mutex<Option<String>>>>,
    supported: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedTlsVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let got = cert_sha256_fingerprint(end_entity.as_ref());
        if let Some(expected) = &self.expected_fingerprint {
            if !crate::pair::ct_eq(got.as_bytes(), expected.as_bytes()) {
                return Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ));
            }
        }
        if let Some(slot) = &self.observed_fingerprint {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(got);
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported.supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedTlsConnector {
    tcp: TcpConnector,
    config: Arc<ClientConfig>,
}

impl PinnedTlsConnector {
    fn new(config: Arc<ClientConfig>) -> Self {
        Self {
            tcp: TcpConnector::default(),
            config,
        }
    }
}

impl Connector<()> for PinnedTlsConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if !details.needs_tls() {
            return Err(ureq::Error::BadUri(
                "Plaintext HTTP is not allowed for pinned TLS connections".into(),
            ));
        }
        let Some(ureq::unversioned::transport::Either::B(tcp)) =
            self.tcp.connect(details, chained)?
        else {
            return Err(ureq::Error::ConnectionFailed);
        };
        let Some(auth) = details.uri.authority() else {
            return Err(ureq::Error::BadUri("Missing host for TLS".into()));
        };
        let raw_host = auth.host().trim_start_matches('[').trim_end_matches(']');
        let name = ServerName::try_from(raw_host)
            .map_err(|_| ureq::Error::BadUri("Invalid TLS server name".into()))?
            .to_owned();
        let mut conn = ClientConnection::new(Arc::clone(&self.config), name)?;
        let boxed: Box<dyn Transport> = Box::new(tcp);
        let mut sock = TransportAdapter::new(boxed, details.current_time.clone());
        sock.set_timeout(details.timeout);
        conn.complete_io(&mut sock)?;
        let stream = StreamOwned { conn, sock };
        let buffers = LazyBuffers::new(
            details.config.input_buffer_size(),
            details.config.output_buffer_size(),
        );
        Ok(Some(Box::new(PinnedTlsTransport { buffers, stream })))
    }
}

struct PinnedTlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for PinnedTlsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedTlsTransport").finish()
    }
}

impl Transport for PinnedTlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output)?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

/// How often a wait on the network looks at the Stop switch.
pub const STOP_POLL: Duration = Duration::from_millis(100);

/// The text of the error a call ends with when its Stop switch is pressed.
pub const STOPPED: &str = "stopped";

/// A Stop switch for the calls made inside [`with_stop`]: once it reads
/// pressed, a call waiting on its answer, or a body read waiting on the next
/// bytes, ends within [`STOP_POLL`] and the connection is closed, never kept
/// for reuse. A closed connection is how the server learns to stop: a model
/// server that keeps generating for a reader that left still bills for it,
/// and a local model keeps the GPU busy.
#[derive(Clone)]
pub struct StopSwitch(Arc<dyn Fn() -> bool + Send + Sync>);

impl StopSwitch {
    /// A switch that reads `pressed` each time a wait looks.
    pub fn new(pressed: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(pressed))
    }

    fn pressed(&self) -> bool {
        (self.0)()
    }
}

impl fmt::Debug for StopSwitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StopSwitch").field(&self.pressed()).finish()
    }
}

thread_local! {
    static STOP: RefCell<Option<StopSwitch>> = const { RefCell::new(None) };
}

/// Run `f` with `stop` as the Stop switch of every call it makes on this
/// thread. A body taken with [`Response::into_reader`] inside `f` keeps the
/// switch, so a reader thread that reads it later still stops.
pub fn with_stop<R>(stop: &StopSwitch, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<StopSwitch>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            STOP.with(|s| *s.borrow_mut() = before);
        }
    }
    let _restore = Restore(STOP.with(|s| s.replace(Some(stop.clone()))));
    f()
}

fn current_stop() -> Option<StopSwitch> {
    STOP.with(|s| s.borrow().clone())
}

/// True for the error a call or body read ends with once its switch is pressed.
pub fn is_stopped(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::ConnectionAborted && e.to_string() == STOPPED
}

fn stopped() -> ureq::Error {
    ureq::Error::Io(io::Error::new(io::ErrorKind::ConnectionAborted, STOPPED))
}

/// Every connection, wrapped: with no switch on the thread that waits, each
/// call goes straight through. With one, a wait is cut into [`STOP_POLL`]
/// slices with the switch read between them, inside the same overall and
/// per-read limits.
#[derive(Debug)]
struct StopAware {
    inner: Box<dyn Transport>,
    stopped: bool,
}

impl StopAware {
    fn new(inner: Box<dyn Transport>) -> Self {
        Self {
            inner,
            stopped: false,
        }
    }
}

impl Transport for StopAware {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        if current_stop().is_some_and(|s| s.pressed()) {
            self.stopped = true;
            return Err(stopped());
        }
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let Some(stop) = current_stop() else {
            return self.inner.await_input(timeout);
        };
        let limit = timeout.for_read();
        let started = Instant::now();
        loop {
            if stop.pressed() {
                self.stopped = true;
                return Err(stopped());
            }
            let (slice, last) = if limit.after.is_not_happening() {
                (STOP_POLL, false)
            } else {
                let left = limit.after.saturating_sub(started.elapsed());
                if left.is_zero() {
                    return Err(ureq::Error::Timeout(limit.reason));
                }
                (left.min(STOP_POLL), left <= STOP_POLL)
            };
            let next = NextTimeout {
                after: slice.into(),
                reason: limit.reason,
                per_read: None,
                per_write: timeout.per_write,
            };
            match self.inner.await_input(next) {
                Err(ureq::Error::Timeout(_)) if !last => continue,
                other => return other,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        !self.stopped && self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

/// What the resolver and connector above hand back inside `ureq::Error::Other`.
#[derive(Debug)]
enum Fail {
    /// Text after `Dns Failed: `.
    Dns(String),
    /// The error that kept the connection from opening.
    Connect(ureq::Error),
}

impl Fail {
    fn into_ureq(self) -> ureq::Error {
        ureq::Error::Other(Box::new(self))
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Dns(m) => write!(f, "Dns Failed: {m}"),
            Fail::Connect(e) => write!(f, "Connection Failed: {e}"),
        }
    }
}

impl std::error::Error for Fail {}

impl Agent {
    pub fn get(&self, url: &str) -> Request {
        self.request(Method::GET, url)
    }

    pub fn head(&self, url: &str) -> Request {
        self.request(Method::HEAD, url)
    }

    pub fn post(&self, url: &str) -> Request {
        self.request(Method::POST, url)
    }

    pub fn put(&self, url: &str) -> Request {
        self.request(Method::PUT, url)
    }

    fn request(&self, method: Method, url: &str) -> Request {
        Request {
            agent: self.clone(),
            method,
            url: url.to_string(),
            headers: Vec::new(),
            timeout: None,
            any_status: false,
        }
    }
}

/// Resolve an HTTP redirect against the URL that supplied it. Callers must
/// validate the resulting destination before making a new request.
pub fn resolve_redirect(url: &str, location: &str) -> Result<String, String> {
    url::Url::parse(url)
        .and_then(|base| base.join(location))
        .map(Into::into)
        .map_err(|e| e.to_string())
}

/// GET `url` and follow up to `max_hops` redirects by hand, for an agent built
/// with `redirects: 0`. `check` sees every URL before it is dialed; `headers`
/// go on every hop, so a `range` reaches the CDN a release or model host
/// redirects to (sent only to the first host, a resumed download starts
/// over); a relative `Location` resolves against the URL that sent it.
/// `what` finishes the error text: "while downloading the engine".
pub fn get_following(
    agent: &Agent,
    url: &str,
    headers: &[(&str, &str)],
    max_hops: usize,
    what: &str,
    check: &dyn Fn(&str) -> Result<(), String>,
) -> Result<Response, String> {
    let mut url = url.to_string();
    for _ in 0..=max_hops {
        check(&url)?;
        let mut req = agent.get(&url);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req.call().map_err(|e| e.to_string())?;
        let status = resp.status();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(resp);
        }
        let location = resp
            .header("location")
            .ok_or_else(|| format!("redirect missing Location {what} (HTTP {status})"))?;
        url = resolve_redirect(&url, location)
            .map_err(|e| format!("bad redirect Location {what}: {e}"))?;
    }
    Err(format!("too many redirects {what}"))
}

/// One request, not sent until [`Request::call`].
#[must_use = "a request does nothing until it is called"]
pub struct Request {
    agent: Agent,
    method: Method,
    url: String,
    /// Names keep the caller's case; a second value for a name replaces the first.
    headers: Vec<(String, String)>,
    timeout: Option<Duration>,
    any_status: bool,
}

impl Request {
    /// Set a header, replacing one of the same name (in any case).
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Cap this request, connect to last body byte, at `limit`, in place of
    /// the agent's `overall`.
    pub fn timeout(self, limit: Duration) -> Self {
        Self {
            timeout: Some(limit),
            ..self
        }
    }

    /// Answer a 4xx/5xx as `Ok` too, so the caller reads its status, headers
    /// and whole body as it would a 2xx. No answer is still [`Error::Transport`].
    pub fn any_status(self) -> Self {
        Self {
            any_status: true,
            ..self
        }
    }

    /// Send it. A 4xx/5xx answer is [`Error::Status`] (unless
    /// [`Request::any_status`]); a 1xx-3xx is `Ok`.
    pub fn call(self) -> Result<Response, Error> {
        self.send(())
    }

    /// Send it with `body` as UTF-8 text. Sets no `Content-Type` of its own:
    /// name one with [`Request::header`]. Answers as [`Request::call`] does.
    pub fn send_string(self, body: &str) -> Result<Response, Error> {
        self.send(body)
    }

    /// Send it with `body` as is. Sets no `Content-Type` of its own: name one
    /// with [`Request::header`]. Answers as [`Request::call`] does.
    pub fn send_bytes(self, body: &[u8]) -> Result<Response, Error> {
        self.send(body)
    }

    /// Send `body` as compact JSON, with `Content-Type: application/json`
    /// unless one was named. Answers as [`Request::call`] does.
    pub fn send_json(self, body: impl serde::Serialize) -> Result<Response, Error> {
        let json = serde_json::to_vec(&body).map_err(|e| Error::Transport {
            kind: TransportKind::Other,
            message: format!("{}: Failed to serialize JSON: {e}", shown_url(&self.url)),
        })?;
        let named = self
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"));
        let req = if named {
            self
        } else {
            self.header("Content-Type", "application/json")
        };
        req.send(json)
    }

    fn send(self, body: impl ureq::AsSendBody) -> Result<Response, Error> {
        let Request {
            agent,
            method,
            url,
            headers,
            timeout,
            any_status,
        } = self;
        // Parsed the way ureq 2 parsed it, then handed on in its normal form;
        // a fragment is never sent.
        let mut parsed = url::Url::parse(&url).map_err(|e| Error::Transport {
            kind: TransportKind::Other,
            message: format!("Bad URL: failed to parse URL: {e}: {}", shown_url(&url)),
        })?;
        parsed.set_fragment(None);
        let url = parsed.as_str();
        let shown = shown_url(url);
        let other = |message: String| Error::Transport {
            kind: TransportKind::Other,
            message: format!("{shown}: {message}"),
        };
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let req = builder
            .body(body)
            .map_err(|e| other(format!("Bad Header: {e}")))?;
        let req = match timeout {
            Some(limit) => agent
                .inner
                .configure_request(req)
                .timeout_global(Some(limit))
                .build(),
            None => req,
        };
        let resp = agent
            .inner
            .run(req)
            .map_err(|e| Error::from_ureq(&shown, agent.redirects, e))?;
        let code = resp.status().as_u16();
        // ureq 2 with a limit of 1 refused the first 3xx; ureq 3 at 0 hands it back.
        if agent.redirects == 1 && (300..399).contains(&code) {
            return Err(other(too_many_redirects(1)));
        }
        if code >= 400 && !any_status {
            return Err(Error::from_status(resp));
        }
        Ok(Response(resp))
    }
}

/// A URL as error text shows it: no user info, query or fragment. A caller
/// may put a key in the query (the Steam Web API takes `?key=`) or a password
/// in the address, and error text reaches the screen, logs and the model.
fn shown_url(url: &str) -> String {
    let bare = url.split(['?', '#']).next().unwrap_or(url);
    let Some((scheme, rest)) = bare.split_once("://") else {
        return bare.to_string();
    };
    let (authority, path) = rest.split_at(rest.find(['/', '\\']).unwrap_or(rest.len()));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}

/// `text` with every URL in it as [`shown_url`] shows it (ureq's own messages
/// can quote the address).
fn shown_urls_in(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            if word.contains("://") {
                shown_url(word)
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn too_many_redirects(limit: u32) -> String {
    format!("Too Many Redirects: reached max redirects ({limit})")
}

/// An answer: 1xx-3xx, or any status after [`Request::any_status`].
pub struct Response(ureq::http::Response<ureq::Body>);

impl Response {
    pub fn status(&self) -> u16 {
        self.0.status().as_u16()
    }

    /// A header's value; the name is matched without regard to case. `None`
    /// when the value isn't visible ASCII.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.0.headers().get(name)?.to_str().ok()
    }

    /// Every header as sent (names lowercased); a value that isn't visible
    /// ASCII is skipped.
    pub fn headers(&self) -> Vec<(String, String)> {
        self.0
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|v| (name.as_str().to_string(), v.to_string()))
            })
            .collect()
    }

    /// `Content-Type` up to its first `;`, as sent (case kept, no trim);
    /// `text/plain` when the header is missing.
    pub fn content_type(&self) -> &str {
        self.header("content-type")
            .map(|v| v.split(';').next().unwrap_or(v))
            .unwrap_or("text/plain")
    }

    /// The body, unbounded: cap it with `Read::take`. A read that times out
    /// is `io::ErrorKind::TimedOut`.
    /// A [`with_stop`] switch around this call is kept by the reader.
    pub fn into_reader(self) -> Box<dyn Read + Send + Sync + 'static> {
        Box::new(BodyReader {
            body: self.0.into_body().into_reader(),
            stop: current_stop(),
        })
    }

    /// The body as text (invalid UTF-8 replaced), refused past 10 MB.
    pub fn into_string(self) -> io::Result<String> {
        let mut buf = Vec::new();
        self.into_reader()
            .take(INTO_STRING_LIMIT as u64 + 1)
            .read_to_end(&mut buf)?;
        if buf.len() > INTO_STRING_LIMIT {
            return Err(io::Error::other("response too big for into_string"));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// The body parsed as JSON, unbounded. A parse failure reads
    /// `Failed to read JSON: …`; a read that timed out stays `TimedOut`.
    pub fn into_json<T: serde::de::DeserializeOwned>(self) -> io::Result<T> {
        serde_json::from_reader(self.into_reader()).map_err(|e| {
            if e.io_error_kind() == Some(io::ErrorKind::TimedOut) {
                return io::Error::new(io::ErrorKind::TimedOut, e.to_string());
            }
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Failed to read JSON: {e}"),
            )
        })
    }
}

/// ureq 3's body reader, with a timeout (any of ureq's, wrapped in an
/// `io::Error`) read back as `TimedOut` with ureq 2's text, and a pressed
/// Stop switch as [`is_stopped`]. The switch the body was taken under goes
/// with it to whichever thread reads it.
struct BodyReader {
    body: ureq::BodyReader<'static>,
    stop: Option<StopSwitch>,
}

impl Read for BodyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = match &self.stop {
            Some(stop) => with_stop(stop, || self.body.read(buf)),
            None => self.body.read(buf),
        };
        // A body that runs to the close of the connection ends when Stop
        // hangs up, which reads as a clean end. Name it as the Stop it was.
        if matches!(read, Ok(0))
            && !buf.is_empty()
            && self.stop.as_ref().is_some_and(StopSwitch::pressed)
        {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, STOPPED));
        }
        read.map_err(|e| {
            let inner = e
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<ureq::Error>());
            match inner {
                Some(ureq::Error::Timeout(_)) => {
                    io::Error::new(io::ErrorKind::TimedOut, "timed out reading response")
                }
                Some(ureq::Error::Io(io)) if is_stopped(io) => {
                    io::Error::new(io::ErrorKind::ConnectionAborted, STOPPED)
                }
                _ => e,
            }
        })
    }
}

/// Why a request has no 1xx-3xx answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The server answered 4xx/5xx.
    Status {
        code: u16,
        /// The first [`STATUS_BODY_CAP`] bytes, lossy UTF-8.
        body: String,
        /// The `Retry-After` header as sent (seconds or an HTTP date).
        retry_after: Option<String>,
        /// What `Display` shows: `{url}: status code {code}`.
        message: String,
    },
    /// No answer: bad URL, refused address, DNS, connect, TLS, timeout or read.
    Transport {
        kind: TransportKind,
        message: String,
    },
}

/// What failed when there was no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    /// The name didn't resolve, or the public-only (or loopback-only)
    /// resolver refused it.
    Dns,
    /// The connection couldn't be opened: refused, unreachable, timed out, or
    /// the TLS handshake failed (a bad certificate included).
    Connect,
    /// A read or write failed or timed out after connecting.
    Io,
    /// Anything else: bad URL or scheme, a malformed answer, too many
    /// redirects, a proxy that refused the tunnel.
    Other,
}

impl Error {
    /// The 4xx/5xx code, if the server answered.
    pub fn status(&self) -> Option<u16> {
        match self {
            Error::Status { code, .. } => Some(*code),
            Error::Transport { .. } => None,
        }
    }

    fn from_status(resp: ureq::http::Response<ureq::Body>) -> Self {
        use ureq::ResponseExt;
        let code = resp.status().as_u16();
        let message = format!(
            "{}: status code {code}",
            shown_url(&resp.get_uri().to_string())
        );
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut buf = Vec::new();
        let _ = Response(resp)
            .into_reader()
            .take(STATUS_BODY_CAP as u64)
            .read_to_end(&mut buf);
        Error::Status {
            code,
            body: String::from_utf8_lossy(&buf).into_owned(),
            retry_after,
            message,
        }
    }

    /// Kind and text as ureq 2 gave them: `{url}: {what failed}: {detail}`.
    fn from_ureq(url: &str, redirects: u32, err: ureq::Error) -> Self {
        use ureq::Timeout;
        use TransportKind::{Connect, Dns, Io, Other};
        let (kind, what) = match err {
            ureq::Error::Other(boxed) => match boxed.downcast::<Fail>() {
                Ok(fail) => match *fail {
                    Fail::Dns(m) => (Dns, format!("Dns Failed: {m}")),
                    Fail::Connect(ureq::Error::Io(e)) => {
                        (Connect, format!("Connection Failed: Connect error: {e}"))
                    }
                    Fail::Connect(e) => (Connect, format!("Connection Failed: {e}")),
                },
                Err(other) => (Other, other.to_string()),
            },
            ureq::Error::Timeout(Timeout::Connect) => (
                Connect,
                "Connection Failed: Connect error: connection timed out".to_string(),
            ),
            ureq::Error::Timeout(Timeout::Resolve) => {
                (Dns, "Dns Failed: timed out resolving".to_string())
            }
            ureq::Error::Timeout(Timeout::PerWrite | Timeout::SendRequest | Timeout::SendBody) => {
                (Io, "Network Error: timed out writing request".to_string())
            }
            ureq::Error::Timeout(_) => {
                (Io, "Network Error: timed out reading response".to_string())
            }
            ureq::Error::Io(e) => (Io, format!("Network Error: {e}")),
            ureq::Error::HostNotFound => (Dns, "Dns Failed".to_string()),
            ureq::Error::ConnectionFailed => (Connect, "Connection Failed".to_string()),
            ureq::Error::TooManyRedirects => (Other, too_many_redirects(redirects)),
            ureq::Error::BadUri(m) => (Other, format!("Bad URL: {}", shown_urls_in(&m))),
            ureq::Error::Protocol(e) => (Other, format!("Bad Status: {e}")),
            ureq::Error::Http(e) => (Other, format!("Bad Header: {e}")),
            ureq::Error::ConnectProxyFailed(m) => (Other, format!("Proxy failed to connect: {m}")),
            other => (Other, other.to_string()),
        };
        Error::Transport {
            kind,
            message: format!("{url}: {what}"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Status { message, .. } | Error::Transport { message, .. } => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;
    use std::time::Instant;

    /// Loopback server: answers `replies` in order, one per connection, and
    /// returns each request's head followed by its `Content-Length` body.
    fn serve(replies: Vec<String>) -> (u16, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for reply in replies {
                let (mut sock, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && sock.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let text = String::from_utf8_lossy(&head).to_ascii_lowercase();
                let len = text
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |n| n.trim().parse::<usize>().unwrap());
                let mut body = vec![0u8; len];
                sock.read_exact(&mut body).unwrap();
                head.extend_from_slice(&body);
                heads.push(String::from_utf8_lossy(&head).into_owned());
                sock.write_all(reply.as_bytes()).unwrap();
            }
            heads
        });
        (port, handle)
    }

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn get_following_sends_its_headers_on_every_hop_and_resolves_relative_locations() {
        let (port, server) = serve(vec![
            reply("302 Found", "Location: /files/v1/engine.zip\r\n", ""),
            reply("302 Found", "Location: part.zip\r\n", ""),
            reply(
                "206 Partial Content",
                "Content-Range: bytes 4-9/10\r\n",
                "567890",
            ),
        ]);
        let agent = agent(Opts {
            redirects: 0,
            ..Default::default()
        });
        let seen = std::sync::Mutex::new(Vec::new());
        let check = |u: &str| {
            seen.lock().unwrap().push(u.to_string());
            Ok(())
        };
        let start = format!("http://127.0.0.1:{port}/releases/engine");
        let resp = get_following(
            &agent,
            &start,
            &[("range", "bytes=4-")],
            5,
            "while downloading the engine",
            &check,
        )
        .unwrap();
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.into_string().unwrap(), "567890");
        let heads = server.join().unwrap();
        assert_eq!(heads.len(), 3);
        assert!(
            heads.iter().all(|h| h.contains("range: bytes=4-")),
            "{heads:?}"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                start.clone(),
                format!("http://127.0.0.1:{port}/files/v1/engine.zip"),
                format!("http://127.0.0.1:{port}/files/v1/part.zip"),
            ]
        );
    }

    #[test]
    fn get_following_stops_where_check_refuses_and_after_max_hops() {
        let (port, server) = serve(vec![reply(
            "302 Found",
            "Location: https://elsewhere.example/x\r\n",
            "",
        )]);
        let agent = agent(Opts {
            redirects: 0,
            ..Default::default()
        });
        let only_loopback = |u: &str| {
            if u.starts_with("http://127.0.0.1:") {
                Ok(())
            } else {
                Err(format!("refused {u}"))
            }
        };
        let err = get_following(
            &agent,
            &format!("http://127.0.0.1:{port}/a"),
            &[],
            5,
            "while downloading the model",
            &only_loopback,
        )
        .err()
        .expect("an error");
        assert_eq!(err, "refused https://elsewhere.example/x");
        server.join().unwrap();

        let (port, server) = serve(vec![
            reply("302 Found", "Location: /b\r\n", ""),
            reply("302 Found", "Location: /c\r\n", ""),
        ]);
        let err = get_following(
            &agent,
            &format!("http://127.0.0.1:{port}/a"),
            &[],
            1,
            "while downloading the model",
            &|_| Ok(()),
        )
        .err()
        .expect("an error");
        assert_eq!(err, "too many redirects while downloading the model");
        server.join().unwrap();
    }

    #[test]
    fn defaults_are_ureq2s_own() {
        let o = Opts::default();
        assert_eq!(o.connect, Duration::from_secs(30));
        assert_eq!((o.read, o.write, o.overall), (None, None, None));
        assert_eq!(o.redirects, 5);
        assert!(!o.public_only);
        assert!(!o.proxy_from_env);
        assert!(!o.reads_env_proxy());
        assert!(o.resolve.is_none());
        assert!(!o.loopback_self_signed);
    }

    /// ureq 3 writes header names in lower case (HTTP names are
    /// case-insensitive); the tests read what went on the wire that way.
    #[test]
    fn ok_answer_reads_status_header_body_and_sends_headers() {
        let (port, server) = serve(vec![reply("200 OK", "X-Probe: yes\r\n", "hello")]);
        let resp = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/props"))
            .header("Authorization", "Bearer t0k")
            .call()
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.header("x-probe"), Some("yes"));
        assert_eq!(resp.into_string().unwrap(), "hello");
        let heads = server.join().unwrap();
        assert!(heads[0].starts_with("GET /props HTTP/1.1\r\n"), "{heads:?}");
        assert!(
            heads[0].contains("authorization: Bearer t0k\r\n"),
            "{heads:?}"
        );
    }

    #[test]
    fn status_error_keeps_code_body_and_retry_after() {
        let (port, server) = serve(vec![reply(
            "429 Too Many Requests",
            "Retry-After: 7\r\n",
            "slow down",
        )]);
        let url = format!("http://127.0.0.1:{port}/x");
        let err = agent(Opts::default()).get(&url).call().err().unwrap();
        server.join().unwrap();
        assert_eq!(err.status(), Some(429));
        assert_eq!(err.to_string(), format!("{url}: status code 429"));
        match err {
            Error::Status {
                code,
                body,
                retry_after,
                ..
            } => {
                assert_eq!(code, 429);
                assert_eq!(body, "slow down");
                assert_eq!(retry_after.as_deref(), Some("7"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn status_error_text_leaves_out_the_query() {
        let (port, server) = serve(vec![reply("403 Forbidden", "", "bad key")]);
        let base = format!("http://127.0.0.1:{port}/v1/");
        let err = agent(Opts::default())
            .get(&format!("{base}?key=sk-abcdefghijklmnopqrstuv&appid=7#top"))
            .call()
            .err()
            .unwrap();
        server.join().unwrap();
        assert_eq!(err.status(), Some(403));
        assert_eq!(err.to_string(), format!("{base}: status code 403"));
    }

    #[test]
    fn shown_urls_drop_user_info_query_and_fragment() {
        assert_eq!(
            shown_url("https://user:secret@h.example:8443/a/b?key=1#top"),
            "https://h.example:8443/a/b"
        );
        assert_eq!(shown_url("https://h.example?key=1"), "https://h.example");
        assert_eq!(shown_url("not a url?key=1"), "not a url");
        assert_eq!(
            shown_urls_in("https://u:p@h.example/x?key=1 is missing host"),
            "https://h.example/x is missing host"
        );
    }

    #[test]
    fn transport_error_text_leaves_out_the_query() {
        // A port nobody listens on: the connect is refused.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let base = format!("http://127.0.0.1:{port}/v1/");
        let err = agent(Opts::default())
            .get(&format!("{base}?key=sk-abcdefghijklmnopqrstuv&appid=7"))
            .call()
            .err()
            .unwrap();
        let text = err.to_string();
        assert!(text.starts_with(&format!("{base}: ")), "{text}");
        assert!(!text.contains("abcdefghijklmnopqrstuv"), "{text}");
        assert!(!text.contains("appid"), "{text}");
        let err = agent(Opts::default())
            .get(&format!("http://user:secret@127.0.0.1:{port}/v1/?key=x"))
            .call()
            .err()
            .unwrap();
        let text = err.to_string();
        assert!(text.starts_with(&format!("{base}: ")), "{text}");
        assert!(!text.contains("secret"), "{text}");
    }

    #[test]
    fn status_error_body_is_capped() {
        let big = "a".repeat(STATUS_BODY_CAP + 100);
        let (port, server) = serve(vec![reply("500 Internal Server Error", "", &big)]);
        let err = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/"))
            .call()
            .err()
            .unwrap();
        server.join().unwrap();
        match err {
            Error::Status {
                body, retry_after, ..
            } => {
                assert_eq!(body.len(), STATUS_BODY_CAP);
                assert_eq!(retry_after, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn redirects_zero_hands_back_the_3xx() {
        let (port, server) = serve(vec![reply("302 Found", "Location: /next\r\n", "")]);
        let resp = agent(Opts {
            redirects: 0,
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/start"))
        .call()
        .unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(resp.header("location"), Some("/next"));
        assert_eq!(server.join().unwrap().len(), 1, "one request, no follow");
    }

    #[test]
    fn default_agent_follows_a_redirect() {
        let (port, server) = serve(vec![
            reply("302 Found", "Location: /next\r\n", ""),
            reply("200 OK", "", "there"),
        ]);
        let resp = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/start"))
            .call()
            .unwrap();
        assert_eq!(resp.into_string().unwrap(), "there");
        let heads = server.join().unwrap();
        assert!(heads[1].starts_with("GET /next "), "{heads:?}");
    }

    /// A lookup that answers `addrs` and counts how often it was asked.
    fn answers<'a>(
        addrs: &'static [&'static str],
        asked: &'a std::cell::Cell<usize>,
    ) -> impl Fn(&str) -> io::Result<Vec<SocketAddr>> + 'a {
        move |_| {
            asked.set(asked.get() + 1);
            Ok(addrs.iter().map(|a| a.parse().unwrap()).collect())
        }
    }

    #[test]
    fn the_saved_server_dials_its_own_host_and_port_and_no_reserved_address() {
        let saved = ("searx.example".to_string(), 80);
        let asked = std::cell::Cell::new(0);
        let addr = |a: &str| a.parse::<SocketAddr>().unwrap();
        assert_eq!(
            saved_addrs(
                Some(&saved),
                "Searx.Example.:80",
                answers(&["192.168.1.5:80"], &asked)
            )
            .unwrap(),
            [addr("192.168.1.5:80")]
        );
        // An address it may not use is dropped; the rest are dialed.
        assert_eq!(
            saved_addrs(
                Some(&saved),
                "searx.example:80",
                answers(&["93.184.216.34:80", "127.0.0.1:80"], &asked),
            )
            .unwrap(),
            [addr("93.184.216.34:80")]
        );
        assert_eq!(
            saved_addrs(
                Some(&saved),
                "searx.example:80",
                answers(&["[fe80::1%2]:80", "192.168.1.5:80"], &asked),
            )
            .unwrap(),
            [addr("192.168.1.5:80")]
        );
        // With none left, the call is refused and says which address it was.
        let err = saved_addrs(
            Some(&saved),
            "searx.example:80",
            answers(&["169.254.169.254:80", "127.0.0.1:80"], &asked),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            err.to_string(),
            format!("searx.example → 169.254.169.254: {SAVED_HOST_REFUSED}")
        );
        assert_eq!(asked.get(), 4);
        // Another host or port, or no saved server: refused before any lookup.
        for (saved, netloc) in [
            (Some(&saved), "other.example:80"),
            (Some(&saved), "searx.example:81"),
            (None, "searx.example:80"),
        ] {
            let err = saved_addrs(saved, netloc, answers(&["192.168.1.5:80"], &asked)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{netloc}");
            assert!(err.to_string().ends_with(SAVED_HOST_REFUSED), "{err}");
        }
        assert_eq!(asked.get(), 4);
        let local = ("localhost".to_string(), 8888);
        assert_eq!(
            saved_addrs(
                Some(&local),
                "localhost:8888",
                answers(&["127.0.0.1:8888", "[::1]:8888"], &asked)
            )
            .unwrap()
            .len(),
            2
        );
        let v6 = ("fd00::5".to_string(), 8888);
        assert!(saved_addrs(
            Some(&v6),
            "[fd00::5]:8888",
            answers(&["[fd00::5]:8888"], &asked)
        )
        .is_ok());
    }

    #[test]
    fn the_dialed_host_is_read_as_a_request_sends_it() {
        assert_eq!(
            dialed_host("http://Searx\u{3002}Home\u{ff0e}Example./x").as_deref(),
            Some("searx.home.example")
        );
        assert_eq!(
            dialed_host("http://searx%2Ehome%2Eexample").as_deref(),
            Some("searx.home.example")
        );
        assert_eq!(
            dialed_host("http://[FD00:0:0::0005]:8888").as_deref(),
            Some("fd00::5")
        );
        assert_eq!(dialed_host("http://127.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(dialed_host("searx.example"), None);
    }

    #[test]
    fn offline_only_keeps_the_saved_server_on_this_network() {
        let _offline = crate::offline::force_for_thread(true);
        let asked = std::cell::Cell::new(0);
        let public = ("searx.example".to_string(), 443);
        let err = saved_addrs(
            Some(&public),
            "searx.example:443",
            answers(&["192.168.1.5:443"], &asked),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), *crate::offline::OFFLINE_MSG);
        assert_eq!(asked.get(), 0, "no lookup leaves the computer");
        let lan = ("nas.lan".to_string(), 8888);
        let err = saved_addrs(
            Some(&lan),
            "nas.lan:8888",
            answers(&["93.184.216.34:8888"], &asked),
        )
        .unwrap_err();
        assert_eq!(err.to_string(), *crate::offline::OFFLINE_MSG);
        assert!(saved_addrs(
            Some(&lan),
            "nas.lan:8888",
            answers(&["192.168.1.5:8888"], &asked)
        )
        .is_ok());
        let dual = saved_addrs(
            Some(&lan),
            "nas.lan:8888",
            answers(
                &["[2001:db8::5]:8888", "192.168.1.5:8888", "[fd00::5]:8888"],
                &asked,
            ),
        )
        .unwrap();
        assert_eq!(
            dual,
            ["192.168.1.5:8888", "[fd00::5]:8888"].map(|a| a.parse::<SocketAddr>().unwrap())
        );
    }

    #[test]
    fn a_saved_host_agent_dials_the_saved_server_only() {
        let (port, server) = serve(vec![reply("200 OK", "", "found")]);
        let url = format!("http://127.0.0.1:{port}/search");
        let saved = agent(Opts {
            saved_host: true,
            redirects: 0,
            overall: Some(Duration::from_secs(5)),
            ..Opts::default()
        });
        let body = with_saved_host(&format!("http://127.0.0.1:{port}"), || {
            saved.get(&url).call().unwrap().into_string().unwrap()
        });
        assert_eq!(body, "found");
        assert_eq!(server.join().unwrap().len(), 1);
        // Outside `with_saved_host`, or named for another port, nothing is dialed.
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let other_url = format!("http://127.0.0.1:{}/", other.local_addr().unwrap().port());
        for err in [
            saved.get(&other_url).call().err().unwrap(),
            with_saved_host(&url, || saved.get(&other_url).call().err().unwrap()),
        ] {
            assert!(
                matches!(
                    &err,
                    Error::Transport {
                        kind: TransportKind::Dns,
                        ..
                    }
                ),
                "{err:?}"
            );
            assert!(err.to_string().contains(SAVED_HOST_REFUSED), "{err}");
        }
        assert!(other.accept().is_err(), "nothing may connect");
    }

    #[test]
    fn public_only_wins_over_the_saved_host_and_neither_reads_the_env_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!(
            "http://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        let opts = Opts {
            public_only: true,
            saved_host: true,
            overall: Some(Duration::from_secs(1)),
            ..Opts::default()
        };
        let err = with_saved_host(&url, || agent(opts).get(&url).call().err().unwrap());
        assert!(
            err.to_string()
                .contains("refused non-public address 127.0.0.1"),
            "{err}"
        );
        assert!(listener.accept().is_err(), "nothing may connect");
        let saved_only = Opts {
            saved_host: true,
            proxy_from_env: true,
            ..Opts::default()
        };
        assert!(!saved_only.reads_env_proxy());
    }

    #[test]
    fn public_only_refuses_loopback_before_dialing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = agent(Opts {
            public_only: true,
            overall: Some(Duration::from_secs(1)),
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/"))
        .call()
        .err()
        .unwrap();
        // ureq reports a resolver refusal as a DNS failure.
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Dns,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(listener.accept().is_err(), "nothing may connect");
    }

    #[test]
    fn overall_timeout_ends_a_stalled_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(2));
            drop(sock);
        });
        let started = Instant::now();
        let err = agent(Opts {
            overall: Some(Duration::from_millis(200)),
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/"))
        .call()
        .err()
        .unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Io,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2), "timed out late");
        server.join().unwrap();
    }

    #[test]
    fn post_sends_the_string_body_with_the_named_content_type() {
        let (port, server) = serve(vec![reply("200 OK", "", "{\"ok\":true}")]);
        let resp = agent(Opts::default())
            .post(&format!("http://127.0.0.1:{port}/token"))
            .header("content-type", "application/x-www-form-urlencoded")
            .send_string("a=1&b=%C3%A9")
            .unwrap();
        assert_eq!(resp.into_string().unwrap(), "{\"ok\":true}");
        let req = &server.join().unwrap()[0];
        assert!(req.starts_with("POST /token HTTP/1.1\r\n"), "{req:?}");
        assert!(
            req.contains("content-type: application/x-www-form-urlencoded\r\n"),
            "{req:?}"
        );
        assert!(req.contains("content-length: 12\r\n"), "{req:?}");
        assert!(req.ends_with("\r\n\r\na=1&b=%C3%A9"), "{req:?}");
    }

    #[test]
    fn post_status_error_keeps_the_body() {
        let (port, server) = serve(vec![reply(
            "400 Bad Request",
            "",
            "{\"error\":\"authorization_pending\"}",
        )]);
        let err = agent(Opts::default())
            .post(&format!("http://127.0.0.1:{port}/token"))
            .send_string("x")
            .err()
            .unwrap();
        server.join().unwrap();
        match err {
            Error::Status { code, body, .. } => {
                assert_eq!(code, 400);
                assert_eq!(body, "{\"error\":\"authorization_pending\"}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn content_type_drops_parameters_and_defaults_to_text_plain() {
        let (port, server) = serve(vec![
            reply("200 OK", "Content-Type: Text/HTML ; charset=utf-8\r\n", ""),
            reply("200 OK", "", ""),
        ]);
        let a = agent(Opts::default());
        let url = format!("http://127.0.0.1:{port}/");
        assert_eq!(a.get(&url).call().unwrap().content_type(), "Text/HTML ");
        assert_eq!(a.get(&url).call().unwrap().content_type(), "text/plain");
        server.join().unwrap();
    }

    #[test]
    fn send_bytes_sends_the_body_as_is() {
        let (port, server) = serve(vec![reply("200 OK", "", "ok")]);
        let body = b"--b\r\n\xff\x00raw\r\n--b--\r\n";
        let resp = agent(Opts::default())
            .post(&format!("http://127.0.0.1:{port}/stt"))
            .header("content-type", "multipart/form-data; boundary=b")
            .send_bytes(body)
            .unwrap();
        assert_eq!(resp.into_string().unwrap(), "ok");
        let req = &server.join().unwrap()[0];
        assert!(req.starts_with("POST /stt HTTP/1.1\r\n"), "{req:?}");
        assert!(
            req.contains("content-type: multipart/form-data; boundary=b\r\n"),
            "{req:?}"
        );
        assert!(req.contains("content-length: 19\r\n"), "{req:?}");
        // `serve` reads the body lossily: the 0xff byte shows as U+FFFD.
        assert!(
            req.ends_with("\r\n\r\n--b\r\n\u{fffd}\0raw\r\n--b--\r\n"),
            "{req:?}"
        );
    }

    /// Env proxy tests share the process environment; one at a time.
    static PROXY_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Every proxy variable ureq 2 or ureq 3 reads.
    const PROXY_VARS: [&str; 6] = [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ];

    /// Points proxy variables at a loopback port until dropped, then puts
    /// the old values back.
    struct ProxyEnv {
        old: Vec<(&'static str, Option<std::ffi::OsString>)>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl ProxyEnv {
        /// `ALL_PROXY` only (read before the other proxy variables).
        fn set(port: u16) -> Self {
            Self::set_vars(&["ALL_PROXY"], port)
        }

        fn set_vars(names: &[&'static str], port: u16) -> Self {
            let lock = PROXY_ENV.lock().unwrap_or_else(|e| e.into_inner());
            let old = names
                .iter()
                .map(|&name| {
                    let was = std::env::var_os(name);
                    unsafe { std::env::set_var(name, format!("http://127.0.0.1:{port}")) };
                    (name, was)
                })
                .collect();
            Self { old, _lock: lock }
        }
    }

    impl Drop for ProxyEnv {
        fn drop(&mut self) {
            for (name, was) in self.old.drain(..) {
                match was {
                    Some(v) => unsafe { std::env::set_var(name, v) },
                    None => unsafe { std::env::remove_var(name) },
                }
            }
        }
    }

    /// Reads one request head (to the blank line) off `sock`.
    fn read_head(sock: &mut std::net::TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && sock.read(&mut byte).unwrap_or(0) == 1 {
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    /// ureq 3 tunnels through an HTTP proxy with `CONNECT`, for `http`
    /// targets too (ureq 2 sent those as absolute-form requests).
    #[test]
    fn proxy_from_env_dials_the_env_proxy() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = proxy.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = proxy.accept().unwrap();
            let connect = read_head(&mut sock);
            sock.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
            let get = read_head(&mut sock);
            sock.write_all(reply("200 OK", "", "via proxy").as_bytes())
                .unwrap();
            (connect, get)
        });
        let env = ProxyEnv::set(port);
        let opts = Opts {
            proxy_from_env: true,
            ..Opts::default()
        };
        assert!(opts.reads_env_proxy());
        let a = agent(opts);
        drop(env);
        // The name never resolves: only the proxy can have answered.
        let resp = a.get("http://proxied.invalid/x").call().unwrap();
        assert_eq!(resp.into_string().unwrap(), "via proxy");
        let (connect, get) = server.join().unwrap();
        assert!(
            connect.starts_with("CONNECT proxied.invalid:80 HTTP/1.1\r\n"),
            "{connect:?}"
        );
        assert!(get.starts_with("GET /x HTTP/1.1\r\n"), "{get:?}");
    }

    /// ureq 3 reads every proxy variable by default; the facade sets none
    /// unless asked, so with all six pointing at a live port the default
    /// agent still dials the target itself.
    #[test]
    fn every_env_proxy_is_ignored_by_default() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let _env = ProxyEnv::set_vars(&PROXY_VARS, proxy.local_addr().unwrap().port());
        let (port, server) = serve(vec![reply("200 OK", "", "direct"); 2]);
        let url = format!("http://127.0.0.1:{port}/direct");
        let plain = agent(Opts::default()).get(&url).call().unwrap();
        assert_eq!(plain.into_string().unwrap(), "direct");
        let public_only = agent(Opts {
            public_only: true,
            proxy_from_env: true,
            resolve: Some(resolve_test),
            ..Opts::default()
        });
        // public_only refuses loopback, so this proves only that no proxy
        // was dialed in its place.
        assert!(public_only.get(&url).call().is_err());
        let direct = agent(Opts {
            resolve: Some(resolve_test),
            ..Opts::default()
        });
        let via = direct
            .get(&format!("http://elsewhere.test:{port}/direct"))
            .call()
            .unwrap();
        assert_eq!(via.into_string().unwrap(), "direct");
        let heads = server.join().unwrap();
        assert!(
            heads
                .iter()
                .all(|h| h.starts_with("GET /direct HTTP/1.1\r\n")),
            "{heads:?}"
        );
        assert!(proxy.accept().is_err(), "an env proxy must not be dialed");
    }

    /// The xAI stream's idle limit: `read` caps each read, not the whole
    /// body, so a stream that keeps dripping outlives it, and one that goes
    /// quiet ends as `TimedOut` (loopback only).
    #[test]
    fn read_timeout_lets_a_slow_drip_run_and_ends_a_stall() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            read_head(&mut sock);
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
            for i in 0..8 {
                std::thread::sleep(Duration::from_millis(100));
                sock.write_all(format!("data: {i}\n\n").as_bytes()).unwrap();
            }
            std::thread::sleep(Duration::from_secs(3));
            drop(sock);
        });
        let started = Instant::now();
        let resp = agent(Opts {
            read: Some(Duration::from_millis(400)),
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/v1/responses"))
        .call()
        .unwrap();
        let mut events = Vec::new();
        let mut lines = io::BufReader::new(resp.into_reader()).lines();
        let err = loop {
            match lines.next() {
                Some(Ok(line)) if line.is_empty() => {}
                Some(Ok(line)) => events.push(line),
                Some(Err(e)) => break e,
                None => panic!("the stream ended with no timeout: {events:?}"),
            }
        };
        let took = started.elapsed();
        let want: Vec<String> = (0..8).map(|i| format!("data: {i}")).collect();
        assert_eq!(events, want);
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert_eq!(err.to_string(), "timed out reading response");
        assert!(
            took >= Duration::from_millis(800),
            "the drip outlived one read limit: {took:?}"
        );
        assert!(
            took < Duration::from_secs(3),
            "the stall ended it: {took:?}"
        );
        server.join().unwrap();
    }

    #[test]
    fn redirect_limit_counts_as_ureq_2_did() {
        // A limit of 1 refuses the first 3xx.
        let (port, server) = serve(vec![reply("302 Found", "Location: /next\r\n", "")]);
        let err = agent(Opts {
            redirects: 1,
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/start"))
        .call()
        .err()
        .unwrap();
        server.join().unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Other,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .ends_with("Too Many Redirects: reached max redirects (1)"),
            "{err}"
        );
        // A limit of 2 follows one and refuses the second.
        let (port, server) = serve(vec![
            reply("302 Found", "Location: /a\r\n", ""),
            reply("302 Found", "Location: /b\r\n", ""),
        ]);
        let err = agent(Opts {
            redirects: 2,
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/start"))
        .call()
        .err()
        .unwrap();
        assert_eq!(server.join().unwrap().len(), 2);
        assert!(
            err.to_string()
                .ends_with("Too Many Redirects: reached max redirects (2)"),
            "{err}"
        );
    }

    /// A URL is read as ureq 2 read it (WHATWG): a space or a non-ASCII
    /// character is escaped rather than refused, and the fragment stays home.
    #[test]
    fn urls_are_parsed_as_ureq_2_parsed_them() {
        let (port, server) = serve(vec![reply("200 OK", "", "ok")]);
        let resp = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/a b?q=\u{e9}#frag"))
            .call()
            .unwrap();
        assert_eq!(resp.into_string().unwrap(), "ok");
        let heads = server.join().unwrap();
        assert!(
            heads[0].starts_with("GET /a%20b?q=%C3%A9 HTTP/1.1\r\n"),
            "{heads:?}"
        );
    }

    #[test]
    fn head_sends_head() {
        let (port, server) = serve(vec![reply("204 No Content", "", "")]);
        let resp = agent(Opts::default())
            .head(&format!("http://127.0.0.1:{port}/models"))
            .call()
            .unwrap();
        assert_eq!(resp.status(), 204);
        assert!(server.join().unwrap()[0].starts_with("HEAD /models HTTP/1.1\r\n"));
    }

    #[test]
    fn ring_tls_verifies_normal_hosts_and_allows_opted_in_loopback() {
        let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let key = rustls_pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![made.cert.der().clone()], key.into())
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            // The untrusted certificate must be refused before an HTTP request.
            let (tcp, _) = listener.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let conn = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut stream = StreamOwned::new(conn, tcp);
            assert!(stream.read(&mut [0; 1]).is_err());
            // The expressly opted-in loopback connection may reach the server.
            let (tcp, _) = listener.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let conn = rustls::ServerConnection::new(config).unwrap();
            let mut stream = StreamOwned::new(conn, tcp);
            let mut head = Vec::new();
            let mut byte = [0; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            assert!(head.starts_with(b"GET / HTTP/1.1"));
            stream
                .write_all(reply("200 OK", "", "ok").as_bytes())
                .unwrap();
            stream.flush().unwrap();
        });

        let opts = Opts {
            overall: Some(Duration::from_secs(3)),
            ..Opts::default()
        };
        let normal = agent(opts).get(&url).call();
        assert!(
            normal.is_err(),
            "ordinary TLS must reject self-signed certificates"
        );
        let response = agent(Opts {
            loopback_self_signed: true,
            ..opts
        })
        .get(&url)
        .call()
        .unwrap();
        assert_eq!(response.into_string().unwrap(), "ok");
        server.join().unwrap();
    }

    /// The relaxed-certificate agent never leaves this machine and never
    /// speaks plain `http`; both refusals come before anything is dialed.
    #[test]
    fn loopback_self_signed_dials_loopback_https_only() {
        let a = agent(Opts {
            loopback_self_signed: true,
            proxy_from_env: true,
            overall: Some(Duration::from_secs(1)),
            ..Opts::default()
        });
        // TEST-NET-1: refused by the resolver, never dialed.
        let far = a.get("https://192.0.2.1:2999/x").call().err().unwrap();
        assert!(
            matches!(
                far,
                Error::Transport {
                    kind: TransportKind::Dns,
                    ..
                }
            ),
            "{far:?}"
        );
        assert!(
            far.to_string().contains("refused non-loopback address"),
            "{far}"
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let plain = a
            .get(&format!("http://127.0.0.1:{port}/x"))
            .call()
            .err()
            .unwrap();
        assert!(
            matches!(
                plain,
                Error::Transport {
                    kind: TransportKind::Other,
                    ..
                }
            ),
            "{plain:?}"
        );
        assert!(listener.accept().is_err(), "plain http must not be dialed");
    }

    #[test]
    fn env_proxy_is_not_read_unless_asked() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let _env = ProxyEnv::set(proxy.local_addr().unwrap().port());
        let (port, server) = serve(vec![reply("200 OK", "", "direct")]);
        let resp = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/direct"))
            .call()
            .unwrap();
        assert_eq!(resp.into_string().unwrap(), "direct");
        let req = &server.join().unwrap()[0];
        assert!(req.starts_with("GET /direct HTTP/1.1\r\n"), "{req:?}");
        assert!(proxy.accept().is_err(), "the env proxy must not be dialed");
    }

    #[test]
    fn public_only_wins_over_proxy_from_env() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let _env = ProxyEnv::set(proxy_port);
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let port = target.local_addr().unwrap().port();
        let opts = Opts {
            public_only: true,
            proxy_from_env: true,
            overall: Some(Duration::from_secs(1)),
            ..Opts::default()
        };
        assert!(!opts.reads_env_proxy());
        let err = agent(opts)
            .get(&format!("http://127.0.0.1:{port}/"))
            .call()
            .err()
            .unwrap();
        // The resolver was asked for the target itself, not for a proxy.
        let msg = err.to_string();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Dns,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(
            msg.contains(&format!("resolve dns name '127.0.0.1:{port}'")),
            "{msg}"
        );
        assert!(!msg.contains(&format!("'127.0.0.1:{proxy_port}'")), "{msg}");
        assert!(proxy.accept().is_err(), "the env proxy must not be dialed");
        assert!(target.accept().is_err(), "nothing may connect");
    }

    #[test]
    fn transport_kind_tells_connect_from_a_bad_url() {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let refused = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/"))
            .call()
            .err()
            .unwrap();
        assert!(
            matches!(
                refused,
                Error::Transport {
                    kind: TransportKind::Connect,
                    ..
                }
            ),
            "{refused:?}"
        );
        assert_eq!(refused.status(), None);
        let bad = agent(Opts::default())
            .get("not a url")
            .call()
            .err()
            .unwrap();
        assert!(
            matches!(
                bad,
                Error::Transport {
                    kind: TransportKind::Other,
                    ..
                }
            ),
            "{bad:?}"
        );
    }

    #[test]
    fn any_status_hands_back_a_4xx_with_its_headers_and_whole_body() {
        let big = "b".repeat(STATUS_BODY_CAP + 10);
        let (port, server) = serve(vec![reply(
            "401 Unauthorized",
            "WWW-Authenticate: Bearer resource_metadata=\"x\"\r\n",
            &big,
        )]);
        let resp = agent(Opts::default())
            .post(&format!("http://127.0.0.1:{port}/mcp"))
            .any_status()
            .send_string("{}")
            .unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(
            resp.header("www-authenticate"),
            Some("Bearer resource_metadata=\"x\"")
        );
        assert_eq!(resp.into_string().unwrap().len(), STATUS_BODY_CAP + 10);
        server.join().unwrap();
    }

    #[test]
    fn any_status_still_errs_with_no_answer() {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let err = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/"))
            .any_status()
            .call()
            .err()
            .unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Connect,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn request_timeout_caps_one_request_on_an_uncapped_agent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(2));
            drop(sock);
        });
        let started = Instant::now();
        let err = agent(Opts::default())
            .get(&format!("http://127.0.0.1:{port}/"))
            .timeout(Duration::from_millis(200))
            .call()
            .err()
            .unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Io,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2), "timed out late");
        server.join().unwrap();
    }

    #[test]
    fn write_timeout_ends_a_send_nobody_reads() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(3));
            drop(sock);
        });
        let started = Instant::now();
        let body = vec![b'x'; 64 * 1024 * 1024];
        let err = agent(Opts {
            write: Some(Duration::from_millis(200)),
            ..Opts::default()
        })
        .post(&format!("http://127.0.0.1:{port}/"))
        .send_bytes(&body)
        .err()
        .unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Io,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3), "timed out late");
        server.join().unwrap();
    }

    #[test]
    fn send_json_names_json_and_sends_compact_json() {
        let (port, server) = serve(vec![
            reply("200 OK", "Content-Type: application/json\r\n", "{\"n\":2}"),
            reply("200 OK", "", "not json"),
        ]);
        let url = format!("http://127.0.0.1:{port}/v1");
        let resp = agent(Opts::default())
            .post(&url)
            .send_json(serde_json::json!({"a": 1, "b": "é"}))
            .unwrap();
        let v: serde_json::Value = resp.into_json().unwrap();
        assert_eq!(v, serde_json::json!({"n": 2}));
        let bad = agent(Opts::default())
            .post(&url)
            .header("Content-Type", "application/vnd.x+json")
            .send_json(serde_json::json!([1]))
            .unwrap()
            .into_json::<serde_json::Value>()
            .err()
            .unwrap();
        assert_eq!(bad.kind(), io::ErrorKind::InvalidData);
        assert!(
            bad.to_string().starts_with("Failed to read JSON: "),
            "{bad}"
        );
        let heads = server.join().unwrap();
        assert!(
            heads[0].contains("content-type: application/json\r\n"),
            "{heads:?}"
        );
        assert!(
            heads[0].ends_with("\r\n\r\n{\"a\":1,\"b\":\"é\"}"),
            "{heads:?}"
        );
        assert!(
            heads[1].contains("content-type: application/vnd.x+json\r\n")
                && !heads[1].contains("application/json"),
            "{heads:?}"
        );
        assert!(heads[1].ends_with("\r\n\r\n[1]"), "{heads:?}");
    }

    /// Every name dials loopback on the port asked for.
    fn resolve_test(netloc: &str) -> io::Result<Vec<SocketAddr>> {
        let (_, port) = netloc.rsplit_once(':').unwrap();
        Ok(vec![SocketAddr::from((
            [127, 0, 0, 1],
            port.parse().unwrap(),
        ))])
    }

    #[test]
    fn resolve_dials_through_the_callers_resolver() {
        let (port, server) = serve(vec![reply("200 OK", "", "via")]);
        let resp = agent(Opts {
            resolve: Some(resolve_test),
            ..Opts::default()
        })
        .get(&format!("http://mcp.example.test:{port}/x"))
        .call()
        .unwrap();
        assert_eq!(resp.into_string().unwrap(), "via");
        let heads = server.join().unwrap();
        assert!(
            heads[0].contains(&format!("host: mcp.example.test:{port}\r\n")),
            "{heads:?}"
        );
    }

    #[test]
    fn public_only_wins_over_the_callers_resolver() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let err = agent(Opts {
            public_only: true,
            resolve: Some(resolve_test),
            overall: Some(Duration::from_secs(1)),
            ..Opts::default()
        })
        .get(&format!("http://127.0.0.1:{port}/"))
        .call()
        .err()
        .unwrap();
        assert!(
            matches!(
                err,
                Error::Transport {
                    kind: TransportKind::Dns,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(listener.accept().is_err(), "nothing may connect");
    }

    /// A switch pressed from another thread, the way Stop presses it.
    fn switch_pressed_after(wait: Duration) -> StopSwitch {
        use std::sync::atomic::{AtomicBool, Ordering};
        let pressed = Arc::new(AtomicBool::new(false));
        let later = pressed.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            later.store(true, Ordering::SeqCst);
        });
        StopSwitch::new(move || pressed.load(Ordering::SeqCst))
    }

    /// How long the server waited, after the head, for the client to hang up.
    fn wait_for_hang_up(sock: &mut std::net::TcpStream) -> Option<Duration> {
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let started = Instant::now();
        let mut bytes = [0u8; 256];
        loop {
            match sock.read(&mut bytes) {
                Ok(0) => return Some(started.elapsed()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {
                    return Some(started.elapsed())
                }
                Err(_) => return None,
            }
        }
    }

    /// Stop while the model is still thinking, before any answer: the call
    /// ends and the socket closes, so the server stops (loopback only).
    #[test]
    fn stop_ends_a_wait_for_the_answer_and_hangs_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            read_head(&mut sock);
            wait_for_hang_up(&mut sock)
        });
        let stop = switch_pressed_after(Duration::from_millis(300));
        let started = Instant::now();
        let err = with_stop(&stop, || {
            agent(Opts::default())
                .post(&format!("http://127.0.0.1:{port}/v1/responses"))
                .send_string("{}")
        })
        .err()
        .expect("no answer came, so the call fails");
        let took = started.elapsed();
        match &err {
            Error::Transport {
                kind: TransportKind::Io,
                message,
            } => {
                assert!(message.ends_with("Network Error: stopped"), "{message}")
            }
            other => panic!("not a Stop: {other:?}"),
        }
        assert!(
            took < Duration::from_secs(2),
            "Stop ended the wait: {took:?}"
        );
        let hung_up = server.join().unwrap().expect("the client hung up");
        assert!(hung_up < Duration::from_secs(2), "{hung_up:?}");
    }

    /// Stop while a streamed body has gone quiet, read on its own thread as
    /// the model clients read it: the read ends and the socket closes.
    #[test]
    fn stop_ends_a_quiet_body_read_on_another_thread_and_hangs_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            read_head(&mut sock);
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: keep-alive\r\n\r\ndata: 1\n\n",
            )
            .unwrap();
            wait_for_hang_up(&mut sock)
        });
        let stop = switch_pressed_after(Duration::from_millis(400));
        let started = Instant::now();
        let body = with_stop(&stop, || {
            agent(Opts::default())
                .get(&format!("http://127.0.0.1:{port}/v1/responses"))
                .call()
                .unwrap()
                .into_reader()
        });
        let reader = std::thread::spawn(move || {
            let mut lines = io::BufReader::new(body).lines();
            let first = lines.next().unwrap().unwrap();
            let err = loop {
                match lines.next() {
                    Some(Ok(_)) => {}
                    Some(Err(e)) => break e,
                    None => panic!("the stream ended with no Stop"),
                }
            };
            (first, err)
        });
        let (first, err) = reader.join().unwrap();
        let took = started.elapsed();
        assert_eq!(first, "data: 1");
        assert!(is_stopped(&err), "{err:?}");
        assert!(
            took < Duration::from_secs(2),
            "Stop ended the read: {took:?}"
        );
        let hung_up = server.join().unwrap().expect("the client hung up");
        assert!(hung_up < Duration::from_secs(2), "{hung_up:?}");
    }

    /// A switch that is never pressed changes nothing: the answer reads in
    /// full and the per-read limit still ends a stall at its own time.
    #[test]
    fn an_unpressed_switch_keeps_answers_and_read_limits_as_they_were() {
        let (port, server) = serve(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".into(),
        ]);
        let idle = StopSwitch::new(|| false);
        let text = with_stop(&idle, || {
            agent(Opts::default())
                .get(&format!("http://127.0.0.1:{port}/a"))
                .call()
                .unwrap()
                .into_string()
                .unwrap()
        });
        assert_eq!(text, "hello");
        server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let quiet = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            read_head(&mut sock);
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .unwrap();
            std::thread::sleep(Duration::from_secs(3));
        });
        let started = Instant::now();
        let err = with_stop(&idle, || {
            let mut body = agent(Opts {
                read: Some(Duration::from_millis(450)),
                ..Opts::default()
            })
            .get(&format!("http://127.0.0.1:{port}/b"))
            .call()
            .unwrap()
            .into_reader();
            body.read(&mut [0u8; 16]).unwrap_err()
        });
        let took = started.elapsed();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(
            took >= Duration::from_millis(450),
            "not before the limit: {took:?}"
        );
        assert!(took < Duration::from_millis(1500), "at the limit: {took:?}");
        quiet.join().unwrap();
    }
}
