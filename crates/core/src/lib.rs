pub mod abr;
pub mod activity;
pub mod audio;
pub mod clipboard_history;
pub mod cloud_signaling;
pub mod drop_store;
pub mod fec;
pub mod file_sync;
pub mod friends;
pub mod i18n;
pub mod mdns;
pub mod nat;
pub mod otp;
pub mod packetizer;
pub mod protocol;
pub mod qr;
pub mod qr_share;
pub mod security;
pub mod settings;
pub mod stats;
pub mod transport;
pub mod velox_drive;
pub mod web_portal;
pub mod wol;

pub use abr::QualityProfile;
pub use activity::{ActivityFeed, ActivityItem, ActivityKind, MAX_ACTIVITY_ITEMS};
pub use audio::{OpusAudioDecoder, OpusAudioEncoder, OpusMonoDecoder, OpusMonoEncoder};
pub use drop_store::{DropEntry, DropStore, DROP_STORE_FILENAME, MAX_DROP_ENTRIES};
pub use otp::extract_otp_code;
pub use protocol::{
    decode_gamepad_datagram, decode_mic_datagram, encode_gamepad_datagram, encode_mic_datagram,
    AetherCallControlAction, AetherCallState, AetherClipboardPayload, AetherCompanionPacket,
    AetherCompanionPayload, AetherContactEntry, AetherDeviceTelemetry, AetherDriveEntry,
    AetherDropKind, AetherDropMessage, AetherFileTransferAction, AetherFileTransferControl,
    AetherKvmAction, AetherKvmControl, AetherKvmEdge, AetherMediaControl,
    AetherMediaPlaybackState, AetherNetworkKind, AetherNotificationAction,
    AetherNotificationBridge, AetherPhoneAction, AetherPhoneAppEntry, AetherPhoneControl,
    AetherPhoneData, AetherPhoneDataPayload, AetherPhotoItem, AetherRemoteCaptureMode,
    AetherRemoteInputControl, AetherRemoteInputMode, AetherRezumeHandoff, AetherRezumeKind,
    AetherRingerMode, AetherSmsMessage, AetherSmsThread, ChromaMode, CodecId, CursorShapeData,
    GamepadState, AETHER_COMPANION_V3_SCHEMA_VERSION, AETHER_CONTROL_SCHEMA_VERSION,
    GAMEPAD_DATAGRAM_LEN, GAMEPAD_DATAGRAM_MAGIC,
    MAX_AETHER_APP_NAME_BYTES, MAX_AETHER_ARTIST_BYTES, MAX_AETHER_CALLER_LABEL_BYTES,
    MAX_AETHER_CLIPBOARD_UTF8_BYTES, MAX_AETHER_CONTACTS_LIMIT, MAX_AETHER_CONTACTS_QUERY_BYTES,
    MAX_AETHER_CONTACT_NAME_BYTES, MAX_AETHER_DROP_FILE_NAME_BYTES, MAX_AETHER_DROP_TEXT_BYTES,
    MAX_AETHER_ID_BYTES, MAX_AETHER_KVM_MONITORS, MAX_AETHER_MIME_BYTES,
    MAX_AETHER_NETWORK_LABEL_BYTES, MAX_AETHER_NOTIFICATION_BODY_BYTES,
    MAX_AETHER_PACKAGE_NAME_BYTES, MAX_AETHER_PHONE_DETAIL_BYTES, MAX_AETHER_PHONE_NUMBER_BYTES,
    MAX_AETHER_PHOTO_ALBUM_BYTES, MAX_AETHER_PHOTO_FILE_NAME_BYTES,
    MAX_AETHER_PHOTO_FULL_CHUNK_BYTES, MAX_AETHER_PHOTO_FULL_TOTAL_BYTES,
    MAX_AETHER_PHOTO_LIST_ITEMS, MAX_AETHER_PHOTO_LIST_TOTAL_THUMB_BYTES,
    MAX_AETHER_PHOTO_THUMB_BYTES, MAX_AETHER_REPLY_TEXT_BYTES, MAX_AETHER_REZUME_PAYLOAD_BYTES,
    MAX_AETHER_ROOT_NAME_BYTES, MAX_AETHER_SEND_SMS_ADDRESS_BYTES, MAX_AETHER_SMS_ADDRESS_BYTES,
    MAX_AETHER_SMS_BODY_BYTES, MAX_AETHER_SMS_MESSAGES_PER_THREAD, MAX_AETHER_SMS_SNIPPET_BYTES,
    MAX_AETHER_SMS_THREADS, MAX_AETHER_TITLE_BYTES, MAX_APP_ICON_PNG_BYTES,
    MAX_CONTROL_MESSAGE_BYTES, MAX_CURSOR_RGBA_BYTES, MAX_CURSOR_SHAPE_DIM,
    MAX_DRIVE_MANIFEST_ENTRIES, MAX_DRIVE_REL_PATH_BYTES, MAX_GAMEPAD_CONTROLLERS,
    MAX_MIC_DATAGRAM_LEN, MAX_MIC_OPUS_BYTES, MAX_PHONE_APPS_LIST,
    MAX_PREAUTH_CONTROL_MESSAGE_BYTES, MAX_WEBCAM_JPEG_BYTES, MIC_DATAGRAM_HEADER_LEN,
    MIC_DATAGRAM_MAGIC,
};
pub use qr_share::{
    QrShareCancelHandle, QrShareError, QrSharePayload, QrShareSession,
    DEFAULT_QR_SHARE_MAX_DOWNLOADS, DEFAULT_QR_SHARE_TTL_SECS, MAX_QR_SHARE_HTTP_REQUEST_BYTES,
    MAX_QR_SHARE_TEXT_BYTES, QR_SHARE_MAX_CONCURRENT_CONNS, QR_SHARE_READ_TIMEOUT_SECS,
};
pub use web_portal::{
    WebPortalCancelHandle, WebPortalError, WebPortalHostBridge, WebPortalHostStatus,
    WebPortalSession, DEFAULT_WEB_PORTAL_MAX_SESSIONS, MAX_WEB_PORTAL_HTTP_HEADER_BYTES,
    MAX_WEB_PORTAL_JSON_BODY_BYTES, MAX_WEB_PORTAL_UPLOAD_BYTES, MAX_WEB_PORTAL_WS_FRAME_BYTES,
    WEB_PORTAL_MAX_CONCURRENT_CONNS, WEB_PORTAL_MAX_CONCURRENT_WS, WEB_PORTAL_MAX_PAIR_FAILURES, WEB_PORTAL_MAX_SCREEN_FPS,
    WEB_PORTAL_PAIR_LOCKOUT_SECS, WEB_PORTAL_PAIR_WINDOW_SECS, WEB_PORTAL_READ_TIMEOUT_SECS,
};
pub use settings::{
    sanitize_muted_notification_app, AppSettings, ShareDisplayMode, UiAccentColor, UiStyleMode,
    UiThemeMode, DEFAULT_KVM_ARRIVAL_GUARD_MS, DEFAULT_KVM_EDGE_RESISTANCE_MS,
    MAX_KVM_ARRIVAL_GUARD_MS, MAX_KVM_EDGE_RESISTANCE_MS, MAX_MUTED_NOTIFICATION_APPS,
    MAX_MUTED_NOTIFICATION_APP_BYTES,
};
pub use velox_drive::{
    compute_drive_sync_plan, scan_drive_directory, validate_drive_rel_path, DriveSyncPlan,
    MAX_DRIVE_SCAN_DEPTH, MAX_DRIVE_SINGLE_FILE_BYTES, MAX_DRIVE_TOTAL_BYTES,
};
pub use transport::{
    bind_dual_stack_udp, derive_relay_session_token, resolve_canonical_relay_token, AccessLevel,
    ConnectedClientInfo, QuicClientHandle, RelayUdpBridge, RELAY_HEADER_LEN, RELAY_MAGIC,
    RELAY_MAX_PACKET_BYTES, RELAY_MAX_PAYLOAD_BYTES, RELAY_TOKEN_LEN,
};
pub use wol::{compute_ipv4_subnet_broadcast, send_wake_on_lan_on_interfaces, WolLanInterface};

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL_VERSION: u16 = 1;
pub const VIDEO_HEADER_LEN: usize = 16;
pub const MAX_DATAGRAM_PAYLOAD: usize = 1120;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FRAGMENTS: u16 = MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) as u16;
pub const DEFAULT_PORT: u16 = 47984;

const _: () = assert!(MAX_DATAGRAM_PAYLOAD <= u16::MAX as usize);
const _: () = assert!(MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) <= u16::MAX as usize);
