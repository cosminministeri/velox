//! Zero-knowledge End-to-End (E2E) cryptography, payload codecs, and universal connect URI
//! parser for Velox v0.19.0 Global Cloud Signaling.
//!
//! Cryptographic primitives:
//! - Constant-time pure-Rust RFC 7748 X25519 (Montgomery ladder over GF(2^255 - 19))
//! - HKDF-SHA256 (`ring::hkdf::HKDF_SHA256`) + AES-256-GCM (`ring::aead::AES_256_GCM`)
//! - CSPRNG via `ring::rand::SystemRandom`

use std::fmt;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{compiler_fence, AtomicU64, Ordering};

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::friends::{decode_friend_code, FriendEntry};
use crate::protocol::PairingPayload;
use crate::qr::{parse_velox_qr_uri, QrPairTarget};
use crate::security::{decode_pairing_uri, normalize_fingerprint, sha256_hex};

/// Default hosted zero-knowledge Velox Cloud Signaling endpoint.
pub const DEFAULT_CLOUD_SIGNALING_URL: &str = "https://velox-signaling.vercel.app";

/// Symmetric HKDF/AES-256-GCM context string for zero-knowledge Cloud Remote WoL relay envelopes.
pub const WOL_RELAY_ENC_CONTEXT: &str = "velox-wol-relay-v1";

/// Alias for [`QrPairTarget`] used by [`UniversalConnectTarget::QrUri`].
pub type QrConnectPayload = QrPairTarget;

const MAX_E2E_PLAINTEXT_BYTES: usize = 64 * 1024;
const MAX_E2E_CIPHERTEXT_B64_BYTES: usize = 128 * 1024;
const MAX_CLOUD_JSON_BYTES: usize = 128 * 1024;
const MAX_JSON_DEPTH: usize = 16;
const MAX_PENDING_FRIEND_REQUESTS: usize = 32;

const X25519_KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const SYM_SALT_LEN: usize = 16;
const GCM_TAG_LEN: usize = 16;
const ASYM_INFO: &[u8] = b"velox-e2e-x25519-v1";
const SYM_INFO_PREFIX: &[u8] = b"velox-e2e-sym-v1:";

/// Unambiguous 32-character Crockford-inspired readable alphabet (excludes `0`, `O`, `1`, `I`).
const MUTUAL_SEC_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// Standard X25519 basepoint u = 9 (little-endian 32 bytes).
pub const X25519_BASEPOINT: [u8; 32] = {
    let mut b = [0u8; 32];
    b[0] = 9;
    b
};

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Constant-Time RFC 7748 X25519 (Montgomery Ladder over GF(2^255 - 19))
// ============================================================================

type Fe = [i64; 16];

const FE_ZERO: Fe = [0; 16];
const FE_ONE: Fe = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
/// RFC 7748 `a24 = (486662 - 2) / 4 = 121665 = 56129 + 1 * 2^16`.
const FE_A24: Fe = [56129, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

#[inline]
fn fe_add(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = a[i] + b[i];
    }
    o
}

#[inline]
fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = a[i] - b[i];
    }
    o
}

#[inline]
fn fe_carry(o: &mut Fe) {
    for i in 0..16 {
        let c = o[i] >> 16;
        o[i] -= c << 16;
        if i < 15 {
            o[i + 1] += c;
        } else {
            o[0] += 38 * c;
        }
    }
}

fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut o = [0i64; 16];
    o.copy_from_slice(&t[..16]);
    fe_carry(&mut o);
    fe_carry(&mut o);
    o
}

#[inline]
fn fe_sq(a: &Fe) -> Fe {
    fe_mul(a, a)
}

#[inline]
fn fe_cswap(a: &mut Fe, b: &mut Fe, swap: i64) {
    let mask = 0i64.wrapping_sub(swap);
    for i in 0..16 {
        let t = mask & (a[i] ^ b[i]);
        a[i] ^= t;
        b[i] ^= t;
    }
}

fn fe_inv(z: &Fe) -> Fe {
    let mut c = *z;
    for bit in (0..=253).rev() {
        c = fe_sq(&c);
        if bit != 2 && bit != 4 {
            c = fe_mul(&c, z);
        }
    }
    c
}

fn fe_from_bytes(s: &[u8; 32]) -> Fe {
    let mut o = [0i64; 16];
    for i in 0..16 {
        o[i] = i64::from(s[2 * i]) + (i64::from(s[2 * i + 1]) << 8);
    }
    o[15] &= 0x7fff;
    o
}

fn fe_to_bytes(n: &Fe) -> [u8; 32] {
    let mut t = *n;
    fe_carry(&mut t);
    fe_carry(&mut t);
    fe_carry(&mut t);
    let mut m = [0i64; 16];
    for _ in 0..2 {
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let borrow = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        fe_cswap(&mut t, &mut m, 1 - borrow);
    }
    let mut out = [0u8; 32];
    for i in 0..16 {
        out[2 * i] = (t[i] & 0xff) as u8;
        out[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
    out
}

#[inline]
fn is_all_zero_ct(bytes: &[u8; 32]) -> bool {
    let mut acc = 0u8;
    for &b in bytes {
        acc |= b;
    }
    acc == 0
}

#[inline]
fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, mutable reference to a single byte on the stack/heap.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Computes RFC 7748 X25519 scalar multiplication `scalar * u_coord` in constant time
/// (with standard RFC 7748 scalar clamping and MSB masking of `u_coord`).
pub fn x25519(scalar: &[u8; 32], u_coord: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;

    let x1 = fe_from_bytes(u_coord);
    let mut x2 = FE_ONE;
    let mut z2 = FE_ZERO;
    let mut x3 = x1;
    let mut z3 = FE_ONE;
    let mut swap = 0i64;

    for t in (0..255).rev() {
        let kt = i64::from((k[t >> 3] >> (t & 7)) & 1);
        swap ^= kt;
        fe_cswap(&mut x2, &mut x3, swap);
        fe_cswap(&mut z2, &mut z3, swap);
        swap = kt;

        let a = fe_add(&x2, &z2);
        let aa = fe_sq(&a);
        let b = fe_sub(&x2, &z2);
        let bb = fe_sq(&b);
        let e = fe_sub(&aa, &bb);
        let c = fe_add(&x3, &z3);
        let d = fe_sub(&x3, &z3);
        let da = fe_mul(&d, &a);
        let cb = fe_mul(&c, &b);
        x3 = fe_sq(&fe_add(&da, &cb));
        z3 = fe_mul(&x1, &fe_sq(&fe_sub(&da, &cb)));
        x2 = fe_mul(&aa, &bb);
        z2 = fe_mul(&e, &fe_add(&aa, &fe_mul(&FE_A24, &e)));
    }

    fe_cswap(&mut x2, &mut x3, swap);
    fe_cswap(&mut z2, &mut z3, swap);
    let res = fe_mul(&x2, &fe_inv(&z2));
    zeroize_bytes(&mut k);
    fe_to_bytes(&res)
}

// ============================================================================
// Zero-Dependency Strict RFC 4648 Standard Base64 Codec
// ============================================================================

const B64_ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n = (u32::from(input[i]) << 16)
            | (u32::from(input[i + 1]) << 8)
            | u32::from(input[i + 2]);
        out.push(B64_ENC[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ENC[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64_ENC[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64_ENC[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = u32::from(input[i]) << 16;
            out.push(B64_ENC[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ENC[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8);
            out.push(B64_ENC[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ENC[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64_ENC[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[inline]
fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn b64_decode(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.len() > MAX_E2E_CIPHERTEXT_B64_BYTES {
        return Err("base64 input exceeds maximum allowed size".to_owned());
    }
    let bytes = trimmed.as_bytes();
    let (quads, rem) = bytes.as_chunks::<4>();
    if !rem.is_empty() {
        return Err("invalid base64 length".to_owned());
    }
    let mut out = Vec::with_capacity(quads.len() * 3);
    let chunks = quads.len();
    for (idx, chunk) in quads.iter().enumerate() {
        let is_last = idx + 1 == chunks;
        let a = b64_val(chunk[0]).ok_or_else(|| "invalid base64 character".to_owned())?;
        let b = b64_val(chunk[1]).ok_or_else(|| "invalid base64 character".to_owned())?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err("invalid base64 padding".to_owned());
            }
            if (b & 0x0f) != 0 {
                return Err("non-canonical base64 trailing bits".to_owned());
            }
            out.push((a << 2) | (b >> 4));
        } else {
            let c = b64_val(chunk[2]).ok_or_else(|| "invalid base64 character".to_owned())?;
            if chunk[3] == b'=' {
                if !is_last {
                    return Err("invalid base64 padding".to_owned());
                }
                if (c & 0x03) != 0 {
                    return Err("non-canonical base64 trailing bits".to_owned());
                }
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
            } else {
                let d =
                    b64_val(chunk[3]).ok_or_else(|| "invalid base64 character".to_owned())?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

fn decode_x25519_key(raw_b64: &str, label: &str) -> Result<[u8; 32], String> {
    if raw_b64.chars().any(char::is_control) {
        return Err(format!("{label} contains control characters"));
    }
    let bytes = b64_decode(raw_b64)?;
    if bytes.len() != X25519_KEY_LEN {
        return Err(format!(
            "{label} must decode to {X25519_KEY_LEN} bytes (got {})",
            bytes.len()
        ));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Validates a base64-encoded 32-byte non-zero X25519 public key and returns its canonical
/// standard base64 string.
pub fn validate_inbox_pubkey_b64(raw: &str) -> Result<String, String> {
    let key = decode_x25519_key(raw, "inbox_pubkey")?;
    if is_all_zero_ct(&key) {
        return Err("inbox_pubkey must not be all-zero".to_owned());
    }
    Ok(b64_encode(&key))
}

// ============================================================================
// Inbox Keypair, Owner Token & E2E Envelopes (X25519 / HKDF-SHA256 / AES-256-GCM)
// ============================================================================

/// X25519 keypair used for zero-knowledge Cloud Signaling encrypted inboxes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxKeypair {
    pub private_key_b64: String,
    pub public_key_b64: String,
}

impl fmt::Debug for InboxKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InboxKeypair")
            .field("private_key_b64", &"[REDACTED]")
            .field("public_key_b64", &self.public_key_b64)
            .finish()
    }
}

impl InboxKeypair {
    fn zeroize_private_key(&mut self) {
        // SAFETY: Overwriting every byte with 0x00 keeps valid UTF-8 (NUL is valid UTF-8)
        // and the string is immediately cleared before deallocation.
        let bytes = unsafe { self.private_key_b64.as_bytes_mut() };
        zeroize_bytes(bytes);
        self.private_key_b64.clear();
    }
}

impl Drop for InboxKeypair {
    fn drop(&mut self) {
        self.zeroize_private_key();
    }
}

/// Generates a fresh X25519 inbox keypair using `ring::rand::SystemRandom`.
pub fn generate_inbox_keypair() -> Result<InboxKeypair, String> {
    let rng = SystemRandom::new();
    let mut priv_bytes = [0u8; X25519_KEY_LEN];
    rng.fill(&mut priv_bytes)
        .map_err(|_| "CSPRNG failure generating X25519 private key".to_owned())?;
    priv_bytes[0] &= 248;
    priv_bytes[31] &= 127;
    priv_bytes[31] |= 64;

    let pub_bytes = x25519(&priv_bytes, &X25519_BASEPOINT);
    if is_all_zero_ct(&pub_bytes) {
        zeroize_bytes(&mut priv_bytes);
        return Err("generated degenerate all-zero X25519 public key".to_owned());
    }

    let kp = InboxKeypair {
        private_key_b64: b64_encode(&priv_bytes),
        public_key_b64: b64_encode(&pub_bytes),
    };
    zeroize_bytes(&mut priv_bytes);
    Ok(kp)
}

/// Derives the base64-encoded X25519 public key corresponding to a base64 private key.
pub fn derive_inbox_pubkey(private_key_b64: &str) -> Result<String, String> {
    let mut priv_bytes = decode_x25519_key(private_key_b64, "recipient_privkey")?;
    let pub_bytes = x25519(&priv_bytes, &X25519_BASEPOINT);
    zeroize_bytes(&mut priv_bytes);
    if is_all_zero_ct(&pub_bytes) {
        return Err("derived degenerate all-zero X25519 public key".to_owned());
    }
    Ok(b64_encode(&pub_bytes))
}

/// Generates a 48-character lowercase hex CSPRNG owner token (192 bits of entropy) via `ring`.
pub fn generate_owner_token() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut raw = [0u8; 24];
    rng.fill(&mut raw)
        .map_err(|_| "CSPRNG failure generating owner token".to_owned())?;
    let mut out = String::with_capacity(48);
    for byte in raw {
        let _ = write!(&mut out, "{byte:02x}");
    }
    zeroize_bytes(&mut raw);
    Ok(out)
}

struct HkdfKeyLen(usize);

impl hkdf::KeyType for HkdfKeyLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf_derive_aes256_key(salt_bytes: &[u8], ikm: &[u8], info: &[&[u8]]) -> Result<[u8; 32], String> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, salt_bytes);
    let prk = salt.extract(ikm);
    let okm = prk
        .expand(info, HkdfKeyLen(32))
        .map_err(|_| "HKDF-SHA256 expand failed".to_owned())?;
    let mut key = [0u8; 32];
    okm.fill(&mut key)
        .map_err(|_| "HKDF-SHA256 key material fill failed".to_owned())?;
    Ok(key)
}

/// Encrypts `plaintext` to a recipient's X25519 `recipient_pubkey_b64` using an ephemeral
/// X25519 keypair, HKDF-SHA256 (`salt = ephemeral_pub || recipient_pub`,
/// `info = b"velox-e2e-x25519-v1"`), and AES-256-GCM with associated data `aad`.
///
/// Output format: standard base64 of `ephemeral_pub(32) || nonce(12) || ciphertext_with_tag`.
pub fn encrypt_to_inbox_pubkey(
    recipient_pubkey_b64: &str,
    aad: &str,
    plaintext: &[u8],
) -> Result<String, String> {
    if plaintext.len() > MAX_E2E_PLAINTEXT_BYTES {
        return Err(format!(
            "plaintext exceeds maximum E2E size ({MAX_E2E_PLAINTEXT_BYTES} bytes)"
        ));
    }
    let recipient_pub = decode_x25519_key(recipient_pubkey_b64, "recipient_pubkey")?;
    if is_all_zero_ct(&recipient_pub) {
        return Err("recipient X25519 public key is all-zero".to_owned());
    }

    let rng = SystemRandom::new();
    let mut ephemeral_priv = [0u8; X25519_KEY_LEN];
    rng.fill(&mut ephemeral_priv)
        .map_err(|_| "CSPRNG failure generating ephemeral key".to_owned())?;
    ephemeral_priv[0] &= 248;
    ephemeral_priv[31] &= 127;
    ephemeral_priv[31] |= 64;

    let ephemeral_pub = x25519(&ephemeral_priv, &X25519_BASEPOINT);
    let mut shared = x25519(&ephemeral_priv, &recipient_pub);
    zeroize_bytes(&mut ephemeral_priv);

    if is_all_zero_ct(&ephemeral_pub) || is_all_zero_ct(&shared) {
        zeroize_bytes(&mut shared);
        return Err("rejected low-order X25519 peer public key (all-zero shared secret)".to_owned());
    }

    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(&ephemeral_pub);
    salt[32..].copy_from_slice(&recipient_pub);

    let key_res = hkdf_derive_aes256_key(&salt, &shared, &[ASYM_INFO]);
    zeroize_bytes(&mut shared);
    let mut aes_key = key_res?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    if rng.fill(&mut nonce_bytes).is_err() {
        zeroize_bytes(&mut aes_key);
        return Err("CSPRNG failure generating AES-GCM nonce".to_owned());
    }

    let unbound = UnboundKey::new(&aead::AES_256_GCM, &aes_key)
        .map_err(|_| "failed to construct AES-256-GCM key".to_owned());
    zeroize_bytes(&mut aes_key);
    let key = LessSafeKey::new(unbound?);

    let mut ct = Vec::with_capacity(plaintext.len() + GCM_TAG_LEN);
    ct.extend_from_slice(plaintext);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad.as_bytes()),
        &mut ct,
    )
    .map_err(|_| "AES-256-GCM encryption failed".to_owned())?;

    let mut wire = Vec::with_capacity(X25519_KEY_LEN + NONCE_LEN + ct.len());
    wire.extend_from_slice(&ephemeral_pub);
    wire.extend_from_slice(&nonce_bytes);
    wire.extend_from_slice(&ct);
    Ok(b64_encode(&wire))
}

/// Decrypts an asymmetric E2E envelope produced by [`encrypt_to_inbox_pubkey`].
pub fn decrypt_with_inbox_privkey(
    recipient_privkey_b64: &str,
    aad: &str,
    ciphertext_b64: &str,
) -> Result<Vec<u8>, String> {
    let mut recipient_priv = decode_x25519_key(recipient_privkey_b64, "recipient_privkey")?;
    let wire = match b64_decode(ciphertext_b64) {
        Ok(w) => w,
        Err(e) => {
            zeroize_bytes(&mut recipient_priv);
            return Err(e);
        }
    };
    let min_len = X25519_KEY_LEN + NONCE_LEN + GCM_TAG_LEN;
    if wire.len() < min_len || wire.len() > min_len + MAX_E2E_PLAINTEXT_BYTES {
        zeroize_bytes(&mut recipient_priv);
        return Err("asymmetric E2E ciphertext length out of bounds".to_owned());
    }

    let mut ephemeral_pub = [0u8; X25519_KEY_LEN];
    ephemeral_pub.copy_from_slice(&wire[..X25519_KEY_LEN]);
    if is_all_zero_ct(&ephemeral_pub) {
        zeroize_bytes(&mut recipient_priv);
        return Err("ephemeral X25519 public key is all-zero".to_owned());
    }

    let recipient_pub = x25519(&recipient_priv, &X25519_BASEPOINT);
    let mut shared = x25519(&recipient_priv, &ephemeral_pub);
    zeroize_bytes(&mut recipient_priv);

    if is_all_zero_ct(&recipient_pub) || is_all_zero_ct(&shared) {
        zeroize_bytes(&mut shared);
        return Err("rejected low-order X25519 ephemeral public key (all-zero shared secret)".to_owned());
    }

    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(&ephemeral_pub);
    salt[32..].copy_from_slice(&recipient_pub);

    let key_res = hkdf_derive_aes256_key(&salt, &shared, &[ASYM_INFO]);
    zeroize_bytes(&mut shared);
    let mut aes_key = key_res?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&wire[X25519_KEY_LEN..X25519_KEY_LEN + NONCE_LEN]);

    let unbound = UnboundKey::new(&aead::AES_256_GCM, &aes_key)
        .map_err(|_| "failed to construct AES-256-GCM key".to_owned());
    zeroize_bytes(&mut aes_key);
    let key = LessSafeKey::new(unbound?);

    let mut buf = wire[X25519_KEY_LEN + NONCE_LEN..].to_vec();
    let opened = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad.as_bytes()),
            &mut buf,
        )
        .map_err(|_| "AES-256-GCM authentication failed (wrong key, AAD, or tampered ciphertext)".to_owned())?;
    Ok(opened.to_vec())
}

/// Encrypts `plaintext` with a shared friend secret or access PIN using HKDF-SHA256
/// (random 16B salt + `context`) and AES-256-GCM with associated data `aad`.
///
/// Output format: standard base64 of `salt(16) || nonce(12) || ciphertext_with_tag`.
pub fn encrypt_with_shared_secret(
    secret: &str,
    context: &str,
    aad: &str,
    plaintext: &[u8],
) -> Result<String, String> {
    if secret.trim().is_empty() {
        return Err("shared secret must not be empty".to_owned());
    }
    if plaintext.len() > MAX_E2E_PLAINTEXT_BYTES {
        return Err(format!(
            "plaintext exceeds maximum E2E size ({MAX_E2E_PLAINTEXT_BYTES} bytes)"
        ));
    }

    let rng = SystemRandom::new();
    let mut salt = [0u8; SYM_SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut salt)
        .map_err(|_| "CSPRNG failure generating symmetric salt".to_owned())?;
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "CSPRNG failure generating AES-GCM nonce".to_owned())?;

    let mut aes_key =
        hkdf_derive_aes256_key(&salt, secret.as_bytes(), &[SYM_INFO_PREFIX, context.as_bytes()])?;
    let unbound = UnboundKey::new(&aead::AES_256_GCM, &aes_key)
        .map_err(|_| "failed to construct AES-256-GCM key".to_owned());
    zeroize_bytes(&mut aes_key);
    let key = LessSafeKey::new(unbound?);

    let mut ct = Vec::with_capacity(plaintext.len() + GCM_TAG_LEN);
    ct.extend_from_slice(plaintext);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad.as_bytes()),
        &mut ct,
    )
    .map_err(|_| "AES-256-GCM encryption failed".to_owned())?;

    let mut wire = Vec::with_capacity(SYM_SALT_LEN + NONCE_LEN + ct.len());
    wire.extend_from_slice(&salt);
    wire.extend_from_slice(&nonce_bytes);
    wire.extend_from_slice(&ct);
    Ok(b64_encode(&wire))
}

/// Decrypts a symmetric E2E envelope produced by [`encrypt_with_shared_secret`].
pub fn decrypt_with_shared_secret(
    secret: &str,
    context: &str,
    aad: &str,
    ciphertext_b64: &str,
) -> Result<Vec<u8>, String> {
    if secret.trim().is_empty() {
        return Err("shared secret must not be empty".to_owned());
    }
    let wire = b64_decode(ciphertext_b64)?;
    let min_len = SYM_SALT_LEN + NONCE_LEN + GCM_TAG_LEN;
    if wire.len() < min_len || wire.len() > min_len + MAX_E2E_PLAINTEXT_BYTES {
        return Err("symmetric E2E ciphertext length out of bounds".to_owned());
    }

    let salt = &wire[..SYM_SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&wire[SYM_SALT_LEN..SYM_SALT_LEN + NONCE_LEN]);

    let mut aes_key =
        hkdf_derive_aes256_key(salt, secret.as_bytes(), &[SYM_INFO_PREFIX, context.as_bytes()])?;
    let unbound = UnboundKey::new(&aead::AES_256_GCM, &aes_key)
        .map_err(|_| "failed to construct AES-256-GCM key".to_owned());
    zeroize_bytes(&mut aes_key);
    let key = LessSafeKey::new(unbound?);

    let mut buf = wire[SYM_SALT_LEN + NONCE_LEN..].to_vec();
    let opened = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad.as_bytes()),
            &mut buf,
        )
        .map_err(|_| "AES-256-GCM authentication failed (wrong secret, context, AAD, or tampered ciphertext)".to_owned())?;
    Ok(opened.to_vec())
}

// ============================================================================
// Access Code & Mutual Visual Security Code Helpers
// ============================================================================

/// Normalizes an 8-character alphanumeric access code (`abcd1234`, `ABCD-1234`, `ABCD 1234`)
/// into canonical uppercase `"XXXX-XXXX"`. Rejects non-alphanumeric chars or lengths != 8.
pub fn normalize_access_code(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
    {
        return None;
    }

    let mut alnum = [0u8; 8];
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            if count >= 8 {
                return None;
            }
            alnum[count] = (ch as u8).to_ascii_uppercase();
            count += 1;
        } else if ch == '-' || ch == ' ' {
            continue;
        } else {
            return None;
        }
    }
    if count != 8 {
        return None;
    }
    let left = std::str::from_utf8(&alnum[..4]).ok()?;
    let right = std::str::from_utf8(&alnum[4..8]).ok()?;
    Some(format!("{left}-{right}"))
}

/// Computes the opaque lowercase SHA-256 hex lookup hash of an access code:
/// `SHA-256("velox-connect-code-v1:" + normalized_pin)`.
pub fn hash_connect_code(pin: &str) -> String {
    let normalized = normalize_access_code(pin)
        .unwrap_or_else(|| pin.trim().to_ascii_uppercase());
    let mut hasher = Sha256::new();
    hasher.update(b"velox-connect-code-v1:");
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Derives a symmetric, deterministic visual verification code (`XXXX-XXXX`, readable
/// Crockford-like alphabet without `0/O/1/I`) from two peer TLS certificate SHA-256 fingerprints.
///
/// Order-independent: `derive_mutual_security_code(a, b) == derive_mutual_security_code(b, a)`.
pub fn derive_mutual_security_code(cert_a: &str, cert_b: &str) -> String {
    let norm_a = normalize_fingerprint(cert_a)
        .unwrap_or_else(|_| sha256_hex(cert_a.trim().to_ascii_lowercase().as_bytes()));
    let norm_b = normalize_fingerprint(cert_b)
        .unwrap_or_else(|_| sha256_hex(cert_b.trim().to_ascii_lowercase().as_bytes()));
    let (first, second) = if norm_a <= norm_b {
        (&norm_a, &norm_b)
    } else {
        (&norm_b, &norm_a)
    };

    let mut hasher = Sha256::new();
    hasher.update(b"velox-mutual-sec-v1:");
    hasher.update(first.as_bytes());
    hasher.update(b":");
    hasher.update(second.as_bytes());
    let digest = hasher.finalize();

    let mut out = String::with_capacity(9);
    for (idx, &byte) in digest.iter().take(8).enumerate() {
        if idx == 4 {
            out.push('-');
        }
        out.push(MUTUAL_SEC_ALPHABET[usize::from(byte & 0x1f)] as char);
    }
    out
}

// ============================================================================
// Universal Connect Input Parser
// ============================================================================

/// Parsed target from a Velox URI (`velox://pair?...`, `velox://qr?...`, `velox://friend?...`)
/// or a temporary 8-character Cloud access code (`XXXX-XXXX`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UniversalConnectTarget {
    PairUri(PairingPayload),
    QrUri(QrConnectPayload),
    FriendCode(FriendEntry),
    AccessCode(String),
}

/// Universally parses a pasted/scanned Velox link or 8-character temporary access code.
pub fn parse_universal_connect_input(raw: &str) -> Result<UniversalConnectTarget, String> {
    if raw.chars().any(char::is_control) {
        return Err("connect input contains control characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("connect input is empty".to_owned());
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "velox://pair?") {
        let canonical = format!("velox://pair?{rest}");
        return decode_pairing_uri(&canonical)
            .map(UniversalConnectTarget::PairUri)
            .map_err(|e| e.to_string());
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "velox://qr?") {
        let canonical = format!("velox://qr?{rest}");
        return parse_velox_qr_uri(&canonical)
            .map(UniversalConnectTarget::QrUri)
            .map_err(|e| e.to_string());
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "velox://friend?") {
        let canonical = format!("velox://friend?{rest}");
        return decode_friend_code(&canonical)
            .map(UniversalConnectTarget::FriendCode)
            .map_err(|e| e.to_string());
    }
    if trimmed.contains("://") {
        return Err("unsupported URI scheme (expected velox://pair, velox://qr, velox://friend, or 8-char code)".to_owned());
    }
    if let Some(code) = normalize_access_code(trimmed) {
        return Ok(UniversalConnectTarget::AccessCode(code));
    }

    Err("unrecognized Velox link or 8-character access code".to_owned())
}

/// Home-bar heuristic wrapper over [`parse_universal_connect_input`]:
/// - Any `velox://...` URI (case-insensitive) is delegated to `parse_universal_connect_input`.
/// - Bare 8-character strings are accepted as `UniversalConnectTarget::AccessCode` **only** when
///   the trimmed input clearly looks like an access code: contains an internal `'-'` or `' '`,
///   contains at least one ASCII digit, or is strictly all ASCII uppercase (`A-Z` / `0-9`).
///   Normal 8-letter names/usernames (e.g. `"Computer"`, `"Notebook"`, `"Giovanni"`) return `None`
///   so global directory search is never hijacked.
pub fn parse_home_search_connect_input(raw: &str) -> Option<UniversalConnectTarget> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if strip_prefix_ignore_ascii_case(trimmed, "velox://").is_some() {
        return parse_universal_connect_input(trimmed).ok();
    }
    let norm = normalize_access_code(trimmed)?;
    let has_separator = trimmed.bytes().any(|b| b == b'-' || b == b' ');
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let is_strict_all_upper = trimmed
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if has_separator || has_digit || is_strict_all_upper {
        Some(UniversalConnectTarget::AccessCode(norm))
    } else {
        None
    }
}

/// Strictly validates a UDP hole-punch target address as a literal [`std::net::SocketAddr`]
/// (zero DNS resolution), rejecting port 0, unspecified, multicast, broadcast, IPv4-mapped IPv6
/// equivalents (`::ffff:a.b.c.d`), and loopback unless `allow_loopback` is true.
pub fn validate_punch_target_addr(
    raw: &str,
    allow_loopback: bool,
) -> Result<std::net::SocketAddr, String> {
    if raw.chars().any(char::is_control) {
        return Err("punch target address contains control characters".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("punch target address is empty".to_owned());
    }
    let addr = trimmed.parse::<std::net::SocketAddr>().map_err(|_| {
        "punch target must be a literal ip:port socket address (DNS resolution is forbidden)"
            .to_owned()
    })?;
    if addr.port() == 0 {
        return Err("punch target port must be non-zero".to_owned());
    }
    let reject_v4 = |v4: std::net::Ipv4Addr| -> Result<(), String> {
        if v4.is_unspecified() {
            return Err("punch target must not be unspecified (0.0.0.0)".to_owned());
        }
        if v4.is_multicast() {
            return Err("punch target must not be multicast".to_owned());
        }
        if v4.is_broadcast() {
            return Err("punch target must not be broadcast (255.255.255.255)".to_owned());
        }
        if !allow_loopback && v4.is_loopback() {
            return Err("punch target must not be loopback".to_owned());
        }
        Ok(())
    };
    match addr.ip() {
        std::net::IpAddr::V4(v4) => reject_v4(v4)?,
        std::net::IpAddr::V6(v6) => {
            if v6.is_unspecified() {
                return Err("punch target must not be unspecified (::)".to_owned());
            }
            if v6.is_multicast() {
                return Err("punch target must not be multicast".to_owned());
            }
            if !allow_loopback && v6.is_loopback() {
                return Err("punch target must not be loopback (::1)".to_owned());
            }
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                reject_v4(mapped_v4)?;
            }
        }
    }
    Ok(addr)
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

// ============================================================================
// Cloud Signaling Payload Structs & Zero-Dep JSON Codecs
// ============================================================================

/// Public directory summary returned by `/api/v1/search` and `/api/v1/presence` (zero IPs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudPeerSummary {
    pub velox_id: String,
    pub user_tag: String,
    pub display_name: String,
    pub os: String,
    pub online: bool,
    pub cert_sha256: String,
    pub inbox_pubkey: String,
}

/// E2E-encrypted payload inside `/api/v1/friend-request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudFriendRequestPayload {
    pub proposed_secret: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub pub_addr: Option<String>,
    pub port: u16,
}

/// E2E-encrypted payload inside `/api/v1/friend-response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudFriendResponsePayload {
    pub granted_secret: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub pub_addr: Option<String>,
    pub port: u16,
    #[serde(default)]
    pub mac: Option<String>,
}

/// E2E-encrypted payload inside `/api/v1/punch` and `/api/v1/punch-ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudPunchPayload {
    pub pub_addr: Option<String>,
    #[serde(default)]
    pub pub_v6: Option<String>,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub ts_unix: u64,
    pub pin: Option<String>,
}

/// E2E-encrypted payload stored under `/api/v1/connect-code` (keyed by `hash_connect_code(pin)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudConnectCodePayload {
    pub velox_id: String,
    pub user_tag: Option<String>,
    pub host_name: String,
    pub host_os: String,
    pub cert_sha256: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub pub_addr: Option<String>,
    #[serde(default)]
    pub pub_v6: Option<String>,
    pub port: u16,
    pub pin: String,
    #[serde(default)]
    pub mac: Option<String>,
}

/// E2E-encrypted payload inside Cloud Remote Wake-on-LAN relay envelopes instructing an online
/// LAN bridge peer to send a local Magic Packet to `target_mac` without exposing MAC addresses
/// to the cloud server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudWolRelayPayload {
    pub target_mac: String,
    pub ts_unix: u64,
}

/// Decrypted incoming cloud friend request persisted locally for the Home Notification Banner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCloudFriendRequest {
    pub request_id: String,
    pub from_velox_id: String,
    pub from_tag: String,
    pub from_name: String,
    pub from_os: String,
    pub from_cert_sha256: String,
    pub from_inbox_pubkey: String,
    pub security_code: String,
    pub proposed_secret: String,
    pub from_lan_ip: Option<String>,
    pub from_tailscale_ip: Option<String>,
    pub from_pub_addr: Option<String>,
    pub from_port: u16,
    pub created_at: u64,
}

impl CloudPeerSummary {
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(256);
        out.push('{');
        push_kv_str(&mut out, "velox_id", &self.velox_id, true);
        push_kv_str(&mut out, "user_tag", &self.user_tag, true);
        push_kv_str(&mut out, "display_name", &self.display_name, true);
        push_kv_str(&mut out, "os", &self.os, true);
        push_kv_bool(&mut out, "online", self.online, true);
        push_kv_str(&mut out, "cert_sha256", &self.cert_sha256, true);
        push_kv_str(&mut out, "inbox_pubkey", &self.inbox_pubkey, false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        Self::from_json_fields(fields)
    }

    fn from_json_fields(fields: Vec<(String, JsonValue)>) -> Result<Self, String> {
        let mut velox_id = None;
        let mut user_tag = String::new();
        let mut display_name = String::new();
        let mut os = String::new();
        let mut online = false;
        let mut cert_sha256 = None;
        let mut inbox_pubkey = String::new();

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("velox_id", JsonValue::Str(s)) => velox_id = Some(s),
                ("user_tag", JsonValue::Str(s)) => user_tag = s,
                ("display_name", JsonValue::Str(s)) => display_name = s,
                ("os", JsonValue::Str(s)) => os = s,
                ("online", JsonValue::Bool(b)) => online = b,
                ("cert_sha256", JsonValue::Str(s)) => cert_sha256 = Some(s),
                ("inbox_pubkey", JsonValue::Str(s)) => inbox_pubkey = s,
                _ => {}
            }
        }

        Ok(Self {
            velox_id: velox_id.ok_or_else(|| "missing velox_id".to_owned())?,
            user_tag,
            display_name,
            os,
            online,
            cert_sha256: cert_sha256.ok_or_else(|| "missing cert_sha256".to_owned())?,
            inbox_pubkey,
        })
    }
}

impl CloudFriendRequestPayload {
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(192);
        out.push('{');
        push_kv_str(&mut out, "proposed_secret", &self.proposed_secret, true);
        push_kv_opt_str(&mut out, "lan_ip", self.lan_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "tailscale_ip", self.tailscale_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "pub_addr", self.pub_addr.as_deref(), true);
        push_kv_u64(&mut out, "port", u64::from(self.port), false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        let mut proposed_secret = None;
        let mut lan_ip = None;
        let mut tailscale_ip = None;
        let mut pub_addr = None;
        let mut port = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("proposed_secret", JsonValue::Str(s)) => proposed_secret = Some(s),
                ("lan_ip", JsonValue::Str(s)) => lan_ip = non_empty(s),
                ("lan_ip", JsonValue::Null) => lan_ip = None,
                ("tailscale_ip", JsonValue::Str(s)) => tailscale_ip = non_empty(s),
                ("tailscale_ip", JsonValue::Null) => tailscale_ip = None,
                ("pub_addr", JsonValue::Str(s)) => pub_addr = non_empty(s),
                ("pub_addr", JsonValue::Null) => pub_addr = None,
                ("port", JsonValue::Int(n)) => port = u16::try_from(n).ok(),
                _ => {}
            }
        }

        Ok(Self {
            proposed_secret: proposed_secret.ok_or_else(|| "missing proposed_secret".to_owned())?,
            lan_ip,
            tailscale_ip,
            pub_addr,
            port: port.ok_or_else(|| "missing or invalid port".to_owned())?,
        })
    }
}

impl CloudFriendResponsePayload {
    pub fn to_json_string(&self) -> String {
        let normalized_mac = self
            .mac
            .as_deref()
            .and_then(crate::wol::normalize_mac_address);
        let mut out = String::with_capacity(224);
        out.push('{');
        push_kv_str(&mut out, "granted_secret", &self.granted_secret, true);
        push_kv_opt_str(&mut out, "lan_ip", self.lan_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "tailscale_ip", self.tailscale_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "pub_addr", self.pub_addr.as_deref(), true);
        push_kv_u64(&mut out, "port", u64::from(self.port), true);
        push_kv_opt_str(&mut out, "mac", normalized_mac.as_deref(), false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        let mut granted_secret = None;
        let mut lan_ip = None;
        let mut tailscale_ip = None;
        let mut pub_addr = None;
        let mut port = None;
        let mut mac = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("granted_secret", JsonValue::Str(s)) => granted_secret = Some(s),
                ("lan_ip", JsonValue::Str(s)) => lan_ip = non_empty(s),
                ("lan_ip", JsonValue::Null) => lan_ip = None,
                ("tailscale_ip", JsonValue::Str(s)) => tailscale_ip = non_empty(s),
                ("tailscale_ip", JsonValue::Null) => tailscale_ip = None,
                ("pub_addr", JsonValue::Str(s)) => pub_addr = non_empty(s),
                ("pub_addr", JsonValue::Null) => pub_addr = None,
                ("port", JsonValue::Int(n)) => port = u16::try_from(n).ok(),
                ("mac", JsonValue::Str(s)) => mac = crate::wol::normalize_mac_address(&s),
                ("mac", JsonValue::Null) => mac = None,
                _ => {}
            }
        }

        Ok(Self {
            granted_secret: granted_secret.ok_or_else(|| "missing granted_secret".to_owned())?,
            lan_ip,
            tailscale_ip,
            pub_addr,
            port: port.ok_or_else(|| "missing or invalid port".to_owned())?,
            mac,
        })
    }
}

impl CloudPunchPayload {
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(224);
        out.push('{');
        push_kv_opt_str(&mut out, "pub_addr", self.pub_addr.as_deref(), true);
        push_kv_opt_str(&mut out, "pub_v6", self.pub_v6.as_deref(), true);
        push_kv_opt_str(&mut out, "lan_ip", self.lan_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "tailscale_ip", self.tailscale_ip.as_deref(), true);
        push_kv_u64(&mut out, "port", u64::from(self.port), true);
        push_kv_u64(&mut out, "ts_unix", self.ts_unix, true);
        push_kv_opt_str(&mut out, "pin", self.pin.as_deref(), false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        let mut pub_addr = None;
        let mut pub_v6 = None;
        let mut lan_ip = None;
        let mut tailscale_ip = None;
        let mut port = None;
        let mut ts_unix = None;
        let mut pin = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("pub_addr", JsonValue::Str(s)) => pub_addr = non_empty(s),
                ("pub_addr", JsonValue::Null) => pub_addr = None,
                ("pub_v6", JsonValue::Str(s)) => pub_v6 = non_empty(s),
                ("pub_v6", JsonValue::Null) => pub_v6 = None,
                ("lan_ip", JsonValue::Str(s)) => lan_ip = non_empty(s),
                ("lan_ip", JsonValue::Null) => lan_ip = None,
                ("tailscale_ip", JsonValue::Str(s)) => tailscale_ip = non_empty(s),
                ("tailscale_ip", JsonValue::Null) => tailscale_ip = None,
                ("port", JsonValue::Int(n)) => port = u16::try_from(n).ok(),
                ("ts_unix", JsonValue::Int(n)) => ts_unix = u64::try_from(n).ok(),
                ("pin", JsonValue::Str(s)) => pin = non_empty(s),
                ("pin", JsonValue::Null) => pin = None,
                _ => {}
            }
        }

        Ok(Self {
            pub_addr,
            pub_v6,
            lan_ip,
            tailscale_ip,
            port: port.ok_or_else(|| "missing or invalid port".to_owned())?,
            ts_unix: ts_unix.ok_or_else(|| "missing or invalid ts_unix".to_owned())?,
            pin,
        })
    }
}

impl CloudConnectCodePayload {
    pub fn to_json_string(&self) -> String {
        let normalized_mac = self
            .mac
            .as_deref()
            .and_then(crate::wol::normalize_mac_address);
        let mut out = String::with_capacity(384);
        out.push('{');
        push_kv_str(&mut out, "velox_id", &self.velox_id, true);
        push_kv_opt_str(&mut out, "user_tag", self.user_tag.as_deref(), true);
        push_kv_str(&mut out, "host_name", &self.host_name, true);
        push_kv_str(&mut out, "host_os", &self.host_os, true);
        push_kv_str(&mut out, "cert_sha256", &self.cert_sha256, true);
        push_kv_opt_str(&mut out, "lan_ip", self.lan_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "tailscale_ip", self.tailscale_ip.as_deref(), true);
        push_kv_opt_str(&mut out, "pub_addr", self.pub_addr.as_deref(), true);
        push_kv_opt_str(&mut out, "pub_v6", self.pub_v6.as_deref(), true);
        push_kv_u64(&mut out, "port", u64::from(self.port), true);
        push_kv_str(&mut out, "pin", &self.pin, true);
        push_kv_opt_str(&mut out, "mac", normalized_mac.as_deref(), false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        let mut velox_id = None;
        let mut user_tag = None;
        let mut host_name = None;
        let mut host_os = None;
        let mut cert_sha256 = None;
        let mut lan_ip = None;
        let mut tailscale_ip = None;
        let mut pub_addr = None;
        let mut pub_v6 = None;
        let mut port = None;
        let mut pin = None;
        let mut mac = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("velox_id", JsonValue::Str(s)) => velox_id = Some(s),
                ("user_tag", JsonValue::Str(s)) => user_tag = non_empty(s),
                ("user_tag", JsonValue::Null) => user_tag = None,
                ("host_name", JsonValue::Str(s)) => host_name = Some(s),
                ("host_os", JsonValue::Str(s)) => host_os = Some(s),
                ("cert_sha256", JsonValue::Str(s)) => cert_sha256 = Some(s),
                ("lan_ip", JsonValue::Str(s)) => lan_ip = non_empty(s),
                ("lan_ip", JsonValue::Null) => lan_ip = None,
                ("tailscale_ip", JsonValue::Str(s)) => tailscale_ip = non_empty(s),
                ("tailscale_ip", JsonValue::Null) => tailscale_ip = None,
                ("pub_addr", JsonValue::Str(s)) => pub_addr = non_empty(s),
                ("pub_addr", JsonValue::Null) => pub_addr = None,
                ("pub_v6", JsonValue::Str(s)) => pub_v6 = non_empty(s),
                ("pub_v6", JsonValue::Null) => pub_v6 = None,
                ("port", JsonValue::Int(n)) => port = u16::try_from(n).ok(),
                ("pin", JsonValue::Str(s)) => pin = Some(s),
                ("mac", JsonValue::Str(s)) => mac = crate::wol::normalize_mac_address(&s),
                ("mac", JsonValue::Null) => mac = None,
                _ => {}
            }
        }

        Ok(Self {
            velox_id: velox_id.ok_or_else(|| "missing velox_id".to_owned())?,
            user_tag,
            host_name: host_name.ok_or_else(|| "missing host_name".to_owned())?,
            host_os: host_os.ok_or_else(|| "missing host_os".to_owned())?,
            cert_sha256: cert_sha256.ok_or_else(|| "missing cert_sha256".to_owned())?,
            lan_ip,
            tailscale_ip,
            pub_addr,
            pub_v6,
            port: port.ok_or_else(|| "missing or invalid port".to_owned())?,
            pin: pin.ok_or_else(|| "missing pin".to_owned())?,
            mac,
        })
    }
}

impl CloudWolRelayPayload {
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(96);
        out.push('{');
        push_kv_str(&mut out, "target_mac", &self.target_mac, true);
        push_kv_u64(&mut out, "ts_unix", self.ts_unix, false);
        out.push('}');
        out
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        let mut target_mac: Option<String> = None;
        let mut ts_unix: Option<u64> = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("target_mac", JsonValue::Str(s)) => target_mac = Some(s),
                ("ts_unix", JsonValue::Int(n)) => ts_unix = u64::try_from(n).ok(),
                _ => {}
            }
        }

        let raw_mac = target_mac.ok_or_else(|| "missing target_mac".to_owned())?;
        let canonical_mac = crate::wol::normalize_mac_address(&raw_mac)
            .ok_or_else(|| "invalid unicast target_mac".to_owned())?;

        Ok(Self {
            target_mac: canonical_mac,
            ts_unix: ts_unix.ok_or_else(|| "missing or invalid ts_unix".to_owned())?,
        })
    }
}

fn build_wol_relay_aad(from_id: &str, bridge_id: &str, wol_id: &str) -> Result<String, String> {
    for (label, raw) in [
        ("from_id", from_id),
        ("bridge_id", bridge_id),
        ("wol_id", wol_id),
    ] {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || trimmed.contains(':')
            || trimmed.chars().any(char::is_control)
        {
            return Err(format!("invalid {label} for WoL relay AAD"));
        }
    }
    Ok(format!(
        "{}:{}:{}",
        from_id.trim(),
        bridge_id.trim(),
        wol_id.trim()
    ))
}

/// Encrypts a [`CloudWolRelayPayload`] using `shared_secret` (HKDF-SHA256 + AES-256-GCM) under
/// [`WOL_RELAY_ENC_CONTEXT`] and authenticated associated data `"{from_id}:{bridge_id}:{wol_id}"`.
/// Validates and normalizes `payload.target_mac` before sealing.
pub fn encrypt_wol_relay_payload(
    shared_secret: &str,
    from_id: &str,
    bridge_id: &str,
    wol_id: &str,
    payload: &CloudWolRelayPayload,
) -> Result<String, String> {
    let canonical_mac = crate::wol::normalize_mac_address(&payload.target_mac)
        .ok_or_else(|| "invalid unicast target_mac for WoL relay".to_owned())?;
    let aad = build_wol_relay_aad(from_id, bridge_id, wol_id)?;
    let normalized = CloudWolRelayPayload {
        target_mac: canonical_mac,
        ts_unix: payload.ts_unix,
    };
    let json = normalized.to_json_string();
    encrypt_with_shared_secret(shared_secret, WOL_RELAY_ENC_CONTEXT, &aad, json.as_bytes())
}

/// Decrypts and authenticates a Cloud Remote WoL relay envelope bound to AAD
/// `"{from_id}:{bridge_id}:{wol_id}"`, verifying JSON structure and unicast MAC format.
pub fn decrypt_wol_relay_payload(
    shared_secret: &str,
    from_id: &str,
    bridge_id: &str,
    wol_id: &str,
    encrypted_b64: &str,
) -> Result<CloudWolRelayPayload, String> {
    let aad = build_wol_relay_aad(from_id, bridge_id, wol_id)?;
    let plaintext = decrypt_with_shared_secret(
        shared_secret,
        WOL_RELAY_ENC_CONTEXT,
        &aad,
        encrypted_b64,
    )?;
    let text = std::str::from_utf8(&plaintext)
        .map_err(|_| "decrypted WoL relay payload is not valid UTF-8".to_owned())?;
    CloudWolRelayPayload::from_json_str(text)
}

impl PendingCloudFriendRequest {
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(400);
        self.write_json_into(&mut out);
        out
    }

    fn write_json_into(&self, out: &mut String) {
        out.push('{');
        push_kv_str(out, "request_id", &self.request_id, true);
        push_kv_str(out, "from_velox_id", &self.from_velox_id, true);
        push_kv_str(out, "from_tag", &self.from_tag, true);
        push_kv_str(out, "from_name", &self.from_name, true);
        push_kv_str(out, "from_os", &self.from_os, true);
        push_kv_str(out, "from_cert_sha256", &self.from_cert_sha256, true);
        push_kv_str(out, "from_inbox_pubkey", &self.from_inbox_pubkey, true);
        push_kv_str(out, "security_code", &self.security_code, true);
        push_kv_str(out, "proposed_secret", &self.proposed_secret, true);
        push_kv_opt_str(out, "from_lan_ip", self.from_lan_ip.as_deref(), true);
        push_kv_opt_str(
            out,
            "from_tailscale_ip",
            self.from_tailscale_ip.as_deref(),
            true,
        );
        push_kv_opt_str(out, "from_pub_addr", self.from_pub_addr.as_deref(), true);
        push_kv_u64(out, "from_port", u64::from(self.from_port), true);
        push_kv_u64(out, "created_at", self.created_at, false);
        out.push('}');
    }

    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let fields = parse_root_object(input)?;
        Self::from_json_fields(fields)
    }

    fn from_json_fields(fields: Vec<(String, JsonValue)>) -> Result<Self, String> {
        let mut request_id = None;
        let mut from_velox_id = None;
        let mut from_tag = None;
        let mut from_name = None;
        let mut from_os = None;
        let mut from_cert_sha256 = None;
        let mut from_inbox_pubkey = None;
        let mut security_code = None;
        let mut proposed_secret = None;
        let mut from_lan_ip = None;
        let mut from_tailscale_ip = None;
        let mut from_pub_addr = None;
        let mut from_port = None;
        let mut created_at = None;

        for (k, v) in fields {
            match (k.as_str(), v) {
                ("request_id", JsonValue::Str(s)) => request_id = Some(s),
                ("from_velox_id", JsonValue::Str(s)) => from_velox_id = Some(s),
                ("from_tag", JsonValue::Str(s)) => from_tag = Some(s),
                ("from_name", JsonValue::Str(s)) => from_name = Some(s),
                ("from_os", JsonValue::Str(s)) => from_os = Some(s),
                ("from_cert_sha256", JsonValue::Str(s)) => from_cert_sha256 = Some(s),
                ("from_inbox_pubkey", JsonValue::Str(s)) => from_inbox_pubkey = Some(s),
                ("security_code", JsonValue::Str(s)) => security_code = Some(s),
                ("proposed_secret", JsonValue::Str(s)) => proposed_secret = Some(s),
                ("from_lan_ip", JsonValue::Str(s)) => from_lan_ip = non_empty(s),
                ("from_lan_ip", JsonValue::Null) => from_lan_ip = None,
                ("from_tailscale_ip", JsonValue::Str(s)) => from_tailscale_ip = non_empty(s),
                ("from_tailscale_ip", JsonValue::Null) => from_tailscale_ip = None,
                ("from_pub_addr", JsonValue::Str(s)) => from_pub_addr = non_empty(s),
                ("from_pub_addr", JsonValue::Null) => from_pub_addr = None,
                ("from_port", JsonValue::Int(n)) => from_port = u16::try_from(n).ok(),
                ("created_at", JsonValue::Int(n)) => created_at = u64::try_from(n).ok(),
                _ => {}
            }
        }

        Ok(Self {
            request_id: request_id.ok_or_else(|| "missing request_id".to_owned())?,
            from_velox_id: from_velox_id.ok_or_else(|| "missing from_velox_id".to_owned())?,
            from_tag: from_tag.ok_or_else(|| "missing from_tag".to_owned())?,
            from_name: from_name.ok_or_else(|| "missing from_name".to_owned())?,
            from_os: from_os.ok_or_else(|| "missing from_os".to_owned())?,
            from_cert_sha256: from_cert_sha256
                .ok_or_else(|| "missing from_cert_sha256".to_owned())?,
            from_inbox_pubkey: from_inbox_pubkey
                .ok_or_else(|| "missing from_inbox_pubkey".to_owned())?,
            security_code: security_code.ok_or_else(|| "missing security_code".to_owned())?,
            proposed_secret: proposed_secret.ok_or_else(|| "missing proposed_secret".to_owned())?,
            from_lan_ip,
            from_tailscale_ip,
            from_pub_addr,
            from_port: from_port.ok_or_else(|| "missing or invalid from_port".to_owned())?,
            created_at: created_at.ok_or_else(|| "missing or invalid created_at".to_owned())?,
        })
    }
}

/// Serializes a list of [`PendingCloudFriendRequest`] items to JSON (capped at 32 items).
pub fn serialize_pending_friend_requests(items: &[PendingCloudFriendRequest]) -> String {
    let mut out = String::from("[\n");
    let capped = &items[..items.len().min(MAX_PENDING_FRIEND_REQUESTS)];
    for (idx, item) in capped.iter().enumerate() {
        out.push_str("  ");
        item.write_json_into(&mut out);
        if idx + 1 < capped.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push(']');
    out
}

/// Deserializes a JSON array (or `{"requests":[...]}` object) of [`PendingCloudFriendRequest`].
pub fn deserialize_pending_friend_requests(
    input: &str,
) -> Result<Vec<PendingCloudFriendRequest>, String> {
    let root = parse_json_root(input)?;
    let arr = match root {
        JsonValue::Array(items) => items,
        JsonValue::Object(fields) => {
            let mut found = None;
            for (k, v) in fields {
                if k == "requests" {
                    if let JsonValue::Array(items) = v {
                        found = Some(items);
                    } else {
                        return Err("'requests' must be a JSON array".to_owned());
                    }
                }
            }
            found.ok_or_else(|| "missing 'requests' array".to_owned())?
        }
        _ => return Err("pending requests root must be a JSON array or object".to_owned()),
    };

    let mut out = Vec::with_capacity(arr.len().min(MAX_PENDING_FRIEND_REQUESTS));
    for item in arr {
        if out.len() >= MAX_PENDING_FRIEND_REQUESTS {
            break;
        }
        if let JsonValue::Object(fields) = item {
            if let Ok(parsed) = PendingCloudFriendRequest::from_json_fields(fields) {
                out.push(parsed);
            }
        }
    }
    Ok(out)
}

/// Loads persisted pending cloud friend requests from disk, returning empty on missing/corrupt files.
pub fn load_pending_friend_requests(path: &Path) -> Vec<PendingCloudFriendRequest> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if file
        .metadata()
        .is_ok_and(|meta| meta.len() > MAX_CLOUD_JSON_BYTES as u64)
    {
        return Vec::new();
    }
    let mut raw = Vec::new();
    let mut limited = file.take((MAX_CLOUD_JSON_BYTES + 1) as u64);
    if limited.read_to_end(&mut raw).is_err() || raw.len() > MAX_CLOUD_JSON_BYTES {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return Vec::new();
    };
    deserialize_pending_friend_requests(text).unwrap_or_default()
}

/// Atomically saves pending cloud friend requests to disk (with `0o600` permissions on Unix).
pub fn save_pending_friend_requests_atomic(
    path: &Path,
    items: &[PendingCloudFriendRequest],
) -> Result<(), String> {
    use std::io::Write as _;

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create pending requests directory: {e}"))?;
    }
    let json = serialize_pending_friend_requests(items);
    let pid = std::process::id();
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => format!("{name}.{pid}.{seq}.tmp"),
        None => format!("pending_cloud_requests.{pid}.{seq}.tmp"),
    };
    let tmp_path = path.with_file_name(tmp_name);

    let write_res: std::io::Result<()> = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write pending requests temp file: {err}"));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to commit pending requests atomically: {err}"));
    }
    Ok(())
}

// ============================================================================
// Internal Zero-Dependency RFC 8259 JSON Serializer & Parser
// ============================================================================

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_owned())
    }
}

fn push_json_escaped(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_kv_str(out: &mut String, key: &str, val: &str, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    push_json_escaped(out, val);
    if comma {
        out.push(',');
    }
}

fn push_kv_opt_str(out: &mut String, key: &str, val: Option<&str>, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    match val {
        Some(v) => push_json_escaped(out, v),
        None => out.push_str("null"),
    }
    if comma {
        out.push(',');
    }
}

fn push_kv_bool(out: &mut String, key: &str, val: bool, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    out.push_str(if val { "true" } else { "false" });
    if comma {
        out.push(',');
    }
}

fn push_kv_u64(out: &mut String, key: &str, val: u64, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    let _ = write!(out, "{val}");
    if comma {
        out.push(',');
    }
}

enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            if matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => self.expect_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.expect_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("unexpected JSON token byte 0x{other:02x}")),
            None => Err("unexpected end of JSON input".to_owned()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key in JSON object".to_owned());
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after JSON object key".to_owned());
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_owned()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".to_owned()),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\uXXXX escape".to_owned())?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\uXXXX escape".to_owned())?;
        let val =
            u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\uXXXX escape".to_owned())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated JSON escape".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired high surrogate in JSON string".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate in JSON string".to_owned());
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar value".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate in JSON string".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid Unicode code point".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported JSON escape sequence".to_owned()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_owned());
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let ch = self.input[self.pos..]
                    .chars()
                    .next()
                    .ok_or_else(|| "unexpected EOF in JSON string".to_owned())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("invalid JSON number".to_owned());
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            is_float = true;
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid JSON number utf8".to_owned())?;
        if is_float {
            let f = raw
                .parse::<f64>()
                .map_err(|_| "invalid JSON float".to_owned())?;
            if !f.is_finite() {
                return Err("non-finite JSON float".to_owned());
            }
            Ok(JsonValue::Int(f as i64))
        } else {
            let n = raw
                .parse::<i64>()
                .map_err(|_| "JSON integer out of range".to_owned())?;
            Ok(JsonValue::Int(n))
        }
    }
}

fn parse_json_root(input: &str) -> Result<JsonValue, String> {
    if input.len() > MAX_CLOUD_JSON_BYTES {
        return Err("JSON payload exceeds size cap".to_owned());
    }
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON document".to_owned());
    }
    Ok(root)
}

fn parse_root_object(input: &str) -> Result<Vec<(String, JsonValue)>, String> {
    match parse_json_root(input)? {
        JsonValue::Object(fields) => Ok(fields),
        _ => Err("expected JSON object".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::friends::{derive_velox_id, encode_friend_code, FriendAccess};
    use crate::qr::build_velox_qr_uri;
    use crate::security::encode_pairing_uri;

    fn decode_hex_32(hex: &str) -> [u8; 32] {
        assert_eq!(hex.len(), 64);
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("valid hex");
        }
        out
    }

    fn encode_hex_32(bytes: &[u8; 32]) -> String {
        let mut s = String::with_capacity(64);
        for &b in bytes {
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn rfc7748_section_5_2_vectors_1_2_and_iterated_1000() {
        // RFC 7748 Section 5.2, Test Vector 1
        let scalar1 =
            decode_hex_32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
        let u1 = decode_hex_32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
        let out1 = x25519(&scalar1, &u1);
        assert_eq!(
            encode_hex_32(&out1),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );

        // RFC 7748 Section 5.2, Test Vector 2
        let scalar2 =
            decode_hex_32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d");
        let u2 = decode_hex_32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493");
        let out2 = x25519(&scalar2, &u2);
        assert_eq!(
            encode_hex_32(&out2),
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"
        );

        // RFC 7748 Section 5.2, Iterated Test Vector (1 and 1,000 iterations)
        let mut k = X25519_BASEPOINT;
        let mut u = X25519_BASEPOINT;
        for iter in 1..=1000 {
            let next_k = x25519(&k, &u);
            u = k;
            k = next_k;
            if iter == 1 {
                assert_eq!(
                    encode_hex_32(&k),
                    "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079"
                );
            }
        }
        assert_eq!(
            encode_hex_32(&k),
            "684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51"
        );
    }

    #[test]
    fn rfc7748_section_6_1_alice_bob_ecdh() {
        let alice_priv =
            decode_hex_32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let alice_pub = x25519(&alice_priv, &X25519_BASEPOINT);
        assert_eq!(
            encode_hex_32(&alice_pub),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );

        let bob_priv =
            decode_hex_32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let bob_pub = x25519(&bob_priv, &X25519_BASEPOINT);
        assert_eq!(
            encode_hex_32(&bob_pub),
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        );

        let shared_ab = x25519(&alice_priv, &bob_pub);
        let shared_ba = x25519(&bob_priv, &alice_pub);
        assert_eq!(shared_ab, shared_ba);
        assert_eq!(
            encode_hex_32(&shared_ab),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );
    }

    #[test]
    fn asymmetric_e2e_roundtrip_aad_tamper_and_low_order_rejection() {
        let kp_a = generate_inbox_keypair().expect("kp_a");
        let kp_b = generate_inbox_keypair().expect("kp_b");
        assert_eq!(
            derive_inbox_pubkey(&kp_a.private_key_b64).expect("derive"),
            kp_a.public_key_b64
        );
        assert!(format!("{kp_a:?}").contains("[REDACTED]"));

        let tok = generate_owner_token().expect("owner token");
        assert_eq!(tok.len(), 48);
        assert!(tok.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

        let aad = "fr:req123:VLX-AAAA-BBBB:VLX-CCCC-DDDD";
        let msg = b"{\"proposed_secret\":\"ABCD-EFGH-JKLM-NPQR\",\"port\":47984}";
        let ct1 = encrypt_to_inbox_pubkey(&kp_a.public_key_b64, aad, msg).expect("encrypt 1");
        let ct2 = encrypt_to_inbox_pubkey(&kp_a.public_key_b64, aad, msg).expect("encrypt 2");
        assert_ne!(ct1, ct2, "fresh ephemeral key + nonce must randomize ciphertext");

        let pt = decrypt_with_inbox_privkey(&kp_a.private_key_b64, aad, &ct1).expect("decrypt");
        assert_eq!(pt, msg);

        // Wrong recipient key, wrong AAD, or tampered byte must fail authentication.
        assert!(decrypt_with_inbox_privkey(&kp_b.private_key_b64, aad, &ct1).is_err());
        assert!(decrypt_with_inbox_privkey(&kp_a.private_key_b64, "wrong-aad", &ct1).is_err());
        let mut raw_wire = b64_decode(&ct1).expect("decode ct");
        let last = raw_wire.len() - 1;
        raw_wire[last] ^= 0x01;
        assert!(decrypt_with_inbox_privkey(&kp_a.private_key_b64, aad, &b64_encode(&raw_wire)).is_err());

        // Low-order points (0, 1, and order-8 point) MUST be rejected!
        let zero_pt = [0u8; 32];
        let mut one_pt = [0u8; 32];
        one_pt[0] = 1;
        let order8_pt =
            decode_hex_32("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800");
        for bad_pt in [zero_pt, one_pt, order8_pt] {
            assert!(
                encrypt_to_inbox_pubkey(&b64_encode(&bad_pt), aad, msg).is_err(),
                "low-order recipient key must be rejected"
            );
            let mut forged = vec![0u8; X25519_KEY_LEN + NONCE_LEN + GCM_TAG_LEN + 4];
            forged[..32].copy_from_slice(&bad_pt);
            assert!(
                decrypt_with_inbox_privkey(&kp_a.private_key_b64, aad, &b64_encode(&forged))
                    .is_err(),
                "low-order ephemeral key must be rejected on decrypt"
            );
        }
    }

    #[test]
    fn symmetric_e2e_roundtrip_and_tamper_rejection() {
        let secret = "7H2K-9P4M-3Q8R-5W6X";
        let ctx = "velox-punch";
        let aad = "punch:abc123456789";
        let msg = b"{\"pub_addr\":\"203.0.113.5:51234\",\"port\":47984,\"ts_unix\":1700000000}";

        let ct1 = encrypt_with_shared_secret(secret, ctx, aad, msg).expect("sym enc 1");
        let ct2 = encrypt_with_shared_secret(secret, ctx, aad, msg).expect("sym enc 2");
        assert_ne!(ct1, ct2);

        let pt = decrypt_with_shared_secret(secret, ctx, aad, &ct1).expect("sym dec");
        assert_eq!(pt, msg);

        assert!(decrypt_with_shared_secret("WRONG-SECRET", ctx, aad, &ct1).is_err());
        assert!(decrypt_with_shared_secret(secret, "other-ctx", aad, &ct1).is_err());
        assert!(decrypt_with_shared_secret(secret, ctx, "other-aad", &ct1).is_err());
        assert!(encrypt_with_shared_secret("   ", ctx, aad, msg).is_err());
    }

    #[test]
    fn access_code_normalization_hash_and_symmetric_mutual_security_code() {
        assert_eq!(normalize_access_code("abcd1234").as_deref(), Some("ABCD-1234"));
        assert_eq!(normalize_access_code("ABCD-1234").as_deref(), Some("ABCD-1234"));
        assert_eq!(normalize_access_code("  abCD 1234  ").as_deref(), Some("ABCD-1234"));
        for bad in [
            "",
            "ABCD-123",
            "ABCD-12345",
            "ABCD_1234",
            "ABCD!1234",
            "-ABCD1234",
            "ABCD1234-",
            "ABCD\n1234",
            "Alice#12345",
        ] {
            assert_eq!(normalize_access_code(bad), None, "expected None for {bad:?}");
        }

        let h1 = hash_connect_code("abcd1234");
        let h2 = hash_connect_code("ABCD-1234");
        let h3 = hash_connect_code("ABCD 1234");
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_eq!(h2, h3);
        assert_ne!(h1, hash_connect_code("ABCD-1235"));

        let fp_a = "a1b2c3d4".to_owned() + &"1".repeat(56);
        let fp_b = "f0e1d2c3".to_owned() + &"9".repeat(56);
        let fp_a_upper = fp_a.to_ascii_uppercase();
        let code_ab = derive_mutual_security_code(&fp_a, &fp_b);
        let code_ba = derive_mutual_security_code(&fp_b, &fp_a_upper);
        assert_eq!(code_ab, code_ba, "mutual security code must be symmetric");
        assert_eq!(code_ab.len(), 9);
        assert_eq!(code_ab.as_bytes()[4], b'-');
        for ch in code_ab.chars().filter(|&c| c != '-') {
            assert!(
                !matches!(ch, '0' | 'O' | '1' | 'I'),
                "ambiguous character {ch} found in {code_ab}"
            );
        }
    }

    #[test]
    fn payload_json_codecs_and_pending_requests_persistence_roundtrip() {
        let kp = generate_inbox_keypair().expect("kp");
        let fp = "a1b2c3d4".to_owned() + &"a".repeat(56);

        let peer = CloudPeerSummary {
            velox_id: derive_velox_id(&fp),
            user_tag: "Alice#12345".to_owned(),
            display_name: "PC \"Studio\" \\ RTX".to_owned(),
            os: "windows".to_owned(),
            online: true,
            cert_sha256: fp.clone(),
            inbox_pubkey: kp.public_key_b64.clone(),
        };
        assert_eq!(
            CloudPeerSummary::from_json_str(&peer.to_json_string()).expect("peer json"),
            peer
        );

        let freq = CloudFriendRequestPayload {
            proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
            lan_ip: Some("192.168.1.50".to_owned()),
            tailscale_ip: Some("100.64.0.10".to_owned()),
            pub_addr: Some("203.0.113.10:51234".to_owned()),
            port: 47984,
        };
        assert_eq!(
            CloudFriendRequestPayload::from_json_str(&freq.to_json_string()).expect("freq json"),
            freq
        );

        let fresp = CloudFriendResponsePayload {
            granted_secret: "EEEE-FFFF-2222-3333".to_owned(),
            lan_ip: None,
            tailscale_ip: Some("100.64.0.11".to_owned()),
            pub_addr: None,
            port: 47984,
            mac: Some("D8:BB:C1:12:34:56".to_owned()),
        };
        assert_eq!(
            CloudFriendResponsePayload::from_json_str(&fresp.to_json_string()).expect("fresp json"),
            fresp
        );
        // Backward compatibility with v0.23 JSON omitting `mac`, plus malformed MAC sanitization.
        let v023_fresp_json = r#"{"granted_secret":"EEEE-FFFF-2222-3333","lan_ip":null,"tailscale_ip":"100.64.0.11","pub_addr":null,"port":47984}"#;
        let parsed_v023_fresp =
            CloudFriendResponsePayload::from_json_str(v023_fresp_json).expect("v0.23 fresp json");
        assert_eq!(parsed_v023_fresp.mac, None);
        let bad_mac_fresp_json = r#"{"granted_secret":"EEEE-FFFF-2222-3333","port":47984,"mac":"FF:FF:FF:FF:FF:FF"}"#;
        let parsed_bad_mac_fresp =
            CloudFriendResponsePayload::from_json_str(bad_mac_fresp_json).expect("bad mac fresp");
        assert_eq!(parsed_bad_mac_fresp.mac, None);

        let punch = CloudPunchPayload {
            pub_addr: Some("198.51.100.44:47984".to_owned()),
            pub_v6: Some("[2001:db8::44]:47984".to_owned()),
            lan_ip: Some("192.168.1.12".to_owned()),
            tailscale_ip: None,
            port: 47984,
            ts_unix: 1_760_000_000,
            pin: Some("ABCD-1234".to_owned()),
        };
        assert_eq!(
            CloudPunchPayload::from_json_str(&punch.to_json_string()).expect("punch json"),
            punch
        );
        // Backwards compatibility with v0.21 JSON omitting `pub_v6`.
        let v021_punch_json =
            r#"{"pub_addr":"198.51.100.44:47984","lan_ip":"192.168.1.12","tailscale_ip":null,"port":47984,"ts_unix":1760000000,"pin":"ABCD-1234"}"#;
        let parsed_v021_punch =
            CloudPunchPayload::from_json_str(v021_punch_json).expect("v0.21 punch json");
        assert_eq!(parsed_v021_punch.pub_v6, None);
        assert_eq!(
            parsed_v021_punch.pub_addr.as_deref(),
            Some("198.51.100.44:47984")
        );

        let ccode = CloudConnectCodePayload {
            velox_id: derive_velox_id(&fp),
            user_tag: Some("Alice#12345".to_owned()),
            host_name: "PC Casa".to_owned(),
            host_os: "windows".to_owned(),
            cert_sha256: fp.clone(),
            lan_ip: Some("192.168.1.50".to_owned()),
            tailscale_ip: None,
            pub_addr: Some("203.0.113.10:47984".to_owned()),
            pub_v6: Some("[2001:db8::10]:47984".to_owned()),
            port: 47984,
            pin: "WXYZ-6789".to_owned(),
            mac: Some("AA:BB:CC:DD:EE:FF".to_owned()),
        };
        assert_eq!(
            CloudConnectCodePayload::from_json_str(&ccode.to_json_string()).expect("ccode json"),
            ccode
        );
        // Backwards compatibility with v0.21/v0.23 JSON omitting `pub_v6` and `mac`.
        let v021_ccode_json = format!(
            r#"{{"velox_id":"{}","user_tag":"Alice#12345","host_name":"PC Casa","host_os":"windows","cert_sha256":"{}","lan_ip":"192.168.1.50","tailscale_ip":null,"pub_addr":"203.0.113.10:47984","port":47984,"pin":"WXYZ-6789"}}"#,
            derive_velox_id(&fp),
            fp
        );
        let parsed_v021_ccode =
            CloudConnectCodePayload::from_json_str(&v021_ccode_json).expect("v0.21 ccode json");
        assert_eq!(parsed_v021_ccode.pub_v6, None);
        assert_eq!(parsed_v021_ccode.mac, None);
        // Lowercase/dash MAC normalizes; multicast MAC is discarded cleanly.
        let lower_mac_ccode_json = format!(
            r#"{{"velox_id":"{}","host_name":"PC Casa","host_os":"windows","cert_sha256":"{}","port":47984,"pin":"WXYZ-6789","mac":"02-1a-2b-3c-4d-5e"}}"#,
            derive_velox_id(&fp),
            fp
        );
        assert_eq!(
            CloudConnectCodePayload::from_json_str(&lower_mac_ccode_json)
                .expect("lower mac ccode")
                .mac
                .as_deref(),
            Some("02:1A:2B:3C:4D:5E")
        );
        let mcast_mac_ccode_json = format!(
            r#"{{"velox_id":"{}","host_name":"PC Casa","host_os":"windows","cert_sha256":"{}","port":47984,"pin":"WXYZ-6789","mac":"01:00:5E:00:00:01"}}"#,
            derive_velox_id(&fp),
            fp
        );
        assert_eq!(
            CloudConnectCodePayload::from_json_str(&mcast_mac_ccode_json)
                .expect("mcast mac ccode")
                .mac,
            None
        );

        let pending = vec![PendingCloudFriendRequest {
            request_id: "0123456789abcdef01234567".to_owned(),
            from_velox_id: derive_velox_id(&fp),
            from_tag: "Bob#54321".to_owned(),
            from_name: "Telefono Bob".to_owned(),
            from_os: "android".to_owned(),
            from_cert_sha256: fp,
            from_inbox_pubkey: kp.public_key_b64.clone(),
            security_code: "K7M2-P9Q4".to_owned(),
            proposed_secret: "2345-6789-ABCD-EFGH".to_owned(),
            from_lan_ip: Some("192.168.1.88".to_owned()),
            from_tailscale_ip: None,
            from_pub_addr: Some("198.51.100.7:41000".to_owned()),
            from_port: 47984,
            created_at: 1_760_000_123,
        }];
        let json = serialize_pending_friend_requests(&pending);
        assert_eq!(
            deserialize_pending_friend_requests(&json).expect("deser pending"),
            pending
        );

        let path = std::env::temp_dir().join(format!(
            "velox_pending_fr_{}_{}.json",
            std::process::id(),
            TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        save_pending_friend_requests_atomic(&path, &pending).expect("save pending");
        assert_eq!(load_pending_friend_requests(&path), pending);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn universal_connect_input_parses_all_four_targets_and_rejects_invalid() {
        let fp = "a1b2c3d4".to_owned() + &"5".repeat(56);

        let pair_payload = PairingPayload {
            host: "192.168.1.50".to_owned(),
            port: 47984,
            cert_sha256: fp.clone(),
            pairing_code: "ABCD-EFGH".to_owned(),
        };
        let pair_uri = encode_pairing_uri(&pair_payload).expect("pair uri");
        assert_eq!(
            parse_universal_connect_input(&pair_uri).expect("parse pair"),
            UniversalConnectTarget::PairUri(pair_payload)
        );

        let qr_target = QrPairTarget {
            velox_id: derive_velox_id(&fp),
            name: "PC Casa".to_owned(),
            cert_sha256: fp.clone(),
            lan_ip: Some("192.168.1.50".to_owned()),
            tailscale_ip: None,
            port: 47984,
            user_tag: Some("Alice#12345".to_owned()),
            mac_address: Some("D8:BB:C1:12:34:56".to_owned()),
        };
        let qr_uri = build_velox_qr_uri(&qr_target).expect("qr uri");
        assert_eq!(
            parse_universal_connect_input(&qr_uri).expect("parse qr"),
            UniversalConnectTarget::QrUri(qr_target)
        );

        let friend = FriendEntry {
            velox_id: derive_velox_id(&fp),
            user_tag: Some("Alice#12345".to_owned()),
            name: "PC Casa".to_owned(),
            cert_sha256: fp,
            friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
            access: FriendAccess::AskApproval,
            os: "windows".to_owned(),
            port: 47984,
            lan_ip: Some("192.168.1.50".to_owned()),
            public_endpoint: None,
            tailscale_ip: None,
            signaling_server: None,
            mac_address: None,
            inbox_pubkey: None,
        };
        let friend_uri = encode_friend_code(&friend).expect("friend uri");
        assert_eq!(
            parse_universal_connect_input(&friend_uri).expect("parse friend"),
            UniversalConnectTarget::FriendCode(friend)
        );

        assert_eq!(
            parse_universal_connect_input("  abcd 1234  ").expect("parse access code"),
            UniversalConnectTarget::AccessCode("ABCD-1234".to_owned())
        );

        for bad in [
            "",
            "   ",
            "https://velox.app",
            "velox://unknown?x=1",
            "Alice#12345",
            "ABCD-123",
            "ABCD\n1234",
        ] {
            assert!(
                parse_universal_connect_input(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_punch_target_addr_enforces_literal_safe_endpoints() {
        assert_eq!(
            validate_punch_target_addr("203.0.113.10:51234", false).expect("valid v4"),
            "203.0.113.10:51234".parse::<std::net::SocketAddr>().expect("sock")
        );
        assert_eq!(
            validate_punch_target_addr("[2001:db8::1]:51234", false).expect("valid v6"),
            "[2001:db8::1]:51234".parse::<std::net::SocketAddr>().expect("sock")
        );
        assert_eq!(
            validate_punch_target_addr("127.0.0.1:47984", true).expect("loopback allowed"),
            "127.0.0.1:47984".parse::<std::net::SocketAddr>().expect("sock")
        );
        assert_eq!(
            validate_punch_target_addr("[::1]:47984", true).expect("v6 loopback allowed"),
            "[::1]:47984".parse::<std::net::SocketAddr>().expect("sock")
        );
        assert_eq!(
            validate_punch_target_addr("[::ffff:203.0.113.10]:51234", false)
                .expect("valid v4-mapped v6"),
            "[::ffff:203.0.113.10]:51234"
                .parse::<std::net::SocketAddr>()
                .expect("sock")
        );

        for rejected in [
            "",
            "   ",
            "evil.example:47984",
            "localhost:47984",
            "0.0.0.0:47984",
            "[::]:47984",
            "127.0.0.1:47984",
            "[::1]:47984",
            "224.0.0.1:47984",
            "[ff02::1]:47984",
            "255.255.255.255:47984",
            "203.0.113.10:0",
            "[::ffff:127.0.0.1]:47984",
            "[::ffff:0.0.0.0]:47984",
            "[::ffff:224.0.0.1]:47984",
            "[::ffff:255.255.255.255]:47984",
            "203.0.113.10:51234\n",
        ] {
            assert!(
                validate_punch_target_addr(rejected, false).is_err(),
                "expected rejection for {rejected:?}"
            );
        }
    }

    #[test]
    fn home_search_connect_input_distinguishes_names_from_access_codes_and_uris() {
        for plain_search in [
            "",
            "   ",
            "Computer",
            " Computer ",
            "Notebook",
            "Giovanni",
            "computer",
            "Alice#12345",
            "https://velox.app",
            "ABCD-1234\n",
        ] {
            assert_eq!(
                parse_home_search_connect_input(plain_search),
                None,
                "expected None for {plain_search:?}"
            );
        }

        assert_eq!(
            parse_home_search_connect_input("ABCD-1234"),
            Some(UniversalConnectTarget::AccessCode("ABCD-1234".to_owned()))
        );
        assert_eq!(
            parse_home_search_connect_input("abcd-efgh"),
            Some(UniversalConnectTarget::AccessCode("ABCD-EFGH".to_owned()))
        );
        assert_eq!(
            parse_home_search_connect_input("abcd efgh"),
            Some(UniversalConnectTarget::AccessCode("ABCD-EFGH".to_owned()))
        );
        assert_eq!(
            parse_home_search_connect_input("abcd1234"),
            Some(UniversalConnectTarget::AccessCode("ABCD-1234".to_owned()))
        );
        assert_eq!(
            parse_home_search_connect_input("ABCDEFGH"),
            Some(UniversalConnectTarget::AccessCode("ABCD-EFGH".to_owned()))
        );

        let fp = "a1b2c3d4".to_owned() + &"5".repeat(56);
        let pair_payload = PairingPayload {
            host: "192.168.1.50".to_owned(),
            port: 47984,
            cert_sha256: fp,
            pairing_code: "ABCD-EFGH".to_owned(),
        };
        let pair_uri = encode_pairing_uri(&pair_payload).expect("pair uri");
        assert_eq!(
            parse_home_search_connect_input(&pair_uri),
            Some(UniversalConnectTarget::PairUri(pair_payload.clone()))
        );
        let upper_scheme = pair_uri.replacen("velox://", "VELOX://", 1);
        assert_eq!(
            parse_home_search_connect_input(&upper_scheme),
            Some(UniversalConnectTarget::PairUri(pair_payload))
        );
    }

    #[test]
    fn inbox_keypair_zeroizes_private_key_on_drop() {
        assert!(std::mem::needs_drop::<InboxKeypair>());
        let mut buf = b"sensitive-private-key-material".to_vec();
        zeroize_bytes(&mut buf);
        assert!(buf.iter().all(|&b| b == 0));

        let mut kp = generate_inbox_keypair().expect("kp");
        assert!(!kp.private_key_b64.is_empty());
        let pub_before = kp.public_key_b64.clone();
        kp.zeroize_private_key();
        assert!(kp.private_key_b64.is_empty());
        assert_eq!(kp.public_key_b64, pub_before);
        drop(kp);
    }

    #[test]
    fn wol_relay_payload_json_and_aead_roundtrip_and_aad_binding() {
        assert_eq!(WOL_RELAY_ENC_CONTEXT, "velox-wol-relay-v1");

        let payload = CloudWolRelayPayload {
            target_mac: "aa-bb-cc-dd-ee-ff".to_owned(),
            ts_unix: 1_765_000_123,
        };
        let ct = encrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX-FROM-01",
            "VLX-BRIDGE-02",
            "wol-req-999",
            &payload,
        )
        .expect("encrypt wol relay");

        let dec = decrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX-FROM-01",
            "VLX-BRIDGE-02",
            "wol-req-999",
            &ct,
        )
        .expect("decrypt wol relay");
        assert_eq!(dec.target_mac, "AA:BB:CC:DD:EE:FF");
        assert_eq!(dec.ts_unix, 1_765_000_123);

        // Wrong secret, wrong from_id, wrong bridge_id, or wrong wol_id MUST fail AEAD auth.
        assert!(decrypt_wol_relay_payload(
            "WRONG-SECRET",
            "VLX-FROM-01",
            "VLX-BRIDGE-02",
            "wol-req-999",
            &ct,
        )
        .is_err());
        assert!(decrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX-OTHER-01",
            "VLX-BRIDGE-02",
            "wol-req-999",
            &ct,
        )
        .is_err());
        assert!(decrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX-FROM-01",
            "VLX-OTHER-02",
            "wol-req-999",
            &ct,
        )
        .is_err());
        assert!(decrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX-FROM-01",
            "VLX-BRIDGE-02",
            "wol-req-000",
            &ct,
        )
        .is_err());

        // Invalid/broadcast/multicast MACs and AAD delimiters MUST be rejected.
        for bad_mac in [
            "00:00:00:00:00:00",
            "FF:FF:FF:FF:FF:FF",
            "01:00:5E:00:00:01",
            "not-a-mac",
        ] {
            let bad = CloudWolRelayPayload {
                target_mac: bad_mac.to_owned(),
                ts_unix: 1_765_000_123,
            };
            assert!(encrypt_wol_relay_payload(
                "FRIEND-SECRET-80BIT",
                "VLX-FROM-01",
                "VLX-BRIDGE-02",
                "wol-req-999",
                &bad,
            )
            .is_err());
            assert!(CloudWolRelayPayload::from_json_str(&bad.to_json_string()).is_err());
        }
        assert!(encrypt_wol_relay_payload(
            "FRIEND-SECRET-80BIT",
            "VLX:BAD",
            "VLX-BRIDGE-02",
            "wol-req-999",
            &payload,
        )
        .is_err());
    }
}
