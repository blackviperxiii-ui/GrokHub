//! End-to-end encrypted Fleet sync key agreement, chunk sealing, and epoch rotation.
//!
//! Zero passphrases and zero plaintext keys on disk:
//! - During `POST /v1/pair`, the joining computer and the hub run ephemeral X25519
//!   ECDH (`ring::agreement::X25519`) + `HKDF-SHA256` bound to the normalized 6-char
//!   pairing code, both peer IDs, and both ephemeral public keys to derive a 32-byte
//!   [`SyncRootKey`] kept only in each device's OS keychain.
//! - Each sync chunk is sealed with ChaCha20-Poly1305 (`ring`, matching
//!   `nyx_agent::harness::at_rest`) using a fresh 96-bit random nonce and
//!   length-prefixed associated data binding `version`, `epoch`, `hub_id`,
//!   `sender_id`, `recipient_id`, `chunk_id`, and `seq`.
//! - When a device is revoked/unpaired, `epoch` increments and the revoked peer's
//!   `SyncRootKey` is deleted from the keychain; new epochs derive distinct
//!   [`SyncEpochKey`] values or wrap fresh random epoch keys for remaining peers,
//!   locking out the lost device.

use std::fmt;

use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Length in bytes of a sync root or epoch key (256-bit).
pub const SYNC_KEY_LEN: usize = 32;
/// Length in bytes of an X25519 public key.
pub const X25519_PUB_LEN: usize = 32;
/// Length in bytes of the ChaCha20-Poly1305 nonce.
pub const SYNC_NONCE_LEN: usize = NONCE_LEN;
/// Current envelope wire version.
pub const ENVELOPE_VERSION: u8 = 1;
const TAG_LEN: usize = 16;

const PAIR_SALT_DOMAIN: &[u8] = b"nyx:fleet-sync-pair-salt:v1";
const PAIR_INFO_DOMAIN: &[u8] = b"nyx:fleet-sync-root:v1";
const EPOCH_SALT_DOMAIN: &[u8] = b"nyx:fleet-sync-epoch-salt:v1";
const EPOCH_INFO_DOMAIN: &[u8] = b"nyx:fleet-sync-epoch:v1";
const LINK_TOKEN_DOMAIN: &[u8] = b"nyx:fleet-mesh-link-token:v1";
const RATCHET_INFO_DOMAIN: &[u8] = b"nyx:fleet-sync-ratchet:v1";
const WRAP_CHUNK_PREFIX: &str = "epoch-key-wrap:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncCryptoError {
    RngFailed,
    InvalidPublicKey,
    InvalidPairBinding,
    KeyAgreementFailed,
    KeyDerivationFailed,
    InvalidKeyMaterial,
    InvalidEpoch,
    EpochStale { got: u64, min_expected: u64 },
    UnsupportedVersion(u8),
    AadMismatch,
    MalformedEnvelope,
    SealFailed,
    OpenFailed,
}

impl fmt::Display for SyncCryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RngFailed => f.write_str("random generator failed"),
            Self::InvalidPublicKey => f.write_str("invalid X25519 public key"),
            Self::InvalidPairBinding => f.write_str("pairing code or peer id is missing"),
            Self::KeyAgreementFailed => f.write_str("X25519 key agreement failed"),
            Self::KeyDerivationFailed => f.write_str("HKDF key derivation failed"),
            Self::InvalidKeyMaterial => f.write_str("invalid sync key material"),
            Self::InvalidEpoch => f.write_str("sync epoch must be >= 1"),
            Self::EpochStale { got, min_expected } => {
                write!(f, "sync epoch {got} is older than minimum {min_expected}")
            }
            Self::UnsupportedVersion(v) => write!(f, "unsupported sync envelope version {v}"),
            Self::AadMismatch => f.write_str("sync envelope metadata did not match expected AAD"),
            Self::MalformedEnvelope => f.write_str("malformed sync envelope"),
            Self::SealFailed => f.write_str("couldn't seal sync chunk"),
            Self::OpenFailed => f.write_str("couldn't verify or decrypt sync chunk"),
        }
    }
}

impl std::error::Error for SyncCryptoError {}

struct HkdfKeyLen(usize);

impl hkdf::KeyType for HkdfKeyLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn push_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
}

/// 32-byte per-pair root key derived during `POST /v1/pair`.
/// Never serialized to disk or logged (`Debug` redacts bytes).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SyncRootKey([u8; SYNC_KEY_LEN]);

impl fmt::Debug for SyncRootKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SyncRootKey([REDACTED:{id}])", id = self.key_id())
    }
}

impl SyncRootKey {
    pub fn from_bytes(bytes: [u8; SYNC_KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; SYNC_KEY_LEN] {
        &self.0
    }

    pub fn to_base64(&self) -> Zeroizing<String> {
        Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(self.0))
    }

    pub fn from_base64(encoded: &str) -> Result<Self, SyncCryptoError> {
        let raw = Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .map_err(|_| SyncCryptoError::InvalidKeyMaterial)?,
        );
        let arr: [u8; SYNC_KEY_LEN] = raw
            .as_slice()
            .try_into()
            .map_err(|_| SyncCryptoError::InvalidKeyMaterial)?;
        Ok(Self(arr))
    }

    /// Short non-secret SHA-256 fingerprint (16 hex chars) for diagnostics only.
    pub fn key_id(&self) -> String {
        let digest = Sha256::digest(self.0);
        hex::encode(&digest[..8])
    }

    /// Derive the epoch-bound AEAD key for `(epoch, hub_id, peer_id)`.
    pub fn derive_epoch_key(
        &self,
        epoch: u64,
        hub_id: &str,
        peer_id: &str,
    ) -> Result<SyncEpochKey, SyncCryptoError> {
        if epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        let hub = hub_id.trim();
        let peer = peer_id.trim();
        if hub.is_empty() || peer.is_empty() {
            return Err(SyncCryptoError::InvalidPairBinding);
        }
        let mut salt_hasher = Sha256::new();
        salt_hasher.update(EPOCH_SALT_DOMAIN);
        salt_hasher.update(epoch.to_le_bytes());
        let salt_digest = salt_hasher.finalize();

        let mut info = Vec::with_capacity(64);
        info.extend_from_slice(EPOCH_INFO_DOMAIN);
        info.extend_from_slice(&epoch.to_le_bytes());
        push_lp(&mut info, hub.as_bytes());
        push_lp(&mut info, peer.as_bytes());

        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_digest);
        let prk = salt.extract(&self.0);
        let info_ref = [info.as_slice()];
        let okm = prk
            .expand(&info_ref, HkdfKeyLen(SYNC_KEY_LEN))
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        let mut out = [0u8; SYNC_KEY_LEN];
        okm.fill(&mut out)
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        Ok(SyncEpochKey { epoch, key: out })
    }

    /// Bearer token `peer_id` uses to call `hub_id`'s hub on a mesh link that
    /// `hub_id` opened back to it. Both ends derive it from the shared pairing
    /// root key, so no new secret crosses the wire or lands in the keychain.
    pub fn derive_link_token(
        &self,
        hub_id: &str,
        peer_id: &str,
    ) -> Result<String, SyncCryptoError> {
        let hub = hub_id.trim();
        let peer = peer_id.trim();
        if hub.is_empty() || peer.is_empty() || hub == peer {
            return Err(SyncCryptoError::InvalidPairBinding);
        }
        let mut info = Vec::with_capacity(64);
        info.extend_from_slice(LINK_TOKEN_DOMAIN);
        push_lp(&mut info, hub.as_bytes());
        push_lp(&mut info, peer.as_bytes());
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, LINK_TOKEN_DOMAIN);
        let prk = salt.extract(&self.0);
        let info_ref = [info.as_slice()];
        let okm = prk
            .expand(&info_ref, HkdfKeyLen(SYNC_KEY_LEN))
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        let mut out = Zeroizing::new([0u8; SYNC_KEY_LEN]);
        okm.fill(out.as_mut())
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        Ok(format!("mesh_{}", hex::encode(out.as_ref())))
    }

    /// Forward-ratchet this root key to `next_epoch` when revoking `revoked_peer_id`.
    pub fn ratchet_for_revocation(
        &self,
        next_epoch: u64,
        revoked_peer_id: &str,
    ) -> Result<Self, SyncCryptoError> {
        if next_epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        let revoked = revoked_peer_id.trim();
        if revoked.is_empty() {
            return Err(SyncCryptoError::InvalidPairBinding);
        }
        let mut info = Vec::with_capacity(64);
        info.extend_from_slice(RATCHET_INFO_DOMAIN);
        info.extend_from_slice(&next_epoch.to_le_bytes());
        push_lp(&mut info, revoked.as_bytes());

        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &next_epoch.to_le_bytes());
        let prk = salt.extract(&self.0);
        let info_ref = [info.as_slice()];
        let okm = prk
            .expand(&info_ref, HkdfKeyLen(SYNC_KEY_LEN))
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        let mut out = [0u8; SYNC_KEY_LEN];
        okm.fill(&mut out)
            .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
        Ok(Self(out))
    }
}

/// 32-byte epoch-bound key used to seal and open ChaCha20-Poly1305 sync chunks.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SyncEpochKey {
    epoch: u64,
    key: [u8; SYNC_KEY_LEN],
}

impl fmt::Debug for SyncEpochKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SyncEpochKey(epoch={}, [REDACTED])", self.epoch)
    }
}

impl SyncEpochKey {
    /// Generate a fresh random epoch key for `epoch` (used on group epoch rotation).
    pub fn generate(epoch: u64) -> Result<Self, SyncCryptoError> {
        if epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        let rng = SystemRandom::new();
        let mut key = [0u8; SYNC_KEY_LEN];
        rng.fill(&mut key).map_err(|_| SyncCryptoError::RngFailed)?;
        Ok(Self { epoch, key })
    }

    pub fn from_bytes(epoch: u64, key: [u8; SYNC_KEY_LEN]) -> Result<Self, SyncCryptoError> {
        if epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        Ok(Self { epoch, key })
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn as_bytes(&self) -> &[u8; SYNC_KEY_LEN] {
        &self.key
    }

    pub fn seal_chunk(
        &self,
        aad: &SyncChunkAad,
        plaintext: &[u8],
    ) -> Result<SyncEnvelope, SyncCryptoError> {
        if self.epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        aad.validate()?;

        let rng = SystemRandom::new();
        let mut nonce_bytes = [0u8; SYNC_NONCE_LEN];
        rng.fill(&mut nonce_bytes)
            .map_err(|_| SyncCryptoError::RngFailed)?;

        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &self.key)
            .map_err(|_| SyncCryptoError::SealFailed)?;
        let key = LessSafeKey::new(unbound);
        let aad_bytes = aad.to_aad_bytes(ENVELOPE_VERSION, self.epoch);
        let mut in_out = Zeroizing::new(plaintext.to_vec());
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(&aad_bytes),
            &mut *in_out,
        )
        .map_err(|_| SyncCryptoError::SealFailed)?;

        Ok(SyncEnvelope {
            version: ENVELOPE_VERSION,
            epoch: self.epoch,
            hub_id: aad.hub_id.clone(),
            sender_id: aad.sender_id.clone(),
            recipient_id: aad.recipient_id.clone(),
            chunk_id: aad.chunk_id.clone(),
            seq: aad.seq,
            nonce_b64: base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
            ciphertext_b64: base64::engine::general_purpose::STANDARD.encode(&*in_out),
        })
    }

    pub fn open_chunk(
        &self,
        min_epoch: u64,
        expected_aad: &SyncChunkAad,
        envelope: &SyncEnvelope,
    ) -> Result<Zeroizing<Vec<u8>>, SyncCryptoError> {
        if envelope.version != ENVELOPE_VERSION {
            return Err(SyncCryptoError::UnsupportedVersion(envelope.version));
        }
        if envelope.epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        if envelope.epoch < min_epoch {
            return Err(SyncCryptoError::EpochStale {
                got: envelope.epoch,
                min_expected: min_epoch,
            });
        }
        if envelope.epoch != self.epoch {
            return Err(SyncCryptoError::OpenFailed);
        }
        expected_aad.validate()?;
        if envelope.hub_id != expected_aad.hub_id
            || envelope.sender_id != expected_aad.sender_id
            || envelope.recipient_id != expected_aad.recipient_id
            || envelope.chunk_id != expected_aad.chunk_id
            || envelope.seq != expected_aad.seq
        {
            return Err(SyncCryptoError::AadMismatch);
        }

        let nonce_raw = base64::engine::general_purpose::STANDARD
            .decode(envelope.nonce_b64.trim())
            .map_err(|_| SyncCryptoError::MalformedEnvelope)?;
        let nonce_arr: [u8; SYNC_NONCE_LEN] = nonce_raw
            .try_into()
            .map_err(|_| SyncCryptoError::MalformedEnvelope)?;

        let mut buf = base64::engine::general_purpose::STANDARD
            .decode(envelope.ciphertext_b64.trim())
            .map_err(|_| SyncCryptoError::MalformedEnvelope)?;
        if buf.len() < TAG_LEN {
            return Err(SyncCryptoError::MalformedEnvelope);
        }

        let unbound = UnboundKey::new(&CHACHA20_POLY1305, &self.key)
            .map_err(|_| SyncCryptoError::OpenFailed)?;
        let key = LessSafeKey::new(unbound);
        let aad_bytes = expected_aad.to_aad_bytes(envelope.version, envelope.epoch);
        let plain_len = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(&aad_bytes),
                &mut buf,
            )
            .map_err(|_| SyncCryptoError::OpenFailed)?
            .len();
        buf.truncate(plain_len);
        Ok(Zeroizing::new(buf))
    }

    /// Wrap a newly rotated group epoch key under a remaining peer's pairwise key.
    pub fn wrap_epoch_key(
        &self,
        hub_id: &str,
        recipient_id: &str,
        new_group_key: &SyncEpochKey,
    ) -> Result<SyncEnvelope, SyncCryptoError> {
        let aad = SyncChunkAad {
            hub_id: hub_id.to_string(),
            sender_id: hub_id.to_string(),
            recipient_id: recipient_id.to_string(),
            chunk_id: format!("{WRAP_CHUNK_PREFIX}{}", new_group_key.epoch()),
            seq: new_group_key.epoch(),
        };
        let mut payload = Zeroizing::new(Vec::with_capacity(8 + SYNC_KEY_LEN));
        payload.extend_from_slice(&new_group_key.epoch().to_le_bytes());
        payload.extend_from_slice(new_group_key.as_bytes());
        self.seal_chunk(&aad, &payload)
    }

    /// Unwrap a rotated group epoch key delivered over a valid pairwise channel.
    pub fn unwrap_epoch_key(
        &self,
        min_epoch: u64,
        hub_id: &str,
        recipient_id: &str,
        target_epoch: u64,
        envelope: &SyncEnvelope,
    ) -> Result<SyncEpochKey, SyncCryptoError> {
        if target_epoch == 0 {
            return Err(SyncCryptoError::InvalidEpoch);
        }
        let aad = SyncChunkAad {
            hub_id: hub_id.to_string(),
            sender_id: hub_id.to_string(),
            recipient_id: recipient_id.to_string(),
            chunk_id: format!("{WRAP_CHUNK_PREFIX}{target_epoch}"),
            seq: target_epoch,
        };
        let plain = self.open_chunk(min_epoch, &aad, envelope)?;
        if plain.len() != 8 + SYNC_KEY_LEN {
            return Err(SyncCryptoError::MalformedEnvelope);
        }
        let mut epoch_bytes = [0u8; 8];
        epoch_bytes.copy_from_slice(&plain[..8]);
        let decoded_epoch = u64::from_le_bytes(epoch_bytes);
        if decoded_epoch != target_epoch {
            return Err(SyncCryptoError::AadMismatch);
        }
        let mut key_bytes = [0u8; SYNC_KEY_LEN];
        key_bytes.copy_from_slice(&plain[8..]);
        SyncEpochKey::from_bytes(decoded_epoch, key_bytes)
    }
}

/// Associated data bound to every sealed sync chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChunkAad {
    pub hub_id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub chunk_id: String,
    pub seq: u64,
}

impl SyncChunkAad {
    fn validate(&self) -> Result<(), SyncCryptoError> {
        if self.hub_id.trim().is_empty()
            || self.sender_id.trim().is_empty()
            || self.recipient_id.trim().is_empty()
            || self.chunk_id.trim().is_empty()
        {
            return Err(SyncCryptoError::InvalidPairBinding);
        }
        Ok(())
    }

    pub fn to_aad_bytes(&self, version: u8, epoch: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(96);
        out.extend_from_slice(b"nyx:fleet-sync-aad:v1");
        out.push(version);
        out.extend_from_slice(&epoch.to_le_bytes());
        push_lp(&mut out, self.hub_id.as_bytes());
        push_lp(&mut out, self.sender_id.as_bytes());
        push_lp(&mut out, self.recipient_id.as_bytes());
        push_lp(&mut out, self.chunk_id.as_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out
    }
}

/// Encrypted transport envelope carrying a single sync chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncEnvelope {
    pub version: u8,
    pub epoch: u64,
    pub hub_id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub chunk_id: String,
    pub seq: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

/// Decode a 32-byte X25519 public key encoded as 64 hex characters.
pub fn decode_public_key_hex(raw: &str) -> Result<[u8; X25519_PUB_LEN], SyncCryptoError> {
    let bytes = hex::decode(raw.trim()).map_err(|_| SyncCryptoError::InvalidPublicKey)?;
    bytes
        .try_into()
        .map_err(|_| SyncCryptoError::InvalidPublicKey)
}

/// Ephemeral X25519 keypair generated for one `POST /v1/pair` handshake.
pub struct EphemeralX25519 {
    private: EphemeralPrivateKey,
    public: [u8; X25519_PUB_LEN],
}

impl fmt::Debug for EphemeralX25519 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EphemeralX25519(pub={})", hex::encode(self.public))
    }
}

impl EphemeralX25519 {
    pub fn generate() -> Result<Self, SyncCryptoError> {
        let rng = SystemRandom::new();
        let private =
            EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| SyncCryptoError::RngFailed)?;
        let pub_bytes = private
            .compute_public_key()
            .map_err(|_| SyncCryptoError::KeyAgreementFailed)?;
        let public: [u8; X25519_PUB_LEN] = pub_bytes
            .as_ref()
            .try_into()
            .map_err(|_| SyncCryptoError::InvalidPublicKey)?;
        Ok(Self { private, public })
    }

    pub fn public_key_bytes(&self) -> [u8; X25519_PUB_LEN] {
        self.public
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.public)
    }

    /// Derive the shared [`SyncRootKey`] as the initiator (`hub_join`) or responder (`nyx-hub`).
    ///
    /// `initiator_public` and `responder_public` are ordered canonically so both
    /// devices derive the identical transcript regardless of which side runs `agree`.
    pub fn agree(
        self,
        peer_public_bytes: &[u8],
        pair_code: &str,
        initiator_id: &str,
        responder_id: &str,
        i_am_initiator: bool,
    ) -> Result<SyncRootKey, SyncCryptoError> {
        let peer_pub: [u8; X25519_PUB_LEN] = peer_public_bytes
            .try_into()
            .map_err(|_| SyncCryptoError::InvalidPublicKey)?;
        let binding = crate::pair::pair_code_binding(pair_code, initiator_id, responder_id)
            .ok_or(SyncCryptoError::InvalidPairBinding)?;

        let (init_pub, resp_pub) = if i_am_initiator {
            (self.public, peer_pub)
        } else {
            (peer_pub, self.public)
        };

        let mut salt_hasher = Sha256::new();
        salt_hasher.update(PAIR_SALT_DOMAIN);
        salt_hasher.update(&binding);
        let salt_digest = salt_hasher.finalize();

        let mut info = Vec::with_capacity(128);
        info.extend_from_slice(PAIR_INFO_DOMAIN);
        push_lp(&mut info, &binding);
        push_lp(&mut info, &init_pub);
        push_lp(&mut info, &resp_pub);

        let peer_unparsed = UnparsedPublicKey::new(&X25519, &peer_pub);
        agreement::agree_ephemeral(self.private, &peer_unparsed, |shared| {
            let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_digest);
            let prk = salt.extract(shared);
            let info_ref = [info.as_slice()];
            let okm = prk
                .expand(&info_ref, HkdfKeyLen(SYNC_KEY_LEN))
                .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
            let mut root = [0u8; SYNC_KEY_LEN];
            okm.fill(&mut root)
                .map_err(|_| SyncCryptoError::KeyDerivationFailed)?;
            Ok(SyncRootKey(root))
        })
        .map_err(|_| SyncCryptoError::KeyAgreementFailed)?
    }

    pub fn agree_hex(
        self,
        peer_public_hex: &str,
        pair_code: &str,
        initiator_id: &str,
        responder_id: &str,
        i_am_initiator: bool,
    ) -> Result<SyncRootKey, SyncCryptoError> {
        let peer_pub = decode_public_key_hex(peer_public_hex)?;
        self.agree(
            &peer_pub,
            pair_code,
            initiator_id,
            responder_id,
            i_am_initiator,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x25519_key_agreement_matches_across_peers_and_binds_pair_code_and_ids() {
        let alice = EphemeralX25519::generate().unwrap();
        let bob = EphemeralX25519::generate().unwrap();
        let alice_pk = alice.public_key_hex();
        let bob_pk = bob.public_key_hex();

        let k_alice = alice
            .agree_hex(&bob_pk, "k7m-2qx", "d-laptop", "d-hub", true)
            .unwrap();
        let k_bob = bob
            .agree_hex(&alice_pk, "K7M2QX", "d-laptop", "d-hub", false)
            .unwrap();

        assert_eq!(k_alice.as_bytes(), k_bob.as_bytes());
        assert_eq!(k_alice.key_id(), k_bob.key_id());

        // Debug must never leak key bytes.
        let dbg = format!("{k_alice:?}");
        assert!(dbg.contains("REDACTED"), "{dbg}");
        assert!(!dbg.contains(&*k_alice.to_base64()));

        // Base64 round-trip preserves identical bytes.
        let b64 = k_alice.to_base64();
        let decoded = SyncRootKey::from_base64(&b64).unwrap();
        assert_eq!(decoded.as_bytes(), k_alice.as_bytes());

        // Different pair code yields a completely different key (MITM binding).
        let alice2 = EphemeralX25519::generate().unwrap();
        let bob2 = EphemeralX25519::generate().unwrap();
        let a2_pk = alice2.public_key_hex();
        let b2_pk = bob2.public_key_hex();
        let k_good = alice2
            .agree_hex(&b2_pk, "K7M2QX", "d-laptop", "d-hub", true)
            .unwrap();
        let k_wrong_code = bob2
            .agree_hex(&a2_pk, "ZZZZZZ", "d-laptop", "d-hub", false)
            .unwrap();
        assert_ne!(k_good.as_bytes(), k_wrong_code.as_bytes());

        // Different peer ID yields a different key.
        let alice3 = EphemeralX25519::generate().unwrap();
        let bob3 = EphemeralX25519::generate().unwrap();
        let a3_pk = alice3.public_key_hex();
        let b3_pk = bob3.public_key_hex();
        let k_id1 = alice3
            .agree_hex(&b3_pk, "K7M2QX", "d-laptop", "d-hub", true)
            .unwrap();
        let k_id2 = bob3
            .agree_hex(&a3_pk, "K7M2QX", "d-impostor", "d-hub", false)
            .unwrap();
        assert_ne!(k_id1.as_bytes(), k_id2.as_bytes());
    }

    #[test]
    fn invalid_public_keys_including_all_zero_are_rejected() {
        let alice = EphemeralX25519::generate().unwrap();
        let all_zero = [0u8; X25519_PUB_LEN];
        assert_eq!(
            alice
                .agree(&all_zero, "K7M2QX", "d-laptop", "d-hub", true)
                .unwrap_err(),
            SyncCryptoError::KeyAgreementFailed
        );

        let alice2 = EphemeralX25519::generate().unwrap();
        assert_eq!(
            alice2
                .agree_hex("not-hex", "K7M2QX", "d-laptop", "d-hub", true)
                .unwrap_err(),
            SyncCryptoError::InvalidPublicKey
        );
    }

    #[test]
    fn chacha20_poly1305_seals_and_rejects_wrong_key_aad_or_tamper() {
        let alice = EphemeralX25519::generate().unwrap();
        let bob = EphemeralX25519::generate().unwrap();
        let apk = alice.public_key_bytes();
        let bpk = bob.public_key_bytes();
        let root_a = alice
            .agree(&bpk, "ABC-234", "d-laptop", "d-hub", true)
            .unwrap();
        let root_b = bob
            .agree(&apk, "ABC234", "d-laptop", "d-hub", false)
            .unwrap();

        let ek_a = root_a.derive_epoch_key(1, "d-hub", "d-laptop").unwrap();
        let ek_b = root_b.derive_epoch_key(1, "d-hub", "d-laptop").unwrap();
        let aad = SyncChunkAad {
            hub_id: "d-hub".into(),
            sender_id: "d-laptop".into(),
            recipient_id: "d-hub".into(),
            chunk_id: "amr-chunk-01".into(),
            seq: 7,
        };
        let secret = br#"{"notes":["remember coffee beans"]}"#;
        let env = ek_a.seal_chunk(&aad, secret).unwrap();

        let opened = ek_b.open_chunk(1, &aad, &env).unwrap();
        assert_eq!(opened.as_slice(), secret);

        // Wrong AAD (chunk moved to another chunk_id / seq / recipient) fails closed.
        let mut wrong_aad = aad.clone();
        wrong_aad.seq = 8;
        assert_eq!(
            ek_b.open_chunk(1, &wrong_aad, &env).unwrap_err(),
            SyncCryptoError::AadMismatch
        );

        // Tampered ciphertext fails Poly1305 auth tag.
        let mut tampered = env.clone();
        let mut ct = base64::engine::general_purpose::STANDARD
            .decode(&tampered.ciphertext_b64)
            .unwrap();
        ct[0] ^= 0xff;
        tampered.ciphertext_b64 = base64::engine::general_purpose::STANDARD.encode(ct);
        assert_eq!(
            ek_b.open_chunk(1, &aad, &tampered).unwrap_err(),
            SyncCryptoError::OpenFailed
        );

        // Wrong key fails closed.
        let intruder = SyncEpochKey::generate(1).unwrap();
        assert_eq!(
            intruder.open_chunk(1, &aad, &env).unwrap_err(),
            SyncCryptoError::OpenFailed
        );

        // Stale epoch rejected when min_epoch advances.
        assert_eq!(
            ek_b.open_chunk(2, &aad, &env).unwrap_err(),
            SyncCryptoError::EpochStale {
                got: 1,
                min_expected: 2
            }
        );
    }

    #[test]
    fn revoking_device_rotates_epoch_and_locks_out_lost_device() {
        let hub_to_lost_a = EphemeralX25519::generate().unwrap();
        let lost_a = EphemeralX25519::generate().unwrap();
        let h_a_pk = hub_to_lost_a.public_key_bytes();
        let a_pk = lost_a.public_key_bytes();
        let root_a = lost_a
            .agree(&h_a_pk, "AAA-222", "d-lost", "d-hub", true)
            .unwrap();
        let _hub_root_a = hub_to_lost_a
            .agree(&a_pk, "AAA-222", "d-lost", "d-hub", false)
            .unwrap();

        let hub_to_b = EphemeralX25519::generate().unwrap();
        let peer_b = EphemeralX25519::generate().unwrap();
        let h_b_pk = hub_to_b.public_key_bytes();
        let b_pk = peer_b.public_key_bytes();
        let root_b = peer_b
            .agree(&h_b_pk, "BBB-333", "d-keep", "d-hub", true)
            .unwrap();
        let hub_root_b = hub_to_b
            .agree(&b_pk, "BBB-333", "d-keep", "d-hub", false)
            .unwrap();

        // Epoch 1: hub generates group sync key and wraps for A and B.
        let group_e1 = SyncEpochKey::generate(1).unwrap();
        let _ = group_e1;

        // Device A is revoked -> epoch rotates to 2, hub creates fresh group_e2 and
        // wraps ONLY for remaining peer B over pairwise epoch 2 key.
        let new_epoch = 2;
        let group_e2 = SyncEpochKey::generate(new_epoch).unwrap();
        let hub_pair_b_e2 = hub_root_b
            .derive_epoch_key(new_epoch, "d-hub", "d-keep")
            .unwrap();
        let peer_pair_b_e2 = root_b
            .derive_epoch_key(new_epoch, "d-hub", "d-keep")
            .unwrap();
        let wrapped_for_b = hub_pair_b_e2
            .wrap_epoch_key("d-hub", "d-keep", &group_e2)
            .unwrap();
        let b_group_e2 = peer_pair_b_e2
            .unwrap_epoch_key(new_epoch, "d-hub", "d-keep", new_epoch, &wrapped_for_b)
            .unwrap();

        // Lost device A cannot unwrap B's epoch-2 key nor decrypt epoch-2 sync data.
        let lost_pair_a_e2 = root_a
            .derive_epoch_key(new_epoch, "d-hub", "d-lost")
            .unwrap();
        assert!(lost_pair_a_e2
            .unwrap_epoch_key(new_epoch, "d-hub", "d-keep", new_epoch, &wrapped_for_b)
            .is_err());

        let aad_e2 = SyncChunkAad {
            hub_id: "d-hub".into(),
            sender_id: "d-hub".into(),
            recipient_id: "d-keep".into(),
            chunk_id: "sync-delta-2".into(),
            seq: 1,
        };
        let sealed_e2 = b_group_e2
            .seal_chunk(&aad_e2, b"epoch-2-memory-delta")
            .unwrap();
        assert_eq!(
            group_e2
                .open_chunk(new_epoch, &aad_e2, &sealed_e2)
                .unwrap()
                .as_slice(),
            b"epoch-2-memory-delta"
        );
        assert!(lost_pair_a_e2
            .open_chunk(new_epoch, &aad_e2, &sealed_e2)
            .is_err());
    }

    #[test]
    fn link_tokens_are_shared_by_both_ends_and_bound_to_direction() {
        let root = SyncRootKey::from_bytes([9u8; SYNC_KEY_LEN]);
        let other = SyncRootKey::from_bytes([8u8; SYNC_KEY_LEN]);
        let a = root.derive_link_token("hub-a", "hub-b").unwrap();
        assert_eq!(a, root.derive_link_token(" hub-a ", "hub-b").unwrap());
        assert!(a.starts_with("mesh_"));
        assert_eq!(a.len(), "mesh_".len() + 64);
        assert_ne!(a, root.derive_link_token("hub-b", "hub-a").unwrap());
        assert_ne!(a, other.derive_link_token("hub-a", "hub-b").unwrap());
        assert!(root.derive_link_token("hub-a", "hub-a").is_err());
        assert!(root.derive_link_token("", "hub-b").is_err());
    }
}
