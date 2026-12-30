use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::protocol::{PairingPayload, ProtocolError};

pub const VELOX_ALPN: &[u8] = b"velox/1";
pub const QUIC_DATAGRAM_BUFFER_BYTES: usize = 1024 * 1024;
pub const QUIC_INITIAL_MTU: u16 = 1250;
pub const QUIC_MIN_MTU: u16 = 1200;
/// Cap PMTU discovery at 1250 bytes so Tailscale/WireGuard (MTU 1280) and 4G/5G tunnels
/// never emit oversized probe packets (`WSAEMSGSIZE 10040`) while still fitting our
/// 1120B media payload + 16B header + QUIC framing cleanly.
pub const QUIC_MAX_MTU: u16 = 1250;
pub const MAX_PAIRING_URI_BYTES: usize = 2048;

const PAIRING_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("certificate generation failed: {0}")]
    CertGen(String),
    #[error("TLS configuration failed: {0}")]
    TlsConfig(String),
    #[error("random generator failed: {0}")]
    Rng(String),
    #[error("I/O error persisting identity: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid fingerprint format (expected 64 lowercase/uppercase hex chars)")]
    InvalidFingerprint,
    #[error("invalid pairing URI: {0}")]
    InvalidPairingUri(String),
    #[error("protocol validation error: {0}")]
    Protocol(#[from] ProtocolError),
}

/// Persistent self-signed ECDSA/Ed25519 host identity for E2E TLS 1.3 certificate pinning.
#[derive(Clone)]
pub struct HostIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub cert_sha256: String,
}

impl fmt::Debug for HostIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostIdentity")
            .field("cert_sha256", &self.cert_sha256)
            .field("cert_der_len", &self.cert_der.len())
            .finish_non_exhaustive()
    }
}

impl HostIdentity {
    pub fn generate(subject_alt_names: &[&str]) -> Result<Self, SecurityError> {
        let mut sans: Vec<String> = subject_alt_names.iter().map(|s| (*s).to_owned()).collect();
        if sans.is_empty() {
            sans.push("velox.local".to_owned());
            sans.push("localhost".to_owned());
        }
        let certified = rcgen::generate_simple_self_signed(sans)
            .map_err(|e| SecurityError::CertGen(e.to_string()))?;
        let cert_der = certified.cert.der().to_vec();
        let key_der = certified.key_pair.serialize_der();
        let cert_sha256 = sha256_hex(&cert_der);
        Ok(Self {
            cert_der,
            key_der,
            cert_sha256,
        })
    }

    /// Loads an existing identity from `dir` (`host_cert.der` / `host_key.der`) or generates and saves one.
    pub fn load_or_generate(dir: &Path) -> Result<Self, SecurityError> {
        let cert_path = dir.join("host_cert.der");
        let key_path = dir.join("host_key.der");
        if cert_path.is_file() && key_path.is_file() {
            if let (Ok(cert_der), Ok(key_der)) = (std::fs::read(&cert_path), std::fs::read(&key_path))
            {
                if !cert_der.is_empty() && !key_der.is_empty() {
                    let candidate = Self {
                        cert_sha256: sha256_hex(&cert_der),
                        cert_der,
                        key_der,
                    };
                    if build_server_config(&candidate).is_ok() {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = std::fs::set_permissions(
                                &key_path,
                                std::fs::Permissions::from_mode(0o600),
                            );
                        }
                        return Ok(candidate);
                    }
                    tracing::warn!(
                        dir = %dir.display(),
                        "persisted host identity is corrupt or mismatched; regenerating"
                    );
                }
            }
        }
        std::fs::create_dir_all(dir)?;
        let identity = Self::generate(&["velox.local", "localhost", "127.0.0.1"])?;
        build_server_config(&identity)?;
        write_file_atomic(&key_path, &identity.key_der, true)?;
        write_file_atomic(&cert_path, &identity.cert_der, false)?;
        Ok(identity)
    }
}

fn write_and_sync_tmp_file(tmp_path: &Path, bytes: &[u8], secret: bool) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;

    let mut file = opts.open(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp_path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn write_file_atomic(path: &Path, bytes: &[u8], secret: bool) -> std::io::Result<()> {
    let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "velox_identity.tmp".to_owned(),
    };
    let tmp_path = path.with_file_name(tmp_name);

    if let Err(err) = write_and_sync_tmp_file(&tmp_path, bytes, secret) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn normalize_fingerprint(fp: &str) -> Result<String, SecurityError> {
    let cleaned: String = fp
        .trim()
        .chars()
        .filter(|&c| c != ':')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(SecurityError::InvalidFingerprint);
    }
    Ok(cleaned)
}

/// Generates a human-readable 8-character CSPRNG one-time pairing code (`XXXX-XXXX`).
pub fn generate_pairing_code() -> Result<String, SecurityError> {
    let mut raw = [0u8; 8];
    getrandom::getrandom(&mut raw).map_err(|e| SecurityError::Rng(e.to_string()))?;
    let mut code = String::with_capacity(9);
    for (idx, byte) in raw.iter().enumerate() {
        if idx == 4 {
            code.push('-');
        }
        let ch = PAIRING_ALPHABET[usize::from(*byte) % PAIRING_ALPHABET.len()] as char;
        code.push(ch);
    }
    Ok(code)
}

/// Encodes a validated pairing payload into a compact QR-friendly `velox://pair?...` URI.
pub fn encode_pairing_uri(payload: &PairingPayload) -> Result<String, SecurityError> {
    payload.validate()?;
    let fp = normalize_fingerprint(&payload.cert_sha256)?;
    Ok(format!(
        "velox://pair?host={}&port={}&fp={}&code={}",
        percent_encode_component(&payload.host),
        payload.port,
        fp,
        percent_encode_component(&payload.pairing_code),
    ))
}

/// Parses and validates a `velox://pair?...` QR URI.
pub fn decode_pairing_uri(uri: &str) -> Result<PairingPayload, SecurityError> {
    if uri.len() > MAX_PAIRING_URI_BYTES {
        return Err(SecurityError::InvalidPairingUri(format!(
            "pairing URI exceeds {MAX_PAIRING_URI_BYTES} bytes"
        )));
    }
    let trimmed = uri.trim();
    let query = trimmed
        .strip_prefix("velox://pair?")
        .ok_or_else(|| SecurityError::InvalidPairingUri("missing velox://pair? prefix".to_owned()))?;

    let mut host = None;
    let mut port = None;
    let mut fp = None;
    let mut code = None;
    let mut seen_keys = HashSet::new();

    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(SecurityError::InvalidPairingUri(
                "malformed query pair".to_owned(),
            ));
        };
        if !seen_keys.insert(k) {
            return Err(SecurityError::InvalidPairingUri(format!(
                "duplicate query parameter '{k}'"
            )));
        }
        match k {
            "host" => host = Some(percent_decode_component(v)?),
            "port" => {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(SecurityError::InvalidPairingUri(
                        "invalid port value".to_owned(),
                    ));
                }
                let parsed = v.parse::<u16>().map_err(|_| {
                    SecurityError::InvalidPairingUri("invalid port value".to_owned())
                })?;
                port = Some(parsed);
            }
            "fp" => {
                let decoded_fp = percent_decode_component(v)?;
                fp = Some(normalize_fingerprint(&decoded_fp)?);
            }
            "code" => code = Some(percent_decode_component(v)?),
            _ => {}
        }
    }

    let payload = PairingPayload {
        host: host.ok_or_else(|| SecurityError::InvalidPairingUri("missing host".to_owned()))?,
        port: port.ok_or_else(|| SecurityError::InvalidPairingUri("missing port".to_owned()))?,
        cert_sha256: fp
            .ok_or_else(|| SecurityError::InvalidPairingUri("missing fp".to_owned()))?,
        pairing_code: code
            .ok_or_else(|| SecurityError::InvalidPairingUri("missing code".to_owned()))?,
    };
    payload.validate()?;
    Ok(payload)
}

/// Extended `velox://pair?...` URI carrying the mandatory base [`PairingPayload`] plus
/// optional validated reachability and identity metadata (`lan`, `ts`, `pub`, `id`, `tag`, `mac`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtendedPairingUri {
    pub base: PairingPayload,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub velox_id: Option<String>,
    pub user_tag: Option<String>,
    pub mac_address: Option<String>,
}

/// Parses a `velox://pair?...` URI via [`decode_pairing_uri`] for mandatory base validation and
/// safely extracts optional `&lan=`, `&ts=`, `&pub=`, `&id=`, `&tag=`, `&mac=` parameters. Malformed
/// optional parameters are discarded (`None`) without failing the base pairing URI.
pub fn parse_extended_pairing_uri(uri: &str) -> Result<ExtendedPairingUri, SecurityError> {
    if uri.len() > MAX_PAIRING_URI_BYTES {
        return Err(SecurityError::InvalidPairingUri(format!(
            "pairing URI exceeds {MAX_PAIRING_URI_BYTES} bytes"
        )));
    }
    let trimmed = uri.trim();
    let (base, query) = if let Some(rest) = trimmed.strip_prefix("velox://pair?") {
        (decode_pairing_uri(uri)?, rest)
    } else if trimmed
        .get(..13)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("velox://pair?"))
    {
        let rest = &trimmed[13..];
        let canonical = format!("velox://pair?{rest}");
        (decode_pairing_uri(&canonical)?, rest)
    } else {
        return Err(SecurityError::InvalidPairingUri(
            "missing velox://pair? prefix".to_owned(),
        ));
    };

    let mut lan_ip = None;
    let mut tailscale_ip = None;
    let mut public_endpoint = None;
    let mut velox_id = None;
    let mut user_tag = None;
    let mut mac_address = None;

    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        match k {
            "lan" => {
                lan_ip = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| sanitize_opt_ip(&decoded));
            }
            "ts" => {
                tailscale_ip = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| sanitize_opt_ip(&decoded));
            }
            "pub" => {
                public_endpoint = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| sanitize_opt_public_endpoint(&decoded));
            }
            "id" => {
                velox_id = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| sanitize_opt_velox_id(&decoded));
            }
            "tag" => {
                user_tag = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| sanitize_opt_user_tag(&decoded));
            }
            "mac" => {
                mac_address = percent_decode_component(v)
                    .ok()
                    .and_then(|decoded| crate::wol::normalize_mac_address(&decoded));
            }
            _ => {}
        }
    }

    Ok(ExtendedPairingUri {
        base,
        lan_ip,
        tailscale_ip,
        public_endpoint,
        velox_id,
        user_tag,
        mac_address,
    })
}

fn is_disallowed_ip_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast(),
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast();
            }
            false
        }
    }
}

fn sanitize_opt_ip(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let ip = unbracketed.parse::<IpAddr>().ok()?;
    if is_disallowed_ip_address(ip) {
        return None;
    }
    Some(ip.to_string())
}

fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return false;
    }
    let mut last_label = "";
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
    }
    !last_label.bytes().all(|b| b.is_ascii_digit())
}

fn sanitize_opt_public_endpoint(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        if sock.port() == 0 || is_disallowed_ip_address(sock.ip()) {
            return None;
        }
        return Some(sock.to_string());
    }
    if trimmed.contains('[') || trimmed.contains(']') {
        return None;
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    if host.contains(':')
        || port_str.is_empty()
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 || !is_valid_hostname(host) {
        return None;
    }
    Some(format!("{host}:{port}"))
}

fn sanitize_opt_velox_id(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.len() != 13 {
        return None;
    }
    let upper = trimmed.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let valid = &bytes[0..4] == b"VLX-"
        && bytes[4..8].iter().all(|b| b.is_ascii_hexdigit())
        && bytes[8] == b'-'
        && bytes[9..13].iter().all(|b| b.is_ascii_hexdigit());
    valid.then_some(upper)
}

fn sanitize_opt_user_tag(raw: &str) -> Option<String> {
    let (username, code5) = crate::friends::parse_user_tag(raw)?;
    Some(crate::friends::format_user_tag(&username, &code5))
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn percent_decode_component(input: &str) -> Result<String, SecurityError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(SecurityError::InvalidPairingUri(
                    "truncated percent escape".to_owned(),
                ));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| SecurityError::InvalidPairingUri("non-utf8 escape".to_owned()))?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| SecurityError::InvalidPairingUri("invalid hex escape".to_owned()))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| SecurityError::InvalidPairingUri("invalid utf-8 in component".to_owned()))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq as _;
    bool::from(a.ct_eq(b))
}

pub fn build_transport_config() -> quinn::TransportConfig {
    let mut cfg = quinn::TransportConfig::default();
    cfg.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    cfg.initial_rtt(Duration::from_millis(20));
    cfg.send_window(2 * 1024 * 1024);
    cfg.stream_receive_window((2 * 1024 * 1024u32).into());
    cfg.receive_window((4 * 1024 * 1024u32).into());
    cfg.max_concurrent_uni_streams(32u32.into());
    cfg.datagram_receive_buffer_size(Some(QUIC_DATAGRAM_BUFFER_BYTES));
    cfg.datagram_send_buffer_size(QUIC_DATAGRAM_BUFFER_BYTES);
    cfg.initial_mtu(QUIC_INITIAL_MTU);
    cfg.min_mtu(QUIC_MIN_MTU);
    let mut mtu_discovery = quinn::MtuDiscoveryConfig::default();
    mtu_discovery.upper_bound(QUIC_MAX_MTU);
    cfg.mtu_discovery_config(Some(mtu_discovery));
    cfg.keep_alive_interval(Some(Duration::from_secs(2)));
    if let Ok(idle) = quinn::IdleTimeout::try_from(Duration::from_secs(12)) {
        cfg.max_idle_timeout(Some(idle));
    }
    cfg
}

pub type ObservedFingerprint = Arc<Mutex<Option<String>>>;

#[allow(deprecated)]
fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn build_server_config(identity: &HostIdentity) -> Result<quinn::ServerConfig, SecurityError> {
    let provider = ring_provider();
    let cert = CertificateDer::from(identity.cert_der.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone()));

    let mut tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| SecurityError::TlsConfig(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(|e| SecurityError::TlsConfig(e.to_string()))?;
    tls_cfg.alpn_protocols = vec![VELOX_ALPN.to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls_cfg)
        .map_err(|e| SecurityError::TlsConfig(e.to_string()))?;
    let mut server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    server_cfg.transport_config(Arc::new(build_transport_config()));
    Ok(server_cfg)
}

#[derive(Debug)]
struct PinnedCertVerifier {
    expected_sha256: Option<String>,
    observed_sha256: Arc<Mutex<Option<String>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual_fp = sha256_hex(end_entity.as_ref());
        if let Ok(mut guard) = self.observed_sha256.lock() {
            *guard = Some(actual_fp.clone());
        }
        if let Some(expected) = &self.expected_sha256 {
            if !constant_time_eq(actual_fp.as_bytes(), expected.as_bytes()) {
                return Err(rustls::Error::InvalidCertificate(
                    CertificateError::BadSignature,
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn build_client_config(
    expected_cert_sha256: Option<&str>,
) -> Result<(quinn::ClientConfig, ObservedFingerprint), SecurityError> {
    let normalized = match expected_cert_sha256 {
        Some(fp) => {
            if fp.trim().is_empty() {
                return Err(SecurityError::InvalidFingerprint);
            }
            Some(normalize_fingerprint(fp)?)
        }
        None => None,
    };
    let provider = ring_provider();
    let observed = Arc::new(Mutex::new(None));
    let verifier = Arc::new(PinnedCertVerifier {
        expected_sha256: normalized,
        observed_sha256: Arc::clone(&observed),
        provider: Arc::clone(&provider),
    });

    let mut tls_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| SecurityError::TlsConfig(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls_cfg.alpn_protocols = vec![VELOX_ALPN.to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls_cfg)
        .map_err(|e| SecurityError::TlsConfig(e.to_string()))?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
    client_cfg.transport_config(Arc::new(build_transport_config()));
    Ok((client_cfg, observed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_identity_pairing_code_and_uri_roundtrip() {
        let id = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("gen id");
        assert_eq!(id.cert_sha256.len(), 64);

        let code = generate_pairing_code().expect("gen code");
        assert_eq!(code.len(), 9);
        assert_eq!(code.as_bytes()[4], b'-');

        let payload = PairingPayload {
            host: "[fe80::1%wlan0]".to_owned(),
            port: 47984,
            cert_sha256: id.cert_sha256.clone(),
            pairing_code: code,
        };
        let uri = encode_pairing_uri(&payload).expect("encode uri");
        assert!(uri.starts_with("velox://pair?"));
        let decoded = decode_pairing_uri(&uri).expect("decode uri");
        assert_eq!(payload, decoded);
    }

    #[test]
    fn rejects_invalid_fingerprint_and_bad_uri() {
        assert!(normalize_fingerprint("deadbeef").is_err());
        assert!(matches!(
            build_client_config(Some("")),
            Err(SecurityError::InvalidFingerprint)
        ));
        assert!(matches!(
            build_client_config(Some("   \t\n  ")),
            Err(SecurityError::InvalidFingerprint)
        ));
        assert!(decode_pairing_uri("https://example.com").is_err());
        assert!(decode_pairing_uri("velox://pair?host=1.2.3.4&port=0").is_err());

        let fp = "a".repeat(64);
        // Oversized URI rejected before allocating.
        let huge_uri = format!(
            "velox://pair?host=1.2.3.4&port=47984&fp={fp}&code={}",
            "X".repeat(MAX_PAIRING_URI_BYTES)
        );
        assert!(decode_pairing_uri(&huge_uri).is_err());

        // Duplicate query keys rejected.
        let dup_uri = format!(
            "velox://pair?host=1.2.3.4&host=5.6.7.8&port=47984&fp={fp}&code=ABCD-1234"
        );
        assert!(decode_pairing_uri(&dup_uri).is_err());

        // Signed port (+47984) rejected.
        let signed_port = format!("velox://pair?host=1.2.3.4&port=+47984&fp={fp}&code=ABCD-1234");
        assert!(decode_pairing_uri(&signed_port).is_err());

        // Percent-encoded colons in fp decode and normalize properly.
        let colon_fp = vec!["ab"; 32].join("%3A");
        let encoded_fp_uri =
            format!("velox://pair?host=1.2.3.4&port=47984&fp={colon_fp}&code=ABCD-1234");
        let parsed = decode_pairing_uri(&encoded_fp_uri).expect("percent-encoded fp valid");
        assert_eq!(parsed.cert_sha256, "ab".repeat(32));
    }

    #[test]
    fn load_or_generate_recovers_from_corrupt_identity_and_reloads_valid() {
        let mut dir = std::env::temp_dir();
        let mut nonce = [0u8; 8];
        getrandom::getrandom(&mut nonce).expect("rng");
        let suffix = u64::from_le_bytes(nonce);
        dir.push(format!("velox_sec_test_{suffix:x}"));
        std::fs::create_dir_all(&dir).expect("mkdir");

        std::fs::write(dir.join("host_cert.der"), b"corrupt-cert").expect("write bad cert");
        std::fs::write(dir.join("host_key.der"), b"corrupt-key").expect("write bad key");

        let regenerated = HostIdentity::load_or_generate(&dir).expect("regenerates");
        assert!(build_server_config(&regenerated).is_ok());

        let reloaded = HostIdentity::load_or_generate(&dir).expect("reloads");
        assert_eq!(reloaded.cert_sha256, regenerated.cert_sha256);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_extended_pairing_uri_with_all_base_only_and_malformed_optionals() {
        let fp = "a1b2c3d4".to_owned() + &"f".repeat(56);
        let base_payload = PairingPayload {
            host: "100.64.0.10".to_owned(),
            port: 47984,
            cert_sha256: fp.clone(),
            pairing_code: "ABCD-EFGH".to_owned(),
        };
        let base_uri = encode_pairing_uri(&base_payload).expect("encode base");

        // 1. Base-only URI: all optional fields are None.
        let base_only = parse_extended_pairing_uri(&base_uri).expect("parse base-only");
        assert_eq!(base_only.base, base_payload);
        assert_eq!(base_only.lan_ip, None);
        assert_eq!(base_only.tailscale_ip, None);
        assert_eq!(base_only.public_endpoint, None);
        assert_eq!(base_only.velox_id, None);
        assert_eq!(base_only.user_tag, None);
        assert_eq!(base_only.mac_address, None);

        // 2. Full extended URI with IPv4/IPv6, SocketAddr pub, lowercase vlx id, encoded tag, and MAC.
        let full_uri = format!(
            "{base_uri}&lan=192.168.1.50&ts=%5Bfd7a%3A115c%3Aa1e0%3A%3A1%5D&pub=203.0.113.8%3A51234&id=vlx-a1b2-c3d4&tag=Alice%2312345&mac=aa%3Abb%3Acc%3Add%3Aee%3Aff"
        );
        let full = parse_extended_pairing_uri(&full_uri).expect("parse full");
        assert_eq!(full.base, base_payload);
        assert_eq!(full.lan_ip.as_deref(), Some("192.168.1.50"));
        assert_eq!(full.tailscale_ip.as_deref(), Some("fd7a:115c:a1e0::1"));
        assert_eq!(full.public_endpoint.as_deref(), Some("203.0.113.8:51234"));
        assert_eq!(full.velox_id.as_deref(), Some("VLX-A1B2-C3D4"));
        assert_eq!(full.user_tag.as_deref(), Some("Alice#12345"));
        assert_eq!(full.mac_address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));

        // Dash-separated raw MAC also parses and normalizes.
        let dash_mac =
            parse_extended_pairing_uri(&format!("{base_uri}&mac=02-1a-2B-3c-4D-5e")).expect("dash mac");
        assert_eq!(dash_mac.mac_address.as_deref(), Some("02:1A:2B:3C:4D:5E"));

        // 2b. Extended URI with IPv6 SocketAddr and hostname:port pub endpoint.
        let v6_pub_uri = format!(
            "{base_uri}&pub=%5B2001%3Adb8%3A%3A1%5D%3A47984&ts=100.64.0.10"
        );
        let v6_pub = parse_extended_pairing_uri(&v6_pub_uri).expect("parse ipv6 pub");
        assert_eq!(
            v6_pub.public_endpoint.as_deref(),
            Some("[2001:db8::1]:47984")
        );
        assert_eq!(v6_pub.tailscale_ip.as_deref(), Some("100.64.0.10"));

        let dns_pub_uri = format!("{base_uri}&pub=home.velox.example%3A47984");
        let dns_pub = parse_extended_pairing_uri(&dns_pub_uri).expect("parse host:port pub");
        assert_eq!(
            dns_pub.public_endpoint.as_deref(),
            Some("home.velox.example:47984")
        );

        // 3. Malformed optional fields are discarded cleanly without failing base parsing.
        let bad_opts_uri = format!(
            "{base_uri}&lan=not-an-ip&ts=0.0.0.0&pub=203.0.113.8%3A0&id=VLX-ZZZZ-1234&tag=bad_tag&mac=FF:FF:FF:FF:FF:FF"
        );
        let bad_opts = parse_extended_pairing_uri(&bad_opts_uri).expect("bad optionals ignored");
        assert_eq!(bad_opts.base, base_payload);
        assert_eq!(bad_opts.lan_ip, None);
        assert_eq!(bad_opts.tailscale_ip, None);
        assert_eq!(bad_opts.public_endpoint, None);
        assert_eq!(bad_opts.velox_id, None);
        assert_eq!(bad_opts.user_tag, None);
        assert_eq!(bad_opts.mac_address, None);

        // Broken percent escapes, invalid numeric host, and control chars in optionals also discarded.
        let broken_pct_uri = format!(
            "{base_uri}&lan=%ZZ&ts=224.0.0.1&pub=999.999.999.999%3A47984&id=INVALID&tag=Alice%2312345%0A&mac=01:00:5E:00:00:01"
        );
        let broken_pct =
            parse_extended_pairing_uri(&broken_pct_uri).expect("broken percent optionals ignored");
        assert_eq!(broken_pct.base, base_payload);
        assert_eq!(broken_pct.lan_ip, None);
        assert_eq!(broken_pct.tailscale_ip, None);
        assert_eq!(broken_pct.public_endpoint, None);
        assert_eq!(broken_pct.velox_id, None);
        assert_eq!(broken_pct.user_tag, None);
        assert_eq!(broken_pct.mac_address, None);

        // 4. Invalid base URI still fails via decode_pairing_uri validation.
        assert!(parse_extended_pairing_uri("https://example.com").is_err());
        assert!(
            parse_extended_pairing_uri(&format!("{base_uri}&lan=192.168.1.50&lan=192.168.1.51"))
                .is_err()
        );
    }
}
