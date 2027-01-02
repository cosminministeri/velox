//! Native Windows WinHTTP TLS 1.3 client and persistent cryptographic identity store for
//! Velox v0.19.0 Global Cloud Signaling (`https://velox-signaling.vercel.app`).
//!
//! Security properties:
//! - Strictly `https://` only with `WINHTTP_FLAG_SECURE` (TLS 1.2 / TLS 1.3), redirects disabled
//!   (`WINHTTP_OPTION_REDIRECT_POLICY_NEVER`) so tokens are never leaked cross-origin.
//! - Response body hard-capped at `64 KiB`, timeouts fixed at `6s`.
//! - Sensitive inbox polling credentials (`X-Velox-Id`, `X-Velox-Token`) are sent exclusively in
//!   HTTP request headers — NEVER in URL query parameters.
//! - Persistent `inbox_ecdh.key` and `cloud_owner.token` are stored atomically with
//!   `SYSTEM + Administrators` DACL via `service::write_admin_only_secret_file_atomic` (zero TOCTOU).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use velox_core::cloud_signaling::{
    decrypt_with_inbox_privkey, decrypt_with_shared_secret, derive_inbox_pubkey,
    encrypt_to_inbox_pubkey, encrypt_with_shared_secret, generate_inbox_keypair,
    generate_owner_token, hash_connect_code, normalize_access_code, validate_inbox_pubkey_b64,
    CloudConnectCodePayload, CloudFriendRequestPayload, CloudFriendResponsePayload,
    CloudPunchPayload, InboxKeypair,
};

use crate::service::{
    read_bounded_secret_file, write_admin_only_secret_file_atomic, CLOUD_OWNER_TOKEN_FILENAME,
    INBOX_KEY_FILENAME,
};

/// Hard cap on any HTTPS response body read from the Cloud Signaling server (`64 KiB`).
pub const MAX_CLOUD_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum request body sent to the Cloud Signaling server (`16 KiB`).
const MAX_CLOUD_REQUEST_BYTES: usize = 16 * 1024;
/// Maximum size of persisted key/token files on disk (`4 KiB`).
const MAX_LOCAL_SECRET_FILE_BYTES: usize = 4 * 1024;
/// WinHTTP resolve/connect/send/receive timeout (`6s`).
#[cfg(windows)]
const CLOUD_HTTP_TIMEOUT_MS: i32 = 6_000;
/// Maximum JSON nesting depth accepted from untrusted network responses.
const MAX_JSON_DEPTH: usize = 16;

#[cfg(windows)]
const CLOUD_USER_AGENT: &str = "Velox-Host/0.26.1";

/// Cryptographic HKDF context string for client->host hole-punch envelopes.
pub const CLOUD_PUNCH_CONTEXT: &str = "velox-punch-v1";
/// Cryptographic HKDF context string for host->client hole-punch ack envelopes.
pub const CLOUD_PUNCH_ACK_CONTEXT: &str = "velox-punch-ack-v1";
/// Cryptographic HKDF context string for 8-char temporary access-code envelopes.
pub const CLOUD_CONNECT_CODE_CONTEXT: &str = "velox-connect-code-v1";

// ============================================================================
// Wire Response Types
// ============================================================================

/// Peer summary returned by `/api/v1/search`, `/api/v1/presence`, and `/api/v1/friend-request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPeerSummary {
    pub velox_id: String,
    pub user_tag: String,
    pub display_name: String,
    pub os: String,
    pub online: bool,
    pub inbox_online: bool,
    pub cert_sha256: String,
    pub inbox_pubkey: String,
}

/// Raw encrypted incoming friend request entry from `GET /api/v1/inbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudInboxFriendRequest {
    pub request_id: String,
    pub from_velox_id: String,
    pub from_tag: String,
    pub from_name: String,
    pub from_os: String,
    pub from_cert_sha256: String,
    pub from_inbox_pubkey: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

/// Raw encrypted friend response entry from `GET /api/v1/inbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudInboxFriendResponse {
    pub request_id: String,
    pub accepted: bool,
    pub access: String,
    pub host_velox_id: String,
    pub host_tag: String,
    pub host_name: String,
    pub host_os: String,
    pub host_cert_sha256: String,
    pub host_inbox_pubkey: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

/// Raw encrypted UDP hole-punch / punch-ack entry from `GET /api/v1/inbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudInboxPunch {
    pub punch_id: String,
    pub from_velox_id: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

/// Raw encrypted Remote Wake-on-LAN bridge request from `GET /api/v1/inbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRawWolItem {
    pub wol_id: String,
    pub from_velox_id: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

/// Complete response from `GET /api/v1/inbox`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudInboxPoll {
    pub friend_requests: Vec<CloudInboxFriendRequest>,
    pub friend_responses: Vec<CloudInboxFriendResponse>,
    pub punches: Vec<CloudInboxPunch>,
    pub punch_acks: Vec<CloudInboxPunch>,
    pub wol_requests: Vec<CloudRawWolItem>,
    pub now: u64,
}

/// Server entry returned by `GET /api/v1/connect-code?hash=...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudConnectCodeEntry {
    pub velox_id: String,
    pub user_tag: String,
    pub display_name: String,
    pub os: String,
    pub cert_sha256: String,
    pub inbox_pubkey: String,
    pub encrypted_payload: String,
    pub created_at: u64,
}

// ============================================================================
// Persistent Local Identity (`inbox_ecdh.key` & `cloud_owner.token`)
// ============================================================================

/// Loads the persisted X25519 inbox keypair from `config_dir/inbox_ecdh.key` or atomically
/// generates and saves a fresh one protected by `SYSTEM + Administrators` ACL.
pub fn load_or_create_inbox_keypair(config_dir: &Path) -> Result<InboxKeypair, String> {
    let path = config_dir.join(INBOX_KEY_FILENAME);
    if let Some(raw) = read_bounded_secret_file(&path, MAX_LOCAL_SECRET_FILE_BYTES) {
        if let Ok(kp) = parse_persisted_inbox_keypair(&raw) {
            return Ok(kp);
        }
    }

    let kp = generate_inbox_keypair()?;
    let serialized = serialize_inbox_keypair(&kp);
    write_admin_only_secret_file_atomic(config_dir, INBOX_KEY_FILENAME, &serialized)?;
    Ok(kp)
}

/// Loads the persisted owner authentication token from `config_dir/cloud_owner.token` or
/// atomically generates and saves a fresh 48-hex-char CSPRNG token.
pub fn load_or_create_cloud_owner_token(config_dir: &Path) -> Result<String, String> {
    let path = config_dir.join(CLOUD_OWNER_TOKEN_FILENAME);
    if let Some(raw) = read_bounded_secret_file(&path, MAX_LOCAL_SECRET_FILE_BYTES) {
        let token = raw.trim();
        if is_valid_owner_token(token) {
            return Ok(token.to_owned());
        }
    }

    let token = generate_owner_token()?;
    write_admin_only_secret_file_atomic(config_dir, CLOUD_OWNER_TOKEN_FILENAME, &token)?;
    Ok(token)
}

fn is_valid_owner_token(token: &str) -> bool {
    (32..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn serialize_inbox_keypair(kp: &InboxKeypair) -> String {
    let mut out = String::with_capacity(160);
    out.push('{');
    push_kv_str(&mut out, "private_key_b64", &kp.private_key_b64, true);
    push_kv_str(&mut out, "public_key_b64", &kp.public_key_b64, false);
    out.push('}');
    out
}

fn parse_persisted_inbox_keypair(raw: &str) -> Result<InboxKeypair, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty inbox keypair file".to_owned());
    }
    let priv_b64 = if trimmed.starts_with('{') {
        let fields = parse_root_object(trimmed)?;
        let mut found = None;
        for (k, v) in fields {
            if k == "private_key_b64" {
                if let JsonValue::Str(s) = v {
                    found = Some(s);
                }
            }
        }
        found.ok_or_else(|| "missing private_key_b64".to_owned())?
    } else {
        trimmed.to_owned()
    };

    // Always re-derive public key from private key to guarantee mathematical consistency.
    let pub_b64 = derive_inbox_pubkey(&priv_b64)?;
    let valid_pub = validate_inbox_pubkey_b64(&pub_b64)?;
    Ok(InboxKeypair {
        private_key_b64: priv_b64.trim().to_owned(),
        public_key_b64: valid_pub,
    })
}

// ============================================================================
// Cross-Platform E2E AAD / Context Envelope Helpers
// ============================================================================

/// Generates a 32-char lowercase hex CSPRNG request/punch identifier (`RE_HEX_ID` compliant).
pub fn generate_cloud_id() -> Result<String, String> {
    let tok = generate_owner_token()?;
    Ok(tok.chars().take(32).collect())
}

pub fn friend_request_aad(from_velox_id: &str, target_velox_id: &str, request_id: &str) -> String {
    format!(
        "fr:{}:{}:{}",
        from_velox_id.trim().to_ascii_uppercase(),
        target_velox_id.trim().to_ascii_uppercase(),
        request_id.trim()
    )
}

pub fn friend_response_aad(host_velox_id: &str, from_velox_id: &str, request_id: &str) -> String {
    format!(
        "fresp:{}:{}:{}",
        host_velox_id.trim().to_ascii_uppercase(),
        from_velox_id.trim().to_ascii_uppercase(),
        request_id.trim()
    )
}

pub fn punch_aad(from_velox_id: &str, target_velox_id: &str, punch_id: &str) -> String {
    format!(
        "{}:{}:{}",
        from_velox_id.trim().to_ascii_uppercase(),
        target_velox_id.trim().to_ascii_uppercase(),
        punch_id.trim()
    )
}

pub fn punch_ack_aad(host_velox_id: &str, client_velox_id: &str, punch_id: &str) -> String {
    format!(
        "{}:{}:{}",
        host_velox_id.trim().to_ascii_uppercase(),
        client_velox_id.trim().to_ascii_uppercase(),
        punch_id.trim()
    )
}

pub fn encrypt_friend_request_payload(
    target_inbox_pubkey: &str,
    from_velox_id: &str,
    target_velox_id: &str,
    request_id: &str,
    payload: &CloudFriendRequestPayload,
) -> Result<String, String> {
    let aad = friend_request_aad(from_velox_id, target_velox_id, request_id);
    let json = payload.to_json_string();
    encrypt_to_inbox_pubkey(target_inbox_pubkey, &aad, json.as_bytes())
}

pub fn decrypt_friend_request_payload(
    our_inbox_privkey: &str,
    from_velox_id: &str,
    our_velox_id: &str,
    request_id: &str,
    ciphertext_b64: &str,
) -> Result<CloudFriendRequestPayload, String> {
    let aad = friend_request_aad(from_velox_id, our_velox_id, request_id);
    let plain = decrypt_with_inbox_privkey(our_inbox_privkey, &aad, ciphertext_b64)?;
    let text = String::from_utf8(plain)
        .map_err(|_| "decrypted friend request payload is not valid UTF-8".to_owned())?;
    CloudFriendRequestPayload::from_json_str(&text)
}

pub fn encrypt_friend_response_payload(
    sender_inbox_pubkey: &str,
    host_velox_id: &str,
    from_velox_id: &str,
    request_id: &str,
    payload: &CloudFriendResponsePayload,
) -> Result<String, String> {
    let aad = friend_response_aad(host_velox_id, from_velox_id, request_id);
    let json = payload.to_json_string();
    encrypt_to_inbox_pubkey(sender_inbox_pubkey, &aad, json.as_bytes())
}

pub fn decrypt_friend_response_payload(
    our_inbox_privkey: &str,
    host_velox_id: &str,
    our_velox_id: &str,
    request_id: &str,
    ciphertext_b64: &str,
) -> Result<CloudFriendResponsePayload, String> {
    let aad = friend_response_aad(host_velox_id, our_velox_id, request_id);
    let plain = decrypt_with_inbox_privkey(our_inbox_privkey, &aad, ciphertext_b64)?;
    let text = String::from_utf8(plain)
        .map_err(|_| "decrypted friend response payload is not valid UTF-8".to_owned())?;
    CloudFriendResponsePayload::from_json_str(&text)
}

pub fn encrypt_punch_payload(
    shared_secret: &str,
    from_velox_id: &str,
    target_velox_id: &str,
    punch_id: &str,
    payload: &CloudPunchPayload,
) -> Result<String, String> {
    let aad = punch_aad(from_velox_id, target_velox_id, punch_id);
    let json = payload.to_json_string();
    encrypt_with_shared_secret(shared_secret, CLOUD_PUNCH_CONTEXT, &aad, json.as_bytes())
}

pub fn decrypt_punch_payload(
    shared_secret: &str,
    from_velox_id: &str,
    target_velox_id: &str,
    punch_id: &str,
    ciphertext_b64: &str,
) -> Result<CloudPunchPayload, String> {
    let aad = punch_aad(from_velox_id, target_velox_id, punch_id);
    let plain =
        decrypt_with_shared_secret(shared_secret, CLOUD_PUNCH_CONTEXT, &aad, ciphertext_b64)?;
    let text = String::from_utf8(plain)
        .map_err(|_| "decrypted punch payload is not valid UTF-8".to_owned())?;
    CloudPunchPayload::from_json_str(&text)
}

pub fn encrypt_punch_ack_payload(
    shared_secret: &str,
    host_velox_id: &str,
    client_velox_id: &str,
    punch_id: &str,
    payload: &CloudPunchPayload,
) -> Result<String, String> {
    let aad = punch_ack_aad(host_velox_id, client_velox_id, punch_id);
    let json = payload.to_json_string();
    encrypt_with_shared_secret(shared_secret, CLOUD_PUNCH_ACK_CONTEXT, &aad, json.as_bytes())
}

pub fn encrypt_connect_code_payload(
    pin: &str,
    payload: &CloudConnectCodePayload,
) -> Result<(String, String), String> {
    let normalized = normalize_access_code(pin)
        .ok_or_else(|| "pairing code is not a valid 8-char access code".to_owned())?;
    let code_hash = hash_connect_code(&normalized);
    let json = payload.to_json_string();
    let ct = encrypt_with_shared_secret(
        &normalized,
        CLOUD_CONNECT_CODE_CONTEXT,
        &code_hash,
        json.as_bytes(),
    )?;
    Ok((code_hash, ct))
}

pub fn decrypt_connect_code_payload(
    pin: &str,
    ciphertext_b64: &str,
) -> Result<CloudConnectCodePayload, String> {
    let normalized = normalize_access_code(pin)
        .ok_or_else(|| "codice di accesso non valido (attesi 8 caratteri)".to_owned())?;
    let code_hash = hash_connect_code(&normalized);
    let plain = decrypt_with_shared_secret(
        &normalized,
        CLOUD_CONNECT_CODE_CONTEXT,
        &code_hash,
        ciphertext_b64,
    )?;
    let text = String::from_utf8(plain)
        .map_err(|_| "payload codice di accesso non UTF-8".to_owned())?;
    CloudConnectCodePayload::from_json_str(&text)
}

// ============================================================================
// Global Cloud Signaling HTTP API Client (`/api/v1/*`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub fn cloud_register(
    base_url: &str,
    velox_id: &str,
    user_tag: &str,
    display_name: &str,
    os: &str,
    cert_sha256: &str,
    inbox_pubkey: &str,
    owner_token: &str,
    accepting: bool,
) -> Result<(), String> {
    let mut body = String::with_capacity(512);
    body.push('{');
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "user_tag", user_tag.trim(), true);
    push_kv_str(&mut body, "display_name", display_name.trim(), true);
    push_kv_str(&mut body, "os", &os.trim().to_ascii_lowercase(), true);
    push_kv_str(&mut body, "cert_sha256", &cert_sha256.trim().to_ascii_lowercase(), true);
    push_kv_str(&mut body, "inbox_pubkey", inbox_pubkey.trim(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_bool(&mut body, "accepting", accepting, false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/register", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_unregister(base_url: &str, velox_id: &str, owner_token: &str) -> Result<(), String> {
    let mut body = String::with_capacity(192);
    body.push('{');
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/unregister", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_search(base_url: &str, query: &str) -> Result<Vec<CloudPeerSummary>, String> {
    let trimmed = query.trim();
    if trimmed.len() < 3 {
        return Ok(Vec::new());
    }
    let encoded = percent_encode_query_component(trimmed);
    let path = format!("/api/v1/search?q={encoded}");
    let (status, resp_text) = https_json_request(base_url, "GET", &path, &[], None)?;
    ensure_ok_response(status, &resp_text)?;
    parse_search_response(&resp_text)
}

pub fn cloud_presence(
    base_url: &str,
    velox_id: &str,
    owner_token: &str,
    peer_ids: &[String],
) -> Result<HashMap<String, CloudPeerSummary>, String> {
    if peer_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut body = String::with_capacity(256 + peer_ids.len() * 20);
    body.push('{');
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_json_escaped(&mut body, "peer_ids");
    body.push_str(":[");
    for (idx, id) in peer_ids.iter().take(32).enumerate() {
        if idx > 0 {
            body.push(',');
        }
        push_json_escaped(&mut body, &id.trim().to_ascii_uppercase());
    }
    body.push_str("]}");

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/presence", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)?;
    parse_presence_response(&resp_text)
}

pub fn cloud_send_friend_request(
    base_url: &str,
    request_id: &str,
    from_velox_id: &str,
    owner_token: &str,
    target_tag: &str,
    encrypted_payload: &str,
) -> Result<CloudPeerSummary, String> {
    let mut body = String::with_capacity(encrypted_payload.len() + 256);
    body.push('{');
    push_kv_str(&mut body, "request_id", request_id.trim(), true);
    push_kv_str(&mut body, "from_velox_id", &from_velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_str(&mut body, "target_tag", target_tag.trim(), true);
    push_kv_str(&mut body, "encrypted_payload", encrypted_payload.trim(), false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/friend-request", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)?;
    parse_friend_request_response(&resp_text)
}

#[allow(clippy::too_many_arguments)]
pub fn cloud_send_friend_response(
    base_url: &str,
    request_id: &str,
    velox_id: &str,
    owner_token: &str,
    from_velox_id: &str,
    accepted: bool,
    access: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    let mut body = String::with_capacity(encrypted_payload.len() + 256);
    body.push('{');
    push_kv_str(&mut body, "request_id", request_id.trim(), true);
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_str(&mut body, "from_velox_id", &from_velox_id.trim().to_ascii_uppercase(), true);
    push_kv_bool(&mut body, "accepted", accepted, true);
    push_kv_str(&mut body, "access", access.trim(), true);
    push_kv_str(&mut body, "encrypted_payload", encrypted_payload.trim(), false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/friend-response", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_poll_inbox(
    base_url: &str,
    velox_id: &str,
    owner_token: &str,
) -> Result<CloudInboxPoll, String> {
    let clean_id = velox_id.trim().to_ascii_uppercase();
    let clean_tok = owner_token.trim();
    if clean_id.is_empty()
        || clean_id.chars().any(char::is_control)
        || !is_valid_owner_token(clean_tok)
    {
        return Err("invalid cloud inbox auth credentials".to_owned());
    }
    let headers = [
        format!("X-Velox-Id: {clean_id}\r\n"),
        format!("X-Velox-Token: {clean_tok}\r\n"),
    ];
    let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
    let (status, resp_text) = https_json_request(base_url, "GET", "/api/v1/inbox", &header_refs, None)?;
    ensure_ok_response(status, &resp_text)?;
    parse_inbox_poll_response(&resp_text)
}

pub fn cloud_ack_responses(
    base_url: &str,
    velox_id: &str,
    owner_token: &str,
    response_ids: &[String],
) -> Result<(), String> {
    if response_ids.is_empty() {
        return Ok(());
    }
    let mut body = String::with_capacity(192 + response_ids.len() * 40);
    body.push('{');
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_json_escaped(&mut body, "response_ids");
    body.push_str(":[");
    for (idx, id) in response_ids.iter().enumerate() {
        if idx > 0 {
            body.push(',');
        }
        push_json_escaped(&mut body, id.trim());
    }
    body.push_str("]}");

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/inbox-ack", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_send_punch(
    base_url: &str,
    punch_id: &str,
    from_velox_id: &str,
    owner_token: &str,
    target_velox_id: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    cloud_send_punch_impl(
        base_url,
        "/api/v1/punch",
        punch_id,
        from_velox_id,
        owner_token,
        target_velox_id,
        encrypted_payload,
    )
}

pub fn cloud_send_punch_ack(
    base_url: &str,
    punch_id: &str,
    from_velox_id: &str,
    owner_token: &str,
    target_velox_id: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    cloud_send_punch_impl(
        base_url,
        "/api/v1/punch-ack",
        punch_id,
        from_velox_id,
        owner_token,
        target_velox_id,
        encrypted_payload,
    )
}

/// Dispatches an E2E-encrypted Remote Wake-on-LAN relay request to an online home LAN bridge
/// peer via `POST /api/v1/wol-relay` (zero-knowledge: target MAC stays inside AEAD ciphertext).
pub fn cloud_send_wol_relay(
    base_url: &str,
    from_velox_id: &str,
    owner_token: &str,
    wol_id: &str,
    bridge_velox_id: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    let mut body = String::with_capacity(encrypted_payload.len() + 256);
    body.push('{');
    push_kv_str(&mut body, "from_velox_id", &from_velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_str(&mut body, "wol_id", wol_id.trim(), true);
    push_kv_str(
        &mut body,
        "bridge_velox_id",
        &bridge_velox_id.trim().to_ascii_uppercase(),
        true,
    );
    push_kv_str(&mut body, "encrypted_payload", encrypted_payload.trim(), false);
    body.push('}');

    let (status, resp_text) =
        https_json_request(base_url, "POST", "/api/v1/wol-relay", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

fn cloud_send_punch_impl(
    base_url: &str,
    route: &str,
    punch_id: &str,
    from_velox_id: &str,
    owner_token: &str,
    target_velox_id: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    let mut body = String::with_capacity(encrypted_payload.len() + 256);
    body.push('{');
    push_kv_str(&mut body, "punch_id", punch_id.trim(), true);
    push_kv_str(&mut body, "from_velox_id", &from_velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_str(&mut body, "target_velox_id", &target_velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "encrypted_payload", encrypted_payload.trim(), false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", route, &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_publish_connect_code(
    base_url: &str,
    velox_id: &str,
    owner_token: &str,
    code_hash: &str,
    encrypted_payload: &str,
) -> Result<(), String> {
    let mut body = String::with_capacity(encrypted_payload.len() + 256);
    body.push('{');
    push_kv_str(&mut body, "velox_id", &velox_id.trim().to_ascii_uppercase(), true);
    push_kv_str(&mut body, "owner_token", owner_token.trim(), true);
    push_kv_str(&mut body, "code_hash", &code_hash.trim().to_ascii_lowercase(), true);
    push_kv_str(&mut body, "encrypted_payload", encrypted_payload.trim(), false);
    body.push('}');

    let (status, resp_text) = https_json_request(base_url, "POST", "/api/v1/connect-code", &[], Some(&body))?;
    ensure_ok_response(status, &resp_text)
}

pub fn cloud_lookup_connect_code(
    base_url: &str,
    code_hash: &str,
) -> Result<CloudConnectCodeEntry, String> {
    let clean = code_hash.trim().to_ascii_lowercase();
    if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(crate::i18n::tr("hash codice di accesso non valido").to_owned());
    }
    let path = format!("/api/v1/connect-code?hash={clean}");
    let (status, resp_text) = https_json_request(base_url, "GET", &path, &[], None)?;
    ensure_ok_response(status, &resp_text)?;
    parse_connect_code_response(&resp_text)
}

// ============================================================================
// URL Validation, Percent-Encoding & Native WinHTTP TLS 1.3 Transport
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedHttpsBase {
    host: String,
    port: u16,
    path_prefix: String,
}

fn parse_https_base_url(raw: &str) -> Result<ParsedHttpsBase, String> {
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(crate::i18n::tr("URL Cloud Signaling contiene caratteri non validi").to_owned());
    }
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
        .ok_or_else(|| "URL Cloud Signaling deve iniziare con https://".to_owned())?;
    if rest.is_empty() || rest.contains('?') || rest.contains('#') {
        return Err(crate::i18n::tr("URL Cloud Signaling base non valido").to_owned());
    }

    let (authority, path_prefix) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].trim_end_matches('/').to_owned()),
        None => (rest, String::new()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("authority URL Cloud Signaling non valida".to_owned());
    }

    let (host, port) = if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| "host IPv6 non valido".to_owned())?;
        let host_part = &authority[1..end];
        let after = &authority[end + 1..];
        let port = if after.is_empty() {
            443u16
        } else if let Some(p_str) = after.strip_prefix(':') {
            let p = p_str
                .parse::<u16>()
                .map_err(|_| "porta URL Cloud Signaling non valida".to_owned())?;
            if p == 0 {
                return Err("porta URL Cloud Signaling non valida".to_owned());
            }
            p
        } else {
            return Err("authority IPv6 non valida".to_owned());
        };
        (host_part.to_owned(), port)
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        let p = p_str
            .parse::<u16>()
            .map_err(|_| "porta URL Cloud Signaling non valida".to_owned())?;
        if p == 0 {
            return Err("porta URL Cloud Signaling non valida".to_owned());
        }
        (h.to_owned(), p)
    } else {
        (authority.to_owned(), 443u16)
    };

    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
    {
        return Err("host URL Cloud Signaling non valido".to_owned());
    }

    Ok(ParsedHttpsBase {
        host,
        port,
        path_prefix,
    })
}

/// RFC 3986 percent-encoder for query parameter values (encodes `#`, spaces, non-ASCII, etc.).
pub fn percent_encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn https_json_request(
    base_url: &str,
    method: &str,
    route_and_query: &str,
    extra_headers: &[&str],
    body: Option<&str>,
) -> Result<(u32, String), String> {
    let parsed = parse_https_base_url(base_url)?;
    if let Some(b) = body {
        if b.len() > MAX_CLOUD_REQUEST_BYTES {
            return Err("corpo richiesta Cloud Signaling troppo grande".to_owned());
        }
    }
    let full_path = format!("{}{}", parsed.path_prefix, route_and_query);
    https_json_request_platform(&parsed, method, &full_path, extra_headers, body)
}

#[cfg(windows)]
fn https_json_request_platform(
    parsed: &ParsedHttpsBase,
    method: &str,
    path_and_query: &str,
    extra_headers: &[&str],
    body: Option<&str>,
) -> Result<(u32, String), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    struct WinHttpHandle(*mut core::ffi::c_void);

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let ua_w = encode_wide_null(CLOUD_USER_AGENT);
    let mut raw_session = unsafe {
        WinHttpOpen(
            PCWSTR::from_raw(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if raw_session.is_null() {
        raw_session = unsafe {
            WinHttpOpen(
                PCWSTR::from_raw(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if raw_session.is_null() {
        return Err("WinHttpOpen non riuscito".to_owned());
    }
    let session = WinHttpHandle(raw_session);

    let _ = unsafe {
        WinHttpSetTimeouts(
            session.0,
            CLOUD_HTTP_TIMEOUT_MS,
            CLOUD_HTTP_TIMEOUT_MS,
            CLOUD_HTTP_TIMEOUT_MS,
            CLOUD_HTTP_TIMEOUT_MS,
        )
    };

    let tls12_13 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
    if unsafe {
        WinHttpSetOption(
            Some(session.0.cast_const()),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls12_13.to_ne_bytes()),
        )
    }
    .is_err()
    {
        let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        let _ = unsafe {
            WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12.to_ne_bytes()),
            )
        };
    }

    let host_w = encode_wide_null(&parsed.host);
    let raw_conn = unsafe {
        WinHttpConnect(
            session.0,
            PCWSTR::from_raw(host_w.as_ptr()),
            parsed.port,
            0,
        )
    };
    if raw_conn.is_null() {
        return Err(crate::i18n::tr("connessione Cloud Signaling non riuscita").to_owned());
    }
    let conn = WinHttpHandle(raw_conn);

    let verb_w = encode_wide_null(method);
    let path_w = encode_wide_null(path_and_query);
    let raw_req = unsafe {
        WinHttpOpenRequest(
            conn.0,
            PCWSTR::from_raw(verb_w.as_ptr()),
            PCWSTR::from_raw(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if raw_req.is_null() {
        return Err(crate::i18n::tr("apertura richiesta HTTPS fallita").to_owned());
    }
    let req = WinHttpHandle(raw_req);

    // Strictly disable automatic redirects so auth headers/tokens cannot be leaked cross-origin.
    let no_redirect = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    unsafe {
        WinHttpSetOption(
            Some(req.0.cast_const()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&no_redirect.to_ne_bytes()),
        )
    }
    .map_err(|e| format!("configurazione sicurezza redirect fallita: {e}"))?;

    let add_header = |h: &str| -> Result<(), String> {
        let h_u16: Vec<u16> = h.encode_utf16().collect();
        unsafe {
            WinHttpAddRequestHeaders(
                req.0,
                &h_u16,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        }
        .map_err(|e| format!("header HTTPS fallito: {e}"))
    };

    add_header("Accept: application/json\r\n")?;
    if body.is_some() {
        add_header("Content-Type: application/json; charset=utf-8\r\n")?;
    }
    for header in extra_headers {
        add_header(header)?;
    }

    if let Some(b) = body {
        let bytes = b.as_bytes();
        let len = u32::try_from(bytes.len())
            .map_err(|_| "dimensione body HTTPS non valida".to_owned())?;
        unsafe {
            WinHttpSendRequest(
                req.0,
                None,
                Some(bytes.as_ptr().cast::<core::ffi::c_void>()),
                len,
                len,
                0,
            )
        }
        .map_err(|e| format!("invio richiesta Cloud Signaling fallito: {e}"))?;
    } else {
        unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }
            .map_err(|e| format!("invio richiesta Cloud Signaling fallito: {e}"))?;
    }

    unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
        .map_err(|e| format!("risposta Cloud Signaling non ricevuta: {e}"))?;

    let mut status_code: u32 = 0;
    let mut status_size = std::mem::size_of::<u32>() as u32;
    let mut header_idx: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(std::ptr::from_mut(&mut status_code).cast::<core::ffi::c_void>()),
            &mut status_size,
            &mut header_idx,
        )
    }
    .map_err(|e| format!("lettura status HTTPS fallita: {e}"))?;

    let mut out = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        let mut available: u32 = 0;
        unsafe { WinHttpQueryDataAvailable(req.0, &mut available) }
            .map_err(|e| format!("lettura risposta HTTPS fallita: {e}"))?;
        if available == 0 {
            break;
        }
        let mut remaining = available as usize;
        while remaining > 0 {
            let to_read = remaining.min(chunk.len()) as u32;
            let mut read_now: u32 = 0;
            unsafe {
                WinHttpReadData(
                    req.0,
                    chunk.as_mut_ptr().cast::<core::ffi::c_void>(),
                    to_read,
                    &mut read_now,
                )
            }
            .map_err(|e| format!("WinHttpReadData fallita: {e}"))?;
            if read_now == 0 {
                break;
            }
            let n = read_now as usize;
            if out.len().saturating_add(n) > MAX_CLOUD_RESPONSE_BYTES {
                return Err(crate::i18n::tr("risposta Cloud Signaling supera il limite di 64 KiB").to_owned());
            }
            out.extend_from_slice(&chunk[..n]);
            remaining = remaining.saturating_sub(n);
        }
    }

    let text = String::from_utf8(out)
        .map_err(|_| crate::i18n::tr("risposta Cloud Signaling non UTF-8 valida").to_owned())?;
    Ok((status_code, text))
}

#[cfg(not(windows))]
fn https_json_request_platform(
    _parsed: &ParsedHttpsBase,
    _method: &str,
    _path_and_query: &str,
    _extra_headers: &[&str],
    _body: Option<&str>,
) -> Result<(u32, String), String> {
    Err("WinHTTP Cloud Signaling client is only available on Windows".to_owned())
}

fn ensure_ok_response(status: u32, body: &str) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    if let Ok(fields) = parse_root_object(body) {
        for (k, v) in fields {
            if k == "error" {
                if let JsonValue::Str(code) = v {
                    return Err(format!("HTTP {status}: {code}"));
                }
            }
        }
    }
    Err(format!("HTTP {status}"))
}

// ============================================================================
// Response JSON Parsers
// ============================================================================

fn parse_peer_summary_fields(fields: Vec<(String, JsonValue)>) -> Result<CloudPeerSummary, String> {
    let mut velox_id = None;
    let mut user_tag = String::new();
    let mut display_name = String::new();
    let mut os = String::new();
    let mut online = false;
    let mut inbox_online: Option<bool> = None;
    let mut cert_sha256 = None;
    let mut inbox_pubkey = String::new();

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("velox_id", JsonValue::Str(s)) => velox_id = Some(s),
            ("user_tag", JsonValue::Str(s)) => user_tag = s,
            ("display_name", JsonValue::Str(s)) => display_name = s,
            ("os", JsonValue::Str(s)) => os = s,
            ("online", JsonValue::Bool(b)) => online = b,
            ("inbox_online", JsonValue::Bool(b)) => inbox_online = Some(b),
            ("cert_sha256", JsonValue::Str(s)) => cert_sha256 = Some(s),
            ("inbox_pubkey", JsonValue::Str(s)) => inbox_pubkey = s,
            _ => {}
        }
    }

    Ok(CloudPeerSummary {
        velox_id: velox_id.ok_or_else(|| "missing velox_id in peer summary".to_owned())?,
        user_tag,
        display_name,
        os,
        online,
        inbox_online: inbox_online.unwrap_or(online),
        cert_sha256: cert_sha256.ok_or_else(|| "missing cert_sha256 in peer summary".to_owned())?,
        inbox_pubkey,
    })
}

fn parse_search_response(input: &str) -> Result<Vec<CloudPeerSummary>, String> {
    let fields = parse_root_object(input)?;
    let mut out = Vec::new();
    for (k, v) in fields {
        if k == "results" {
            if let JsonValue::Array(items) = v {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(summary) = parse_peer_summary_fields(obj) {
                            out.push(summary);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn parse_presence_response(input: &str) -> Result<HashMap<String, CloudPeerSummary>, String> {
    let fields = parse_root_object(input)?;
    let mut out = HashMap::new();
    for (k, v) in fields {
        if k == "statuses" {
            if let JsonValue::Object(entries) = v {
                for (peer_id, val) in entries {
                    if let JsonValue::Object(obj) = val {
                        if let Ok(summary) = parse_peer_summary_fields(obj) {
                            out.insert(peer_id.to_ascii_uppercase(), summary);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn parse_friend_request_response(input: &str) -> Result<CloudPeerSummary, String> {
    let fields = parse_root_object(input)?;
    for (k, v) in fields {
        if k == "target" {
            if let JsonValue::Object(obj) = v {
                return parse_peer_summary_fields(obj);
            }
        }
    }
    Err("missing target summary in friend-request response".to_owned())
}

fn parse_inbox_poll_response(input: &str) -> Result<CloudInboxPoll, String> {
    let fields = parse_root_object(input)?;
    let mut poll = CloudInboxPoll::default();

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("now", JsonValue::Int(n)) => poll.now = u64::try_from(n).unwrap_or(0),
            ("friend_requests", JsonValue::Array(items)) => {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(fr) = parse_inbox_friend_request(obj) {
                            poll.friend_requests.push(fr);
                        }
                    }
                }
            }
            ("friend_responses", JsonValue::Array(items)) => {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(resp) = parse_inbox_friend_response(obj) {
                            poll.friend_responses.push(resp);
                        }
                    }
                }
            }
            ("punches", JsonValue::Array(items)) => {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(p) = parse_inbox_punch(obj) {
                            poll.punches.push(p);
                        }
                    }
                }
            }
            ("punch_acks", JsonValue::Array(items)) => {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(p) = parse_inbox_punch(obj) {
                            poll.punch_acks.push(p);
                        }
                    }
                }
            }
            ("wol_requests", JsonValue::Array(items)) => {
                for item in items {
                    if let JsonValue::Object(obj) = item {
                        if let Ok(w) = parse_inbox_wol_request(obj) {
                            poll.wol_requests.push(w);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(poll)
}

fn parse_inbox_friend_request(
    fields: Vec<(String, JsonValue)>,
) -> Result<CloudInboxFriendRequest, String> {
    let mut request_id = None;
    let mut from_velox_id = None;
    let mut from_tag = String::new();
    let mut from_name = String::new();
    let mut from_os = String::new();
    let mut from_cert_sha256 = None;
    let mut from_inbox_pubkey = None;
    let mut encrypted_payload = None;
    let mut created_at = 0u64;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("request_id", JsonValue::Str(s)) => request_id = Some(s),
            ("from_velox_id", JsonValue::Str(s)) => from_velox_id = Some(s),
            ("from_tag", JsonValue::Str(s)) => from_tag = s,
            ("from_name", JsonValue::Str(s)) => from_name = s,
            ("from_os", JsonValue::Str(s)) => from_os = s,
            ("from_cert_sha256", JsonValue::Str(s)) => from_cert_sha256 = Some(s),
            ("from_inbox_pubkey", JsonValue::Str(s)) => from_inbox_pubkey = Some(s),
            ("encrypted_payload", JsonValue::Str(s)) => encrypted_payload = Some(s),
            ("created_at", JsonValue::Int(n)) => created_at = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }

    Ok(CloudInboxFriendRequest {
        request_id: request_id.ok_or_else(|| "missing request_id".to_owned())?,
        from_velox_id: from_velox_id.ok_or_else(|| "missing from_velox_id".to_owned())?,
        from_tag,
        from_name,
        from_os,
        from_cert_sha256: from_cert_sha256.ok_or_else(|| "missing from_cert_sha256".to_owned())?,
        from_inbox_pubkey: from_inbox_pubkey
            .ok_or_else(|| "missing from_inbox_pubkey".to_owned())?,
        encrypted_payload: encrypted_payload
            .ok_or_else(|| "missing encrypted_payload".to_owned())?,
        created_at,
    })
}

fn parse_inbox_friend_response(
    fields: Vec<(String, JsonValue)>,
) -> Result<CloudInboxFriendResponse, String> {
    let mut request_id = None;
    let mut accepted = false;
    let mut access = String::new();
    let mut host_velox_id = None;
    let mut host_tag = String::new();
    let mut host_name = String::new();
    let mut host_os = String::new();
    let mut host_cert_sha256 = None;
    let mut host_inbox_pubkey = String::new();
    let mut encrypted_payload = String::new();
    let mut created_at = 0u64;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("request_id", JsonValue::Str(s)) => request_id = Some(s),
            ("accepted", JsonValue::Bool(b)) => accepted = b,
            ("access", JsonValue::Str(s)) => access = s,
            ("host_velox_id", JsonValue::Str(s)) => host_velox_id = Some(s),
            ("host_tag", JsonValue::Str(s)) => host_tag = s,
            ("host_name", JsonValue::Str(s)) => host_name = s,
            ("host_os", JsonValue::Str(s)) => host_os = s,
            ("host_cert_sha256", JsonValue::Str(s)) => host_cert_sha256 = Some(s),
            ("host_inbox_pubkey", JsonValue::Str(s)) => host_inbox_pubkey = s,
            ("encrypted_payload", JsonValue::Str(s)) => encrypted_payload = s,
            ("created_at", JsonValue::Int(n)) => created_at = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }

    Ok(CloudInboxFriendResponse {
        request_id: request_id.ok_or_else(|| "missing request_id".to_owned())?,
        accepted,
        access,
        host_velox_id: host_velox_id.ok_or_else(|| "missing host_velox_id".to_owned())?,
        host_tag,
        host_name,
        host_os,
        host_cert_sha256: host_cert_sha256.ok_or_else(|| "missing host_cert_sha256".to_owned())?,
        host_inbox_pubkey,
        encrypted_payload,
        created_at,
    })
}

fn parse_inbox_punch(fields: Vec<(String, JsonValue)>) -> Result<CloudInboxPunch, String> {
    let mut punch_id = None;
    let mut from_velox_id = None;
    let mut encrypted_payload = None;
    let mut created_at = 0u64;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("punch_id", JsonValue::Str(s)) => punch_id = Some(s),
            ("from_velox_id", JsonValue::Str(s)) => from_velox_id = Some(s),
            ("encrypted_payload", JsonValue::Str(s)) => encrypted_payload = Some(s),
            ("created_at", JsonValue::Int(n)) => created_at = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }

    Ok(CloudInboxPunch {
        punch_id: punch_id.ok_or_else(|| "missing punch_id".to_owned())?,
        from_velox_id: from_velox_id.ok_or_else(|| "missing from_velox_id".to_owned())?,
        encrypted_payload: encrypted_payload
            .ok_or_else(|| "missing encrypted_payload".to_owned())?,
        created_at,
    })
}

fn parse_inbox_wol_request(fields: Vec<(String, JsonValue)>) -> Result<CloudRawWolItem, String> {
    let mut wol_id = None;
    let mut from_velox_id = None;
    let mut encrypted_payload = None;
    let mut created_at = 0u64;

    for (k, v) in fields {
        match (k.as_str(), v) {
            ("wol_id", JsonValue::Str(s)) => wol_id = Some(s),
            ("from_velox_id", JsonValue::Str(s)) => from_velox_id = Some(s),
            ("encrypted_payload", JsonValue::Str(s)) => encrypted_payload = Some(s),
            ("created_at", JsonValue::Int(n)) => created_at = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }

    Ok(CloudRawWolItem {
        wol_id: wol_id.ok_or_else(|| "missing wol_id".to_owned())?,
        from_velox_id: from_velox_id.ok_or_else(|| "missing from_velox_id".to_owned())?,
        encrypted_payload: encrypted_payload
            .ok_or_else(|| "missing encrypted_payload".to_owned())?,
        created_at,
    })
}

fn parse_connect_code_response(input: &str) -> Result<CloudConnectCodeEntry, String> {
    let fields = parse_root_object(input)?;
    for (k, v) in fields {
        if k == "entry" {
            if let JsonValue::Object(obj) = v {
                let mut velox_id = None;
                let mut user_tag = String::new();
                let mut display_name = String::new();
                let mut os = String::new();
                let mut cert_sha256 = None;
                let mut inbox_pubkey = String::new();
                let mut encrypted_payload = None;
                let mut created_at = 0u64;

                for (ek, ev) in obj {
                    match (ek.as_str(), ev) {
                        ("velox_id", JsonValue::Str(s)) => velox_id = Some(s),
                        ("user_tag", JsonValue::Str(s)) => user_tag = s,
                        ("display_name", JsonValue::Str(s)) => display_name = s,
                        ("os", JsonValue::Str(s)) => os = s,
                        ("cert_sha256", JsonValue::Str(s)) => cert_sha256 = Some(s),
                        ("inbox_pubkey", JsonValue::Str(s)) => inbox_pubkey = s,
                        ("encrypted_payload", JsonValue::Str(s)) => encrypted_payload = Some(s),
                        ("created_at", JsonValue::Int(n)) => {
                            created_at = u64::try_from(n).unwrap_or(0);
                        }
                        _ => {}
                    }
                }

                return Ok(CloudConnectCodeEntry {
                    velox_id: velox_id.ok_or_else(|| "missing velox_id".to_owned())?,
                    user_tag,
                    display_name,
                    os,
                    cert_sha256: cert_sha256.ok_or_else(|| "missing cert_sha256".to_owned())?,
                    inbox_pubkey,
                    encrypted_payload: encrypted_payload
                        .ok_or_else(|| "missing encrypted_payload".to_owned())?,
                    created_at,
                });
            }
        }
    }
    Err(crate::i18n::tr("codice di accesso non trovato o scaduto").to_owned())
}

// ============================================================================
// Internal Zero-Dependency RFC 8259 JSON Serializer & Parser
// ============================================================================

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

fn push_kv_bool(out: &mut String, key: &str, val: bool, comma: bool) {
    push_json_escaped(out, key);
    out.push(':');
    out.push_str(if val { "true" } else { "false" });
    if comma {
        out.push(',');
    }
}

enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float,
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
            None => Err("unexpected end of JSON".to_owned()),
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
                    .ok_or_else(|| "truncated JSON escape".to_owned())?;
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
                                return Err("unpaired UTF-16 high surrogate".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid UTF-16 low surrogate".to_owned());
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid Unicode scalar value".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired UTF-16 low surrogate".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid Unicode scalar value".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported JSON escape sequence".to_owned()),
                }
                continue;
            }
            if b < 0x20 {
                return Err("unescaped control character in JSON string".to_owned());
            }
            let ch = self.input[self.pos..]
                .chars()
                .next()
                .ok_or_else(|| "unexpected end of UTF-8 string".to_owned())?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                is_float = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        let slice = &self.input[start..self.pos];
        if slice.is_empty() || slice == "-" {
            return Err("invalid JSON number".to_owned());
        }
        if is_float {
            let _: f64 = slice.parse().map_err(|_| "invalid JSON float".to_owned())?;
            Ok(JsonValue::Float)
        } else {
            let n: i64 = slice.parse().map_err(|_| "invalid JSON integer".to_owned())?;
            Ok(JsonValue::Int(n))
        }
    }
}

fn parse_root_object(input: &str) -> Result<Vec<(String, JsonValue)>, String> {
    if input.len() > MAX_CLOUD_RESPONSE_BYTES {
        return Err("JSON response exceeds 64 KiB cap".to_owned());
    }
    let mut parser = JsonParser::new(input);
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON root".to_owned());
    }
    match val {
        JsonValue::Object(fields) => Ok(fields),
        _ => Err("JSON root must be an object".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "velox_cloud_sig_test_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn https_base_url_validation_rejects_http_and_invalid_urls() {
        let ok = parse_https_base_url("https://velox-signaling.vercel.app/").expect("valid");
        assert_eq!(ok.host, "velox-signaling.vercel.app");
        assert_eq!(ok.port, 443);
        assert_eq!(ok.path_prefix, "");

        let custom = parse_https_base_url("https://sig.example.com:8443/velox/").expect("custom");
        assert_eq!(custom.host, "sig.example.com");
        assert_eq!(custom.port, 8443);
        assert_eq!(custom.path_prefix, "/velox");

        assert!(parse_https_base_url("http://velox-signaling.vercel.app").is_err());
        assert!(parse_https_base_url("https://user:pass@velox-signaling.vercel.app").is_err());
        assert!(parse_https_base_url("https://velox-signaling.vercel.app?x=1").is_err());
        assert!(parse_https_base_url("https://velox-signaling.vercel.app\r\nEvil: 1").is_err());
    }

    #[test]
    fn percent_encode_escapes_hash_and_spaces_for_user_tag_search() {
        assert_eq!(
            percent_encode_query_component("Alice#12345"),
            "Alice%2312345"
        );
        assert_eq!(
            percent_encode_query_component("Gaming PC & Pro"),
            "Gaming%20PC%20%26%20Pro"
        );
    }

    #[test]
    fn persists_inbox_keypair_and_owner_token_atomically() {
        let dir = temp_test_dir("persist");
        let kp1 = load_or_create_inbox_keypair(&dir).expect("create kp");
        let kp2 = load_or_create_inbox_keypair(&dir).expect("reload kp");
        assert_eq!(kp1, kp2);

        let tok1 = load_or_create_cloud_owner_token(&dir).expect("create token");
        let tok2 = load_or_create_cloud_owner_token(&dir).expect("reload token");
        assert_eq!(tok1, tok2);
        assert_eq!(tok1.len(), 48);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_search_presence_inbox_and_connect_code_responses() {
        let search_json = r#"{"ok":true,"results":[{"velox_id":"VLX-1111-2222","user_tag":"Alice#12345","display_name":"Alice PC","os":"windows","online":true,"cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","inbox_pubkey":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="}]}"#;
        let peers = parse_search_response(search_json).expect("search parse");
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].user_tag, "Alice#12345");
        assert!(peers[0].online);

        let pres_json = r#"{"ok":true,"statuses":{"VLX-1111-2222":{"velox_id":"VLX-1111-2222","user_tag":"Alice#12345","display_name":"Alice PC","os":"windows","online":true,"cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","inbox_pubkey":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="},"VLX-3333-4444":{"velox_id":"VLX-3333-4444","user_tag":"Phone#99999","display_name":"Pixel 9","os":"android","online":false,"inbox_online":true,"cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","inbox_pubkey":"BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB="}},"now":1700000000}"#;
        let pres = parse_presence_response(pres_json).expect("presence parse");
        assert!(pres
            .get("VLX-1111-2222")
            .is_some_and(|p| p.online && p.inbox_online));
        assert!(pres
            .get("VLX-3333-4444")
            .is_some_and(|p| !p.online && p.inbox_online));

        let inbox_json = r#"{"ok":true,"friend_requests":[{"request_id":"abcdef1234567890","from_velox_id":"VLX-AAAA-BBBB","from_tag":"Bob#54321","from_name":"Bob Phone","from_os":"android","from_cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","from_inbox_pubkey":"BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=","encrypted_payload":"c29tZWNpcGhlcnRleHQ=","created_at":1700000001}],"friend_responses":[],"punches":[{"punch_id":"1122334455667788","from_velox_id":"VLX-AAAA-BBBB","encrypted_payload":"cHVuY2h0ZXN0","created_at":1700000002}],"punch_acks":[],"wol_requests":[{"wol_id":"9988776655443322","from_velox_id":"VLX-AAAA-BBBB","encrypted_payload":"d29scmVsYXk=","created_at":1700000004}],"now":1700000003}"#;
        let inbox = parse_inbox_poll_response(inbox_json).expect("inbox parse");
        assert_eq!(inbox.friend_requests.len(), 1);
        assert_eq!(inbox.friend_requests[0].from_tag, "Bob#54321");
        assert_eq!(inbox.punches.len(), 1);
        assert_eq!(inbox.wol_requests.len(), 1);
        assert_eq!(inbox.wol_requests[0].wol_id, "9988776655443322");
        assert_eq!(inbox.wol_requests[0].from_velox_id, "VLX-AAAA-BBBB");
        assert_eq!(inbox.wol_requests[0].encrypted_payload, "d29scmVsYXk=");
        assert_eq!(inbox.wol_requests[0].created_at, 1700000004);
        assert_eq!(inbox.now, 1700000003);

        let code_json = r#"{"ok":true,"entry":{"velox_id":"VLX-1111-2222","user_tag":"Alice#12345","display_name":"Alice PC","os":"windows","cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","inbox_pubkey":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=","encrypted_payload":"ZW5jcnlwdGVk","created_at":1700000005}}"#;
        let entry = parse_connect_code_response(code_json).expect("code parse");
        assert_eq!(entry.velox_id, "VLX-1111-2222");
        assert_eq!(entry.encrypted_payload, "ZW5jcnlwdGVk");
    }

    #[test]
    fn e2e_friend_punch_and_connect_code_envelopes_roundtrip() {
        let host_kp = generate_inbox_keypair().expect("host kp");
        let client_kp = generate_inbox_keypair().expect("client kp");

        let fr = CloudFriendRequestPayload {
            proposed_secret: "ABCD-EFGH-IJKL-MNOP".to_owned(),
            lan_ip: Some("192.168.1.50".to_owned()),
            tailscale_ip: None,
            pub_addr: Some("203.0.113.4:47984".to_owned()),
            port: 47984,
        };
        let ct_fr = encrypt_friend_request_payload(
            &host_kp.public_key_b64,
            "VLX-AAAA-BBBB",
            "VLX-1111-2222",
            "req1234567890abc",
            &fr,
        )
        .expect("encrypt fr");
        let dec_fr = decrypt_friend_request_payload(
            &host_kp.private_key_b64,
            "VLX-AAAA-BBBB",
            "VLX-1111-2222",
            "req1234567890abc",
            &ct_fr,
        )
        .expect("decrypt fr");
        assert_eq!(dec_fr, fr);

        let fresp = CloudFriendResponsePayload {
            granted_secret: "QRST-UVWX-2345-6789".to_owned(),
            lan_ip: Some("192.168.1.10".to_owned()),
            tailscale_ip: Some("100.64.0.2".to_owned()),
            pub_addr: Some("198.51.100.8:47984".to_owned()),
            port: 47984,
            mac: Some("AA:BB:CC:DD:EE:FF".to_owned()),
        };
        let ct_resp = encrypt_friend_response_payload(
            &client_kp.public_key_b64,
            "VLX-1111-2222",
            "VLX-AAAA-BBBB",
            "req1234567890abc",
            &fresp,
        )
        .expect("encrypt fresp");
        let dec_resp = decrypt_friend_response_payload(
            &client_kp.private_key_b64,
            "VLX-1111-2222",
            "VLX-AAAA-BBBB",
            "req1234567890abc",
            &ct_resp,
        )
        .expect("decrypt fresp");
        assert_eq!(dec_resp, fresp);

        let punch = CloudPunchPayload {
            pub_addr: Some("203.0.113.4:55123".to_owned()),
            pub_v6: Some("[2001:db8::42]:47984".to_owned()),
            lan_ip: Some("192.168.1.50".to_owned()),
            tailscale_ip: None,
            port: 47984,
            ts_unix: 1_700_000_000,
            pin: None,
        };
        let ct_p = encrypt_punch_payload(
            "QRST-UVWX-2345-6789",
            "VLX-AAAA-BBBB",
            "VLX-1111-2222",
            "punch1234567890a",
            &punch,
        )
        .expect("encrypt punch");
        let dec_p = decrypt_punch_payload(
            "QRST-UVWX-2345-6789",
            "VLX-AAAA-BBBB",
            "VLX-1111-2222",
            "punch1234567890a",
            &ct_p,
        )
        .expect("decrypt punch");
        assert_eq!(dec_p, punch);

        let cc = CloudConnectCodePayload {
            velox_id: "VLX-1111-2222".to_owned(),
            user_tag: Some("Alice#12345".to_owned()),
            host_name: "Alice PC".to_owned(),
            host_os: "windows".to_owned(),
            cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            lan_ip: Some("192.168.1.10".to_owned()),
            tailscale_ip: None,
            pub_addr: Some("198.51.100.8:47984".to_owned()),
            pub_v6: Some("[2001:db8::10]:47984".to_owned()),
            port: 47984,
            pin: "AB23-CD45".to_owned(),
            mac: Some("AA:BB:CC:DD:EE:FF".to_owned()),
        };
        let (code_hash, ct_cc) = encrypt_connect_code_payload("ab23cd45", &cc).expect("encrypt cc");
        assert_eq!(code_hash, hash_connect_code("AB23-CD45"));
        let dec_cc = decrypt_connect_code_payload("AB23-CD45", &ct_cc).expect("decrypt cc");
        assert_eq!(dec_cc, cc);
    }
}
