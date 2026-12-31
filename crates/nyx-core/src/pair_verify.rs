//! Local QR pairing payload generation/parsing (zero external network calls)
//! and post-handshake HKDF-SHA256 mutual verification (7 emoji or numeric code).
//!
//! No user data is exchanged until both sides confirm the verification string.

use qrcode::render::svg;
use qrcode::QrCode;
use ring::hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fleet_sync_crypto::{SyncCryptoError, SyncRootKey, X25519_PUB_LEN};
use crate::pair::{normalize_code, PAIR_MAX_TRIES, PAIR_TTL_MS};

const QR_SCHEME: &str = "nyx-pair://v1?";
const SAS_SALT_DOMAIN: &[u8] = b"nyx:pair-verify-sas-salt:v1";
const SAS_INFO_DOMAIN: &[u8] = b"nyx:pair-verify-sas:v1";

/// 64 distinct, clear emoji symbols with accessible text labels (6 bits each).
const SAS_EMOJIS: &[(&str, &str)] = &[
    ("🦊", "fox"),
    ("🐻", "bear"),
    ("🐺", "wolf"),
    ("🦉", "owl"),
    ("🐢", "turtle"),
    ("🐬", "dolphin"),
    ("🦋", "butterfly"),
    ("🐝", "bee"),
    ("🌵", "cactus"),
    ("🌲", "pine"),
    ("🍄", "mushroom"),
    ("🌻", "sunflower"),
    ("🍀", "clover"),
    ("🍁", "maple"),
    ("🌙", "moon"),
    ("⭐", "star"),
    ("⚡", "bolt"),
    ("🔥", "fire"),
    ("💧", "drop"),
    ("❄️", "snow"),
    ("🌈", "rainbow"),
    ("☀️", "sun"),
    ("☁️", "cloud"),
    ("🌊", "wave"),
    ("🍎", "apple"),
    ("🍋", "lemon"),
    ("🍇", "grapes"),
    ("🍒", "cherry"),
    ("🥑", "avocado"),
    ("🌽", "corn"),
    ("🍕", "pizza"),
    ("🥨", "pretzel"),
    ("🎸", "guitar"),
    ("🎺", "trumpet"),
    ("🎧", "headphones"),
    ("🎬", "clapper"),
    ("📚", "books"),
    ("🧭", "compass"),
    ("🔑", "key"),
    ("🔒", "lock"),
    ("🔨", "hammer"),
    ("⚙️", "gear"),
    ("🧲", "magnet"),
    ("🔭", "telescope"),
    ("🚀", "rocket"),
    ("⛵", "sailboat"),
    ("🚲", "bicycle"),
    ("🚂", "train"),
    ("✈️", "airplane"),
    ("🚁", "helicopter"),
    ("🎈", "balloon"),
    ("🎯", "target"),
    ("🎲", "die"),
    ("🧩", "puzzle"),
    ("🎨", "palette"),
    ("💎", "gem"),
    ("🔔", "bell"),
    ("🕯️", "candle"),
    ("🏆", "trophy"),
    ("⚓", "anchor"),
    ("🛡️", "shield"),
    ("🪁", "kite"),
    ("🦄", "unicorn"),
    ("🪐", "planet"),
];

/// Structured pairing invite carried inside the local QR code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairQrPayload {
    pub version: u8,
    pub address: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_fp: Option<String>,
}

fn pct_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn pct_decode(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid percent encoding".to_string())?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid percent encoding".to_string())?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "QR field is not valid UTF-8".to_string())
}

/// Encode a pairing invite into a compact `nyx-pair://v1?...` URI.
pub fn encode_pair_qr_payload(
    address: &str,
    code: &str,
    hub_id: Option<&str>,
    cert_fp: Option<&str>,
) -> Result<String, String> {
    let addr = address.trim();
    if !addr.starts_with("https://") {
        return Err("Pairing address must use https://".into());
    }
    let norm_code = normalize_code(code);
    if norm_code.len() != 6 {
        return Err("Pairing code must be 6 characters.".into());
    }
    let formatted_code = format!("{}-{}", &norm_code[..3], &norm_code[3..]);
    let mut parts = vec![
        format!("addr={}", pct_encode(addr)),
        format!("code={}", pct_encode(&formatted_code)),
    ];
    if let Some(id) = hub_id.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("hub={}", pct_encode(id)));
    }
    if let Some(fp) = cert_fp.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("fp={}", pct_encode(fp)));
    }
    Ok(format!("{QR_SCHEME}{}", parts.join("&")))
}

/// Parse and validate a `nyx-pair://v1?...` URI scanned or imported from a QR image.
pub fn parse_pair_qr_payload(raw: &str) -> Result<PairQrPayload, String> {
    let trimmed = raw.trim();
    let query = trimmed
        .strip_prefix(QR_SCHEME)
        .ok_or_else(|| "Not a Nyx pairing QR code.".to_string())?;
    let mut address: Option<String> = None;
    let mut code: Option<String> = None;
    let mut hub_id: Option<String> = None;
    let mut cert_fp: Option<String> = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let val = pct_decode(v)?;
        match k {
            "addr" => address = Some(val),
            "code" => code = Some(val),
            "hub" if !val.trim().is_empty() => hub_id = Some(val.trim().to_string()),
            "fp" if !val.trim().is_empty() => cert_fp = Some(val.trim().to_string()),
            _ => {}
        }
    }
    let addr = address
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with("https://"))
        .ok_or_else(|| "QR code is missing a valid https:// address.".to_string())?;
    let norm = code.as_deref().map(normalize_code).unwrap_or_default();
    if norm.len() != 6 {
        return Err("QR code is missing a valid 6-character pairing code.".into());
    }
    Ok(PairQrPayload {
        version: 1,
        address: addr,
        code: format!("{}-{}", &norm[..3], &norm[3..]),
        hub_id,
        cert_fp,
    })
}

/// Render a locally generated SVG QR code with zero external calls.
pub fn render_pair_qr_svg(payload: &str) -> Result<String, String> {
    let qr = QrCode::new(payload.as_bytes()).map_err(|e| format!("QR render failed: {e}"))?;
    let rendered = qr
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111114"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    Ok(rendered)
}

/// Full handshake transcript bound into the mutual verification SAS.
#[derive(Debug, Clone)]
pub struct PairTranscript<'a> {
    pub pair_code: &'a str,
    pub initiator_id: &'a str,
    pub responder_id: &'a str,
    pub initiator_pub: [u8; X25519_PUB_LEN],
    pub responder_pub: [u8; X25519_PUB_LEN],
    pub initiator_identity_pub: Option<&'a str>,
    pub responder_identity_pub: Option<&'a str>,
    pub cert_fingerprint: Option<&'a str>,
}

/// Short Authentication String shown on both devices as 7 emoji or numeric code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationSas {
    pub emojis: Vec<String>,
    pub emoji_labels: Vec<String>,
    pub numeric_code: String,
}

struct SasKeyLen(usize);

impl hkdf::KeyType for SasKeyLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn push_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// Derive the identical 7-emoji + 8-digit numeric verification string on both
/// peers from the post-handshake `SyncRootKey`, full transcript, and both public keys.
pub fn derive_verification_sas(
    root_key: &SyncRootKey,
    t: &PairTranscript<'_>,
) -> Result<VerificationSas, SyncCryptoError> {
    let norm = normalize_code(t.pair_code);
    if norm.is_empty() || t.initiator_id.trim().is_empty() || t.responder_id.trim().is_empty() {
        return Err(SyncCryptoError::InvalidPairBinding);
    }
    let mut info = Vec::with_capacity(256);
    info.extend_from_slice(SAS_INFO_DOMAIN);
    push_lp(&mut info, norm.as_bytes());
    push_lp(&mut info, t.initiator_id.trim().as_bytes());
    push_lp(&mut info, t.responder_id.trim().as_bytes());
    push_lp(&mut info, &t.initiator_pub);
    push_lp(&mut info, &t.responder_pub);
    push_lp(
        &mut info,
        t.initiator_identity_pub.unwrap_or("").trim().as_bytes(),
    );
    push_lp(
        &mut info,
        t.responder_identity_pub.unwrap_or("").trim().as_bytes(),
    );
    push_lp(
        &mut info,
        t.cert_fingerprint
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase()
            .as_bytes(),
    );

    let salt_digest = Sha256::new()
        .chain_update(SAS_SALT_DOMAIN)
        .chain_update(&info)
        .finalize();
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_digest);
    let prk = salt.extract(root_key.as_bytes());
    let info_ref = [info.as_slice()];
    let okm = prk
        .expand(&info_ref, SasKeyLen(12))
        .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
    let mut out = [0u8; 12];
    okm.fill(&mut out)
        .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;

    let mut emojis = Vec::with_capacity(7);
    let mut emoji_labels = Vec::with_capacity(7);
    for &byte in &out[..7] {
        let idx = usize::from(byte) % SAS_EMOJIS.len();
        let (glyph, label) = SAS_EMOJIS[idx];
        emojis.push(glyph.to_string());
        emoji_labels.push(label.to_string());
    }
    let num = u32::from_be_bytes([out[7], out[8], out[9], out[10]]) % 100_000_000;
    let numeric_code = format!("{:04}-{:04}", num / 10_000, num % 10_000);
    Ok(VerificationSas {
        emojis,
        emoji_labels,
        numeric_code,
    })
}

/// Lifecycle state for an interactive mutual-verification pairing handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairSessionState {
    Offered,
    Connected,
    Verifying,
    Paired,
    Expired,
    Cancelled,
    Mismatch,
    TooManyAttempts,
}

/// Pure state-machine tracking mutual confirmation before any user data moves.
#[derive(Debug, Clone)]
pub struct PairVerifySession {
    pub session_id: String,
    pub state: PairSessionState,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub attempts: u32,
    pub max_attempts: u32,
    pub local_confirmed: bool,
    pub remote_confirmed: bool,
    pub sas: Option<VerificationSas>,
}

impl PairVerifySession {
    pub fn new(session_id: String, now_ms: u64, sas: VerificationSas) -> Self {
        Self {
            session_id,
            state: PairSessionState::Verifying,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(PAIR_TTL_MS),
            attempts: 0,
            max_attempts: PAIR_MAX_TRIES,
            local_confirmed: false,
            remote_confirmed: false,
            sas: Some(sas),
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            PairSessionState::Paired
                | PairSessionState::Expired
                | PairSessionState::Cancelled
                | PairSessionState::Mismatch
                | PairSessionState::TooManyAttempts
        )
    }

    pub fn refresh_expiry(&mut self, now_ms: u64) -> PairSessionState {
        if !self.is_terminal() && now_ms > self.expires_at_ms {
            self.state = PairSessionState::Expired;
            self.sas = None;
        }
        self.state
    }

    pub fn record_failed_attempt(&mut self) -> PairSessionState {
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts >= self.max_attempts {
            self.state = PairSessionState::TooManyAttempts;
            self.sas = None;
        }
        self.state
    }

    pub fn apply_action(&mut self, is_local: bool, action: &str, now_ms: u64) -> PairSessionState {
        if self.refresh_expiry(now_ms) == PairSessionState::Expired {
            return self.state;
        }
        if self.is_terminal() {
            return self.state;
        }
        match action.trim().to_ascii_lowercase().as_str() {
            "confirm" | "match" => {
                if is_local {
                    self.local_confirmed = true;
                } else {
                    self.remote_confirmed = true;
                }
                if self.local_confirmed && self.remote_confirmed {
                    self.state = PairSessionState::Paired;
                }
            }
            "mismatch" | "reject" => {
                self.state = PairSessionState::Mismatch;
                self.sas = None;
            }
            "cancel" => {
                self.state = PairSessionState::Cancelled;
                self.sas = None;
            }
            _ => {}
        }
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet_sync_crypto::EphemeralX25519;

    #[test]
    fn sync_pairing_qr_roundtrip() {
        let uri = encode_pair_qr_payload(
            "https://192.168.1.42:18766",
            "k7m-2qx",
            Some("hub-abc"),
            Some("AA:BB:CC:DD"),
        )
        .unwrap();
        assert!(uri.starts_with(QR_SCHEME));

        let svg = render_pair_qr_svg(&uri).unwrap();
        assert!(svg.contains("<svg"), "expected SVG QR output");
        assert!(svg.contains("</svg>"));

        let parsed = parse_pair_qr_payload(&uri).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.address, "https://192.168.1.42:18766");
        assert_eq!(parsed.code, "K7M-2QX");
        assert_eq!(parsed.hub_id.as_deref(), Some("hub-abc"));
        assert_eq!(parsed.cert_fp.as_deref(), Some("AA:BB:CC:DD"));

        assert!(
            encode_pair_qr_payload("http://192.168.1.42:18766", "K7M-2QX", None, None).is_err()
        );
        assert!(parse_pair_qr_payload("https://example.com").is_err());
        assert!(
            parse_pair_qr_payload("nyx-pair://v1?addr=https://1.2.3.4:18766&code=BAD").is_err()
        );
    }

    #[test]
    fn sync_pairing_verification_matches_on_both_devices() {
        let init = EphemeralX25519::generate().unwrap();
        let resp = EphemeralX25519::generate().unwrap();
        let init_pub = init.public_key_bytes();
        let resp_pub = resp.public_key_bytes();

        let key_init = init
            .agree(&resp_pub, "K7M-2QX", "dev-a", "hub-b", true)
            .unwrap();
        let key_resp = resp
            .agree(&init_pub, "k7m2qx", "dev-a", "hub-b", false)
            .unwrap();

        let t_a = PairTranscript {
            pair_code: "K7M-2QX",
            initiator_id: "dev-a",
            responder_id: "hub-b",
            initiator_pub: init_pub,
            responder_pub: resp_pub,
            initiator_identity_pub: Some("ed-init"),
            responder_identity_pub: Some("ed-resp"),
            cert_fingerprint: Some("11:22:33"),
        };
        let t_b = PairTranscript {
            pair_code: "k7m2qx",
            initiator_id: "dev-a",
            responder_id: "hub-b",
            initiator_pub: init_pub,
            responder_pub: resp_pub,
            initiator_identity_pub: Some("ed-init"),
            responder_identity_pub: Some("ed-resp"),
            cert_fingerprint: Some("11:22:33"),
        };
        let sas_a = derive_verification_sas(&key_init, &t_a).unwrap();
        let sas_b = derive_verification_sas(&key_resp, &t_b).unwrap();
        assert_eq!(sas_a, sas_b);
        assert_eq!(sas_a.emojis.len(), 7);
        assert_eq!(sas_a.numeric_code.len(), 9);
        assert_eq!(sas_a.numeric_code.as_bytes()[4], b'-');

        // Tampering cert fingerprint changes SAS.
        let t_mitm = PairTranscript {
            cert_fingerprint: Some("99:88:77"),
            ..t_a
        };
        let sas_mitm = derive_verification_sas(&key_init, &t_mitm).unwrap();
        assert_ne!(sas_a, sas_mitm);
    }

    #[test]
    fn sync_pairing_mismatch_expiry_and_attempt_limit() {
        let init = EphemeralX25519::generate().unwrap();
        let resp = EphemeralX25519::generate().unwrap();
        let ip = init.public_key_bytes();
        let rp = resp.public_key_bytes();
        let key = init.agree(&rp, "K7M-2QX", "a", "b", true).unwrap();
        let sas = derive_verification_sas(
            &key,
            &PairTranscript {
                pair_code: "K7M-2QX",
                initiator_id: "a",
                responder_id: "b",
                initiator_pub: ip,
                responder_pub: rp,
                initiator_identity_pub: None,
                responder_identity_pub: None,
                cert_fingerprint: None,
            },
        )
        .unwrap();

        // Mutual confirmation required.
        let mut s = PairVerifySession::new("s1".into(), 1_000, sas.clone());
        assert_eq!(
            s.apply_action(true, "confirm", 1_100),
            PairSessionState::Verifying
        );
        assert_eq!(
            s.apply_action(false, "confirm", 1_200),
            PairSessionState::Paired
        );

        // Mismatch clears SAS.
        let mut m = PairVerifySession::new("s2".into(), 1_000, sas.clone());
        assert_eq!(
            m.apply_action(false, "mismatch", 1_100),
            PairSessionState::Mismatch
        );
        assert!(m.sas.is_none());

        // Expiry blocks confirmation.
        let mut e = PairVerifySession::new("s3".into(), 1_000, sas.clone());
        assert_eq!(
            e.apply_action(true, "confirm", 1_000 + PAIR_TTL_MS + 1),
            PairSessionState::Expired
        );
        assert!(e.sas.is_none());

        // Attempt limit trips TooManyAttempts.
        let mut a = PairVerifySession::new("s4".into(), 1_000, sas);
        for _ in 0..PAIR_MAX_TRIES - 1 {
            assert_eq!(a.record_failed_attempt(), PairSessionState::Verifying);
        }
        assert_eq!(a.record_failed_attempt(), PairSessionState::TooManyAttempts);
        assert!(a.sas.is_none());
    }
}
