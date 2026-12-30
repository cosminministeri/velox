//! Pure-Rust ISO/IEC 18004 QR Code encoder (Versions 1..=16, Byte mode `0100`,
//! Error Correction Level M `00`) and compact `velox://qr?...` pairing URI codec.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::net::IpAddr;

use thiserror::Error;

use crate::friends::{derive_velox_id, format_user_tag, parse_user_tag};
use crate::settings::{is_forbidden_display_char, sanitize_device_name};

/// Maximum payload capacity supported by this encoder (Version 16, Byte mode, EC Level M).
pub const MAX_QR_BYTE_CAPACITY: usize = 450;

/// Maximum accepted `velox://qr?...` URI length in bytes.
pub const MAX_QR_URI_BYTES: usize = 1024;

const MAX_VELOX_ID_BYTES: usize = 64;
const MAX_ENDPOINT_BYTES: usize = 128;

/// Errors returned by the QR Code encoder and `velox://qr?...` URI codec.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QrError {
    #[error("QR payload length {len} exceeds maximum capacity {max} bytes (v16-M)")]
    PayloadTooLarge { len: usize, max: usize },
    #[error("invalid velox://qr URI: {0}")]
    InvalidUri(String),
}

/// Encoded ISO/IEC 18004 QR Code symbol (Error Correction Level M, Byte mode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    pub version: u8,
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrCode {
    /// Encodes arbitrary bytes into the smallest ISO/IEC 18004 QR Code (Versions 1..=16)
    /// using Byte mode (`0100`) and Error Correction Level M (`00`).
    pub fn encode(data: &[u8]) -> Result<Self, QrError> {
        let spec = select_version_spec(data.len())?;
        let data_codewords = build_data_codewords(data, spec);
        let all_codewords = rs_encode_and_interleave(&data_codewords, spec);

        let size = 17 + 4 * usize::from(spec.version);
        let mut base = vec![false; size * size];
        let mut is_func = vec![false; size * size];

        draw_function_patterns(&mut base, &mut is_func, spec.version, size);
        place_codewords(&mut base, &is_func, size, &all_codewords);

        let mut best_modules = Vec::new();
        let mut best_penalty = u32::MAX;

        for mask in 0u8..8u8 {
            let mut candidate = base.clone();
            apply_mask(&mut candidate, &is_func, size, mask);
            draw_format_bits(&mut candidate, size, mask);
            let penalty = compute_penalty(&candidate, size);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_modules = candidate;
            }
        }

        Ok(Self {
            version: spec.version,
            size,
            modules: best_modules,
        })
    }

    /// Returns `true` if module `(x, y)` is dark; out-of-bounds coordinates return `false`.
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x >= self.size || y >= self.size {
            return false;
        }
        self.modules[y * self.size + x]
    }
}

/// Compact peer target serialized inside a `velox://qr?...` QR code for instant scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrPairTarget {
    pub velox_id: String,
    pub name: String,
    pub cert_sha256: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub user_tag: Option<String>,
    pub mac_address: Option<String>,
}

/// Builds a compact `velox://qr?...` URI omitting empty optional parameters (`host`, `ts`, `tag`, `mac`).
pub fn build_velox_qr_uri(target: &QrPairTarget) -> Result<String, QrError> {
    let id = validate_velox_id(&target.velox_id)?;
    let clean_name = sanitize_device_name(&target.name);
    if clean_name.is_empty() {
        return Err(QrError::InvalidUri("device name must not be empty".to_owned()));
    }
    let cert = validate_cert_sha256(&target.cert_sha256)?;
    if target.port == 0 {
        return Err(QrError::InvalidUri("port must be in 1..=65535".to_owned()));
    }

    let lan = match target.lan_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_endpoint_host(raw, "host")?),
        None => None,
    };
    let ts = match target
        .tailscale_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_endpoint_host(raw, "ts")?),
        None => None,
    };
    if lan.is_none() && ts.is_none() {
        return Err(QrError::InvalidUri(
            "at least one of host (lan_ip) or ts (tailscale_ip) must be present".to_owned(),
        ));
    }

    let tag = match target.user_tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let (u, c) = parse_user_tag(raw)
                .ok_or_else(|| QrError::InvalidUri("invalid user_tag format".to_owned()))?;
            Some(format_user_tag(&u, &c))
        }
        None => None,
    };

    let mac = match target
        .mac_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let norm = crate::wol::normalize_mac_address(raw)
                .ok_or_else(|| QrError::InvalidUri("invalid mac_address format".to_owned()))?;
            Some(norm)
        }
        None => None,
    };

    let mut uri = format!(
        "velox://qr?id={}&name={}&cert={}",
        percent_encode_component(&id),
        percent_encode_component(&clean_name),
        cert,
    );
    if let Some(ref host) = lan {
        let _ = write!(&mut uri, "&host={}", percent_encode_component(host));
    }
    if let Some(ref ts_ip) = ts {
        let _ = write!(&mut uri, "&ts={}", percent_encode_component(ts_ip));
    }
    let _ = write!(&mut uri, "&port={}", target.port);
    if let Some(ref t) = tag {
        let _ = write!(&mut uri, "&tag={}", percent_encode_component(t));
    }
    if let Some(ref m) = mac {
        let _ = write!(&mut uri, "&mac={m}");
    }

    if uri.len() > MAX_QR_BYTE_CAPACITY {
        return Err(QrError::PayloadTooLarge {
            len: uri.len(),
            max: MAX_QR_BYTE_CAPACITY,
        });
    }
    Ok(uri)
}

/// Strictly parses and validates a `velox://qr?...` URI into a [`QrPairTarget`].
pub fn parse_velox_qr_uri(uri: &str) -> Result<QrPairTarget, QrError> {
    if uri.len() > MAX_QR_URI_BYTES {
        return Err(QrError::InvalidUri(format!(
            "URI exceeds {MAX_QR_URI_BYTES} bytes"
        )));
    }
    if uri.chars().any(char::is_control) {
        return Err(QrError::InvalidUri(
            "URI contains control characters".to_owned(),
        ));
    }

    let trimmed = uri.trim();
    let query = trimmed.strip_prefix("velox://qr?").ok_or_else(|| {
        QrError::InvalidUri("missing velox://qr? prefix".to_owned())
    })?;
    if query.is_empty() {
        return Err(QrError::InvalidUri("empty query string".to_owned()));
    }

    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut cert: Option<String> = None;
    let mut lan_ip: Option<String> = None;
    let mut tailscale_ip: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut user_tag: Option<String> = None;
    let mut mac_address: Option<String> = None;
    let mut seen_keys: HashSet<&str> = HashSet::new();

    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(QrError::InvalidUri("malformed query parameter".to_owned()));
        };
        if !seen_keys.insert(k) {
            return Err(QrError::InvalidUri(format!(
                "duplicate query parameter '{k}'"
            )));
        }
        match k {
            "id" => {
                let decoded = percent_decode_component(v)?;
                id = Some(validate_velox_id(&decoded)?);
            }
            "name" => {
                let decoded = percent_decode_component(v)?;
                if decoded.chars().any(char::is_control) {
                    return Err(QrError::InvalidUri(
                        "name contains control characters".to_owned(),
                    ));
                }
                let sanitized = sanitize_device_name(&decoded);
                if sanitized.is_empty() {
                    return Err(QrError::InvalidUri("empty device name".to_owned()));
                }
                name = Some(sanitized);
            }
            "cert" => {
                let decoded = percent_decode_component(v)?;
                cert = Some(validate_cert_sha256(&decoded)?);
            }
            "host" => {
                let decoded = percent_decode_component(v)?;
                lan_ip = Some(validate_endpoint_host(&decoded, "host")?);
            }
            "ts" => {
                let decoded = percent_decode_component(v)?;
                tailscale_ip = Some(validate_endpoint_host(&decoded, "ts")?);
            }
            "port" => {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(QrError::InvalidUri("invalid port value".to_owned()));
                }
                let parsed = v
                    .parse::<u16>()
                    .map_err(|_| QrError::InvalidUri("invalid port value".to_owned()))?;
                if parsed == 0 {
                    return Err(QrError::InvalidUri("port must be in 1..=65535".to_owned()));
                }
                port = Some(parsed);
            }
            "tag" => {
                let decoded = percent_decode_component(v)?;
                if decoded.chars().any(is_forbidden_display_char) {
                    return Err(QrError::InvalidUri(
                        "tag contains forbidden characters".to_owned(),
                    ));
                }
                let (u, c) = parse_user_tag(&decoded)
                    .ok_or_else(|| QrError::InvalidUri("invalid user_tag".to_owned()))?;
                user_tag = Some(format_user_tag(&u, &c));
            }
            "mac" => {
                let decoded = percent_decode_component(v)?;
                let normalized = crate::wol::normalize_mac_address(&decoded)
                    .ok_or_else(|| QrError::InvalidUri("invalid mac value".to_owned()))?;
                mac_address = Some(normalized);
            }
            _ => {
                // Validate percent encoding of unknown forward-compatible fields without failing.
                let decoded = percent_decode_component(v)?;
                if decoded.chars().any(char::is_control) {
                    return Err(QrError::InvalidUri(
                        "query value contains control characters".to_owned(),
                    ));
                }
            }
        }
    }

    let velox_id = id.ok_or_else(|| QrError::InvalidUri("missing id".to_owned()))?;
    let name = name.ok_or_else(|| QrError::InvalidUri("missing name".to_owned()))?;
    let cert_sha256 = cert.ok_or_else(|| QrError::InvalidUri("missing cert".to_owned()))?;
    let port = port.ok_or_else(|| QrError::InvalidUri("missing port".to_owned()))?;

    let expected_velox_id = derive_velox_id(&cert_sha256);
    if !velox_id.eq_ignore_ascii_case(&expected_velox_id) {
        return Err(QrError::InvalidUri(
            "velox_id does not match certificate fingerprint".to_owned(),
        ));
    }

    if lan_ip.is_none() && tailscale_ip.is_none() {
        return Err(QrError::InvalidUri(
            "missing both host and ts endpoints".to_owned(),
        ));
    }

    Ok(QrPairTarget {
        velox_id,
        name,
        cert_sha256,
        lan_ip,
        tailscale_ip,
        port,
        user_tag,
        mac_address,
    })
}

fn validate_velox_id(raw: &str) -> Result<String, QrError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_VELOX_ID_BYTES
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(QrError::InvalidUri("invalid velox_id".to_owned()));
    }
    Ok(trimmed.to_owned())
}

fn validate_cert_sha256(raw: &str) -> Result<String, QrError> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(QrError::InvalidUri(
            "cert must be exactly 64 hex characters".to_owned(),
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_endpoint_host(raw: &str, field: &str) -> Result<String, QrError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ENDPOINT_BYTES
        || trimmed
            .chars()
            .any(|c| is_forbidden_display_char(c) || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return Err(QrError::InvalidUri(format!("invalid {field} value")));
    }

    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.parse::<IpAddr>().is_ok() {
        return Ok(trimmed.to_owned());
    }

    // Also allow clean RFC 1123 hostnames (e.g. `my-pc.local`).
    let is_valid_hostname = !trimmed.starts_with('.')
        && !trimmed.ends_with('.')
        && !trimmed.contains("..")
        && trimmed.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });

    if !is_valid_hostname {
        return Err(QrError::InvalidUri(format!(
            "{field} is neither a valid IP nor hostname"
        )));
    }
    Ok(trimmed.to_owned())
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_component(input: &str) -> Result<String, QrError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(QrError::InvalidUri("truncated percent escape".to_owned()));
            }
            let hi = decode_hex_nibble(bytes[i + 1])
                .ok_or_else(|| QrError::InvalidUri("invalid percent escape".to_owned()))?;
            let lo = decode_hex_nibble(bytes[i + 2])
                .ok_or_else(|| QrError::InvalidUri("invalid percent escape".to_owned()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| QrError::InvalidUri("invalid UTF-8 in URI".to_owned()))
}

// ===========================================================================
// ISO/IEC 18004 QR Code Encoder (Versions 1..=16, Byte mode, EC Level M)
// ===========================================================================

#[derive(Clone, Copy)]
struct VersionSpec {
    version: u8,
    byte_capacity: usize,
    total_data_cw: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
}

/// Exact ISO/IEC 18004 Table 7 & Table 9 parameters for Error Correction Level M, Versions 1..=16.
const VERSION_SPECS_M: [VersionSpec; 16] = [
    VersionSpec { version: 1,  byte_capacity: 14,  total_data_cw: 16,  ec_per_block: 10, g1_blocks: 1, g1_data_cw: 16, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 2,  byte_capacity: 26,  total_data_cw: 28,  ec_per_block: 16, g1_blocks: 1, g1_data_cw: 28, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 3,  byte_capacity: 42,  total_data_cw: 44,  ec_per_block: 26, g1_blocks: 1, g1_data_cw: 44, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 4,  byte_capacity: 62,  total_data_cw: 64,  ec_per_block: 18, g1_blocks: 2, g1_data_cw: 32, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 5,  byte_capacity: 84,  total_data_cw: 86,  ec_per_block: 24, g1_blocks: 2, g1_data_cw: 43, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 6,  byte_capacity: 106, total_data_cw: 108, ec_per_block: 16, g1_blocks: 4, g1_data_cw: 27, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 7,  byte_capacity: 122, total_data_cw: 124, ec_per_block: 18, g1_blocks: 4, g1_data_cw: 31, g2_blocks: 0, g2_data_cw: 0  },
    VersionSpec { version: 8,  byte_capacity: 152, total_data_cw: 154, ec_per_block: 22, g1_blocks: 2, g1_data_cw: 38, g2_blocks: 2, g2_data_cw: 39 },
    VersionSpec { version: 9,  byte_capacity: 180, total_data_cw: 182, ec_per_block: 22, g1_blocks: 3, g1_data_cw: 36, g2_blocks: 2, g2_data_cw: 37 },
    VersionSpec { version: 10, byte_capacity: 213, total_data_cw: 216, ec_per_block: 26, g1_blocks: 4, g1_data_cw: 43, g2_blocks: 1, g2_data_cw: 44 },
    VersionSpec { version: 11, byte_capacity: 251, total_data_cw: 254, ec_per_block: 30, g1_blocks: 1, g1_data_cw: 50, g2_blocks: 4, g2_data_cw: 51 },
    VersionSpec { version: 12, byte_capacity: 287, total_data_cw: 290, ec_per_block: 22, g1_blocks: 6, g1_data_cw: 36, g2_blocks: 2, g2_data_cw: 37 },
    VersionSpec { version: 13, byte_capacity: 331, total_data_cw: 334, ec_per_block: 22, g1_blocks: 8, g1_data_cw: 37, g2_blocks: 1, g2_data_cw: 38 },
    VersionSpec { version: 14, byte_capacity: 362, total_data_cw: 365, ec_per_block: 24, g1_blocks: 4, g1_data_cw: 40, g2_blocks: 5, g2_data_cw: 41 },
    VersionSpec { version: 15, byte_capacity: 412, total_data_cw: 415, ec_per_block: 24, g1_blocks: 5, g1_data_cw: 41, g2_blocks: 5, g2_data_cw: 42 },
    VersionSpec { version: 16, byte_capacity: 450, total_data_cw: 453, ec_per_block: 28, g1_blocks: 7, g1_data_cw: 45, g2_blocks: 3, g2_data_cw: 46 },
];

fn select_version_spec(len: usize) -> Result<VersionSpec, QrError> {
    for spec in VERSION_SPECS_M {
        if len <= spec.byte_capacity {
            return Ok(spec);
        }
    }
    Err(QrError::PayloadTooLarge {
        len,
        max: MAX_QR_BYTE_CAPACITY,
    })
}

fn alignment_coords(version: u8) -> &'static [usize] {
    match version {
        1 => &[],
        2 => &[6, 18],
        3 => &[6, 22],
        4 => &[6, 26],
        5 => &[6, 30],
        6 => &[6, 34],
        7 => &[6, 22, 38],
        8 => &[6, 24, 42],
        9 => &[6, 26, 46],
        10 => &[6, 28, 50],
        11 => &[6, 30, 54],
        12 => &[6, 32, 58],
        13 => &[6, 34, 62],
        14 => &[6, 26, 46, 66],
        15 => &[6, 26, 48, 70],
        16 => &[6, 26, 50, 74],
        _ => &[],
    }
}

struct BitBuffer {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitBuffer {
    fn with_capacity_bytes(cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(cap),
            bit_len: 0,
        }
    }

    fn push_bits(&mut self, value: u32, count: usize) {
        for shift in (0..count).rev() {
            let bit = ((value >> shift) & 1) != 0;
            if self.bit_len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if bit {
                let idx = self.bit_len / 8;
                let bit_pos = 7 - (self.bit_len % 8);
                self.bytes[idx] |= 1u8 << bit_pos;
            }
            self.bit_len += 1;
        }
    }
}

fn build_data_codewords(data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let mut bits = BitBuffer::with_capacity_bytes(spec.total_data_cw);

    // Byte mode indicator (`0100`).
    bits.push_bits(0b0100, 4);

    // Character count indicator: 8 bits for versions 1..=9, 16 bits for versions 10..=16.
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    bits.push_bits(data.len() as u32, count_bits);

    for &b in data {
        bits.push_bits(u32::from(b), 8);
    }

    let capacity_bits = spec.total_data_cw * 8;
    let terminator = (capacity_bits - bits.bit_len).min(4);
    bits.push_bits(0, terminator);

    // Pad to byte boundary.
    let pad_bits = (8 - (bits.bit_len % 8)) % 8;
    bits.push_bits(0, pad_bits);

    // Alternate pad codewords 0xEC and 0x11.
    let mut pad_idx = 0usize;
    while bits.bytes.len() < spec.total_data_cw {
        bits.bytes.push(if pad_idx.is_multiple_of(2) { 0xEC } else { 0x11 });
        pad_idx += 1;
    }

    bits.bytes
}

/// Multiplies two elements in GF(256) modulo `x^8 + x^4 + x^3 + x^2 + 1` (`0x11D`).
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            result ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    result
}

/// Builds the monic Reed-Solomon generator polynomial coefficients `[g_1, ..., g_degree]`
/// for `prod_{i=0..degree} (x - alpha^i)` over GF(256) with primitive polynomial `0x11D`.
fn rs_generator_poly(degree: usize) -> Vec<u8> {
    // Store non-leading terms of monic polynomial of current degree `k`.
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1; // Represents constant polynomial `1` shifted to the right.
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_compute_remainder(data: &[u8], gen: &[u8]) -> Vec<u8> {
    let ec_len = gen.len();
    let mut rem = vec![0u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1.., 0);
        rem[ec_len - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(gen.iter()) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn rs_split_blocks(data_cw: &[u8], spec: VersionSpec) -> Vec<(Vec<u8>, Vec<u8>)> {
    let gen = rs_generator_poly(spec.ec_per_block);
    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let mut blocks = Vec::with_capacity(total_blocks);
    let mut offset = 0usize;

    for _ in 0..spec.g1_blocks {
        let slice = &data_cw[offset..offset + spec.g1_data_cw];
        offset += spec.g1_data_cw;
        let ec = rs_compute_remainder(slice, &gen);
        blocks.push((slice.to_vec(), ec));
    }
    for _ in 0..spec.g2_blocks {
        let slice = &data_cw[offset..offset + spec.g2_data_cw];
        offset += spec.g2_data_cw;
        let ec = rs_compute_remainder(slice, &gen);
        blocks.push((slice.to_vec(), ec));
    }
    blocks
}

fn rs_encode_and_interleave(data_cw: &[u8], spec: VersionSpec) -> Vec<u8> {
    let blocks = rs_split_blocks(data_cw, spec);
    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let total_cw = spec.total_data_cw + (spec.g1_blocks + spec.g2_blocks) * spec.ec_per_block;
    let mut out = Vec::with_capacity(total_cw);

    for i in 0..max_data_len {
        for (data, _) in &blocks {
            if i < data.len() {
                out.push(data[i]);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for (_, ec) in &blocks {
            out.push(ec[i]);
        }
    }
    out
}

fn set_func(modules: &mut [bool], is_func: &mut [bool], size: usize, x: usize, y: usize, dark: bool) {
    let idx = y * size + x;
    modules[idx] = dark;
    is_func[idx] = true;
}

fn draw_finder_pattern(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -4isize..=4 {
        for dx in -4isize..=4 {
            let nx = cx as isize + dx;
            let ny = cy as isize + dy;
            if nx >= 0 && nx < size as isize && ny >= 0 && ny < size as isize {
                let dist = dx.abs().max(dy.abs());
                let dark = dist != 2 && dist != 4;
                set_func(modules, is_func, size, nx as usize, ny as usize, dark);
            }
        }
    }
}

fn draw_alignment_pattern(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 1;
            set_func(
                modules,
                is_func,
                size,
                (cx as isize + dx) as usize,
                (cy as isize + dy) as usize,
                dark,
            );
        }
    }
}

/// Computes the 15-bit BCH(15,5) format information word for EC Level M (`00`) and `mask` (`0..8`),
/// XORed with `0x5412` per ISO/IEC 18004 Section 7.9.
fn format_info_bits_m(mask: u8) -> u16 {
    let data = u16::from(mask & 0x07); // EC level M = 00 in upper 2 bits of 5-bit data
    let mut rem = data << 10;
    for shift in (0..5).rev() {
        if ((rem >> (shift + 10)) & 1) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

/// Computes the 18-bit BCH(18,6) version information word for `version >= 7` per ISO/IEC 18004 Section 7.10.
fn version_info_bits(version: u8) -> u32 {
    let mut rem = u32::from(version) << 12;
    for shift in (0..6).rev() {
        if ((rem >> (shift + 12)) & 1) != 0 {
            rem ^= 0x1F25 << shift;
        }
    }
    (u32::from(version) << 12) | rem
}

fn draw_format_bits(modules: &mut [bool], size: usize, mask: u8) {
    let bits = format_info_bits_m(mask);
    let bit = |i: usize| ((bits >> i) & 1) != 0;

    // Copy 1 (around top-left finder): LSB at (8,0) .. MSB at (0,8).
    for i in 0..6 {
        modules[i * size + 8] = bit(i);
    }
    modules[7 * size + 8] = bit(6);
    modules[8 * size + 8] = bit(7);
    modules[8 * size + 7] = bit(8);
    for i in 9..15 {
        modules[8 * size + (14 - i)] = bit(i);
    }

    // Copy 2 (top-right & bottom-left): LSB at (size-1, 8) .. MSB at (8, size-1).
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
}

fn reserve_format_bits(modules: &mut [bool], is_func: &mut [bool], size: usize) {
    for i in 0..6 {
        set_func(modules, is_func, size, 8, i, false);
    }
    set_func(modules, is_func, size, 8, 7, false);
    set_func(modules, is_func, size, 8, 8, false);
    set_func(modules, is_func, size, 7, 8, false);
    for i in 9..15 {
        set_func(modules, is_func, size, 14 - i, 8, false);
    }
    for i in 0..8 {
        set_func(modules, is_func, size, size - 1 - i, 8, false);
    }
    for i in 8..15 {
        set_func(modules, is_func, size, 8, size - 15 + i, false);
    }
}

fn draw_version_bits(modules: &mut [bool], is_func: &mut [bool], version: u8, size: usize) {
    if version < 7 {
        return;
    }
    let bits = version_info_bits(version);
    for i in 0..18usize {
        let dark = ((bits >> i) & 1) != 0;
        let a = size - 11 + (i % 3);
        let b = i / 3;
        // Bottom-left 6x3 block
        set_func(modules, is_func, size, b, a, dark);
        // Top-right 3x6 block
        set_func(modules, is_func, size, a, b, dark);
    }
}

fn draw_function_patterns(modules: &mut [bool], is_func: &mut [bool], version: u8, size: usize) {
    // Timing patterns (drawn before finder/alignment so finder separators remain authoritative).
    for i in 8..(size - 8) {
        let dark = i.is_multiple_of(2);
        set_func(modules, is_func, size, i, 6, dark);
        set_func(modules, is_func, size, 6, i, dark);
    }

    // Three 7x7 finder patterns + 1-module white separators.
    draw_finder_pattern(modules, is_func, size, 3, 3);
    draw_finder_pattern(modules, is_func, size, size - 4, 3);
    draw_finder_pattern(modules, is_func, size, 3, size - 4);

    // Alignment patterns (v2..=16), skipping the 3 corners occupied by finder patterns.
    let coords = alignment_coords(version);
    if !coords.is_empty() {
        let last = coords.len() - 1;
        for (ri, &cy) in coords.iter().enumerate() {
            for (ci, &cx) in coords.iter().enumerate() {
                if (ri == 0 && ci == 0) || (ri == 0 && ci == last) || (ri == last && ci == 0) {
                    continue;
                }
                draw_alignment_pattern(modules, is_func, size, cx, cy);
            }
        }
    }

    // Reserve format information areas (populated per candidate mask).
    reserve_format_bits(modules, is_func, size);

    // Fixed dark module at (8, 4 * version + 9).
    set_func(modules, is_func, size, 8, 4 * usize::from(version) + 9, true);

    // Version information blocks for v >= 7.
    draw_version_bits(modules, is_func, version, size);
}

fn place_codewords(modules: &mut [bool], is_func: &[bool], size: usize, codewords: &[u8]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right = (size as isize) - 1;

    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let x = (right - dx) as usize;
                let idx = y * size + x;
                if !is_func[idx] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        let shift = 7 - (bit_idx % 8);
                        ((byte >> shift) & 1) != 0
                    } else {
                        false
                    };
                    modules[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn mask_condition(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (y + x).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (y + x).is_multiple_of(3),
        4 => ((y / 2) + (x / 3)).is_multiple_of(2),
        5 => ((y * x) % 2) + ((y * x) % 3) == 0,
        6 => (((y * x) % 2) + ((y * x) % 3)).is_multiple_of(2),
        7 => (((y + x) % 2) + ((y * x) % 3)).is_multiple_of(2),
        _ => false,
    }
}

fn apply_mask(modules: &mut [bool], is_func: &[bool], size: usize, mask: u8) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if !is_func[idx] && mask_condition(mask, x, y) {
                modules[idx] = !modules[idx];
            }
        }
    }
}

const FINDER_LIKE_A: [bool; 11] = [
    true, false, true, true, true, false, true, false, false, false, false,
];
const FINDER_LIKE_B: [bool; 11] = [
    false, false, false, false, true, false, true, true, true, false, true,
];

/// Evaluates the 4 official ISO/IEC 18004 Table 11 penalty rules.
fn compute_penalty(modules: &[bool], size: usize) -> u32 {
    let mut penalty = 0u32;

    // Rule 1: Adjacent modules in row/column with same color (>= 5 -> 3 + (len - 5)).
    for y in 0..size {
        let mut run_color = modules[y * size];
        let mut run_len = 1u32;
        for x in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += run_len - 2;
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += run_len - 2;
        }
    }
    for x in 0..size {
        let mut run_color = modules[x];
        let mut run_len = 1u32;
        for y in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += run_len - 2;
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += run_len - 2;
        }
    }

    // Rule 2: 2x2 blocks of same color (+3 each).
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let c = modules[y * size + x];
            if modules[y * size + x + 1] == c
                && modules[(y + 1) * size + x] == c
                && modules[(y + 1) * size + x + 1] == c
            {
                penalty += 3;
            }
        }
    }

    // Rule 3: Finder-like 1:1:3:1:1 patterns with 4 light modules on either side (+40 each).
    if size >= 11 {
        for y in 0..size {
            let row = &modules[y * size..(y + 1) * size];
            for x in 0..=(size - 11) {
                let win = &row[x..x + 11];
                if win == FINDER_LIKE_A {
                    penalty += 40;
                }
                if win == FINDER_LIKE_B {
                    penalty += 40;
                }
            }
        }
        for x in 0..size {
            for y in 0..=(size - 11) {
                let mut match_a = true;
                let mut match_b = true;
                for k in 0..11 {
                    let c = modules[(y + k) * size + x];
                    if c != FINDER_LIKE_A[k] {
                        match_a = false;
                    }
                    if c != FINDER_LIKE_B[k] {
                        match_b = false;
                    }
                }
                if match_a {
                    penalty += 40;
                }
                if match_b {
                    penalty += 40;
                }
            }
        }
    }

    // Rule 4: Balance of dark and light modules (10 points per 5% deviation from 50%).
    let total = size * size;
    let dark = modules.iter().filter(|&&m| m).count();
    let k = (dark * 20).abs_diff(total * 10) / total;
    penalty += (k as u32) * 10;

    penalty
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gf_pow(exp: usize) -> u8 {
        let mut val = 1u8;
        for _ in 0..exp {
            val = gf_mul(val, 2);
        }
        val
    }

    fn verify_rs_syndromes_for_payload(data: &[u8], expected_version: u8) {
        let spec = select_version_spec(data.len()).expect("select version");
        assert_eq!(spec.version, expected_version);
        let data_cw = build_data_codewords(data, spec);
        assert_eq!(data_cw.len(), spec.total_data_cw);

        let blocks = rs_split_blocks(&data_cw, spec);
        assert_eq!(blocks.len(), spec.g1_blocks + spec.g2_blocks);

        // Verify every RS block evaluates to syndrome 0 at all roots alpha^0 .. alpha^(ec_len-1).
        for (blk_idx, (blk_data, blk_ec)) in blocks.iter().enumerate() {
            assert_eq!(blk_ec.len(), spec.ec_per_block);
            let mut full = Vec::with_capacity(blk_data.len() + blk_ec.len());
            full.extend_from_slice(blk_data);
            full.extend_from_slice(blk_ec);

            for i in 0..spec.ec_per_block {
                let root = gf_pow(i);
                let mut acc = 0u8;
                for &cw in &full {
                    acc = gf_mul(acc, root) ^ cw;
                }
                assert_eq!(
                    acc, 0,
                    "non-zero RS syndrome at root alpha^{i} in v{expected_version} block {blk_idx}"
                );
            }
        }
    }

    fn assert_structural_invariants(qr: &QrCode) {
        let n = qr.size;
        assert_eq!(n, 17 + 4 * usize::from(qr.version));
        assert_eq!(qr.modules.len(), n * n);

        // 1. Finder patterns (7x7) + 1-module white separators in all 3 corners.
        for (cx, cy) in [(3usize, 3usize), (n - 4, 3), (3, n - 4)] {
            for dy in -4isize..=4 {
                for dx in -4isize..=4 {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx >= 0 && nx < n as isize && ny >= 0 && ny < n as isize {
                        let dist = dx.abs().max(dy.abs());
                        let expected = dist != 2 && dist != 4;
                        assert_eq!(
                            qr.get(nx as usize, ny as usize),
                            expected,
                            "finder mismatch at ({nx},{ny}) for v{}",
                            qr.version
                        );
                    }
                }
            }
        }

        // 2. Timing patterns on row 6 and col 6.
        for i in 8..(n - 8) {
            let expected = i.is_multiple_of(2);
            assert_eq!(qr.get(i, 6), expected, "horizontal timing mismatch at x={i}");
            assert_eq!(qr.get(6, i), expected, "vertical timing mismatch at y={i}");
        }

        // 3. Dark module at (8, 4*v + 9).
        assert!(
            qr.get(8, 4 * usize::from(qr.version) + 9),
            "dark module must be set"
        );

        // 4. Format info: both copies must match identically AND match one of the 8 valid EC-M words.
        let mut copy1 = 0u16;
        for i in 0..6 {
            if qr.get(8, i) {
                copy1 |= 1 << i;
            }
        }
        if qr.get(8, 7) {
            copy1 |= 1 << 6;
        }
        if qr.get(8, 8) {
            copy1 |= 1 << 7;
        }
        if qr.get(7, 8) {
            copy1 |= 1 << 8;
        }
        for i in 9..15 {
            if qr.get(14 - i, 8) {
                copy1 |= 1 << i;
            }
        }

        let mut copy2 = 0u16;
        for i in 0..8 {
            if qr.get(n - 1 - i, 8) {
                copy2 |= 1 << i;
            }
        }
        for i in 8..15 {
            if qr.get(8, n - 15 + i) {
                copy2 |= 1 << i;
            }
        }
        assert_eq!(copy1, copy2, "format info copy 1 and copy 2 must match");
        let valid_m_formats: Vec<u16> = (0..8).map(format_info_bits_m).collect();
        assert!(
            valid_m_formats.contains(&copy1),
            "format info 0x{copy1:04X} must be a valid EC-M format word"
        );

        // 5. Version info for v >= 7.
        if qr.version >= 7 {
            let expected_vbits = version_info_bits(qr.version);
            let mut bl = 0u32;
            let mut tr = 0u32;
            for i in 0..18usize {
                let a = n - 11 + (i % 3);
                let b = i / 3;
                if qr.get(b, a) {
                    bl |= 1 << i;
                }
                if qr.get(a, b) {
                    tr |= 1 << i;
                }
            }
            assert_eq!(bl, expected_vbits, "bottom-left version info mismatch");
            assert_eq!(tr, expected_vbits, "top-right version info mismatch");
        }

        // 6. Out-of-bounds get returns false safely.
        assert!(!qr.get(n, 0));
        assert!(!qr.get(0, n));
    }

    /// Independent ISO/IEC 18004 matrix decoder: reads format info -> determines mask ->
    /// unmasks non-function modules -> extracts zig-zag bitstream -> de-interleaves RS blocks ->
    /// verifies every RS block syndrome == 0 -> decodes Byte mode payload back to exact bytes!
    fn decode_and_verify_qr_matrix(qr: &QrCode) -> Vec<u8> {
        let spec = VERSION_SPECS_M[usize::from(qr.version - 1)];
        let n = qr.size;

        // Read format bits from Copy 1 and recover mask (0..8) for EC-M.
        let mut fmt_bits = 0u16;
        for i in 0..6 {
            if qr.get(8, i) {
                fmt_bits |= 1 << i;
            }
        }
        if qr.get(8, 7) {
            fmt_bits |= 1 << 6;
        }
        if qr.get(8, 8) {
            fmt_bits |= 1 << 7;
        }
        if qr.get(7, 8) {
            fmt_bits |= 1 << 8;
        }
        for i in 9..15 {
            if qr.get(14 - i, 8) {
                fmt_bits |= 1 << i;
            }
        }
        let unmasked_fmt = fmt_bits ^ 0x5412;
        let ec_bits = (unmasked_fmt >> 13) & 0b11;
        assert_eq!(ec_bits, 0b00, "EC level bits must be M (00)");
        let mask = ((unmasked_fmt >> 10) & 0b111) as u8;
        assert_eq!(format_info_bits_m(mask), fmt_bits);

        // Compute function-module mask independently.
        let mut dummy = vec![false; n * n];
        let mut is_func = vec![false; n * n];
        draw_function_patterns(&mut dummy, &mut is_func, qr.version, n);

        // Extract unmasked bits in ISO/IEC 18004 zig-zag order.
        let total_cw =
            spec.total_data_cw + (spec.g1_blocks + spec.g2_blocks) * spec.ec_per_block;
        let mut codewords = vec![0u8; total_cw];
        let mut bit_idx = 0usize;
        let mut upward = true;
        let mut right = (n as isize) - 1;
        while right >= 1 {
            if right == 6 {
                right -= 1;
            }
            for step in 0..n {
                let y = if upward { n - 1 - step } else { step };
                for dx in 0..2isize {
                    let x = (right - dx) as usize;
                    let idx = y * n + x;
                    if !is_func[idx] {
                        let mut bit = qr.get(x, y);
                        if mask_condition(mask, x, y) {
                            bit = !bit;
                        }
                        if bit_idx < total_cw * 8 {
                            if bit {
                                codewords[bit_idx / 8] |= 1u8 << (7 - (bit_idx % 8));
                            }
                        } else {
                            assert!(!bit, "remainder bits must be 0");
                        }
                        bit_idx += 1;
                    }
                }
            }
            upward = !upward;
            right -= 2;
        }
        assert!(bit_idx >= total_cw * 8);

        // De-interleave Group 1 + Group 2 blocks and verify RS syndrome == 0 for each extracted block.
        let total_blocks = spec.g1_blocks + spec.g2_blocks;
        let mut blk_data: Vec<Vec<u8>> = (0..spec.g1_blocks)
            .map(|_| Vec::with_capacity(spec.g1_data_cw))
            .chain((0..spec.g2_blocks).map(|_| Vec::with_capacity(spec.g2_data_cw)))
            .collect();
        let mut blk_ec: Vec<Vec<u8>> = (0..total_blocks)
            .map(|_| Vec::with_capacity(spec.ec_per_block))
            .collect();

        let mut pos = 0usize;
        let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
        for i in 0..max_data_len {
            for (b_idx, data_vec) in blk_data.iter_mut().enumerate() {
                let cap = if b_idx < spec.g1_blocks {
                    spec.g1_data_cw
                } else {
                    spec.g2_data_cw
                };
                if i < cap {
                    data_vec.push(codewords[pos]);
                    pos += 1;
                }
            }
        }
        for _ in 0..spec.ec_per_block {
            for ec_vec in &mut blk_ec {
                ec_vec.push(codewords[pos]);
                pos += 1;
            }
        }
        assert_eq!(pos, total_cw);

        let mut raw_data_cw = Vec::with_capacity(spec.total_data_cw);
        for (b_idx, (d, e)) in blk_data.iter().zip(blk_ec.iter()).enumerate() {
            let mut full = Vec::with_capacity(d.len() + e.len());
            full.extend_from_slice(d);
            full.extend_from_slice(e);
            for r in 0..spec.ec_per_block {
                let root = gf_pow(r);
                let mut acc = 0u8;
                for &byte in &full {
                    acc = gf_mul(acc, root) ^ byte;
                }
                assert_eq!(
                    acc, 0,
                    "extracted matrix RS syndrome non-zero at root alpha^{r} block {b_idx}"
                );
            }
            raw_data_cw.extend_from_slice(d);
        }

        // Parse Byte mode bitstream (mode=0100, 8-bit or 16-bit char count, payload bytes).
        let mut rbit = 0usize;
        let read_bits = |count: usize, cursor: &mut usize| -> usize {
            let mut val = 0usize;
            for _ in 0..count {
                let b = (raw_data_cw[*cursor / 8] >> (7 - (*cursor % 8))) & 1;
                val = (val << 1) | usize::from(b);
                *cursor += 1;
            }
            val
        };
        let mode = read_bits(4, &mut rbit);
        assert_eq!(mode, 0b0100, "decoded mode must be Byte (0100)");
        let count_bits = if qr.version <= 9 { 8 } else { 16 };
        let byte_len = read_bits(count_bits, &mut rbit);
        let mut decoded = Vec::with_capacity(byte_len);
        for _ in 0..byte_len {
            decoded.push(read_bits(8, &mut rbit) as u8);
        }
        decoded
    }

    #[test]
    fn qr_spec_tables_match_iso_18004_free_module_counts() {
        for spec in VERSION_SPECS_M {
            let size = 17 + 4 * usize::from(spec.version);
            let mut dummy = vec![false; size * size];
            let mut is_func = vec![false; size * size];
            draw_function_patterns(&mut dummy, &mut is_func, spec.version, size);
            let free_bits = is_func.iter().filter(|&&f| !f).count();
            let total_cw =
                spec.total_data_cw + (spec.g1_blocks + spec.g2_blocks) * spec.ec_per_block;
            assert_eq!(
                free_bits / 8,
                total_cw,
                "free codeword slots mismatch for v{}",
                spec.version
            );
            assert_eq!(
                spec.g1_blocks * spec.g1_data_cw + spec.g2_blocks * spec.g2_data_cw,
                spec.total_data_cw,
                "data codeword sum mismatch for v{}",
                spec.version
            );
        }
    }

    #[test]
    fn qr_known_bch_vectors_match_iso_18004_tables() {
        // ISO/IEC 18004 Table C.1 (EC-M = 00): mask 0 -> 0x5412, mask 1 -> 0x5125.
        assert_eq!(format_info_bits_m(0), 0x5412);
        assert_eq!(format_info_bits_m(1), 0x5125);
        // ISO/IEC 18004 Table D.1: v7 -> 0x07C94, v8 -> 0x085BC, v10 -> 0x0A4D3.
        assert_eq!(version_info_bits(7), 0x07C94);
        assert_eq!(version_info_bits(8), 0x085BC);
        assert_eq!(version_info_bits(10), 0x0A4D3);
    }

    #[test]
    fn qr_encode_versions_v1_v4_v7_v10_and_v16_pass_invariants_and_rs_syndromes() {
        let sample_v1 = b"velox://v1"; // 10 bytes -> v1 (cap 14)
        let sample_v4 = vec![b'A'; 55]; // 55 bytes -> v4 (cap 62)
        let sample_v7 = vec![b'B'; 120]; // 120 bytes -> v7 (cap 122)

        // Realistic velox://qr URI (~185 bytes -> v10, cap 213).
        let sample_cert = "0123456789abcdef".repeat(4);
        let target = QrPairTarget {
            velox_id: derive_velox_id(&sample_cert),
            name: "PC Fisso Casa Studio".to_owned(),
            cert_sha256: sample_cert,
            lan_ip: Some("192.168.1.44".to_owned()),
            tailscale_ip: Some("100.64.0.10".to_owned()),
            port: 47984,
            user_tag: Some("Alice#12345".to_owned()),
            mac_address: None,
        };
        let real_uri = build_velox_qr_uri(&target).expect("build real qr uri");
        assert!(
            real_uri.len() > 180 && real_uri.len() <= 213,
            "expected ~180..213 byte URI for v10, got {} bytes: {real_uri}",
            real_uri.len()
        );

        let sample_v16 = vec![b'Z'; MAX_QR_BYTE_CAPACITY]; // 450 bytes -> v16

        for (payload, expected_v) in [
            (sample_v1.as_slice(), 1u8),
            (sample_v4.as_slice(), 4u8),
            (sample_v7.as_slice(), 7u8),
            (real_uri.as_bytes(), 10u8),
            (sample_v16.as_slice(), 16u8),
        ] {
            verify_rs_syndromes_for_payload(payload, expected_v);
            let qr = QrCode::encode(payload).expect("encode QR");
            assert_eq!(qr.version, expected_v);
            assert_structural_invariants(&qr);
            assert_eq!(decode_and_verify_qr_matrix(&qr), payload);
        }

        // Empty payload encodes in v1 cleanly; >450 bytes fails with PayloadTooLarge.
        let empty_qr = QrCode::encode(b"").expect("empty QR encodes in v1");
        assert_eq!(empty_qr.version, 1);
        assert_structural_invariants(&empty_qr);
        assert!(decode_and_verify_qr_matrix(&empty_qr).is_empty());

        assert!(matches!(
            QrCode::encode(&vec![0u8; MAX_QR_BYTE_CAPACITY + 1]),
            Err(QrError::PayloadTooLarge { len: 451, max: 450 })
        ));
    }

    #[test]
    fn velox_qr_uri_roundtrip_compact_omission_and_strict_validation() {
        let full_cert = "ABCDEF0123456789".repeat(4);
        let full_vid = derive_velox_id(&full_cert);
        let full = QrPairTarget {
            velox_id: full_vid.clone(),
            name: "PC Fisso Casa".to_owned(),
            cert_sha256: full_cert,
            lan_ip: Some("192.168.1.3".to_owned()),
            tailscale_ip: Some("100.64.0.10".to_owned()),
            port: 47984,
            user_tag: Some("Alice#12345".to_owned()),
            mac_address: Some("d8-bb-c1-12-34-56".to_owned()),
        };
        let uri = build_velox_qr_uri(&full).expect("build full uri");
        assert!(uri.starts_with("velox://qr?"));
        assert!(uri.contains("&mac=D8:BB:C1:12:34:56"));
        let parsed = parse_velox_qr_uri(&uri).expect("parse full uri");
        assert_eq!(parsed.velox_id, full_vid);
        assert_eq!(parsed.name, "PC Fisso Casa");
        assert_eq!(parsed.cert_sha256, full.cert_sha256.to_ascii_lowercase());
        assert_eq!(parsed.lan_ip.as_deref(), Some("192.168.1.3"));
        assert_eq!(parsed.tailscale_ip.as_deref(), Some("100.64.0.10"));
        assert_eq!(parsed.port, 47984);
        assert_eq!(parsed.user_tag.as_deref(), Some("Alice#12345"));
        assert_eq!(parsed.mac_address.as_deref(), Some("D8:BB:C1:12:34:56"));

        // Percent-encoded colons in &mac= also parse and normalize cleanly.
        let encoded_mac_uri = uri.replace("D8:BB:C1:12:34:56", "d8%3Abb%3Ac1%3A12%3A34%3A56");
        let parsed_encoded_mac = parse_velox_qr_uri(&encoded_mac_uri).expect("parse encoded mac");
        assert_eq!(
            parsed_encoded_mac.mac_address.as_deref(),
            Some("D8:BB:C1:12:34:56")
        );

        // Optional empty fields must be omitted for compact QR output.
        let compact_cert = "a".repeat(64);
        let compact_vid = derive_velox_id(&compact_cert);
        let compact = QrPairTarget {
            velox_id: compact_vid.clone(),
            name: "Studio".to_owned(),
            cert_sha256: compact_cert.clone(),
            lan_ip: Some("192.168.1.20".to_owned()),
            tailscale_ip: None,
            port: 47984,
            user_tag: None,
            mac_address: None,
        };
        let compact_uri = build_velox_qr_uri(&compact).expect("build compact");
        assert!(!compact_uri.contains("&ts="));
        assert!(!compact_uri.contains("&tag="));
        assert!(!compact_uri.contains("&mac="));
        assert_eq!(parse_velox_qr_uri(&compact_uri).expect("parse compact"), compact);

        // Bidi override characters inside encoded name are stripped by sanitization.
        let bidi_uri = format!(
            "velox://qr?id={}&name=PC%E2%80%AEAdmin&cert={}&host=192.168.1.20&port=47984",
            compact_vid.to_ascii_lowercase(),
            compact_cert
        );
        let parsed_bidi = parse_velox_qr_uri(&bidi_uri).expect("bidi stripped");
        assert_eq!(parsed_bidi.name, "PCAdmin");

        // Mismatched velox_id vs cert_sha256 MUST be rejected explicitly.
        let mismatched_uri = format!(
            "velox://qr?id=VLX-0000-0000&name=SpoofPC&cert={compact_cert}&host=192.168.1.20&port=47984"
        );
        assert_eq!(
            parse_velox_qr_uri(&mismatched_uri),
            Err(QrError::InvalidUri(
                "velox_id does not match certificate fingerprint".to_owned()
            ))
        );

        // Strict rejections for malformed URIs.
        let fp = compact_cert;
        let vid = compact_vid;
        for bad in [
            "https://example.com",
            "velox://pair?host=1.2.3.4&port=47984",
            "velox://qr?",
            // Short cert (not 64 hex)
            &format!("velox://qr?id={vid}&name=PC&cert=deadbeef&host=192.168.1.1&port=47984"),
            // Non-hex cert
            &format!("velox://qr?id={vid}&name=PC&cert={}&host=192.168.1.1&port=47984", "g".repeat(64)),
            // Port 0
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=0"),
            // Signed port
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=+47984"),
            // Missing both host and ts
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&port=47984"),
            // Duplicate key
            &format!("velox://qr?id={vid}&id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984"),
            // Control char in name
            &format!("velox://qr?id={vid}&name=PC%00Evil&cert={fp}&host=192.168.1.1&port=47984"),
            // Invalid host injection
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1/evil&port=47984"),
            // Invalid tag
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984&tag=bad"),
            // Invalid/zero/broadcast/multicast MAC
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984&mac=not-a-mac"),
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984&mac=00:00:00:00:00:00"),
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984&mac=FF:FF:FF:FF:FF:FF"),
            &format!("velox://qr?id={vid}&name=PC&cert={fp}&host=192.168.1.1&port=47984&mac=01:00:5E:00:00:01"),
        ] {
            assert!(
                parse_velox_qr_uri(bad).is_err(),
                "expected rejection for malformed URI: {bad}"
            );
        }

        // build_velox_qr_uri rejects invalid mac_address as well.
        let mut bad_mac_target = compact;
        bad_mac_target.mac_address = Some("FF:FF:FF:FF:FF:FF".to_owned());
        assert!(build_velox_qr_uri(&bad_mac_target).is_err());
    }
}
