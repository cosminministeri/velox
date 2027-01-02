use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

use crate::friends::{derive_velox_id, parse_user_tag, FriendAccess};
use crate::{MAX_DATAGRAM_PAYLOAD, MAX_FRAGMENTS, VIDEO_HEADER_LEN};

const MEDIA_KIND_MASK: u8 = 0x0F;
const FLAG_KEYFRAME: u8 = 0x10;
const FLAG_END_OF_FRAME: u8 = 0x20;
const RESERVED_FLAGS_MASK: u8 = 0xC0;

/// Maximum serialized byte size for an authenticated control stream frame (`768 KiB`),
/// accommodating bounded `PhoneDataV2` photo thumbnail pages (`<= 512 KiB` thumbs) and SMS threads.
pub const MAX_CONTROL_MESSAGE_BYTES: usize = 768 * 1024;
/// Maximum serialized byte size for pre-authentication handshake frames (`Hello` / `FriendRequest`).
pub const MAX_PREAUTH_CONTROL_MESSAGE_BYTES: usize = 128 * 1024;
pub const MAX_CLIENT_NAME_BYTES: usize = 128;
pub const MAX_DISCONNECT_REASON_BYTES: usize = 256;
pub const MAX_TEXT_INPUT_BYTES: usize = 4096;
pub const MAX_CLIPBOARD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CLIPBOARD_FILES: usize = 256;
pub const MAX_CLIPBOARD_MESSAGE_BYTES: usize = MAX_CLIPBOARD_IMAGE_BYTES + 65_536;
pub const MAX_CLIPBOARD_IMAGE_DIMENSION: u32 = 16_384;
pub const MAX_CLIPBOARD_FILE_NAME_BYTES: usize = 255;
pub const MAX_PAIRING_FIELD_BYTES: usize = 256;
pub const MAX_OPEN_URL_BYTES: usize = 2048;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
pub const MAX_VIDEO_DIMENSION: u16 = 16_384;
pub const MAX_VIDEO_FPS: u8 = 240;
pub const MAX_DISPLAYS: usize = 16;
pub const MAX_DISPLAY_NAME_BYTES: usize = 128;

/// Maximum width/height in pixels for a transmitted remote cursor RGBA bitmap (`64x64`).
pub const MAX_CURSOR_SHAPE_DIM: u16 = 64;
/// Maximum raw RGBA byte payload for a cursor shape (`64 * 64 * 4 = 16_384` bytes).
pub const MAX_CURSOR_RGBA_BYTES: usize =
    (MAX_CURSOR_SHAPE_DIM as usize) * (MAX_CURSOR_SHAPE_DIM as usize) * 4;
/// Exclusive upper bound for co-op `LaserPing::color_idx` (`0..8`).
pub const MAX_LASER_COLOR_IDX: u8 = 8;

/// Schema version for typed Aether v2 control channel payloads (`ControlMessage` tags `25..=35`).
pub const AETHER_CONTROL_SCHEMA_VERSION: u8 = 1;
/// Maximum byte length for Aether v2 identifiers (`entry_id`, `transfer_id`, `handoff_id`,
/// `notification_id`, `source_device`, `message_id`, `sender_device`, `target_device`).
pub const MAX_AETHER_ID_BYTES: usize = 64;
/// Maximum byte length for `AetherClipboardPayload::mime`.
pub const MAX_AETHER_MIME_BYTES: usize = 64;
/// Maximum byte length for inline UTF-8 content inside `AetherClipboardPayload`.
pub const MAX_AETHER_CLIPBOARD_UTF8_BYTES: usize = 64 * 1024;
/// Maximum byte length for `AetherFileTransferControl::root_name`.
pub const MAX_AETHER_ROOT_NAME_BYTES: usize = 255;
/// Maximum byte length for Aether v2 titles (media, ReZume, notifications).
pub const MAX_AETHER_TITLE_BYTES: usize = 160;
/// Maximum byte length for `AetherMediaPlaybackState::artist`.
pub const MAX_AETHER_ARTIST_BYTES: usize = 120;
/// Maximum byte length for `AetherNotificationBridge::app_name`.
pub const MAX_AETHER_APP_NAME_BYTES: usize = 80;
/// Maximum byte length for `AetherNotificationBridge::package_name`.
pub const MAX_AETHER_PACKAGE_NAME_BYTES: usize = 128;
/// Maximum byte length for `AetherNotificationBridge::body`.
pub const MAX_AETHER_NOTIFICATION_BODY_BYTES: usize = 1024;
/// Maximum byte length for `AetherNotificationBridge::reply_text`.
pub const MAX_AETHER_REPLY_TEXT_BYTES: usize = 512;
/// Maximum byte length for `AetherRezumeHandoff::payload`.
pub const MAX_AETHER_REZUME_PAYLOAD_BYTES: usize = 2048;
/// Maximum byte length for `AetherDropMessage::text` (`16 KiB`).
pub const MAX_AETHER_DROP_TEXT_BYTES: usize = 16 * 1024;
/// Maximum byte length for `AetherDropMessage::file_name`.
pub const MAX_AETHER_DROP_FILE_NAME_BYTES: usize = 255;
/// Maximum byte length for `AetherPhoneAction::StateReport::caller_label`.
pub const MAX_AETHER_CALLER_LABEL_BYTES: usize = 96;
/// Maximum byte length for `AetherPhoneAction::StateReport::network_label`.
pub const MAX_AETHER_NETWORK_LABEL_BYTES: usize = 32;
/// Maximum number of displays advertised/targeted by `AetherKvmControl`.
pub const MAX_AETHER_KVM_MONITORS: u8 = 16;
/// Maximum byte length for `AetherSmsMessage::address` and `AetherSmsThread::address`.
pub const MAX_AETHER_SMS_ADDRESS_BYTES: usize = 64;
/// Maximum byte length for `AetherPhoneDataPayload::SendSms::address`.
pub const MAX_AETHER_SEND_SMS_ADDRESS_BYTES: usize = 48;
/// Maximum byte length for `AetherSmsMessage::contact_name`, `AetherSmsThread::contact_name`,
/// and `AetherContactEntry::display_name`.
pub const MAX_AETHER_CONTACT_NAME_BYTES: usize = 96;
/// Maximum byte length for `AetherSmsMessage::body` and `AetherPhoneDataPayload::SendSms::body`.
pub const MAX_AETHER_SMS_BODY_BYTES: usize = 1024;
/// Maximum byte length for `AetherSmsThread::snippet`.
pub const MAX_AETHER_SMS_SNIPPET_BYTES: usize = 256;
/// Maximum number of SMS threads returned in `AetherPhoneDataPayload::SmsThreadsResponse`.
pub const MAX_AETHER_SMS_THREADS: usize = 20;
/// Maximum number of SMS messages per thread in `AetherSmsThread`.
pub const MAX_AETHER_SMS_MESSAGES_PER_THREAD: usize = 20;
/// Maximum byte length for `SendSmsResult::detail` and `RemotePhotoStatus::detail`.
pub const MAX_AETHER_PHONE_DETAIL_BYTES: usize = 160;
/// Maximum byte length for `AetherPhotoItem::file_name` and `PhotoFullChunk::file_name`.
pub const MAX_AETHER_PHOTO_FILE_NAME_BYTES: usize = 255;
/// Maximum byte length for `AetherPhotoItem::album` and `RequestPhotoList::album`.
pub const MAX_AETHER_PHOTO_ALBUM_BYTES: usize = 64;
/// Maximum JPEG thumbnail size per item in `AetherPhotoItem::thumb_jpeg` (`32 KiB`).
pub const MAX_AETHER_PHOTO_THUMB_BYTES: usize = 32 * 1024;
/// Maximum number of photo items in `AetherPhoneDataPayload::PhotoListResponse`.
pub const MAX_AETHER_PHOTO_LIST_ITEMS: usize = 24;
/// Maximum aggregate thumbnail bytes across all items in a single `PhotoListResponse` (`512 KiB`).
pub const MAX_AETHER_PHOTO_LIST_TOTAL_THUMB_BYTES: usize = 512 * 1024;
/// Maximum chunk payload size in `AetherPhoneDataPayload::PhotoFullChunk::data` (`64 KiB`).
pub const MAX_AETHER_PHOTO_FULL_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum total full-resolution photo size transferred via `PhotoFullChunk` (`25 MiB`).
pub const MAX_AETHER_PHOTO_FULL_TOTAL_BYTES: u64 = 25 * 1024 * 1024;
/// Maximum byte length for `AetherPhoneDataPayload::RequestContacts::query`.
pub const MAX_AETHER_CONTACTS_QUERY_BYTES: usize = 64;
/// Maximum number of contacts requested or returned in `ContactsResponse`.
pub const MAX_AETHER_CONTACTS_LIMIT: usize = 50;
/// Maximum byte length for `AetherContactEntry::phone_number` and `DialPhone::phone_number`.
pub const MAX_AETHER_PHONE_NUMBER_BYTES: usize = 48;

/// Schema version for `ControlMessage::CompanionV3` (`tag 37`) payloads.
pub const AETHER_COMPANION_V3_SCHEMA_VERSION: u8 = 1;
/// Maximum PNG payload size for `AetherCompanionPayload::AppIconReport` (`24 KiB`).
pub const MAX_APP_ICON_PNG_BYTES: usize = 24 * 1024;
/// Maximum JPEG frame size for `AetherCompanionPayload::WebcamJpegFrame` (`384 KiB`).
pub const MAX_WEBCAM_JPEG_BYTES: usize = 384 * 1024;
/// Maximum number of launchable Android apps in `AetherCompanionPayload::PhoneAppsReport`.
pub const MAX_PHONE_APPS_LIST: usize = 250;
/// Maximum number of entries in `AetherCompanionPayload::DriveManifestReport`.
pub const MAX_DRIVE_MANIFEST_ENTRIES: usize = 500;
/// Maximum UTF-8 byte length of a relative path in `VeloxDrive` (`AetherDriveEntry::rel_path`).
pub const MAX_DRIVE_REL_PATH_BYTES: usize = 240;

const _: () = assert!(MAX_PREAUTH_CONTROL_MESSAGE_BYTES <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(MAX_APP_ICON_PNG_BYTES + 4096 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(MAX_WEBCAM_JPEG_BYTES + 4096 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(
    MAX_DRIVE_MANIFEST_ENTRIES * (MAX_DRIVE_REL_PATH_BYTES + 128) <= MAX_CONTROL_MESSAGE_BYTES
);
const _: () = assert!(MAX_CONTROL_MESSAGE_BYTES >= 20_480);
const _: () = assert!(MAX_AETHER_CLIPBOARD_UTF8_BYTES + 4096 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(MAX_AETHER_DROP_TEXT_BYTES + 4096 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(MAX_AETHER_KVM_MONITORS as usize <= MAX_DISPLAYS);
const _: () =
    assert!(MAX_AETHER_PHOTO_LIST_TOTAL_THUMB_BYTES + 32 * 1024 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(MAX_AETHER_PHOTO_FULL_CHUNK_BYTES + 4096 <= MAX_CONTROL_MESSAGE_BYTES);
const _: () = assert!(
    MAX_AETHER_SMS_THREADS
        * (512 + MAX_AETHER_SMS_MESSAGES_PER_THREAD * (MAX_AETHER_SMS_BODY_BYTES + 256))
        <= MAX_CONTROL_MESSAGE_BYTES
);

/// Native host cursor bitmap (`RGBA8` premultiplied/straight) and hotspot metadata transmitted
/// from Host to Client (`ControlMessage::CursorShape`, wire tag `23`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorShapeData {
    pub visible: bool,
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    pub shape_hash: u64,
    pub rgba: Vec<u8>,
}

impl CursorShapeData {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if !self.visible && self.width == 0 && self.height == 0 {
            if self.hotspot_x != 0 || self.hotspot_y != 0 || !self.rgba.is_empty() {
                return Err(ProtocolError::InvalidField(
                    "hidden 0x0 cursor_shape must have zero hotspot and empty rgba",
                ));
            }
            return Ok(());
        }
        if self.width == 0
            || self.width > MAX_CURSOR_SHAPE_DIM
            || self.height == 0
            || self.height > MAX_CURSOR_SHAPE_DIM
        {
            return Err(ProtocolError::InvalidField(
                "cursor_shape width/height must be 1..=64",
            ));
        }
        if self.hotspot_x >= self.width || self.hotspot_y >= self.height {
            return Err(ProtocolError::InvalidField(
                "cursor_shape hotspot must be strictly inside width/height",
            ));
        }
        let expected_bytes = usize::from(self.width) * usize::from(self.height) * 4;
        if expected_bytes > MAX_CURSOR_RGBA_BYTES || self.rgba.len() != expected_bytes {
            return Err(ProtocolError::InvalidField(
                "cursor_shape rgba length must equal width * height * 4",
            ));
        }
        Ok(())
    }
}

/// TwinDesk `tdv2`-style zero-HoL mouse move QUIC datagram magic byte (`'I'`).
pub const INPUT_DATAGRAM_MAGIC: u8 = 0x49;
/// Fixed wire length of a mouse move QUIC datagram (`[0x49, seq: u64 BE, x_norm: u16 BE, y_norm: u16 BE]`).
pub const INPUT_DATAGRAM_LEN: usize = 13;

/// Ultra-low-latency gamepad state QUIC datagram magic byte (`'G'`).
pub const GAMEPAD_DATAGRAM_MAGIC: u8 = 0x47;
/// Fixed wire length of a gamepad QUIC datagram
/// (`[0x47, idx, buttons_be(2), lt, rt, lx_be(2), ly_be(2), rx_be(2), ry_be(2)]`).
pub const GAMEPAD_DATAGRAM_LEN: usize = 14;
/// Maximum simultaneous XInput-compatible virtual controllers (`0..4`).
pub const MAX_GAMEPAD_CONTROLLERS: u8 = 4;

/// Bidirectional client-to-host microphone Opus QUIC datagram magic byte (`'M'`).
pub const MIC_DATAGRAM_MAGIC: u8 = 0x4D;
/// Fixed 3-byte header for microphone datagrams (`[0x4D, seq_be(2)]`).
pub const MIC_DATAGRAM_HEADER_LEN: usize = 3;
/// Maximum Opus payload length per 48 kHz mono microphone datagram.
pub const MAX_MIC_OPUS_BYTES: usize = 1024;
/// Maximum total wire length of a microphone datagram (`3 + 1024 = 1027` bytes).
pub const MAX_MIC_DATAGRAM_LEN: usize = MIC_DATAGRAM_HEADER_LEN + MAX_MIC_OPUS_BYTES;

/// XInput-compatible gamepad state transmitted over zero-HoL QUIC datagrams (`0x47`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadState {
    pub controller_idx: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

impl GamepadState {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.controller_idx >= MAX_GAMEPAD_CONTROLLERS {
            return Err(ProtocolError::InvalidField(
                "gamepad controller_idx must be < 4",
            ));
        }
        Ok(())
    }
}

/// Encodes a validated [`GamepadState`] into a fixed 14-byte big-endian QUIC datagram.
pub fn encode_gamepad_datagram(
    state: GamepadState,
) -> Result<[u8; GAMEPAD_DATAGRAM_LEN], ProtocolError> {
    state.validate()?;
    let mut buf = [0u8; GAMEPAD_DATAGRAM_LEN];
    buf[0] = GAMEPAD_DATAGRAM_MAGIC;
    buf[1] = state.controller_idx;
    buf[2..4].copy_from_slice(&state.buttons.to_be_bytes());
    buf[4] = state.left_trigger;
    buf[5] = state.right_trigger;
    buf[6..8].copy_from_slice(&state.thumb_lx.to_be_bytes());
    buf[8..10].copy_from_slice(&state.thumb_ly.to_be_bytes());
    buf[10..12].copy_from_slice(&state.thumb_rx.to_be_bytes());
    buf[12..14].copy_from_slice(&state.thumb_ry.to_be_bytes());
    Ok(buf)
}

/// Decodes a fixed 14-byte gamepad QUIC datagram (`0x47`), validating `controller_idx < 4`.
pub fn decode_gamepad_datagram(bytes: &[u8]) -> Option<GamepadState> {
    if bytes.len() != GAMEPAD_DATAGRAM_LEN
        || bytes[0] != GAMEPAD_DATAGRAM_MAGIC
        || bytes[1] >= MAX_GAMEPAD_CONTROLLERS
    {
        return None;
    }
    Some(GamepadState {
        controller_idx: bytes[1],
        buttons: u16::from_be_bytes([bytes[2], bytes[3]]),
        left_trigger: bytes[4],
        right_trigger: bytes[5],
        thumb_lx: i16::from_be_bytes([bytes[6], bytes[7]]),
        thumb_ly: i16::from_be_bytes([bytes[8], bytes[9]]),
        thumb_rx: i16::from_be_bytes([bytes[10], bytes[11]]),
        thumb_ry: i16::from_be_bytes([bytes[12], bytes[13]]),
    })
}

/// Encodes a 48 kHz mono Opus microphone frame into a QUIC datagram (`[0x4D, seq_be(2), opus...]`).
pub fn encode_mic_datagram(seq: u16, opus: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    if opus.is_empty() {
        return Err(ProtocolError::InvalidField(
            "mic opus payload must not be empty",
        ));
    }
    if opus.len() > MAX_MIC_OPUS_BYTES {
        return Err(ProtocolError::MessageTooLarge {
            actual: opus.len(),
            max: MAX_MIC_OPUS_BYTES,
        });
    }
    let mut buf = Vec::with_capacity(MIC_DATAGRAM_HEADER_LEN + opus.len());
    buf.push(MIC_DATAGRAM_MAGIC);
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(opus);
    Ok(buf)
}

/// Decodes a microphone QUIC datagram (`0x4D`) into `(seq, opus_payload)`.
pub fn decode_mic_datagram(buf: &[u8]) -> Option<(u16, &[u8])> {
    if buf.len() <= MIC_DATAGRAM_HEADER_LEN
        || buf.len() > MAX_MIC_DATAGRAM_LEN
        || buf[0] != MIC_DATAGRAM_MAGIC
    {
        return None;
    }
    let seq = u16::from_be_bytes([buf[1], buf[2]]);
    Some((seq, &buf[MIC_DATAGRAM_HEADER_LEN..]))
}

/// Encodes an absolute normalized mouse move into a fixed 13-byte QUIC datagram.
pub fn encode_mouse_move_datagram(
    seq: u64,
    x_norm: u16,
    y_norm: u16,
) -> [u8; INPUT_DATAGRAM_LEN] {
    let mut buf = [0u8; INPUT_DATAGRAM_LEN];
    buf[0] = INPUT_DATAGRAM_MAGIC;
    buf[1..9].copy_from_slice(&seq.to_be_bytes());
    buf[9..11].copy_from_slice(&x_norm.to_be_bytes());
    buf[11..13].copy_from_slice(&y_norm.to_be_bytes());
    buf
}

/// Decodes a fixed 13-byte `tdv2`-style mouse move QUIC datagram into `(seq, x_norm, y_norm)`.
pub fn decode_mouse_move_datagram(bytes: &[u8]) -> Option<(u64, u16, u16)> {
    if bytes.len() != INPUT_DATAGRAM_LEN || bytes[0] != INPUT_DATAGRAM_MAGIC {
        return None;
    }
    let seq = u64::from_be_bytes([
        bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8],
    ]);
    let x_norm = u16::from_be_bytes([bytes[9], bytes[10]]);
    let y_norm = u16::from_be_bytes([bytes[11], bytes[12]]);
    Some((seq, x_norm, y_norm))
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("buffer too short: expected at least {expected} bytes, got {actual}")]
    BufferTooShort { expected: usize, actual: usize },
    #[error("reserved flag bits set: 0x{0:02x}")]
    ReservedFlagsSet(u8),
    #[error("invalid media kind value: {0}")]
    InvalidMediaKind(u8),
    #[error("invalid codec id value: {0}")]
    InvalidCodecId(u8),
    #[error("incompatible media {media:?}, codec {codec:?}, keyframe={is_keyframe}")]
    IncompatibleMediaCodec {
        media: MediaKind,
        codec: CodecId,
        is_keyframe: bool,
    },
    #[error("invalid fragment range: frag_idx={frag_idx}, frag_count={frag_count} (max {MAX_FRAGMENTS})")]
    InvalidFragmentRange { frag_idx: u16, frag_count: u16 },
    #[error("inconsistent end-of-frame flag: expected {expected}, got {actual}")]
    InvalidEndOfFrameFlag { expected: bool, actual: bool },
    #[error("invalid payload length: {0} (must be 1..={MAX_DATAGRAM_PAYLOAD})")]
    InvalidPayloadLen(u16),
    #[error("control message serialization error: {0}")]
    Codec(String),
    #[error("message too large: {actual} bytes exceeds cap of {max} bytes")]
    MessageTooLarge { actual: usize, max: usize },
    #[error("invalid control or input field: {0}")]
    InvalidField(&'static str),
    #[error("unexpected {0} trailing byte(s) after control message")]
    TrailingBytes(usize),
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Video = 1,
    Audio = 2,
}

impl TryFrom<u8> for MediaKind {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Video),
            2 => Ok(Self::Audio),
            other => Err(ProtocolError::InvalidMediaKind(other)),
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CodecId {
    H264 = 1,
    Hevc = 2,
    Opus = 3,
    Av1 = 4,
}

impl CodecId {
    pub const fn is_video(self) -> bool {
        matches!(self, Self::H264 | Self::Hevc | Self::Av1)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Opus => "opus",
            Self::Av1 => "av1",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "h264" | "h.264" | "avc" => Some(Self::H264),
            "hevc" | "h265" | "h.265" => Some(Self::Hevc),
            "opus" => Some(Self::Opus),
            "av1" | "av01" => Some(Self::Av1),
            _ => None,
        }
    }
}

impl std::fmt::Display for CodecId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::H264 => f.write_str("H.264"),
            Self::Hevc => f.write_str("HEVC"),
            Self::Opus => f.write_str("Opus"),
            Self::Av1 => f.write_str("AV1"),
        }
    }
}

impl TryFrom<u8> for CodecId {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::H264),
            2 => Ok(Self::Hevc),
            3 => Ok(Self::Opus),
            4 => Ok(Self::Av1),
            other => Err(ProtocolError::InvalidCodecId(other)),
        }
    }
}

/// Video chroma subsampling mode (`4:2:0` standard vs `4:4:4` razor-sharp text/IDE color).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ChromaMode {
    #[default]
    Standard420,
    Sharp444,
}

impl ChromaMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard420 => "standard_420",
            Self::Sharp444 => "sharp_444",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard_420" | "standard420" | "420" | "4:2:0" | "yuv420" => Some(Self::Standard420),
            "sharp_444" | "sharp444" | "444" | "4:4:4" | "yuv444" => Some(Self::Sharp444),
            _ => None,
        }
    }
}

impl std::fmt::Display for ChromaMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Standard420 => f.write_str("4:2:0"),
            Self::Sharp444 => f.write_str("4:4:4"),
        }
    }
}

/// Fixed 16-byte big-endian datagram header for zero-HoL QUIC media transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPacketHeader {
    pub media: MediaKind,
    pub is_keyframe: bool,
    pub is_end_of_frame: bool,
    pub codec: CodecId,
    pub frame_id: u32,
    pub frag_idx: u16,
    pub frag_count: u16,
    pub timestamp_us: u32,
    pub payload_len: u16,
}

impl VideoPacketHeader {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let codec_valid = match self.media {
            MediaKind::Video => self.codec.is_video(),
            MediaKind::Audio => matches!(self.codec, CodecId::Opus) && !self.is_keyframe,
        };
        if !codec_valid {
            return Err(ProtocolError::IncompatibleMediaCodec {
                media: self.media,
                codec: self.codec,
                is_keyframe: self.is_keyframe,
            });
        }
        if self.frag_count == 0
            || self.frag_count > MAX_FRAGMENTS
            || self.frag_idx >= self.frag_count
        {
            return Err(ProtocolError::InvalidFragmentRange {
                frag_idx: self.frag_idx,
                frag_count: self.frag_count,
            });
        }
        let expected_eof = self.frag_idx + 1 == self.frag_count;
        if self.is_end_of_frame != expected_eof {
            return Err(ProtocolError::InvalidEndOfFrameFlag {
                expected: expected_eof,
                actual: self.is_end_of_frame,
            });
        }
        if self.payload_len == 0 || usize::from(self.payload_len) > MAX_DATAGRAM_PAYLOAD {
            return Err(ProtocolError::InvalidPayloadLen(self.payload_len));
        }
        Ok(())
    }

    pub fn encode_into(&self, out: &mut [u8; VIDEO_HEADER_LEN]) -> Result<(), ProtocolError> {
        self.validate()?;
        let mut type_flags = (self.media as u8) & MEDIA_KIND_MASK;
        if self.is_keyframe {
            type_flags |= FLAG_KEYFRAME;
        }
        if self.is_end_of_frame {
            type_flags |= FLAG_END_OF_FRAME;
        }
        out[0] = type_flags;
        out[1] = self.codec as u8;
        out[2..6].copy_from_slice(&self.frame_id.to_be_bytes());
        out[6..8].copy_from_slice(&self.frag_idx.to_be_bytes());
        out[8..10].copy_from_slice(&self.frag_count.to_be_bytes());
        out[10..14].copy_from_slice(&self.timestamp_us.to_be_bytes());
        out[14..16].copy_from_slice(&self.payload_len.to_be_bytes());
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<[u8; VIDEO_HEADER_LEN], ProtocolError> {
        let mut buf = [0u8; VIDEO_HEADER_LEN];
        self.encode_into(&mut buf)?;
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < VIDEO_HEADER_LEN {
            return Err(ProtocolError::BufferTooShort {
                expected: VIDEO_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let type_flags = bytes[0];
        let reserved = type_flags & RESERVED_FLAGS_MASK;
        if reserved != 0 {
            return Err(ProtocolError::ReservedFlagsSet(reserved));
        }
        let media = MediaKind::try_from(type_flags & MEDIA_KIND_MASK)?;
        let is_keyframe = (type_flags & FLAG_KEYFRAME) != 0;
        let is_end_of_frame = (type_flags & FLAG_END_OF_FRAME) != 0;
        let codec = CodecId::try_from(bytes[1])?;
        let frame_id = u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
        let frag_idx = u16::from_be_bytes([bytes[6], bytes[7]]);
        let frag_count = u16::from_be_bytes([bytes[8], bytes[9]]);
        let timestamp_us = u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
        let payload_len = u16::from_be_bytes([bytes[14], bytes[15]]);

        let header = Self {
            media,
            is_keyframe,
            is_end_of_frame,
            codec,
            frame_id,
            frag_idx,
            frag_count,
            timestamp_us,
            payload_len,
        };
        header.validate()?;
        Ok(header)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlatformKind {
    Windows,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCapabilities {
    pub supports_touch: bool,
    pub supports_mouse_keyboard: bool,
    pub supports_clipboard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub index: u8,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolutionRequestMode {
    KeepHost,
    MatchClient { width: u16, height: u16 },
    Fixed { width: u16, height: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemotePowerAction {
    Lock,
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteMediaAction {
    PlayPause,
    NextTrack,
    PrevTrack,
    Stop,
    VolumeUp,
    VolumeDown,
}

/// Strictly validates an HTTP/HTTPS URL intended for remote browser handoff (`ShellExecuteW` /
/// Android `ACTION_VIEW`), preventing RCE, protocol smuggling, Unicode best-fit spoofing,
/// Windows env-var expansion (`%COMSPEC%`), and command injection:
/// - allows only printable US-ASCII (`0x21..=0x7E`, with optional leading/trailing ASCII space `0x20` trimmed)
/// - enforces `10..=MAX_OPEN_URL_BYTES` after trimming
/// - requires `http://` or `https://` scheme (case-insensitive, normalized to lowercase)
/// - requires a non-empty valid host (after `://`, before `/`/`?`/`#`; rejects userinfo `@`)
/// - rejects quotes (`"`, `'`), backtick (`` ` ``), `$`, `|`, `<`, `>`, `\`, `^`, `{`, `}`
/// - allows `[` / `]` ONLY as the IPv6 literal delimiters in the authority host
/// - enforces strict RFC percent-encoding: every `%` MUST be followed by 2 ASCII hex digits.
pub fn validate_safe_http_url(raw: &str) -> Result<String, ProtocolError> {
    if !raw.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Err(ProtocolError::InvalidField(
            "open_url must be printable US-ASCII",
        ));
    }

    let trimmed = raw.trim_matches(' ');
    if trimmed.len() < 10 || trimmed.len() > MAX_OPEN_URL_BYTES {
        return Err(ProtocolError::InvalidField("open_url length"));
    }

    if !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(ProtocolError::InvalidField("open_url forbidden character"));
    }

    if trimmed.bytes().any(|b| {
        matches!(
            b,
            b'"' | b'\'' | b'`' | b'$' | b'|' | b'<' | b'>' | b'\\' | b'^' | b'{' | b'}'
        )
    }) {
        return Err(ProtocolError::InvalidField("open_url forbidden character"));
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(ProtocolError::InvalidField(
                    "open_url invalid percent-encoding",
                ));
            }
            i += 3;
        } else {
            i += 1;
        }
    }

    let (scheme, rest) = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        ("https://", &trimmed[8..])
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        ("http://", &trimmed[7..])
    } else {
        return Err(ProtocolError::InvalidField("open_url scheme must be http or https"));
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let after_authority = &rest[authority_end..];
    if authority.is_empty() || authority.contains('@') {
        return Err(ProtocolError::InvalidField("open_url host"));
    }

    if after_authority.bytes().any(|b| matches!(b, b'[' | b']')) {
        return Err(ProtocolError::InvalidField(
            "open_url brackets only allowed for ipv6 host",
        ));
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err(ProtocolError::InvalidField("open_url ipv6 host"));
        };
        let ipv6_inner = &after_open[..close_idx];
        if ipv6_inner.is_empty()
            || ipv6_inner.len() > 45
            || !ipv6_inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':')
            || !ipv6_inner.contains(':')
            || ipv6_inner.parse::<std::net::Ipv6Addr>().is_err()
        {
            return Err(ProtocolError::InvalidField("open_url ipv6 host"));
        }
        let trailing = &after_open[close_idx + 1..];
        if !trailing.is_empty() {
            let Some(port_str) = trailing.strip_prefix(':') else {
                return Err(ProtocolError::InvalidField("open_url port"));
            };
            if port_str.is_empty()
                || !port_str.bytes().all(|b| b.is_ascii_digit())
                || port_str.parse::<u16>().ok().filter(|&p| p > 0).is_none()
            {
                return Err(ProtocolError::InvalidField("open_url port"));
            }
        }
    } else {
        let host = match authority.split_once(':') {
            Some((h, port_str)) => {
                if port_str.is_empty()
                    || !port_str.bytes().all(|b| b.is_ascii_digit())
                    || port_str.parse::<u16>().ok().filter(|&p| p > 0).is_none()
                {
                    return Err(ProtocolError::InvalidField("open_url port"));
                }
                h
            }
            None => authority,
        };
        if host.is_empty()
            || host.len() > 253
            || host.starts_with('.')
            || host.ends_with('.')
            || host.starts_with('-')
            || host.ends_with('-')
            || host.contains("..")
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            || !host.bytes().any(|b| b.is_ascii_alphanumeric())
        {
            return Err(ProtocolError::InvalidField("open_url host"));
        }
    }

    Ok(format!("{scheme}{rest}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        protocol_version: u16,
        client_platform: PlatformKind,
        client_name: String,
        preferred_codec: CodecId,
        max_width: u16,
        max_height: u16,
        max_fps: u8,
        pairing_code: Option<String>,
    },
    Welcome {
        protocol_version: u16,
        host_platform: PlatformKind,
        capabilities: DeviceCapabilities,
        selected_codec: CodecId,
        width: u16,
        height: u16,
        fps: u8,
    },
    RequestKeyframe,
    BitrateHint {
        target_kbps: u32,
    },
    Ping {
        nonce: u64,
        sent_us: u64,
    },
    Pong {
        nonce: u64,
        sent_us: u64,
    },
    Disconnect {
        reason: String,
    },
    ClientCapabilities {
        supports_fec: bool,
        supports_multi_display: bool,
    },
    DisplayList {
        displays: Vec<DisplayInfo>,
        active_index: u8,
    },
    SwitchDisplay {
        display_index: u8,
    },
    HostTelemetry {
        capture_us: u32,
        encode_us: u32,
        active_display: u8,
        display_count: u8,
        zero_copy: bool,
        fec_active: bool,
    },
    RequestResolutionMode {
        mode: ResolutionRequestMode,
    },
    SetAudioMute {
        muted: bool,
    },
    FriendRequest {
        from_tag: String,
        from_velox_id: String,
        from_name: String,
        from_os: String,
        from_port: u16,
        from_lan_ip: Option<String>,
        from_tailscale_ip: Option<String>,
        from_cert_sha256: String,
        proposed_secret: String,
    },
    FriendRequestResponse {
        accepted: bool,
        access: Option<String>,
        host_tag: String,
        host_velox_id: String,
        host_name: String,
        host_os: String,
        host_cert_sha256: String,
        granted_secret: Option<String>,
        reason: Option<String>,
    },
    PowerAction {
        action: RemotePowerAction,
    },
    SetHostVolume {
        level_percent: u8,
        muted: bool,
    },
    MediaAction {
        action: RemoteMediaAction,
    },
    OpenUrl {
        url: String,
    },
    SetSessionMode {
        kvm_only: bool,
    },
    SetChromaMode(ChromaMode),
    SetPrivacyMode {
        enabled: bool,
    },
    GamepadRumble {
        controller_idx: u8,
        large_motor: u8,
        small_motor: u8,
    },
    CursorShape(CursorShapeData),
    LaserPing {
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    },
    ClipboardV2(AetherClipboardPayload),
    FileTransferV2(AetherFileTransferControl),
    MediaControlV2(AetherMediaControl),
    TelemetryV2(AetherDeviceTelemetry),
    RemoteInputV2(AetherRemoteInputControl),
    KvmV2(AetherKvmControl),
    RezumeV2(AetherRezumeHandoff),
    NotificationV2(AetherNotificationBridge),
    DropV2(AetherDropMessage),
    PhoneControlV2(AetherPhoneControl),
    PhoneDataV2(AetherPhoneData),
    /// Host-to-client Wake-on-LAN metadata pushed after authentication (append-only wire tag `36`).
    HostWolInfo {
        mac_address: String,
        lan_ip: Option<String>,
    },
    /// Bidirectional Aether Companion v3 RPC & media control channel (append-only wire tag `37`).
    CompanionV3(AetherCompanionPacket),
}

/// Sentinel value for `ControlMessage::SetHostVolume::level_percent` meaning
/// "toggle/set mute state only without modifying the host master volume scalar".
pub const HOST_VOLUME_KEEP_LEVEL: u8 = 255;

/// Versioned clipboard metadata/inline-text message for Aether v2 (`ControlMessage::ClipboardV2`, tag `25`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherClipboardPayload {
    pub schema_version: u8,
    pub entry_id: String,
    pub mime: String,
    pub content_utf8: String,
    pub sha256_hex: String,
    pub source_device: String,
    pub timestamp_ms: u64,
    pub sensitive_redacted: bool,
}

/// Control action for versioned Aether v2 file transfer coordination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherFileTransferAction {
    Offer,
    Accept,
    Reject,
    Pause,
    Resume,
    Cancel,
    Progress,
    Completed,
}

/// Versioned file transfer control message for Aether v2 (`ControlMessage::FileTransferV2`, tag `26`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherFileTransferControl {
    pub schema_version: u8,
    pub transfer_id: String,
    pub action: AetherFileTransferAction,
    pub root_name: String,
    pub total_files: u32,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub sha256_hex: Option<String>,
}

/// Current media playback snapshot carried by [`AetherMediaControl`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherMediaPlaybackState {
    pub is_playing: bool,
    pub title: String,
    pub artist: String,
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// Versioned media remote & playback sync message for Aether v2 (`ControlMessage::MediaControlV2`, tag `27`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherMediaControl {
    pub schema_version: u8,
    pub command: Option<RemoteMediaAction>,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
    pub playback_state: Option<AetherMediaPlaybackState>,
}

/// Active transport/network class reported by [`AetherDeviceTelemetry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AetherNetworkKind {
    #[default]
    Unknown,
    Lan,
    Wifi,
    Cellular,
    Tailscale,
    Relay,
}

/// Versioned device health & network telemetry for Aether v2 (`ControlMessage::TelemetryV2`, tag `28`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherDeviceTelemetry {
    pub schema_version: u8,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub rtt_ms: Option<u16>,
    pub network_kind: AetherNetworkKind,
    pub cpu_pct: Option<u8>,
    pub gpu_pct: Option<u8>,
    pub wol_capable: bool,
}

/// Interactive input surface mode negotiated by [`AetherRemoteInputControl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AetherRemoteInputMode {
    #[default]
    FullStream,
    TouchpadOnly,
    RemoteMedia,
    GamepadOnly,
}

/// Versioned remote input mode control for Aether v2 (`ControlMessage::RemoteInputV2`, tag `29`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherRemoteInputControl {
    pub schema_version: u8,
    pub mode: AetherRemoteInputMode,
    pub video_enabled: bool,
    pub haptics_enabled: bool,
}

/// Action type for software KVM edge/cursor coordination in Aether v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherKvmAction {
    TopologySync,
    EdgeEnter,
    EdgeExit,
    WarpCursor,
}

/// Screen edge targeted by [`AetherKvmControl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherKvmEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Versioned software KVM control message for Aether v2 (`ControlMessage::KvmV2`, tag `30`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherKvmControl {
    pub schema_version: u8,
    pub action: AetherKvmAction,
    pub edge: Option<AetherKvmEdge>,
    pub display_index: u8,
    pub norm_pos: u16,
    pub monitor_count: u8,
}

/// Payload kind carried by [`AetherRezumeHandoff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherRezumeKind {
    Url,
    MediaTimestamp,
    TextNote,
    FilePath,
}

/// Versioned cross-device continuity handoff for Aether v2 (`ControlMessage::RezumeV2`, tag `31`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherRezumeHandoff {
    pub schema_version: u8,
    pub handoff_id: String,
    pub kind: AetherRezumeKind,
    pub title: String,
    pub payload: String,
    pub position_secs: Option<u32>,
    pub source_device: String,
}

/// Lifecycle/reply action carried by [`AetherNotificationBridge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherNotificationAction {
    Posted,
    Updated,
    Dismissed,
    QuickReply,
}

/// Versioned mobile-to-desktop notification bridge for Aether v2 (`ControlMessage::NotificationV2`, tag `32`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherNotificationBridge {
    pub schema_version: u8,
    pub notification_id: String,
    pub action: AetherNotificationAction,
    pub app_name: String,
    pub package_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub reply_text: Option<String>,
}

/// Payload kind carried by [`AetherDropMessage`] (`ControlMessage::DropV2`, tag `33`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherDropKind {
    Text,
    Link,
    FileNotice,
    ImageNotice,
}

impl AetherDropKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Link => "link",
            Self::FileNotice => "file_notice",
            Self::ImageNotice => "image_notice",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "link" => Some(Self::Link),
            "file_notice" | "file" => Some(Self::FileNotice),
            "image_notice" | "image" => Some(Self::ImageNotice),
            _ => None,
        }
    }
}

/// Versioned cross-device Drop message for Aether v2 (`ControlMessage::DropV2`, tag `33`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherDropMessage {
    pub schema_version: u8,
    pub message_id: String,
    pub sender_device: String,
    pub target_device: Option<String>,
    pub kind: AetherDropKind,
    pub text: String,
    pub file_name: Option<String>,
    pub file_size: Option<u64>,
    pub sha256_hex: Option<String>,
    pub timestamp_unix: u64,
}

/// Phone ringer profile reported or requested by [`AetherPhoneControl`] (`ControlMessage::PhoneControlV2`, tag `34`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AetherRingerMode {
    #[default]
    Normal,
    Vibrate,
    Silent,
}

/// Telephony call state reported by [`AetherPhoneControl`] (`ControlMessage::PhoneControlV2`, tag `34`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AetherCallState {
    #[default]
    Idle,
    Ringing,
    Offhook,
}

/// Bidirectional phone quick-control & state-sync action for [`AetherPhoneControl`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AetherPhoneAction {
    RequestState,
    RingPhone,
    StopRing,
    SetDnd {
        enabled: bool,
    },
    SetTorch {
        enabled: bool,
    },
    SetRingerMode {
        mode: AetherRingerMode,
    },
    SetMediaVolume {
        level_pct: u8,
    },
    FollowDndSync {
        enabled: bool,
    },
    StateReport {
        dnd_enabled: bool,
        torch_on: bool,
        ringer_mode: AetherRingerMode,
        media_volume_pct: u8,
        call_state: AetherCallState,
        caller_label: Option<String>,
        battery_pct: Option<u8>,
        charging: bool,
        storage_used_gb: Option<u16>,
        storage_total_gb: Option<u16>,
        network_label: Option<String>,
    },
}

/// Versioned phone quick-control & state synchronization message (`ControlMessage::PhoneControlV2`, tag `34`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherPhoneControl {
    pub schema_version: u8,
    pub action: AetherPhoneAction,
    pub timestamp_unix: u64,
}

/// Single SMS message entry inside [`AetherSmsThread`] (`ControlMessage::PhoneDataV2`, tag `35`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherSmsMessage {
    pub id: String,
    pub address: String,
    pub contact_name: Option<String>,
    pub body: String,
    pub incoming: bool,
    pub timestamp_unix: u64,
}

/// SMS conversation thread with up to 20 recent messages (`ControlMessage::PhoneDataV2`, tag `35`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherSmsThread {
    pub thread_id: String,
    pub address: String,
    pub contact_name: Option<String>,
    pub snippet: String,
    pub unread_count: u16,
    pub timestamp_unix: u64,
    pub messages: Vec<AetherSmsMessage>,
}

/// Photo library item with optional bounded JPEG thumbnail (`ControlMessage::PhoneDataV2`, tag `35`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherPhotoItem {
    pub photo_id: String,
    pub file_name: String,
    pub album: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub timestamp_unix: u64,
    pub thumb_jpeg: Vec<u8>,
}

/// Phone contact entry returned by [`AetherPhoneDataPayload::ContactsResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherContactEntry {
    pub contact_id: String,
    pub display_name: String,
    pub phone_number: String,
}

/// Capture mode requested by [`AetherPhoneDataPayload::TakeRemotePhoto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AetherRemoteCaptureMode {
    Photo,
    DocumentScan,
}

/// Typed bidirectional RPC & streaming payload for [`AetherPhoneData`] (`ControlMessage::PhoneDataV2`, tag `35`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AetherPhoneDataPayload {
    RequestSmsThreads {
        limit: u8,
    },
    SmsThreadsResponse {
        threads: Vec<AetherSmsThread>,
        permission_missing: bool,
    },
    SendSms {
        address: String,
        body: String,
    },
    SendSmsResult {
        ok: bool,
        detail: String,
    },
    RequestPhotoList {
        album: Option<String>,
        offset: u32,
        limit: u8,
    },
    PhotoListResponse {
        items: Vec<AetherPhotoItem>,
        total_count: u32,
        permission_missing: bool,
    },
    RequestPhotoFull {
        photo_id: String,
    },
    PhotoFullChunk {
        photo_id: String,
        file_name: String,
        total_size: u64,
        offset: u64,
        data: Vec<u8>,
        eof: bool,
        sha256_hex: Option<String>,
    },
    RequestContacts {
        query: String,
        limit: u8,
    },
    ContactsResponse {
        contacts: Vec<AetherContactEntry>,
        permission_missing: bool,
    },
    DialPhone {
        phone_number: String,
    },
    TakeRemotePhoto {
        mode: AetherRemoteCaptureMode,
    },
    RemotePhotoStatus {
        ok: bool,
        detail: String,
    },
}

/// Versioned phone data bridge message (SMS, Photos, Contacts, Dialer, Remote Camera)
/// carried by `ControlMessage::PhoneDataV2` (tag `35`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherPhoneData {
    pub schema_version: u8,
    pub request_id: String,
    pub payload: AetherPhoneDataPayload,
    pub timestamp_unix: u64,
}

/// Call control action dispatched from PC to Android phone (`ControlMessage::CompanionV3`, tag `37`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AetherCallControlAction {
    Answer,
    Reject,
    SilenceRinger,
}

/// Launchable Android app summary reported in `AetherCompanionPayload::PhoneAppsReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherPhoneAppEntry {
    pub package_name: String,
    pub label: String,
}

/// Single file manifest entry inside `VeloxDrive` (`AetherCompanionPayload::DriveManifestReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherDriveEntry {
    pub rel_path: String,
    pub size_bytes: u64,
    pub mtime_unix: u64,
    pub sha256_hex: String,
}

/// Typed payload carried by [`AetherCompanionPacket`] (`ControlMessage::CompanionV3`, wire tag `37`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AetherCompanionPayload {
    RequestAppIcon {
        package_name: String,
    },
    AppIconReport {
        package_name: String,
        png_bytes: Vec<u8>,
    },
    CallControl {
        action: AetherCallControlAction,
    },
    PcNotification {
        id: String,
        app_name: String,
        title: String,
        body: String,
        timestamp_unix: u64,
    },
    GamepadModeRequest {
        enabled: bool,
        controller_idx: u8,
    },
    PhoneAppsRequest,
    PhoneAppsReport {
        apps: Vec<AetherPhoneAppEntry>,
    },
    LaunchPhoneApp {
        package_name: String,
        mirror_window: bool,
    },
    WebcamControl {
        enabled: bool,
        front_camera: bool,
        max_dim: u16,
        fps: u8,
    },
    WebcamJpegFrame {
        seq: u32,
        width: u16,
        height: u16,
        jpeg_bytes: Vec<u8>,
    },
    BiometricUnlockRequest {
        challenge_nonce: [u8; 16],
        reason: String,
    },
    BiometricUnlockResponse {
        challenge_nonce: [u8; 16],
        approved: bool,
    },
    DriveManifestRequest,
    DriveManifestReport {
        entries: Vec<AetherDriveEntry>,
    },
    DrivePullFile {
        rel_path: String,
    },
}

/// Versioned envelope for Aether Companion v3 (`ControlMessage::CompanionV3`, wire tag `37`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AetherCompanionPacket {
    pub schema_version: u8,
    pub payload: AetherCompanionPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AndroidAction {
    Back,
    Home,
    Recents,
    Notifications,
    LockScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemCommand {
    SendCtrlAltDel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMoveAbs { x_norm: u16, y_norm: u16 },
    MouseMoveRel { dx: i16, dy: i16 },
    MouseButton { button: MouseButton, pressed: bool },
    MouseScroll { dx: i16, dy: i16 },
    Key { scan_code: u16, extended: bool, pressed: bool },
    Touch {
        pointer_id: u8,
        phase: TouchPhase,
        x_norm: u16,
        y_norm: u16,
    },
    AndroidAction { action: AndroidAction },
    TextInput { text: String },
    SystemCommand { command: SystemCommand },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardPayload {
    Text {
        hash: u64,
        content: String,
    },
    ImagePng {
        hash: u64,
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    },
    Files {
        hash: u64,
        transfer_id: u64,
        names: Vec<String>,
        total_bytes: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPayload {
    pub host: String,
    pub port: u16,
    pub cert_sha256: String,
    pub pairing_code: String,
}

fn validate_video_codec(codec: CodecId) -> Result<(), ProtocolError> {
    if !codec.is_video() {
        return Err(ProtocolError::InvalidField(
            "video codec must be H264, Hevc, or Av1",
        ));
    }
    Ok(())
}

fn is_disallowed_format_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{2028}'
            | '\u{2029}'
            | '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn has_disallowed_control_chars(s: &str, allow_newlines_tabs: bool) -> bool {
    s.chars().any(|c| {
        if allow_newlines_tabs && matches!(c, '\n' | '\r' | '\t') {
            return false;
        }
        c.is_control() || is_disallowed_format_or_bidi(c)
    })
}

fn validate_wire_os(os: &str, field: &'static str) -> Result<(), ProtocolError> {
    if os.is_empty()
        || os.len() > 32
        || !os
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ' | b'-'))
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_wire_user_tag(tag: &str, field: &'static str) -> Result<(), ProtocolError> {
    if tag.trim() != tag
        || has_disallowed_control_chars(tag, false)
        || parse_user_tag(tag).is_none()
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_wire_velox_id(id: &str, field: &'static str) -> Result<(), ProtocolError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_wire_cert_sha256(fp: &str, field: &'static str) -> Result<(), ProtocolError> {
    if fp.len() != 64 || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_wire_secret(secret: &str, field: &'static str) -> Result<(), ProtocolError> {
    if secret.len() < 4
        || secret.len() > 128
        || secret.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_wire_opt_endpoint(
    val: Option<&str>,
    field: &'static str,
) -> Result<(), ProtocolError> {
    if let Some(ep) = val {
        if ep.is_empty()
            || ep.len() > MAX_PAIRING_FIELD_BYTES
            || ep
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
        {
            return Err(ProtocolError::InvalidField(field));
        }
    }
    Ok(())
}

impl DisplayInfo {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if usize::from(self.index) >= MAX_DISPLAYS {
            return Err(ProtocolError::InvalidField("display index"));
        }
        if self.name.is_empty()
            || self.name.len() > MAX_DISPLAY_NAME_BYTES
            || has_disallowed_control_chars(&self.name, false)
        {
            return Err(ProtocolError::InvalidField("display name"));
        }
        if self.width == 0
            || self.width > MAX_VIDEO_DIMENSION
            || self.height == 0
            || self.height > MAX_VIDEO_DIMENSION
        {
            return Err(ProtocolError::InvalidField("display width/height"));
        }
        Ok(())
    }
}

impl ResolutionRequestMode {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match *self {
            Self::KeepHost => Ok(()),
            Self::MatchClient { width, height } | Self::Fixed { width, height } => {
                if width == 0
                    || width > MAX_VIDEO_DIMENSION
                    || height == 0
                    || height > MAX_VIDEO_DIMENSION
                {
                    return Err(ProtocolError::InvalidField(
                        "resolution mode width/height",
                    ));
                }
                Ok(())
            }
        }
    }
}

fn validate_aether_schema_version(schema_version: u8) -> Result<(), ProtocolError> {
    if schema_version == 0 {
        return Err(ProtocolError::InvalidField("schema_version must be > 0"));
    }
    if schema_version > AETHER_CONTROL_SCHEMA_VERSION {
        return Err(ProtocolError::InvalidField("unsupported schema_version"));
    }
    Ok(())
}

fn validate_aether_required_id(id: &str, field: &'static str) -> Result<(), ProtocolError> {
    if id.is_empty()
        || id.len() > MAX_AETHER_ID_BYTES
        || has_disallowed_control_chars(id, false)
        || id.chars().any(char::is_whitespace)
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_aether_text(
    text: &str,
    max_bytes: usize,
    allow_newlines_tabs: bool,
    field: &'static str,
) -> Result<(), ProtocolError> {
    if text.len() > max_bytes || has_disallowed_control_chars(text, allow_newlines_tabs) {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_aether_sha256_hex(
    hex: &str,
    allow_empty: bool,
    field: &'static str,
) -> Result<(), ProtocolError> {
    if allow_empty && hex.is_empty() {
        return Ok(());
    }
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_aether_opt_percent(val: Option<u8>, field: &'static str) -> Result<(), ProtocolError> {
    if matches!(val, Some(pct) if pct > 100) {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

impl AetherClipboardPayload {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        validate_aether_required_id(&self.entry_id, "aether_clipboard entry_id")?;
        if self.mime.is_empty()
            || self.mime.len() > MAX_AETHER_MIME_BYTES
            || !self.mime.bytes().all(|b| (0x20..=0x7E).contains(&b))
            || self.mime.trim() != self.mime
        {
            return Err(ProtocolError::InvalidField("aether_clipboard mime"));
        }
        let Some((mime_type, mime_subtype)) = self.mime.split_once('/') else {
            return Err(ProtocolError::InvalidField("aether_clipboard mime"));
        };
        if mime_type.is_empty()
            || mime_subtype.is_empty()
            || mime_type.contains(char::is_whitespace)
            || mime_subtype.starts_with(char::is_whitespace)
        {
            return Err(ProtocolError::InvalidField("aether_clipboard mime"));
        }
        if self.content_utf8.len() > MAX_AETHER_CLIPBOARD_UTF8_BYTES
            || self.content_utf8.contains('\0')
        {
            return Err(ProtocolError::InvalidField("aether_clipboard content_utf8"));
        }
        validate_aether_sha256_hex(&self.sha256_hex, true, "aether_clipboard sha256_hex")?;
        validate_aether_text(
            &self.source_device,
            MAX_AETHER_ID_BYTES,
            false,
            "aether_clipboard source_device",
        )?;
        Ok(())
    }
}

impl AetherFileTransferControl {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        validate_aether_required_id(&self.transfer_id, "aether_file_transfer transfer_id")?;
        validate_aether_text(
            &self.root_name,
            MAX_AETHER_ROOT_NAME_BYTES,
            false,
            "aether_file_transfer root_name",
        )?;
        if self.action == AetherFileTransferAction::Offer && self.root_name.is_empty() {
            return Err(ProtocolError::InvalidField(
                "aether_file_transfer offer requires root_name",
            ));
        }
        if self.root_name.contains('/')
            || self.root_name.contains('\\')
            || self.root_name.contains(':')
            || self.root_name == "."
            || self.root_name == ".."
        {
            return Err(ProtocolError::InvalidField(
                "aether_file_transfer root_name",
            ));
        }
        if self.total_bytes > 0 && self.transferred_bytes > self.total_bytes {
            return Err(ProtocolError::InvalidField(
                "aether_file_transfer transferred_bytes exceeds total_bytes",
            ));
        }
        if let Some(ref hex) = self.sha256_hex {
            validate_aether_sha256_hex(hex, false, "aether_file_transfer sha256_hex")?;
        }
        Ok(())
    }
}

impl AetherMediaPlaybackState {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_text(
            &self.title,
            MAX_AETHER_TITLE_BYTES,
            false,
            "aether_media playback_state title",
        )?;
        validate_aether_text(
            &self.artist,
            MAX_AETHER_ARTIST_BYTES,
            false,
            "aether_media playback_state artist",
        )?;
        Ok(())
    }
}

impl AetherMediaControl {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        if matches!(self.volume_percent, Some(v) if v > 100 && v != HOST_VOLUME_KEEP_LEVEL) {
            return Err(ProtocolError::InvalidField(
                "aether_media volume_percent must be 0..=100 or 255 (keep)",
            ));
        }
        if let Some(ref state) = self.playback_state {
            state.validate()?;
        }
        Ok(())
    }
}

impl AetherDeviceTelemetry {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        validate_aether_opt_percent(self.battery_pct, "aether_telemetry battery_pct")?;
        validate_aether_opt_percent(self.cpu_pct, "aether_telemetry cpu_pct")?;
        validate_aether_opt_percent(self.gpu_pct, "aether_telemetry gpu_pct")?;
        Ok(())
    }
}

impl AetherRemoteInputControl {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        Ok(())
    }
}

impl AetherKvmControl {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        if self.monitor_count > MAX_AETHER_KVM_MONITORS {
            return Err(ProtocolError::InvalidField(
                "aether_kvm monitor_count must be <= 16",
            ));
        }
        if self.display_index >= MAX_AETHER_KVM_MONITORS {
            return Err(ProtocolError::InvalidField(
                "aether_kvm display_index must be < 16",
            ));
        }
        if self.monitor_count > 0 && self.display_index >= self.monitor_count {
            return Err(ProtocolError::InvalidField(
                "aether_kvm display_index out of monitor_count range",
            ));
        }
        Ok(())
    }
}

impl AetherRezumeHandoff {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        validate_aether_required_id(&self.handoff_id, "aether_rezume handoff_id")?;
        validate_aether_text(
            &self.title,
            MAX_AETHER_TITLE_BYTES,
            false,
            "aether_rezume title",
        )?;
        validate_aether_text(
            &self.source_device,
            MAX_AETHER_ID_BYTES,
            false,
            "aether_rezume source_device",
        )?;
        if self.payload.len() > MAX_AETHER_REZUME_PAYLOAD_BYTES {
            return Err(ProtocolError::InvalidField("aether_rezume payload length"));
        }
        match self.kind {
            AetherRezumeKind::Url => {
                validate_safe_http_url(&self.payload)?;
            }
            AetherRezumeKind::MediaTimestamp => {
                if self.payload.is_empty() || has_disallowed_control_chars(&self.payload, false) {
                    return Err(ProtocolError::InvalidField("aether_rezume payload"));
                }
            }
            AetherRezumeKind::TextNote => {
                if has_disallowed_control_chars(&self.payload, true) {
                    return Err(ProtocolError::InvalidField("aether_rezume payload"));
                }
            }
            AetherRezumeKind::FilePath => {
                if self.payload.is_empty()
                    || has_disallowed_control_chars(&self.payload, false)
                    || self.payload.starts_with("\\\\")
                    || self.payload.starts_with("//")
                    || self.payload.split(['/', '\\']).any(|seg| seg == "..")
                {
                    return Err(ProtocolError::InvalidField("aether_rezume payload"));
                }
            }
        }
        Ok(())
    }
}

impl AetherNotificationBridge {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        validate_aether_required_id(&self.notification_id, "aether_notification notification_id")?;
        validate_aether_text(
            &self.app_name,
            MAX_AETHER_APP_NAME_BYTES,
            false,
            "aether_notification app_name",
        )?;
        if self.package_name.len() > MAX_AETHER_PACKAGE_NAME_BYTES
            || has_disallowed_control_chars(&self.package_name, false)
            || self.package_name.chars().any(char::is_whitespace)
        {
            return Err(ProtocolError::InvalidField(
                "aether_notification package_name",
            ));
        }
        validate_aether_text(
            &self.title,
            MAX_AETHER_TITLE_BYTES,
            false,
            "aether_notification title",
        )?;
        validate_aether_text(
            &self.body,
            MAX_AETHER_NOTIFICATION_BODY_BYTES,
            true,
            "aether_notification body",
        )?;
        if let Some(ref reply) = self.reply_text {
            validate_aether_text(
                reply,
                MAX_AETHER_REPLY_TEXT_BYTES,
                true,
                "aether_notification reply_text",
            )?;
        }
        if self.action == AetherNotificationAction::QuickReply
            && self.reply_text.as_deref().is_none_or(str::is_empty)
        {
            return Err(ProtocolError::InvalidField(
                "aether_notification quick_reply requires reply_text",
            ));
        }
        Ok(())
    }
}

impl AetherDropMessage {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_schema_version(self.schema_version)?;
        if self.message_id.is_empty()
            || self.message_id.len() > MAX_AETHER_ID_BYTES
            || !self
                .message_id
                .bytes()
                .all(|b| (0x21..=0x7E).contains(&b))
        {
            return Err(ProtocolError::InvalidField("aether_drop message_id"));
        }
        if self.sender_device.trim().is_empty() {
            return Err(ProtocolError::InvalidField("aether_drop sender_device"));
        }
        validate_aether_text(
            &self.sender_device,
            MAX_AETHER_ID_BYTES,
            false,
            "aether_drop sender_device",
        )?;
        if let Some(ref target) = self.target_device {
            if target.trim().is_empty() {
                return Err(ProtocolError::InvalidField("aether_drop target_device"));
            }
            validate_aether_text(
                target,
                MAX_AETHER_ID_BYTES,
                false,
                "aether_drop target_device",
            )?;
        }
        validate_aether_text(
            &self.text,
            MAX_AETHER_DROP_TEXT_BYTES,
            true,
            "aether_drop text",
        )?;
        if self.kind == AetherDropKind::Link {
            validate_safe_http_url(&self.text)?;
        }
        if let Some(ref file_name) = self.file_name {
            if file_name.is_empty() {
                return Err(ProtocolError::InvalidField("aether_drop file_name"));
            }
            validate_aether_text(
                file_name,
                MAX_AETHER_DROP_FILE_NAME_BYTES,
                false,
                "aether_drop file_name",
            )?;
            if file_name.contains('/')
                || file_name.contains('\\')
                || file_name.contains("..")
                || file_name.contains(':')
                || file_name == "."
            {
                return Err(ProtocolError::InvalidField("aether_drop file_name"));
            }
        }
        if let Some(ref hex) = self.sha256_hex {
            validate_aether_sha256_hex(hex, false, "aether_drop sha256_hex")?;
        }
        Ok(())
    }
}

impl AetherPhoneControl {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.schema_version != AETHER_CONTROL_SCHEMA_VERSION {
            return Err(ProtocolError::InvalidField(
                "aether_phone_control schema_version",
            ));
        }
        match &self.action {
            AetherPhoneAction::SetMediaVolume { level_pct } => {
                if *level_pct > 100 {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_control level_pct",
                    ));
                }
            }
            AetherPhoneAction::StateReport {
                media_volume_pct,
                caller_label,
                battery_pct,
                network_label,
                ..
            } => {
                if *media_volume_pct > 100 {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_control media_volume_pct",
                    ));
                }
                validate_aether_opt_percent(*battery_pct, "aether_phone_control battery_pct")?;
                if let Some(ref caller) = caller_label {
                    validate_aether_text(
                        caller,
                        MAX_AETHER_CALLER_LABEL_BYTES,
                        false,
                        "aether_phone_control caller_label",
                    )?;
                }
                if let Some(ref net) = network_label {
                    validate_aether_text(
                        net,
                        MAX_AETHER_NETWORK_LABEL_BYTES,
                        false,
                        "aether_phone_control network_label",
                    )?;
                }
            }
            AetherPhoneAction::RequestState
            | AetherPhoneAction::RingPhone
            | AetherPhoneAction::StopRing
            | AetherPhoneAction::SetDnd { .. }
            | AetherPhoneAction::SetTorch { .. }
            | AetherPhoneAction::SetRingerMode { .. }
            | AetherPhoneAction::FollowDndSync { .. } => {}
        }
        Ok(())
    }
}

const WINDOWS_RESERVED_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved_device_stem(file_name: &str) -> bool {
    let stem = file_name.split('.').next().unwrap_or(file_name).trim_end();
    WINDOWS_RESERVED_DEVICE_NAMES
        .iter()
        .any(|&reserved| stem.eq_ignore_ascii_case(reserved))
}

fn validate_aether_safe_file_name(
    file_name: &str,
    max_bytes: usize,
    field: &'static str,
) -> Result<(), ProtocolError> {
    if file_name.is_empty() || file_name.trim() != file_name || file_name.ends_with('.') {
        return Err(ProtocolError::InvalidField(field));
    }
    validate_aether_text(file_name, max_bytes, false, field)?;
    if file_name.contains("..")
        || file_name.bytes().any(|b| {
            matches!(
                b,
                b'/' | b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'
            )
        })
        || is_windows_reserved_device_stem(file_name)
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

fn validate_aether_send_sms_address(address: &str) -> Result<(), ProtocolError> {
    let trimmed = address.trim();
    if trimmed.is_empty()
        || address.len() > MAX_AETHER_SEND_SMS_ADDRESS_BYTES
        || !address
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b' '))
        || !trimmed.bytes().any(|b| b.is_ascii_digit())
        || trimmed.bytes().skip(1).any(|b| b == b'+')
    {
        return Err(ProtocolError::InvalidField(
            "aether_phone_data send_sms address",
        ));
    }
    Ok(())
}

fn validate_aether_dial_phone_number(phone_number: &str) -> Result<(), ProtocolError> {
    let trimmed = phone_number.trim();
    if trimmed.is_empty()
        || phone_number.len() > MAX_AETHER_PHONE_NUMBER_BYTES
        || !phone_number.bytes().all(|b| {
            b.is_ascii_digit() || matches!(b, b'+' | b'*' | b'#' | b'(' | b')' | b' ' | b'-')
        })
        || !trimmed.bytes().any(|b| b.is_ascii_digit())
    {
        return Err(ProtocolError::InvalidField(
            "aether_phone_data dial_phone phone_number",
        ));
    }
    Ok(())
}

impl AetherSmsMessage {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_required_id(&self.id, "aether_phone_data sms id")?;
        if self.address.trim().is_empty() {
            return Err(ProtocolError::InvalidField("aether_phone_data sms address"));
        }
        validate_aether_text(
            &self.address,
            MAX_AETHER_SMS_ADDRESS_BYTES,
            false,
            "aether_phone_data sms address",
        )?;
        if let Some(ref name) = self.contact_name {
            validate_aether_text(
                name,
                MAX_AETHER_CONTACT_NAME_BYTES,
                false,
                "aether_phone_data sms contact_name",
            )?;
        }
        validate_aether_text(
            &self.body,
            MAX_AETHER_SMS_BODY_BYTES,
            true,
            "aether_phone_data sms body",
        )?;
        Ok(())
    }
}

impl AetherSmsThread {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_required_id(&self.thread_id, "aether_phone_data sms thread_id")?;
        if self.address.trim().is_empty() {
            return Err(ProtocolError::InvalidField(
                "aether_phone_data sms thread address",
            ));
        }
        validate_aether_text(
            &self.address,
            MAX_AETHER_SMS_ADDRESS_BYTES,
            false,
            "aether_phone_data sms thread address",
        )?;
        if let Some(ref name) = self.contact_name {
            validate_aether_text(
                name,
                MAX_AETHER_CONTACT_NAME_BYTES,
                false,
                "aether_phone_data sms thread contact_name",
            )?;
        }
        validate_aether_text(
            &self.snippet,
            MAX_AETHER_SMS_SNIPPET_BYTES,
            true,
            "aether_phone_data sms thread snippet",
        )?;
        if self.messages.len() > MAX_AETHER_SMS_MESSAGES_PER_THREAD {
            return Err(ProtocolError::InvalidField(
                "aether_phone_data sms thread messages cap",
            ));
        }
        for msg in &self.messages {
            msg.validate()?;
        }
        Ok(())
    }
}

impl AetherPhotoItem {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_required_id(&self.photo_id, "aether_phone_data photo_id")?;
        validate_aether_safe_file_name(
            &self.file_name,
            MAX_AETHER_PHOTO_FILE_NAME_BYTES,
            "aether_phone_data photo file_name",
        )?;
        validate_aether_text(
            &self.album,
            MAX_AETHER_PHOTO_ALBUM_BYTES,
            false,
            "aether_phone_data photo album",
        )?;
        if self.thumb_jpeg.len() > MAX_AETHER_PHOTO_THUMB_BYTES {
            return Err(ProtocolError::InvalidField(
                "aether_phone_data photo thumb_jpeg cap",
            ));
        }
        Ok(())
    }
}

impl AetherContactEntry {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_aether_required_id(&self.contact_id, "aether_phone_data contact_id")?;
        validate_aether_text(
            &self.display_name,
            MAX_AETHER_CONTACT_NAME_BYTES,
            false,
            "aether_phone_data contact display_name",
        )?;
        if self.phone_number.trim().is_empty() {
            return Err(ProtocolError::InvalidField(
                "aether_phone_data contact phone_number",
            ));
        }
        validate_aether_text(
            &self.phone_number,
            MAX_AETHER_PHONE_NUMBER_BYTES,
            false,
            "aether_phone_data contact phone_number",
        )?;
        Ok(())
    }
}

impl AetherPhoneDataPayload {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::RequestSmsThreads { limit } => {
                if *limit == 0 || usize::from(*limit) > MAX_AETHER_SMS_THREADS {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data request_sms_threads limit",
                    ));
                }
            }
            Self::SmsThreadsResponse { threads, .. } => {
                if threads.len() > MAX_AETHER_SMS_THREADS {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data sms_threads_response threads cap",
                    ));
                }
                for thread in threads {
                    thread.validate()?;
                }
            }
            Self::SendSms { address, body } => {
                validate_aether_send_sms_address(address)?;
                if body.trim().is_empty() {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data send_sms body empty",
                    ));
                }
                validate_aether_text(
                    body,
                    MAX_AETHER_SMS_BODY_BYTES,
                    true,
                    "aether_phone_data send_sms body",
                )?;
            }
            Self::SendSmsResult { detail, .. } => {
                validate_aether_text(
                    detail,
                    MAX_AETHER_PHONE_DETAIL_BYTES,
                    false,
                    "aether_phone_data send_sms_result detail",
                )?;
            }
            Self::RequestPhotoList { album, limit, .. } => {
                if *limit == 0 || usize::from(*limit) > MAX_AETHER_PHOTO_LIST_ITEMS {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data request_photo_list limit",
                    ));
                }
                if let Some(ref album_name) = album {
                    validate_aether_text(
                        album_name,
                        MAX_AETHER_PHOTO_ALBUM_BYTES,
                        false,
                        "aether_phone_data request_photo_list album",
                    )?;
                }
            }
            Self::PhotoListResponse { items, .. } => {
                if items.len() > MAX_AETHER_PHOTO_LIST_ITEMS {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_list_response items cap",
                    ));
                }
                let mut total_thumb_bytes = 0usize;
                for item in items {
                    item.validate()?;
                    total_thumb_bytes = total_thumb_bytes.saturating_add(item.thumb_jpeg.len());
                    if total_thumb_bytes > MAX_AETHER_PHOTO_LIST_TOTAL_THUMB_BYTES {
                        return Err(ProtocolError::InvalidField(
                            "aether_phone_data photo_list_response total thumbs cap",
                        ));
                    }
                }
            }
            Self::RequestPhotoFull { photo_id } => {
                validate_aether_required_id(photo_id, "aether_phone_data request_photo_full id")?;
            }
            Self::PhotoFullChunk {
                photo_id,
                file_name,
                total_size,
                offset,
                data,
                eof,
                sha256_hex,
            } => {
                validate_aether_required_id(photo_id, "aether_phone_data photo_full_chunk id")?;
                validate_aether_safe_file_name(
                    file_name,
                    MAX_AETHER_PHOTO_FILE_NAME_BYTES,
                    "aether_phone_data photo_full_chunk file_name",
                )?;
                if *total_size > MAX_AETHER_PHOTO_FULL_TOTAL_BYTES {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_full_chunk total_size",
                    ));
                }
                if data.len() > MAX_AETHER_PHOTO_FULL_CHUNK_BYTES {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_full_chunk data cap",
                    ));
                }
                if !*eof && data.is_empty() {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_full_chunk empty non-eof chunk",
                    ));
                }
                let Some(end) = offset.checked_add(data.len() as u64) else {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_full_chunk offset overflow",
                    ));
                };
                if *total_size == 0 {
                    if *offset > 0 || !data.is_empty() {
                        return Err(ProtocolError::InvalidField(
                            "aether_phone_data photo_full_chunk zero total_size with bytes",
                        ));
                    }
                } else if end > *total_size {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data photo_full_chunk exceeds total_size",
                    ));
                }
                if let Some(ref hex) = sha256_hex {
                    validate_aether_sha256_hex(
                        hex,
                        false,
                        "aether_phone_data photo_full_chunk sha256_hex",
                    )?;
                }
            }
            Self::RequestContacts { query, limit } => {
                validate_aether_text(
                    query,
                    MAX_AETHER_CONTACTS_QUERY_BYTES,
                    false,
                    "aether_phone_data request_contacts query",
                )?;
                if *limit == 0 || usize::from(*limit) > MAX_AETHER_CONTACTS_LIMIT {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data request_contacts limit",
                    ));
                }
            }
            Self::ContactsResponse { contacts, .. } => {
                if contacts.len() > MAX_AETHER_CONTACTS_LIMIT {
                    return Err(ProtocolError::InvalidField(
                        "aether_phone_data contacts_response contacts cap",
                    ));
                }
                for contact in contacts {
                    contact.validate()?;
                }
            }
            Self::DialPhone { phone_number } => {
                validate_aether_dial_phone_number(phone_number)?;
            }
            Self::TakeRemotePhoto { .. } => {}
            Self::RemotePhotoStatus { detail, .. } => {
                validate_aether_text(
                    detail,
                    MAX_AETHER_PHONE_DETAIL_BYTES,
                    false,
                    "aether_phone_data remote_photo_status detail",
                )?;
            }
        }
        Ok(())
    }
}

impl AetherPhoneData {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.schema_version != AETHER_CONTROL_SCHEMA_VERSION {
            return Err(ProtocolError::InvalidField(
                "aether_phone_data schema_version",
            ));
        }
        validate_aether_required_id(&self.request_id, "aether_phone_data request_id")?;
        self.payload.validate()?;
        Ok(())
    }
}

fn validate_companion_package_name(
    package_name: &str,
    field: &'static str,
) -> Result<(), ProtocolError> {
    if package_name.is_empty()
        || package_name.len() > MAX_AETHER_PACKAGE_NAME_BYTES
        || package_name.starts_with('.')
        || package_name.ends_with('.')
        || package_name.contains("..")
        || !package_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
    {
        return Err(ProtocolError::InvalidField(field));
    }
    Ok(())
}

impl AetherPhoneAppEntry {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_companion_package_name(
            &self.package_name,
            "aether_companion_v3 app package_name",
        )?;
        if self.label.trim().is_empty() {
            return Err(ProtocolError::InvalidField(
                "aether_companion_v3 app label",
            ));
        }
        validate_aether_text(
            &self.label,
            MAX_AETHER_APP_NAME_BYTES,
            false,
            "aether_companion_v3 app label",
        )?;
        Ok(())
    }
}

impl AetherDriveEntry {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if crate::velox_drive::validate_drive_rel_path(&self.rel_path).is_err() {
            return Err(ProtocolError::InvalidField(
                "aether_companion_v3 drive rel_path",
            ));
        }
        if self.sha256_hex.len() != 64
            || !self
                .sha256_hex
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ProtocolError::InvalidField(
                "aether_companion_v3 drive sha256_hex",
            ));
        }
        Ok(())
    }
}

impl AetherCompanionPayload {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::RequestAppIcon { package_name } => {
                validate_companion_package_name(
                    package_name,
                    "aether_companion_v3 request_app_icon package_name",
                )?;
            }
            Self::AppIconReport {
                package_name,
                png_bytes,
            } => {
                validate_companion_package_name(
                    package_name,
                    "aether_companion_v3 app_icon_report package_name",
                )?;
                if png_bytes.len() < 16
                    || png_bytes.len() > MAX_APP_ICON_PNG_BYTES
                    || !png_bytes.starts_with(PNG_MAGIC)
                {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 app_icon_report png_bytes",
                    ));
                }
            }
            Self::CallControl { .. } => {}
            Self::PcNotification {
                id,
                app_name,
                title,
                body,
                ..
            } => {
                validate_aether_required_id(id, "aether_companion_v3 pc_notification id")?;
                validate_aether_text(
                    app_name,
                    MAX_AETHER_APP_NAME_BYTES,
                    false,
                    "aether_companion_v3 pc_notification app_name",
                )?;
                validate_aether_text(
                    title,
                    MAX_AETHER_TITLE_BYTES,
                    false,
                    "aether_companion_v3 pc_notification title",
                )?;
                validate_aether_text(
                    body,
                    MAX_AETHER_NOTIFICATION_BODY_BYTES,
                    true,
                    "aether_companion_v3 pc_notification body",
                )?;
            }
            Self::GamepadModeRequest { controller_idx, .. } => {
                if *controller_idx >= MAX_GAMEPAD_CONTROLLERS {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 gamepad controller_idx",
                    ));
                }
            }
            Self::PhoneAppsRequest => {}
            Self::PhoneAppsReport { apps } => {
                if apps.len() > MAX_PHONE_APPS_LIST {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 phone_apps_report count",
                    ));
                }
                for app in apps {
                    app.validate()?;
                }
            }
            Self::LaunchPhoneApp { package_name, .. } => {
                validate_companion_package_name(
                    package_name,
                    "aether_companion_v3 launch_phone_app package_name",
                )?;
            }
            Self::WebcamControl {
                enabled,
                max_dim,
                fps,
                ..
            } => {
                if *enabled && (!(240..=1920).contains(max_dim) || !(1..=30).contains(fps)) {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 webcam_control bounds",
                    ));
                }
            }
            Self::WebcamJpegFrame {
                width,
                height,
                jpeg_bytes,
                ..
            } => {
                if !(64..=1920).contains(width) || !(64..=1920).contains(height) {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 webcam_jpeg_frame dimensions",
                    ));
                }
                if jpeg_bytes.len() < 2
                    || jpeg_bytes.len() > MAX_WEBCAM_JPEG_BYTES
                    || !jpeg_bytes.starts_with(&[0xFF, 0xD8])
                {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 webcam_jpeg_frame jpeg_bytes",
                    ));
                }
            }
            Self::BiometricUnlockRequest { reason, .. } => {
                validate_aether_text(
                    reason,
                    MAX_DISCONNECT_REASON_BYTES,
                    false,
                    "aether_companion_v3 biometric_unlock_request reason",
                )?;
            }
            Self::BiometricUnlockResponse { .. } => {}
            Self::DriveManifestRequest => {}
            Self::DriveManifestReport { entries } => {
                if entries.len() > MAX_DRIVE_MANIFEST_ENTRIES {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 drive_manifest_report count",
                    ));
                }
                for entry in entries {
                    entry.validate()?;
                }
            }
            Self::DrivePullFile { rel_path } => {
                if crate::velox_drive::validate_drive_rel_path(rel_path).is_err() {
                    return Err(ProtocolError::InvalidField(
                        "aether_companion_v3 drive_pull_file rel_path",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl AetherCompanionPacket {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.schema_version != AETHER_COMPANION_V3_SCHEMA_VERSION {
            return Err(ProtocolError::InvalidField(
                "aether_companion_v3 schema_version",
            ));
        }
        self.payload.validate()
    }
}

impl ControlMessage {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Hello {
                protocol_version,
                client_name,
                preferred_codec,
                max_width,
                max_height,
                max_fps,
                pairing_code,
                ..
            } => {
                if *protocol_version == 0 {
                    return Err(ProtocolError::InvalidField("protocol_version must be > 0"));
                }
                if client_name.is_empty()
                    || client_name.len() > MAX_CLIENT_NAME_BYTES
                    || has_disallowed_control_chars(client_name, false)
                {
                    return Err(ProtocolError::InvalidField("client_name"));
                }
                if let Some(code) = pairing_code {
                    if code.len() > MAX_PAIRING_FIELD_BYTES
                        || has_disallowed_control_chars(code, false)
                    {
                        return Err(ProtocolError::InvalidField("pairing_code"));
                    }
                }
                validate_video_codec(*preferred_codec)?;
                if *max_width == 0
                    || *max_width > MAX_VIDEO_DIMENSION
                    || *max_height == 0
                    || *max_height > MAX_VIDEO_DIMENSION
                {
                    return Err(ProtocolError::InvalidField("max_width/max_height"));
                }
                if *max_fps == 0 || *max_fps > MAX_VIDEO_FPS {
                    return Err(ProtocolError::InvalidField("max_fps"));
                }
            }
            Self::Welcome {
                protocol_version,
                selected_codec,
                width,
                height,
                fps,
                ..
            } => {
                if *protocol_version == 0 {
                    return Err(ProtocolError::InvalidField("protocol_version must be > 0"));
                }
                validate_video_codec(*selected_codec)?;
                if *width == 0
                    || *width > MAX_VIDEO_DIMENSION
                    || *height == 0
                    || *height > MAX_VIDEO_DIMENSION
                {
                    return Err(ProtocolError::InvalidField("width/height"));
                }
                if *fps == 0 || *fps > MAX_VIDEO_FPS {
                    return Err(ProtocolError::InvalidField("fps"));
                }
            }
            Self::BitrateHint { target_kbps } => {
                if *target_kbps == 0 {
                    return Err(ProtocolError::InvalidField("target_kbps must be > 0"));
                }
            }
            Self::Disconnect { reason } => {
                if reason.len() > MAX_DISCONNECT_REASON_BYTES
                    || has_disallowed_control_chars(reason, false)
                {
                    return Err(ProtocolError::InvalidField("disconnect reason"));
                }
            }
            Self::DisplayList {
                displays,
                active_index,
            } => {
                if displays.len() > MAX_DISPLAYS {
                    return Err(ProtocolError::InvalidField("display list count"));
                }
                if usize::from(*active_index) >= MAX_DISPLAYS {
                    return Err(ProtocolError::InvalidField("display active_index"));
                }
                let mut seen_indices = [false; MAX_DISPLAYS];
                for disp in displays {
                    disp.validate()?;
                    let slot = usize::from(disp.index);
                    if seen_indices[slot] {
                        return Err(ProtocolError::InvalidField("duplicate display index"));
                    }
                    seen_indices[slot] = true;
                }
                if !displays.is_empty() && !seen_indices[usize::from(*active_index)] {
                    return Err(ProtocolError::InvalidField("display active_index"));
                }
            }
            Self::SwitchDisplay { display_index } => {
                if usize::from(*display_index) >= MAX_DISPLAYS {
                    return Err(ProtocolError::InvalidField("display_index"));
                }
            }
            Self::HostTelemetry {
                active_display,
                display_count,
                ..
            } => {
                if usize::from(*display_count) > MAX_DISPLAYS {
                    return Err(ProtocolError::InvalidField("display_count"));
                }
                if usize::from(*active_display) >= MAX_DISPLAYS {
                    return Err(ProtocolError::InvalidField("active_display"));
                }
            }
            Self::RequestResolutionMode { mode } => {
                mode.validate()?;
            }
            Self::FriendRequest {
                from_tag,
                from_velox_id,
                from_name,
                from_os,
                from_port,
                from_lan_ip,
                from_tailscale_ip,
                from_cert_sha256,
                proposed_secret,
            } => {
                validate_wire_user_tag(from_tag, "friend_request from_tag")?;
                validate_wire_velox_id(from_velox_id, "friend_request from_velox_id")?;
                if from_name.is_empty()
                    || from_name.len() > MAX_CLIENT_NAME_BYTES
                    || has_disallowed_control_chars(from_name, false)
                {
                    return Err(ProtocolError::InvalidField("friend_request from_name"));
                }
                validate_wire_os(from_os, "friend_request from_os")?;
                if *from_port == 0 {
                    return Err(ProtocolError::InvalidField("friend_request from_port"));
                }
                validate_wire_opt_endpoint(from_lan_ip.as_deref(), "friend_request from_lan_ip")?;
                validate_wire_opt_endpoint(
                    from_tailscale_ip.as_deref(),
                    "friend_request from_tailscale_ip",
                )?;
                validate_wire_cert_sha256(from_cert_sha256, "friend_request from_cert_sha256")?;
                if !from_velox_id.eq_ignore_ascii_case(&derive_velox_id(from_cert_sha256)) {
                    return Err(ProtocolError::InvalidField(
                        "friend_request from_velox_id does not match from_cert_sha256",
                    ));
                }
                validate_wire_secret(proposed_secret, "friend_request proposed_secret")?;
            }
            Self::FriendRequestResponse {
                accepted,
                access,
                host_tag,
                host_velox_id,
                host_name,
                host_os,
                host_cert_sha256,
                granted_secret,
                reason,
            } => {
                validate_wire_user_tag(host_tag, "friend_request_response host_tag")?;
                validate_wire_velox_id(host_velox_id, "friend_request_response host_velox_id")?;
                if host_name.is_empty()
                    || host_name.len() > MAX_CLIENT_NAME_BYTES
                    || has_disallowed_control_chars(host_name, false)
                {
                    return Err(ProtocolError::InvalidField(
                        "friend_request_response host_name",
                    ));
                }
                validate_wire_os(host_os, "friend_request_response host_os")?;
                validate_wire_cert_sha256(
                    host_cert_sha256,
                    "friend_request_response host_cert_sha256",
                )?;
                if !host_velox_id.eq_ignore_ascii_case(&derive_velox_id(host_cert_sha256)) {
                    return Err(ProtocolError::InvalidField(
                        "friend_request_response host_velox_id does not match host_cert_sha256",
                    ));
                }
                if let Some(acc) = access {
                    if FriendAccess::parse_str(acc).is_none() {
                        return Err(ProtocolError::InvalidField(
                            "friend_request_response access",
                        ));
                    }
                }
                if let Some(sec) = granted_secret {
                    validate_wire_secret(sec, "friend_request_response granted_secret")?;
                }
                if let Some(r) = reason {
                    if r.len() > MAX_DISCONNECT_REASON_BYTES
                        || has_disallowed_control_chars(r, false)
                    {
                        return Err(ProtocolError::InvalidField(
                            "friend_request_response reason",
                        ));
                    }
                }
                if *accepted && (access.is_none() || granted_secret.is_none()) {
                    return Err(ProtocolError::InvalidField(
                        "friend_request_response accepted requires access and granted_secret",
                    ));
                }
            }
            Self::SetHostVolume { level_percent, .. } => {
                if *level_percent > 100 && *level_percent != HOST_VOLUME_KEEP_LEVEL {
                    return Err(ProtocolError::InvalidField(
                        "set_host_volume level_percent must be 0..=100 or 255 (keep)",
                    ));
                }
            }
            Self::OpenUrl { url } => {
                validate_safe_http_url(url)?;
            }
            Self::GamepadRumble { controller_idx, .. } => {
                if *controller_idx >= MAX_GAMEPAD_CONTROLLERS {
                    return Err(ProtocolError::InvalidField(
                        "gamepad_rumble controller_idx must be < 4",
                    ));
                }
            }
            Self::CursorShape(shape) => {
                shape.validate()?;
            }
            Self::LaserPing { color_idx, .. } => {
                if *color_idx >= MAX_LASER_COLOR_IDX {
                    return Err(ProtocolError::InvalidField(
                        "laser_ping color_idx must be < 8",
                    ));
                }
            }
            Self::ClipboardV2(payload) => {
                payload.validate()?;
            }
            Self::FileTransferV2(ctrl) => {
                ctrl.validate()?;
            }
            Self::MediaControlV2(ctrl) => {
                ctrl.validate()?;
            }
            Self::TelemetryV2(telemetry) => {
                telemetry.validate()?;
            }
            Self::RemoteInputV2(ctrl) => {
                ctrl.validate()?;
            }
            Self::KvmV2(ctrl) => {
                ctrl.validate()?;
            }
            Self::RezumeV2(handoff) => {
                handoff.validate()?;
            }
            Self::NotificationV2(notif) => {
                notif.validate()?;
            }
            Self::DropV2(drop_msg) => {
                drop_msg.validate()?;
            }
            Self::PhoneControlV2(phone_ctrl) => {
                phone_ctrl.validate()?;
            }
            Self::PhoneDataV2(phone_data) => {
                phone_data.validate()?;
            }
            Self::HostWolInfo {
                mac_address,
                lan_ip,
            } => {
                if mac_address.trim() != mac_address
                    || crate::wol::normalize_mac_address(mac_address).is_none()
                {
                    return Err(ProtocolError::InvalidField("host_wol_info mac_address"));
                }
                if let Some(ip_raw) = lan_ip.as_deref() {
                    if ip_raw.trim() != ip_raw || has_disallowed_control_chars(ip_raw, false) {
                        return Err(ProtocolError::InvalidField("host_wol_info lan_ip"));
                    }
                    let Ok(v4) = ip_raw.parse::<std::net::Ipv4Addr>() else {
                        return Err(ProtocolError::InvalidField("host_wol_info lan_ip"));
                    };
                    if !v4.is_private() && !v4.is_link_local() {
                        return Err(ProtocolError::InvalidField("host_wol_info lan_ip"));
                    }
                }
            }
            Self::CompanionV3(packet) => {
                packet.validate()?;
            }
            Self::RequestKeyframe
            | Self::Ping { .. }
            | Self::Pong { .. }
            | Self::ClientCapabilities { .. }
            | Self::SetAudioMute { .. }
            | Self::PowerAction { .. }
            | Self::MediaAction { .. }
            | Self::SetSessionMode { .. }
            | Self::SetChromaMode(_)
            | Self::SetPrivacyMode { .. } => {}
        }
        Ok(())
    }
}

impl InputEvent {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::TextInput { text } => {
                if text.is_empty()
                    || text.len() > MAX_TEXT_INPUT_BYTES
                    || has_disallowed_control_chars(text, true)
                {
                    return Err(ProtocolError::InvalidField("text_input"));
                }
            }
            Self::MouseMoveAbs { .. }
            | Self::MouseMoveRel { .. }
            | Self::MouseButton { .. }
            | Self::MouseScroll { .. }
            | Self::Key { .. }
            | Self::Touch { .. }
            | Self::AndroidAction { .. }
            | Self::SystemCommand {
                command: SystemCommand::SendCtrlAltDel,
            } => {}
        }
        Ok(())
    }
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

impl ClipboardPayload {
    /// Computes a deterministic 64-bit content hash over the actual payload data
    /// (never trusting the peer-supplied `hash` field).
    pub fn content_hash(&self) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        match self {
            Self::Text { content, .. } => fnv1a_update(FNV_OFFSET, content.as_bytes()),
            Self::ImagePng {
                width,
                height,
                png_bytes,
                ..
            } => {
                let mut h = fnv1a_update(FNV_OFFSET, b"VELOX_CLIP_IMG_V1\0");
                h = fnv1a_update(h, &width.to_be_bytes());
                h = fnv1a_update(h, &height.to_be_bytes());
                fnv1a_update(h, png_bytes)
            }
            Self::Files {
                transfer_id,
                names,
                total_bytes,
                ..
            } => {
                let mut h = fnv1a_update(FNV_OFFSET, b"VELOX_CLIP_FILES_V1\0");
                h = fnv1a_update(h, &transfer_id.to_be_bytes());
                h = fnv1a_update(h, &total_bytes.to_be_bytes());
                for name in names {
                    let len_u32 = u32::try_from(name.len()).unwrap_or(u32::MAX);
                    h = fnv1a_update(h, &len_u32.to_be_bytes());
                    h = fnv1a_update(h, name.as_bytes());
                }
                h
            }
        }
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Text { content, .. } => {
                if content.len() > MAX_CLIPBOARD_BYTES || content.contains('\0') {
                    return Err(ProtocolError::InvalidField("clipboard content"));
                }
            }
            Self::ImagePng {
                width,
                height,
                png_bytes,
                ..
            } => {
                if *width == 0
                    || *width > MAX_CLIPBOARD_IMAGE_DIMENSION
                    || *height == 0
                    || *height > MAX_CLIPBOARD_IMAGE_DIMENSION
                {
                    return Err(ProtocolError::InvalidField("clipboard image dimensions"));
                }
                if png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES || !png_bytes.starts_with(PNG_MAGIC)
                {
                    return Err(ProtocolError::InvalidField("clipboard image png"));
                }
            }
            Self::Files {
                transfer_id, names, ..
            } => {
                if *transfer_id == 0 {
                    return Err(ProtocolError::InvalidField("clipboard files transfer_id"));
                }
                if names.is_empty() || names.len() > MAX_CLIPBOARD_FILES {
                    return Err(ProtocolError::InvalidField("clipboard files count"));
                }
                for name in names {
                    if name.is_empty()
                        || name.len() > MAX_CLIPBOARD_FILE_NAME_BYTES
                        || has_disallowed_control_chars(name, false)
                        || name.contains('/')
                        || name.contains('\\')
                        || name == "."
                        || name == ".."
                    {
                        return Err(ProtocolError::InvalidField("clipboard file name"));
                    }
                }
            }
        }
        Ok(())
    }
}

impl PairingPayload {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.port == 0 {
            return Err(ProtocolError::InvalidField("pairing port must be > 0"));
        }
        if self.host.is_empty()
            || self.host.len() > MAX_PAIRING_FIELD_BYTES
            || has_disallowed_control_chars(&self.host, false)
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '@' | '#'))
        {
            return Err(ProtocolError::InvalidField("pairing host"));
        }
        if self.cert_sha256.len() != 64
            || !self.cert_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(ProtocolError::InvalidField("pairing cert_sha256"));
        }
        if self.pairing_code.is_empty()
            || self.pairing_code.len() > MAX_PAIRING_FIELD_BYTES
            || has_disallowed_control_chars(&self.pairing_code, false)
        {
            return Err(ProtocolError::InvalidField("pairing_code"));
        }
        Ok(())
    }
}

pub fn encode_message_with_limit<T: Serialize>(
    msg: &T,
    max_bytes: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let bytes = postcard::to_allocvec(msg).map_err(|e| ProtocolError::Codec(e.to_string()))?;
    if bytes.len() > max_bytes {
        return Err(ProtocolError::MessageTooLarge {
            actual: bytes.len(),
            max: max_bytes,
        });
    }
    Ok(bytes)
}

pub fn decode_message_with_limit<T: DeserializeOwned>(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<T, ProtocolError> {
    if bytes.len() > max_bytes {
        return Err(ProtocolError::MessageTooLarge {
            actual: bytes.len(),
            max: max_bytes,
        });
    }
    let (msg, remaining) =
        postcard::take_from_bytes(bytes).map_err(|e| ProtocolError::Codec(e.to_string()))?;
    if !remaining.is_empty() {
        return Err(ProtocolError::TrailingBytes(remaining.len()));
    }
    Ok(msg)
}

pub fn encode_message<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtocolError> {
    encode_message_with_limit(msg, MAX_CONTROL_MESSAGE_BYTES)
}

pub fn decode_message<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ProtocolError> {
    decode_message_with_limit(bytes, MAX_CONTROL_MESSAGE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_header_roundtrip() {
        let header = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: true,
            is_end_of_frame: true,
            codec: CodecId::Hevc,
            frame_id: 0x1234_5678,
            frag_idx: 2,
            frag_count: 3,
            timestamp_us: 987_654_321,
            payload_len: 1024,
        };
        let encoded = header.to_bytes().expect("valid header encodes");
        assert_eq!(encoded.len(), VIDEO_HEADER_LEN);
        let decoded = VideoPacketHeader::decode(&encoded).expect("valid header decodes");
        assert_eq!(header, decoded);
    }

    #[test]
    fn video_header_rejects_malformed_and_inconsistent_inputs() {
        assert!(matches!(
            VideoPacketHeader::decode(&[0u8; 8]),
            Err(ProtocolError::BufferTooShort { expected: 16, actual: 8 })
        ));

        let bad_idx = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: false,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 2,
            frag_count: 2,
            timestamp_us: 0,
            payload_len: 100,
        };
        assert!(matches!(
            bad_idx.to_bytes(),
            Err(ProtocolError::InvalidFragmentRange { .. })
        ));

        let excessive_frags = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: false,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 0,
            frag_count: MAX_FRAGMENTS + 1,
            timestamp_us: 0,
            payload_len: 100,
        };
        assert!(matches!(
            excessive_frags.to_bytes(),
            Err(ProtocolError::InvalidFragmentRange { .. })
        ));

        let bad_eof = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: true,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 0,
            frag_count: 3,
            timestamp_us: 0,
            payload_len: 100,
        };
        assert!(matches!(
            bad_eof.to_bytes(),
            Err(ProtocolError::InvalidEndOfFrameFlag { expected: false, actual: true })
        ));

        let bad_media_codec = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: true,
            codec: CodecId::Opus,
            frame_id: 1,
            frag_idx: 0,
            frag_count: 1,
            timestamp_us: 0,
            payload_len: 100,
        };
        assert!(matches!(
            bad_media_codec.to_bytes(),
            Err(ProtocolError::IncompatibleMediaCodec { .. })
        ));

        let audio_keyframe = VideoPacketHeader {
            media: MediaKind::Audio,
            is_keyframe: true,
            is_end_of_frame: true,
            codec: CodecId::Opus,
            frame_id: 1,
            frag_idx: 0,
            frag_count: 1,
            timestamp_us: 0,
            payload_len: 100,
        };
        assert!(matches!(
            audio_keyframe.to_bytes(),
            Err(ProtocolError::IncompatibleMediaCodec { .. })
        ));

        let oversize = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: true,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 0,
            frag_count: 1,
            timestamp_us: 0,
            payload_len: (MAX_DATAGRAM_PAYLOAD as u16) + 1,
        };
        assert!(matches!(
            oversize.to_bytes(),
            Err(ProtocolError::InvalidPayloadLen(_))
        ));

        // Reserved high bits (0xC0) must be rejected on decode.
        let mut raw = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: true,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 0,
            frag_count: 1,
            timestamp_us: 0,
            payload_len: 16,
        }
        .to_bytes()
        .expect("valid header");
        raw[0] |= 0x80;
        assert!(matches!(
            VideoPacketHeader::decode(&raw),
            Err(ProtocolError::ReservedFlagsSet(0x80))
        ));
    }

    #[test]
    fn control_and_input_postcard_roundtrip_and_trailing_bytes_rejected() {
        let msg = ControlMessage::Hello {
            protocol_version: crate::PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "Workstation-PC".to_owned(),
            preferred_codec: CodecId::Hevc,
            max_width: 2560,
            max_height: 1440,
            max_fps: 120,
            pairing_code: Some("ABCD-1234".to_owned()),
        };
        let mut wire = encode_message(&msg).expect("encode control");
        let parsed: ControlMessage = decode_message(&wire).expect("decode control");
        assert_eq!(msg, parsed);

        let welcome = ControlMessage::Welcome {
            protocol_version: crate::PROTOCOL_VERSION,
            host_platform: PlatformKind::Android,
            capabilities: DeviceCapabilities {
                supports_touch: true,
                supports_mouse_keyboard: false,
                supports_clipboard: true,
            },
            selected_codec: CodecId::H264,
            width: 1080,
            height: 2400,
            fps: 60,
        };
        let wire_welcome = encode_message(&welcome).expect("encode welcome");
        let parsed_welcome: ControlMessage =
            decode_message(&wire_welcome).expect("decode welcome");
        assert_eq!(welcome, parsed_welcome);

        wire.push(0xAA);
        assert!(matches!(
            decode_message::<ControlMessage>(&wire),
            Err(ProtocolError::TrailingBytes(1))
        ));

        for input in [
            InputEvent::Key {
                scan_code: 0x001C,
                extended: false,
                pressed: true,
            },
            InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Down,
                x_norm: 32_768,
                y_norm: 16_384,
            },
            InputEvent::AndroidAction {
                action: AndroidAction::Back,
            },
            InputEvent::TextInput {
                text: "ciao 🌍".to_owned(),
            },
            InputEvent::SystemCommand {
                command: SystemCommand::SendCtrlAltDel,
            },
        ] {
            let wire_in = encode_message(&input).expect("encode input");
            let parsed_in: InputEvent = decode_message(&wire_in).expect("decode input");
            parsed_in.validate().expect("valid input");
            assert_eq!(input, parsed_in);
        }

        // Verify postcard discriminant stability for v0.4.x backward wire compatibility:
        // MouseMoveAbs = 0, TextInput = 7, SystemCommand = 8 (appended at tail).
        let mouse_wire =
            encode_message(&InputEvent::MouseMoveAbs { x_norm: 0, y_norm: 0 }).expect("mouse wire");
        assert_eq!(mouse_wire[0], 0);
        let text_wire = encode_message(&InputEvent::TextInput {
            text: "a".to_owned(),
        })
        .expect("text wire");
        assert_eq!(text_wire[0], 7);
        let sys_wire = encode_message(&InputEvent::SystemCommand {
            command: SystemCommand::SendCtrlAltDel,
        })
        .expect("sys wire");
        assert_eq!(sys_wire[0], 8);
    }

    #[test]
    fn control_input_clipboard_and_pairing_validation_rejects_invalid_and_oversized() {
        // Oversized wire buffer rejected before deserializing.
        let oversized_wire = vec![0u8; MAX_CONTROL_MESSAGE_BYTES + 1];
        assert!(matches!(
            decode_message::<ControlMessage>(&oversized_wire),
            Err(ProtocolError::MessageTooLarge { .. })
        ));

        // Hello with audio codec (Opus) for video negotiation must fail.
        let bad_hello = ControlMessage::Hello {
            protocol_version: 1,
            client_platform: PlatformKind::Windows,
            client_name: "PC".to_owned(),
            preferred_codec: CodecId::Opus,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };
        assert!(matches!(
            bad_hello.validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // Welcome with zero resolution must fail.
        let bad_welcome = ControlMessage::Welcome {
            protocol_version: 1,
            host_platform: PlatformKind::Android,
            capabilities: DeviceCapabilities {
                supports_touch: true,
                supports_mouse_keyboard: false,
                supports_clipboard: true,
            },
            selected_codec: CodecId::H264,
            width: 0,
            height: 1080,
            fps: 60,
        };
        assert!(matches!(
            bad_welcome.validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // Empty, NUL-bearing, or oversized TextInput must fail.
        for bad_text in [
            String::new(),
            "hello\0world".to_owned(),
            "a".repeat(MAX_TEXT_INPUT_BYTES + 1),
        ] {
            assert!(matches!(
                InputEvent::TextInput { text: bad_text }.validate(),
                Err(ProtocolError::InvalidField("text_input"))
            ));
        }

        // Valid newline/tab text input passes.
        assert!(InputEvent::TextInput {
            text: "line1\n\tline2".to_owned(),
        }
        .validate()
        .is_ok());

        // Oversized clipboard and invalid pairing payload fail.
        assert!(matches!(
            ClipboardPayload::Text {
                hash: 1,
                content: "x".repeat(MAX_CLIPBOARD_BYTES + 1),
            }
            .validate(),
            Err(ProtocolError::InvalidField("clipboard content"))
        ));

        let bad_pairing = PairingPayload {
            host: "192.168.1.50".to_owned(),
            port: 0,
            cert_sha256: "a".repeat(64),
            pairing_code: "123456".to_owned(),
        };
        assert!(matches!(
            bad_pairing.validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        for bad_host in [
            "192.168.1.50 evil",
            "host/path",
            "host?query=1",
            "user@host",
            "host#frag",
            "host\tname",
        ] {
            let injected = PairingPayload {
                host: bad_host.to_owned(),
                port: 47984,
                cert_sha256: "a".repeat(64),
                pairing_code: "123456".to_owned(),
            };
            assert!(
                matches!(injected.validate(), Err(ProtocolError::InvalidField("pairing host"))),
                "expected invalid host for {bad_host:?}"
            );
        }

        let valid_pairing = PairingPayload {
            host: "192.168.1.50".to_owned(),
            port: 47984,
            cert_sha256: "0123456789abcdef".repeat(4),
            pairing_code: "VELOX-9942".to_owned(),
        };
        assert!(valid_pairing.validate().is_ok());
    }

    #[test]
    fn v08_control_message_extensions_roundtrip_discriminants_and_validation() {
        let cases: Vec<(u8, ControlMessage)> = vec![
            (
                7,
                ControlMessage::ClientCapabilities {
                    supports_fec: true,
                    supports_multi_display: true,
                },
            ),
            (
                8,
                ControlMessage::DisplayList {
                    displays: vec![
                        DisplayInfo {
                            index: 0,
                            name: "Primary OLED 2560x1440".to_owned(),
                            width: 2560,
                            height: 1440,
                            is_primary: true,
                        },
                        DisplayInfo {
                            index: 1,
                            name: "Secondary IPS 1920x1080".to_owned(),
                            width: 1920,
                            height: 1080,
                            is_primary: false,
                        },
                    ],
                    active_index: 1,
                },
            ),
            (9, ControlMessage::SwitchDisplay { display_index: 1 }),
            (
                10,
                ControlMessage::HostTelemetry {
                    capture_us: 1200,
                    encode_us: 3900,
                    active_display: 0,
                    display_count: 2,
                    zero_copy: true,
                    fec_active: true,
                },
            ),
            (
                11,
                ControlMessage::RequestResolutionMode {
                    mode: ResolutionRequestMode::MatchClient {
                        width: 1920,
                        height: 1080,
                    },
                },
            ),
            (12, ControlMessage::SetAudioMute { muted: true }),
        ];

        // Existing discriminants remain untouched (Disconnect == 6).
        let disc_wire = encode_message(&ControlMessage::Disconnect {
            reason: "bye".to_owned(),
        })
        .expect("encode disconnect");
        assert_eq!(disc_wire[0], 6);

        for (expected_tag, msg) in cases {
            msg.validate().expect("valid control message");
            let wire = encode_message(&msg).expect("encode");
            assert_eq!(wire[0], expected_tag, "discriminant mismatch for {msg:?}");
            let decoded: ControlMessage = decode_message(&wire).expect("decode");
            decoded.validate().expect("decoded valid");
            assert_eq!(decoded, msg);
        }

        // Validation rejections: too many displays, invalid name, control chars, oversized dims, bad index.
        let too_many: Vec<DisplayInfo> = (0..=MAX_DISPLAYS)
            .map(|i| DisplayInfo {
                index: (i % MAX_DISPLAYS) as u8,
                name: format!("Display {i}"),
                width: 1920,
                height: 1080,
                is_primary: i == 0,
            })
            .collect();
        assert!(ControlMessage::DisplayList {
            displays: too_many,
            active_index: 0,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::DisplayList {
            displays: vec![DisplayInfo {
                index: 0,
                name: "Bad\nName".to_owned(),
                width: 1920,
                height: 1080,
                is_primary: true,
            }],
            active_index: 0,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::DisplayList {
            displays: vec![DisplayInfo {
                index: 0,
                name: "x".repeat(MAX_DISPLAY_NAME_BYTES + 1),
                width: 1920,
                height: 1080,
                is_primary: true,
            }],
            active_index: 0,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::DisplayList {
            displays: vec![DisplayInfo {
                index: 0,
                name: "Monitor 1".to_owned(),
                width: MAX_VIDEO_DIMENSION + 1,
                height: 1080,
                is_primary: true,
            }],
            active_index: 0,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::DisplayList {
            displays: vec![DisplayInfo {
                index: 0,
                name: "Monitor 1".to_owned(),
                width: 1920,
                height: 1080,
                is_primary: true,
            }],
            active_index: 1,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::SwitchDisplay {
            display_index: MAX_DISPLAYS as u8,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::HostTelemetry {
            capture_us: 100,
            encode_us: 200,
            active_display: 0,
            display_count: (MAX_DISPLAYS as u8) + 1,
            zero_copy: true,
            fec_active: false,
        }
        .validate()
        .is_err());

        assert!(ControlMessage::RequestResolutionMode {
            mode: ResolutionRequestMode::Fixed {
                width: 0,
                height: 1080,
            },
        }
        .validate()
        .is_err());
    }

    #[test]
    fn v09_rich_clipboard_variants_discriminants_validation_and_content_hash() {
        // 1. Discriminant stability: Text = 0 (v0.8 compatible), ImagePng = 1, Files = 2.
        let text = ClipboardPayload::Text {
            hash: 999,
            content: "fn main() { println!(\"hello\"); }".to_owned(),
        };
        text.validate().expect("valid text");
        let text_wire = encode_message(&text).expect("encode text");
        assert_eq!(text_wire[0], 0);
        let decoded_text: ClipboardPayload = decode_message(&text_wire).expect("decode text");
        assert_eq!(decoded_text, text);

        // content_hash ignores peer-supplied hash field and matches audio::clipboard_hash for Text.
        let spoofed_text = ClipboardPayload::Text {
            hash: 123_456,
            content: "fn main() { println!(\"hello\"); }".to_owned(),
        };
        assert_eq!(text.content_hash(), spoofed_text.content_hash());
        assert_eq!(
            text.content_hash(),
            crate::audio::clipboard_hash("fn main() { println!(\"hello\"); }")
        );

        // Large text up to 2 MiB encodes/decodes with MAX_CLIPBOARD_MESSAGE_BYTES.
        let big_text = ClipboardPayload::Text {
            hash: 1,
            content: "a".repeat(MAX_CLIPBOARD_BYTES),
        };
        big_text.validate().expect("2 MiB text valid");
        let big_wire =
            encode_message_with_limit(&big_text, MAX_CLIPBOARD_MESSAGE_BYTES).expect("encode 2MiB");
        let big_dec: ClipboardPayload =
            decode_message_with_limit(&big_wire, MAX_CLIPBOARD_MESSAGE_BYTES).expect("decode 2MiB");
        assert_eq!(big_dec, big_text);
        // Control message cap (128 KiB) still rejects 2 MiB payload!
        assert!(matches!(
            encode_message(&big_text),
            Err(ProtocolError::MessageTooLarge { .. })
        ));

        // 2. ImagePng variant = discriminant 1.
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(&[0u8; 64]);
        let img = ClipboardPayload::ImagePng {
            hash: 1,
            width: 1920,
            height: 1080,
            png_bytes: png.clone(),
        };
        img.validate().expect("valid png");
        let img_wire =
            encode_message_with_limit(&img, MAX_CLIPBOARD_MESSAGE_BYTES).expect("encode img");
        assert_eq!(img_wire[0], 1);
        let img_dec: ClipboardPayload =
            decode_message_with_limit(&img_wire, MAX_CLIPBOARD_MESSAGE_BYTES).expect("decode img");
        assert_eq!(img_dec, img);

        let img_spoofed = ClipboardPayload::ImagePng {
            hash: u64::MAX,
            width: 1920,
            height: 1080,
            png_bytes: png.clone(),
        };
        assert_eq!(img.content_hash(), img_spoofed.content_hash());

        // Invalid ImagePng cases: bad magic, zero/excessive dims, > 8 MiB.
        assert!(ClipboardPayload::ImagePng {
            hash: 1,
            width: 100,
            height: 100,
            png_bytes: b"NOT_A_PNG_123456".to_vec(),
        }
        .validate()
        .is_err());
        assert!(ClipboardPayload::ImagePng {
            hash: 1,
            width: 0,
            height: 100,
            png_bytes: png.clone(),
        }
        .validate()
        .is_err());
        assert!(ClipboardPayload::ImagePng {
            hash: 1,
            width: MAX_CLIPBOARD_IMAGE_DIMENSION + 1,
            height: 100,
            png_bytes: png.clone(),
        }
        .validate()
        .is_err());
        let mut oversized_png = PNG_MAGIC.to_vec();
        oversized_png.resize(MAX_CLIPBOARD_IMAGE_BYTES + 1, 0xAB);
        assert!(ClipboardPayload::ImagePng {
            hash: 1,
            width: 100,
            height: 100,
            png_bytes: oversized_png,
        }
        .validate()
        .is_err());

        // 3. Files variant = discriminant 2.
        let files = ClipboardPayload::Files {
            hash: 7,
            transfer_id: 42,
            names: vec!["report.pdf".to_owned(), "MyProject".to_owned()],
            total_bytes: 12_345,
        };
        files.validate().expect("valid files");
        let files_wire =
            encode_message_with_limit(&files, MAX_CLIPBOARD_MESSAGE_BYTES).expect("encode files");
        assert_eq!(files_wire[0], 2);
        let files_dec: ClipboardPayload =
            decode_message_with_limit(&files_wire, MAX_CLIPBOARD_MESSAGE_BYTES)
                .expect("decode files");
        assert_eq!(files_dec, files);

        let files_spoofed = ClipboardPayload::Files {
            hash: 0,
            transfer_id: 42,
            names: vec!["report.pdf".to_owned(), "MyProject".to_owned()],
            total_bytes: 12_345,
        };
        assert_eq!(files.content_hash(), files_spoofed.content_hash());

        // Invalid Files cases: transfer_id == 0, empty names, > 256 names, traversal/slash/empty name.
        assert!(ClipboardPayload::Files {
            hash: 1,
            transfer_id: 0,
            names: vec!["a.txt".to_owned()],
            total_bytes: 1,
        }
        .validate()
        .is_err());
        assert!(ClipboardPayload::Files {
            hash: 1,
            transfer_id: 1,
            names: vec![],
            total_bytes: 0,
        }
        .validate()
        .is_err());
        assert!(ClipboardPayload::Files {
            hash: 1,
            transfer_id: 1,
            names: (0..=MAX_CLIPBOARD_FILES).map(|i| format!("f{i}.txt")).collect(),
            total_bytes: 100,
        }
        .validate()
        .is_err());
        for bad_name in ["", "..", ".", "a/b.txt", "a\\b.txt", "bad\0name"] {
            assert!(
                ClipboardPayload::Files {
                    hash: 1,
                    transfer_id: 1,
                    names: vec![bad_name.to_owned()],
                    total_bytes: 1,
                }
                .validate()
                .is_err(),
                "expected bad file name {bad_name:?} to fail"
            );
        }
    }

    #[test]
    fn friend_request_and_response_roundtrip_and_validate() {
        // Verify existing SetAudioMute discriminant stays unchanged (12) for wire compat.
        let mute_bytes = encode_message(&ControlMessage::SetAudioMute { muted: true })
            .expect("encode mute");
        assert_eq!(mute_bytes[0], 12);

        let fp = "a1b2c3d4".to_owned() + &"e".repeat(56);
        let req = ControlMessage::FriendRequest {
            from_tag: "Alice#12345".to_owned(),
            from_velox_id: "VLX-A1B2-C3D4".to_owned(),
            from_name: "Desktop-Main".to_owned(),
            from_os: "windows".to_owned(),
            from_port: 47984,
            from_lan_ip: Some("192.168.1.42".to_owned()),
            from_tailscale_ip: Some("100.64.10.5".to_owned()),
            from_cert_sha256: fp.clone(),
            proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
        };
        req.validate().expect("valid FriendRequest");
        let req_bytes = encode_message(&req).expect("encode FriendRequest");
        assert_eq!(req_bytes[0], 13);
        let req_dec: ControlMessage = decode_message(&req_bytes).expect("decode FriendRequest");
        assert_eq!(req_dec, req);

        let resp = ControlMessage::FriendRequestResponse {
            accepted: true,
            access: Some("unattended".to_owned()),
            host_tag: "HostPC#90123".to_owned(),
            host_velox_id: "VLX-A1B2-C3D4".to_owned(),
            host_name: "Studio RTX".to_owned(),
            host_os: "windows".to_owned(),
            host_cert_sha256: fp.clone(),
            granted_secret: Some("EEEE-FFFF-2222-3333".to_owned()),
            reason: None,
        };
        resp.validate().expect("valid FriendRequestResponse");
        let resp_bytes = encode_message(&resp).expect("encode FriendRequestResponse");
        assert_eq!(resp_bytes[0], 14);
        let resp_dec: ControlMessage =
            decode_message(&resp_bytes).expect("decode FriendRequestResponse");
        assert_eq!(resp_dec, resp);

        // Invalid tag, zero port, bad cert, or accepted without granted_secret fail validation.
        let mut bad_tag = req.clone();
        if let ControlMessage::FriendRequest {
            ref mut from_tag, ..
        } = bad_tag
        {
            *from_tag = "badtag".to_owned();
        }
        assert!(bad_tag.validate().is_err());

        let mut zero_port = req.clone();
        if let ControlMessage::FriendRequest {
            ref mut from_port, ..
        } = zero_port
        {
            *from_port = 0;
        }
        assert!(zero_port.validate().is_err());

        // Spoofed velox_id mismatched with from_cert_sha256 MUST be rejected (anti-overwrite).
        let mut spoofed_vid = req.clone();
        if let ControlMessage::FriendRequest {
            ref mut from_velox_id,
            ..
        } = spoofed_vid
        {
            *from_velox_id = "VLX-FFFF-FFFF".to_owned();
        }
        assert!(spoofed_vid.validate().is_err());

        // Unicode line separator and Bidi override chars in names/reasons MUST be rejected.
        for bad_name in ["Evil\u{202E}Admin", "Line\u{2028}Break", "Para\u{2029}Sep"] {
            let mut bad_bidi = req.clone();
            if let ControlMessage::FriendRequest {
                ref mut from_name, ..
            } = bad_bidi
            {
                *from_name = bad_name.to_owned();
            }
            assert!(bad_bidi.validate().is_err(), "expected {bad_name:?} rejected");
        }

        // Non-ASCII or punctuation in from_os MUST be rejected.
        for bad_os in ["win/11", "windows\n", "win\u{00E9}", "android@15"] {
            let mut bad = req.clone();
            if let ControlMessage::FriendRequest {
                ref mut from_os, ..
            } = bad
            {
                *from_os = bad_os.to_owned();
            }
            assert!(bad.validate().is_err(), "expected os {bad_os:?} rejected");
        }

        let bad_accept = ControlMessage::FriendRequestResponse {
            accepted: true,
            access: Some("unattended".to_owned()),
            host_tag: "HostPC#90123".to_owned(),
            host_velox_id: "VLX-A1B2-C3D4".to_owned(),
            host_name: "Studio RTX".to_owned(),
            host_os: "windows".to_owned(),
            host_cert_sha256: fp,
            granted_secret: None,
            reason: None,
        };
        assert!(bad_accept.validate().is_err());
    }

    #[test]
    fn v017_power_action_host_volume_and_tdv2_mouse_datagram_roundtrip() {
        // Discriminants appended strictly at tail: PowerAction = 15, SetHostVolume = 16.
        let lock_msg = ControlMessage::PowerAction {
            action: RemotePowerAction::Lock,
        };
        lock_msg.validate().expect("valid lock");
        let lock_wire = encode_message(&lock_msg).expect("encode lock");
        assert_eq!(lock_wire[0], 15);
        assert_eq!(
            decode_message::<ControlMessage>(&lock_wire).expect("decode lock"),
            lock_msg
        );

        let sleep_msg = ControlMessage::PowerAction {
            action: RemotePowerAction::Sleep,
        };
        sleep_msg.validate().expect("valid sleep");
        let sleep_wire = encode_message(&sleep_msg).expect("encode sleep");
        assert_eq!(sleep_wire[0], 15);
        assert_eq!(
            decode_message::<ControlMessage>(&sleep_wire).expect("decode sleep"),
            sleep_msg
        );

        let vol_msg = ControlMessage::SetHostVolume {
            level_percent: 65,
            muted: false,
        };
        vol_msg.validate().expect("valid volume");
        let vol_wire = encode_message(&vol_msg).expect("encode volume");
        assert_eq!(vol_wire[0], 16);
        assert_eq!(
            decode_message::<ControlMessage>(&vol_wire).expect("decode volume"),
            vol_msg
        );

        let max_vol = ControlMessage::SetHostVolume {
            level_percent: 100,
            muted: true,
        };
        max_vol.validate().expect("100% valid");
        let keep_vol = ControlMessage::SetHostVolume {
            level_percent: HOST_VOLUME_KEEP_LEVEL,
            muted: true,
        };
        keep_vol.validate().expect("keep-level mute valid");
        let bad_vol = ControlMessage::SetHostVolume {
            level_percent: 101,
            muted: false,
        };
        assert!(bad_vol.validate().is_err());

        // tdv2 zero-HoL mouse move datagram codec (13 bytes big-endian).
        let encoded = encode_mouse_move_datagram(0x0102_0304_0506_0708, 32_768, 65_535);
        assert_eq!(encoded.len(), INPUT_DATAGRAM_LEN);
        assert_eq!(encoded[0], INPUT_DATAGRAM_MAGIC);
        assert_eq!(
            &encoded[1..9],
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
        );
        assert_eq!(&encoded[9..11], &32_768u16.to_be_bytes());
        assert_eq!(&encoded[11..13], &65_535u16.to_be_bytes());
        assert_eq!(
            decode_mouse_move_datagram(&encoded),
            Some((0x0102_0304_0506_0708, 32_768, 65_535))
        );

        let edge = encode_mouse_move_datagram(u64::MAX, 0, u16::MAX);
        assert_eq!(decode_mouse_move_datagram(&edge), Some((u64::MAX, 0, u16::MAX)));

        // Reject wrong magic or wrong length.
        let mut wrong_magic = encoded;
        wrong_magic[0] = 0xFE;
        assert_eq!(decode_mouse_move_datagram(&wrong_magic), None);
        assert_eq!(decode_mouse_move_datagram(&encoded[..12]), None);
        assert_eq!(decode_mouse_move_datagram(&[]), None);
        let mut too_long = encoded.to_vec();
        too_long.push(0);
        assert_eq!(decode_mouse_move_datagram(&too_long), None);
    }

    #[test]
    fn v018_media_action_open_url_and_session_mode_discriminants_and_security() {
        // Verify existing SetHostVolume discriminant stays 16, and new variants are 17, 18, 19.
        let vol_wire = encode_message(&ControlMessage::SetHostVolume {
            level_percent: 50,
            muted: false,
        })
        .expect("encode volume");
        assert_eq!(vol_wire[0], 16);

        for action in [
            RemoteMediaAction::PlayPause,
            RemoteMediaAction::NextTrack,
            RemoteMediaAction::PrevTrack,
            RemoteMediaAction::Stop,
            RemoteMediaAction::VolumeUp,
            RemoteMediaAction::VolumeDown,
        ] {
            let msg = ControlMessage::MediaAction { action };
            msg.validate().expect("valid media action");
            let wire = encode_message(&msg).expect("encode media");
            assert_eq!(wire[0], 17);
            assert_eq!(
                decode_message::<ControlMessage>(&wire).expect("decode media"),
                msg
            );
        }

        let open_msg = ControlMessage::OpenUrl {
            url: "https://example.com/watch?v=123&t=45#top".to_owned(),
        };
        open_msg.validate().expect("valid open url");
        let open_wire = encode_message(&open_msg).expect("encode open url");
        assert_eq!(open_wire[0], 18);
        assert_eq!(
            decode_message::<ControlMessage>(&open_wire).expect("decode open url"),
            open_msg
        );

        let mode_msg = ControlMessage::SetSessionMode { kvm_only: true };
        mode_msg.validate().expect("valid session mode");
        let mode_wire = encode_message(&mode_msg).expect("encode mode");
        assert_eq!(mode_wire[0], 19);
        assert_eq!(
            decode_message::<ControlMessage>(&mode_wire).expect("decode mode"),
            mode_msg
        );

        // validate_safe_http_url: valid cases (trim + lowercase scheme normalization).
        assert_eq!(
            validate_safe_http_url("  HTTPS://Example.COM:8443/path?a=1&b=2#sec  ").expect("https"),
            "https://Example.COM:8443/path?a=1&b=2#sec"
        );
        assert_eq!(
            validate_safe_http_url("HTTP://a.b").expect("min len 10"),
            "http://a.b"
        );
        assert_eq!(
            validate_safe_http_url("http://[::1]:8080/health").expect("ipv6"),
            "http://[::1]:8080/health"
        );
        assert_eq!(
            validate_safe_http_url("https://example.com/watch?v=abc%20123&t=42#top")
                .expect("percent-encoded query"),
            "https://example.com/watch?v=abc%20123&t=42#top"
        );
        assert_eq!(
            validate_safe_http_url("http://[fe80::1]:8080/test").expect("ipv6 fe80"),
            "http://[fe80::1]:8080/test"
        );
        let max_len_url = format!("https://example.com/{}", "a".repeat(MAX_OPEN_URL_BYTES - 20));
        assert_eq!(max_len_url.len(), MAX_OPEN_URL_BYTES);
        assert!(validate_safe_http_url(&max_len_url).is_ok());

        // validate_safe_http_url: strict rejections (anti-RCE, XSS, Unicode best-fit, env-var expansion, command injection, oversize).
        let oversize = format!("https://example.com/{}", "a".repeat(MAX_OPEN_URL_BYTES));
        for bad_url in [
            "",
            "http://a",
            "https://a",
            "https://",
            "https:///path",
            "https://:8080/path",
            "https://example.com:0/path",
            "https://example.com:99999/path",
            "https://user@example.com/path",
            "file:///C:/Windows/System32/cmd.exe",
            "FILE:///etc/passwd",
            "javascript:alert(1)",
            "JavaScript:void(0)",
            "cmd://calc.exe",
            "ms-msdt:/id",
            "data:text/html,<script>alert(1)</script>",
            "ftp://example.com/file",
            "https://example.com/has space",
            "https://example.com/newline\n",
            "https://example.com/cr\r\n",
            "https://example.com/tab\t",
            "https://example.com/nul\0",
            "https://example.com/del\x7F",
            "https://example.com/bidi\u{202E}",
            "https://example.com/a\u{FF02}b",
            "https://example.com/a\u{FF3C}b",
            "https://example.com/a\u{FF07}b",
            "https://example.com/a\u{FF1C}b",
            "https://example.com/a\u{FF1E}b",
            "https://example.com/a\u{FF5C}b",
            "https://example.com/caf\u{00E9}",
            "\u{00A0}https://example.com/nbsp",
            "https://example.com/%COMSPEC%",
            "https://example.com/%USERPROFILE%",
            "https://example.com/%1",
            "https://example.com/%2",
            "https://example.com/%",
            "https://example.com/a%20b%",
            "https://example.com/%%20",
            "https://example.com/a^b",
            "https://example.com/{x}",
            "https://example.com/[x]",
            "http://[fe80::1]:8080/test?a=[1]",
            "http://[:::]/bad-ipv6",
            "https://example.com/\"&calc",
            "https://example.com/'test",
            "https://example.com/`whoami`",
            "https://example.com/$ENV",
            "https://example.com/|cmd",
            "https://example.com/<tag>",
            "https://example.com/\\share",
            oversize.as_str(),
        ] {
            assert!(
                validate_safe_http_url(bad_url).is_err(),
                "expected URL {bad_url:?} to be rejected"
            );
            assert!(
                ControlMessage::OpenUrl {
                    url: bad_url.to_owned()
                }
                .validate()
                .is_err(),
                "expected ControlMessage::OpenUrl({bad_url:?}) to fail validate()"
            );
        }
    }

    #[test]
    fn v020_av1_chroma_privacy_gamepad_and_mic_wire_compat() {
        // 1. CodecId backward compatibility: H264=1, Hevc=2, Opus=3, Av1=4.
        assert_eq!(CodecId::H264 as u8, 1);
        assert_eq!(CodecId::Hevc as u8, 2);
        assert_eq!(CodecId::Opus as u8, 3);
        assert_eq!(CodecId::Av1 as u8, 4);
        assert_eq!(CodecId::try_from(4), Ok(CodecId::Av1));
        assert!(CodecId::Av1.is_video());
        assert!(!CodecId::Opus.is_video());
        assert_eq!(CodecId::Av1.as_str(), "av1");
        assert_eq!(CodecId::Av1.to_string(), "AV1");
        assert_eq!(CodecId::parse_str("AV1"), Some(CodecId::Av1));
        assert_eq!(CodecId::parse_str("av01"), Some(CodecId::Av1));

        // VideoPacketHeader accepts Av1 for video.
        let av1_hdr = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: true,
            is_end_of_frame: true,
            codec: CodecId::Av1,
            frame_id: 99,
            frag_idx: 0,
            frag_count: 1,
            timestamp_us: 16_666,
            payload_len: 512,
        };
        let encoded_hdr = av1_hdr.to_bytes().expect("av1 header encodes");
        assert_eq!(encoded_hdr[1], 4);
        assert_eq!(VideoPacketHeader::decode(&encoded_hdr), Ok(av1_hdr));

        // Hello/Welcome accept CodecId::Av1.
        let hello_av1 = ControlMessage::Hello {
            protocol_version: crate::PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "WarpClient".to_owned(),
            preferred_codec: CodecId::Av1,
            max_width: 2560,
            max_height: 1440,
            max_fps: 120,
            pairing_code: None,
        };
        hello_av1.validate().expect("av1 hello valid");
        let hello_wire = encode_message(&hello_av1).expect("encode av1 hello");
        assert_eq!(
            decode_message::<ControlMessage>(&hello_wire).expect("decode av1 hello"),
            hello_av1
        );

        // 2. New ControlMessage variants appended strictly at tail: 20, 21, 22.
        let chroma_msg = ControlMessage::SetChromaMode(ChromaMode::Sharp444);
        chroma_msg.validate().expect("chroma valid");
        let chroma_wire = encode_message(&chroma_msg).expect("encode chroma");
        assert_eq!(chroma_wire[0], 20);
        assert_eq!(
            decode_message::<ControlMessage>(&chroma_wire).expect("decode chroma"),
            chroma_msg
        );
        assert_eq!(ChromaMode::default(), ChromaMode::Standard420);
        assert_eq!(ChromaMode::Sharp444.as_str(), "sharp_444");
        assert_eq!(ChromaMode::Sharp444.to_string(), "4:4:4");
        assert_eq!(ChromaMode::parse_str("444"), Some(ChromaMode::Sharp444));
        assert_eq!(ChromaMode::parse_str("4:2:0"), Some(ChromaMode::Standard420));

        let privacy_msg = ControlMessage::SetPrivacyMode { enabled: true };
        privacy_msg.validate().expect("privacy valid");
        let privacy_wire = encode_message(&privacy_msg).expect("encode privacy");
        assert_eq!(privacy_wire[0], 21);
        assert_eq!(
            decode_message::<ControlMessage>(&privacy_wire).expect("decode privacy"),
            privacy_msg
        );

        let rumble_msg = ControlMessage::GamepadRumble {
            controller_idx: 3,
            large_motor: 200,
            small_motor: 120,
        };
        rumble_msg.validate().expect("rumble idx 3 valid");
        let rumble_wire = encode_message(&rumble_msg).expect("encode rumble");
        assert_eq!(rumble_wire[0], 22);
        assert_eq!(
            decode_message::<ControlMessage>(&rumble_wire).expect("decode rumble"),
            rumble_msg
        );
        assert!(ControlMessage::GamepadRumble {
            controller_idx: 4,
            large_motor: 100,
            small_motor: 50,
        }
        .validate()
        .is_err());

        // 3. Gamepad 14-byte datagram (0x47 'G') roundtrip & validation.
        let gp = GamepadState {
            controller_idx: 2,
            buttons: 0xA55A,
            left_trigger: 128,
            right_trigger: 255,
            thumb_lx: -32_768,
            thumb_ly: 32_767,
            thumb_rx: -1234,
            thumb_ry: 5678,
        };
        let gp_wire = encode_gamepad_datagram(gp).expect("encode gamepad");
        assert_eq!(gp_wire.len(), GAMEPAD_DATAGRAM_LEN);
        assert_eq!(gp_wire[0], GAMEPAD_DATAGRAM_MAGIC);
        assert_eq!(gp_wire[1], 2);
        assert_eq!(decode_gamepad_datagram(&gp_wire), Some(gp));

        let mut bad_gp = gp;
        bad_gp.controller_idx = 4;
        assert!(encode_gamepad_datagram(bad_gp).is_err());
        let mut bad_wire = gp_wire;
        bad_wire[1] = 4;
        assert_eq!(decode_gamepad_datagram(&bad_wire), None);
        let mut bad_magic = gp_wire;
        bad_magic[0] = 0x49;
        assert_eq!(decode_gamepad_datagram(&bad_magic), None);
        assert_eq!(decode_gamepad_datagram(&gp_wire[..13]), None);

        // 4. Mic datagram (0x4D 'M') roundtrip & cap checks.
        let opus_sample = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x42];
        let mic_wire = encode_mic_datagram(0x1234, &opus_sample).expect("encode mic");
        assert_eq!(mic_wire[0], MIC_DATAGRAM_MAGIC);
        assert_eq!(&mic_wire[1..3], &[0x12, 0x34]);
        assert_eq!(decode_mic_datagram(&mic_wire), Some((0x1234, opus_sample.as_slice())));
        assert!(encode_mic_datagram(1, &[]).is_err());
        assert!(encode_mic_datagram(1, &vec![0u8; MAX_MIC_OPUS_BYTES + 1]).is_err());
        assert_eq!(decode_mic_datagram(&[MIC_DATAGRAM_MAGIC, 0, 1]), None);
        assert_eq!(
            decode_mic_datagram(&vec![MIC_DATAGRAM_MAGIC; MAX_MIC_DATAGRAM_LEN + 1]),
            None
        );
    }

    #[test]
    fn v022_cursor_shape_and_laser_ping_wire_compat_and_validation() {
        assert_eq!(MAX_CURSOR_SHAPE_DIM, 64);
        assert_eq!(MAX_CURSOR_RGBA_BYTES, 16_384);
        const { assert!(MAX_CONTROL_MESSAGE_BYTES >= 20_480) };

        // Full 64x64 RGBA cursor shape encodes cleanly under MAX_CONTROL_MESSAGE_BYTES at wire tag 23.
        let full_cursor = CursorShapeData {
            visible: true,
            width: 64,
            height: 64,
            hotspot_x: 63,
            hotspot_y: 0,
            shape_hash: 0xDEAD_BEEF_CAFE_BABE,
            rgba: vec![0xAB; MAX_CURSOR_RGBA_BYTES],
        };
        let msg = ControlMessage::CursorShape(full_cursor.clone());
        msg.validate().expect("64x64 cursor shape valid");
        let wire = encode_message(&msg).expect("encode 64x64 cursor shape");
        assert_eq!(wire[0], 23);
        assert!(wire.len() <= MAX_CONTROL_MESSAGE_BYTES);
        assert_eq!(
            decode_message::<ControlMessage>(&wire).expect("decode 64x64 cursor shape"),
            msg
        );

        // Hidden 0x0 cursor with empty rgba is valid.
        let hidden = CursorShapeData {
            visible: false,
            width: 0,
            height: 0,
            hotspot_x: 0,
            hotspot_y: 0,
            shape_hash: 0,
            rgba: Vec::new(),
        };
        hidden.validate().expect("hidden 0x0 cursor valid");
        let hidden_msg = ControlMessage::CursorShape(hidden);
        let hidden_wire = encode_message(&hidden_msg).expect("encode hidden cursor");
        assert_eq!(hidden_wire[0], 23);
        assert_eq!(
            decode_message::<ControlMessage>(&hidden_wire).expect("decode hidden cursor"),
            hidden_msg
        );

        // Invalid cursor shapes MUST fail validate().
        for bad in [
            CursorShapeData {
                visible: true,
                width: 0,
                height: 0,
                hotspot_x: 0,
                hotspot_y: 0,
                shape_hash: 1,
                rgba: Vec::new(),
            },
            CursorShapeData {
                visible: true,
                width: 65,
                height: 1,
                hotspot_x: 0,
                hotspot_y: 0,
                shape_hash: 2,
                rgba: vec![0u8; 65 * 4],
            },
            CursorShapeData {
                visible: true,
                width: 16,
                height: 16,
                hotspot_x: 16,
                hotspot_y: 0,
                shape_hash: 3,
                rgba: vec![0u8; 16 * 16 * 4],
            },
            CursorShapeData {
                visible: true,
                width: 16,
                height: 16,
                hotspot_x: 0,
                hotspot_y: 16,
                shape_hash: 4,
                rgba: vec![0u8; 16 * 16 * 4],
            },
            CursorShapeData {
                visible: true,
                width: 16,
                height: 16,
                hotspot_x: 1,
                hotspot_y: 1,
                shape_hash: 5,
                rgba: vec![0u8; 16 * 16 * 4 - 4],
            },
            CursorShapeData {
                visible: false,
                width: 0,
                height: 0,
                hotspot_x: 0,
                hotspot_y: 0,
                shape_hash: 6,
                rgba: vec![1, 2, 3, 4],
            },
            CursorShapeData {
                visible: false,
                width: 0,
                height: 0,
                hotspot_x: 1,
                hotspot_y: 0,
                shape_hash: 7,
                rgba: Vec::new(),
            },
        ] {
            assert!(bad.validate().is_err(), "expected invalid cursor: {bad:?}");
            assert!(ControlMessage::CursorShape(bad).validate().is_err());
        }

        // LaserPing wire tag 24: color_idx 0..8 valid, >= 8 rejected.
        for c in 0..8u8 {
            let ping = ControlMessage::LaserPing {
                x_norm: 32_768,
                y_norm: 65_535,
                color_idx: c,
            };
            ping.validate().expect("valid laser ping");
            let wire = encode_message(&ping).expect("encode laser ping");
            assert_eq!(wire[0], 24);
            assert_eq!(
                decode_message::<ControlMessage>(&wire).expect("decode laser ping"),
                ping
            );
        }
        assert!(ControlMessage::LaserPing {
            x_norm: 0,
            y_norm: 0,
            color_idx: 8,
        }
        .validate()
        .is_err());
        assert!(ControlMessage::LaserPing {
            x_norm: 100,
            y_norm: 200,
            color_idx: 255,
        }
        .validate()
        .is_err());
    }

    fn sample_valid_sha256() -> String {
        "0123456789abcdef".repeat(4)
    }

    fn sample_aether_clipboard() -> AetherClipboardPayload {
        AetherClipboardPayload {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            entry_id: "clip-01JABC1234".to_owned(),
            mime: "text/plain".to_owned(),
            content_utf8: "Hello Aether\n\tclipboard!".to_owned(),
            sha256_hex: sample_valid_sha256(),
            source_device: "Studio RTX".to_owned(),
            timestamp_ms: 1_735_468_800_000,
            sensitive_redacted: false,
        }
    }

    fn sample_aether_file_transfer() -> AetherFileTransferControl {
        AetherFileTransferControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            transfer_id: "xfer-9001".to_owned(),
            action: AetherFileTransferAction::Offer,
            root_name: "project-archive.zip".to_owned(),
            total_files: 12,
            total_bytes: 1_048_576,
            transferred_bytes: 262_144,
            sha256_hex: Some(sample_valid_sha256()),
        }
    }

    fn sample_aether_media() -> AetherMediaControl {
        AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: Some(RemoteMediaAction::PlayPause),
            volume_percent: Some(72),
            muted: Some(false),
            playback_state: Some(AetherMediaPlaybackState {
                is_playing: true,
                title: "Midnight City".to_owned(),
                artist: "M83".to_owned(),
                position_ms: 42_000,
                duration_ms: 243_000,
            }),
        }
    }

    fn sample_aether_telemetry() -> AetherDeviceTelemetry {
        AetherDeviceTelemetry {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: Some(88),
            charging: true,
            rtt_ms: Some(4),
            network_kind: AetherNetworkKind::Lan,
            cpu_pct: Some(24),
            gpu_pct: Some(61),
            wol_capable: true,
        }
    }

    fn sample_aether_remote_input() -> AetherRemoteInputControl {
        AetherRemoteInputControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            mode: AetherRemoteInputMode::TouchpadOnly,
            video_enabled: false,
            haptics_enabled: true,
        }
    }

    fn sample_aether_kvm() -> AetherKvmControl {
        AetherKvmControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherKvmAction::EdgeEnter,
            edge: Some(AetherKvmEdge::Right),
            display_index: 1,
            norm_pos: 32_768,
            monitor_count: 2,
        }
    }

    fn sample_aether_rezume() -> AetherRezumeHandoff {
        AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rez-42".to_owned(),
            kind: AetherRezumeKind::Url,
            title: "Rust RFC".to_owned(),
            payload: "https://example.com/rfc?page=1#summary".to_owned(),
            position_secs: Some(95),
            source_device: "Pixel 9 Pro".to_owned(),
        }
    }

    fn sample_aether_notification() -> AetherNotificationBridge {
        AetherNotificationBridge {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: "notif-77".to_owned(),
            action: AetherNotificationAction::Posted,
            app_name: "Signal".to_owned(),
            package_name: "org.thoughtcrime.securesms".to_owned(),
            title: "Alex".to_owned(),
            body: "Ci vediamo alle 18?\nPorto il cavo USB-C.".to_owned(),
            timestamp_ms: 1_735_468_801_234,
            reply_text: None,
        }
    }

    fn sample_aether_drop() -> AetherDropMessage {
        AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drop-0194-abcd".to_owned(),
            sender_device: "Pixel-9-Pro".to_owned(),
            target_device: Some("Workstation-PC".to_owned()),
            kind: AetherDropKind::Text,
            text: "Appunti rapidi:\n- controllo build".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_735_468_900,
        }
    }

    fn sample_aether_phone_control() -> AetherPhoneControl {
        AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::StateReport {
                dnd_enabled: false,
                torch_on: true,
                ringer_mode: AetherRingerMode::Vibrate,
                media_volume_pct: 65,
                call_state: AetherCallState::Ringing,
                caller_label: Some("Mario Rossi".to_owned()),
                battery_pct: Some(82),
                charging: true,
                storage_used_gb: Some(96),
                storage_total_gb: Some(256),
                network_label: Some("Wi-Fi 6E".to_owned()),
            },
            timestamp_unix: 1_735_469_000,
        }
    }

    fn sample_aether_phone_data() -> AetherPhoneData {
        AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-phone-001".to_owned(),
            payload: AetherPhoneDataPayload::SmsThreadsResponse {
                threads: vec![AetherSmsThread {
                    thread_id: "thr-42".to_owned(),
                    address: "+39 333 1234567".to_owned(),
                    contact_name: Some("Luca Bianchi".to_owned()),
                    snippet: "Arrivo tra 5 minuti".to_owned(),
                    unread_count: 1,
                    timestamp_unix: 1_735_469_100,
                    messages: vec![AetherSmsMessage {
                        id: "msg-1".to_owned(),
                        address: "+39 333 1234567".to_owned(),
                        contact_name: Some("Luca Bianchi".to_owned()),
                        body: "Arrivo tra 5 minuti\nA dopo!".to_owned(),
                        incoming: true,
                        timestamp_unix: 1_735_469_100,
                    }],
                }],
                permission_missing: false,
            },
            timestamp_unix: 1_735_469_101,
        }
    }

    #[test]
    fn aether_v2_control_messages_roundtrip_and_discriminants() {
        let cases = [
            (25u8, ControlMessage::ClipboardV2(sample_aether_clipboard())),
            (
                26,
                ControlMessage::FileTransferV2(sample_aether_file_transfer()),
            ),
            (27, ControlMessage::MediaControlV2(sample_aether_media())),
            (28, ControlMessage::TelemetryV2(sample_aether_telemetry())),
            (
                29,
                ControlMessage::RemoteInputV2(sample_aether_remote_input()),
            ),
            (30, ControlMessage::KvmV2(sample_aether_kvm())),
            (31, ControlMessage::RezumeV2(sample_aether_rezume())),
            (
                32,
                ControlMessage::NotificationV2(sample_aether_notification()),
            ),
            (33, ControlMessage::DropV2(sample_aether_drop())),
            (
                34,
                ControlMessage::PhoneControlV2(sample_aether_phone_control()),
            ),
            (35, ControlMessage::PhoneDataV2(sample_aether_phone_data())),
        ];

        for (expected_tag, msg) in cases {
            msg.validate().expect("valid Aether v2 control message");
            let wire = encode_message(&msg).expect("encode Aether v2 control message");
            assert_eq!(
                wire[0], expected_tag,
                "wire tag mismatch for Aether v2 variant {msg:?}"
            );
            assert!(wire.len() <= MAX_CONTROL_MESSAGE_BYTES);
            let decoded: ControlMessage =
                decode_message(&wire).expect("decode Aether v2 control message");
            decoded.validate().expect("decoded Aether v2 message valid");
            assert_eq!(decoded, msg);
        }

        // Max-size 64 KiB clipboard payload + redacted empty sha256 both fit within control cap.
        let mut max_clip = sample_aether_clipboard();
        max_clip.content_utf8 = "x".repeat(MAX_AETHER_CLIPBOARD_UTF8_BYTES);
        max_clip.sha256_hex.clear();
        let max_clip_msg = ControlMessage::ClipboardV2(max_clip);
        max_clip_msg.validate().expect("64 KiB ClipboardV2 valid");
        let max_clip_wire = encode_message(&max_clip_msg).expect("encode 64 KiB ClipboardV2");
        assert_eq!(max_clip_wire[0], 25);
        assert!(max_clip_wire.len() <= MAX_CONTROL_MESSAGE_BYTES);
        assert_eq!(
            decode_message::<ControlMessage>(&max_clip_wire).expect("decode 64 KiB ClipboardV2"),
            max_clip_msg
        );

        // MediaControlV2 accepts HOST_VOLUME_KEEP_LEVEL (255).
        let mut keep_media = sample_aether_media();
        keep_media.volume_percent = Some(HOST_VOLUME_KEEP_LEVEL);
        keep_media.muted = Some(true);
        keep_media.validate().expect("keep-level media valid");

        // FileTransferV2 allows total_bytes == 0 with non-zero transferred_bytes and empty root_name on Cancel.
        let mut cancel_xfer = sample_aether_file_transfer();
        cancel_xfer.action = AetherFileTransferAction::Cancel;
        cancel_xfer.root_name.clear();
        cancel_xfer.total_bytes = 0;
        cancel_xfer.transferred_bytes = 4096;
        cancel_xfer.sha256_hex = None;
        cancel_xfer.validate().expect("cancel transfer valid");

        // KvmV2 accepts monitor_count == 0 with display_index == 0 and max 16 monitors.
        let mut kvm_unknown_count = sample_aether_kvm();
        kvm_unknown_count.monitor_count = 0;
        kvm_unknown_count.display_index = 0;
        kvm_unknown_count.validate().expect("monitor_count 0 valid");
        let mut kvm_max = sample_aether_kvm();
        kvm_max.monitor_count = MAX_AETHER_KVM_MONITORS;
        kvm_max.display_index = MAX_AETHER_KVM_MONITORS - 1;
        kvm_max.validate().expect("16 monitors valid");

        // RezumeV2 supports MediaTimestamp, TextNote, and FilePath.
        for (kind, payload) in [
            (AetherRezumeKind::MediaTimestamp, "spotify:track:12345"),
            (AetherRezumeKind::TextNote, "Line 1\n\tLine 2"),
            (AetherRezumeKind::FilePath, "C:\\Users\\Alice\\notes.md"),
        ] {
            let mut h = sample_aether_rezume();
            h.kind = kind;
            h.payload = payload.to_owned();
            h.validate().expect("valid non-url rezume handoff");
        }

        // NotificationV2 QuickReply with non-empty reply_text and Dismissed with empty title/body.
        let mut quick_reply = sample_aether_notification();
        quick_reply.action = AetherNotificationAction::QuickReply;
        quick_reply.reply_text = Some("Arrivo subito!".to_owned());
        quick_reply.validate().expect("valid quick reply");

        let mut dismissed = sample_aether_notification();
        dismissed.action = AetherNotificationAction::Dismissed;
        dismissed.app_name.clear();
        dismissed.title.clear();
        dismissed.body.clear();
        dismissed.validate().expect("valid dismissed notification");
    }

    #[test]
    fn aether_v2_preserves_legacy_control_message_wire_tags() {
        let hello = ControlMessage::Hello {
            protocol_version: crate::PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "LegacyClient".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };
        let hello_wire = encode_message(&hello).expect("encode Hello");
        assert_eq!(hello_wire[0], 0);
        assert_eq!(
            decode_message::<ControlMessage>(&hello_wire).expect("decode Hello"),
            hello
        );

        let welcome = ControlMessage::Welcome {
            protocol_version: crate::PROTOCOL_VERSION,
            host_platform: PlatformKind::Windows,
            capabilities: DeviceCapabilities {
                supports_touch: false,
                supports_mouse_keyboard: true,
                supports_clipboard: true,
            },
            selected_codec: CodecId::Hevc,
            width: 2560,
            height: 1440,
            fps: 120,
        };
        let welcome_wire = encode_message(&welcome).expect("encode Welcome");
        assert_eq!(welcome_wire[0], 1);
        assert_eq!(
            decode_message::<ControlMessage>(&welcome_wire).expect("decode Welcome"),
            welcome
        );

        // Unit variant RequestKeyframe remains exact single byte `[2]`.
        let keyframe_wire = encode_message(&ControlMessage::RequestKeyframe).expect("encode kf");
        assert_eq!(keyframe_wire, [2]);

        let cursor = ControlMessage::CursorShape(CursorShapeData {
            visible: true,
            width: 1,
            height: 1,
            hotspot_x: 0,
            hotspot_y: 0,
            shape_hash: 1,
            rgba: vec![255, 255, 255, 255],
        });
        let cursor_wire = encode_message(&cursor).expect("encode CursorShape");
        assert_eq!(cursor_wire[0], 23);
        assert_eq!(
            decode_message::<ControlMessage>(&cursor_wire).expect("decode CursorShape"),
            cursor
        );

        let laser = ControlMessage::LaserPing {
            x_norm: 0,
            y_norm: 0,
            color_idx: 0,
        };
        let laser_wire = encode_message(&laser).expect("encode LaserPing");
        assert_eq!(laser_wire, [24, 0, 0, 0]);
        assert_eq!(
            decode_message::<ControlMessage>(&laser_wire).expect("decode LaserPing"),
            laser
        );
    }

    #[test]
    fn aether_v2_validation_rejects_invalid_versions_bounds_urls_and_control_chars() {
        // 1. schema_version == 0 and schema_version == 99 rejected on ALL 8 variants.
        for bad_ver in [0u8, 99u8] {
            let expected_field = if bad_ver == 0 {
                "schema_version must be > 0"
            } else {
                "unsupported schema_version"
            };

            let mut c = sample_aether_clipboard();
            c.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::ClipboardV2(c).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut f = sample_aether_file_transfer();
            f.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::FileTransferV2(f).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut m = sample_aether_media();
            m.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::MediaControlV2(m).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut t = sample_aether_telemetry();
            t.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::TelemetryV2(t).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut r = sample_aether_remote_input();
            r.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::RemoteInputV2(r).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut k = sample_aether_kvm();
            k.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::KvmV2(k).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut z = sample_aether_rezume();
            z.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::RezumeV2(z).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );

            let mut n = sample_aether_notification();
            n.schema_version = bad_ver;
            assert_eq!(
                ControlMessage::NotificationV2(n).validate(),
                Err(ProtocolError::InvalidField(expected_field))
            );
        }

        // 2. TelemetryV2 out-of-range percentages.
        let mut bad_batt = sample_aether_telemetry();
        bad_batt.battery_pct = Some(101);
        assert!(matches!(
            ControlMessage::TelemetryV2(bad_batt).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_cpu = sample_aether_telemetry();
        bad_cpu.cpu_pct = Some(101);
        assert!(matches!(
            ControlMessage::TelemetryV2(bad_cpu).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_gpu = sample_aether_telemetry();
        bad_gpu.gpu_pct = Some(255);
        assert!(matches!(
            ControlMessage::TelemetryV2(bad_gpu).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // 3. RezumeV2 unsafe URLs, traversal FilePath, NUL/oversized strings.
        for bad_url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "https://example.com/%COMSPEC%",
            "",
        ] {
            let mut z = sample_aether_rezume();
            z.kind = AetherRezumeKind::Url;
            z.payload = bad_url.to_owned();
            assert!(
                matches!(
                    ControlMessage::RezumeV2(z).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected RezumeV2(Url) to reject {bad_url:?}"
            );
        }

        for bad_path in [
            "../../etc/passwd",
            "\\\\evil-server\\share\\payload.exe",
            "\\\\?\\C:\\Windows\\System32\\cmd.exe",
            "//evil-server/share/payload.exe",
        ] {
            let mut traversal_rezume = sample_aether_rezume();
            traversal_rezume.kind = AetherRezumeKind::FilePath;
            traversal_rezume.payload = bad_path.to_owned();
            assert!(
                matches!(
                    ControlMessage::RezumeV2(traversal_rezume).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected RezumeV2(FilePath) to reject {bad_path:?}"
            );
        }

        let mut oversized_rezume = sample_aether_rezume();
        oversized_rezume.kind = AetherRezumeKind::TextNote;
        oversized_rezume.payload = "a".repeat(MAX_AETHER_REZUME_PAYLOAD_BYTES + 1);
        assert!(matches!(
            ControlMessage::RezumeV2(oversized_rezume).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_rezume_id = sample_aether_rezume();
        bad_rezume_id.handoff_id = "bad\0id".to_owned();
        assert!(matches!(
            ControlMessage::RezumeV2(bad_rezume_id).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // 4. FileTransferV2: transferred_bytes > total_bytes, traversal root_name, bad sha256, oversize.
        let mut bad_progress = sample_aether_file_transfer();
        bad_progress.total_bytes = 1000;
        bad_progress.transferred_bytes = 1001;
        assert!(matches!(
            ControlMessage::FileTransferV2(bad_progress).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut empty_offer = sample_aether_file_transfer();
        empty_offer.action = AetherFileTransferAction::Offer;
        empty_offer.root_name.clear();
        assert!(matches!(
            ControlMessage::FileTransferV2(empty_offer).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_xfer_id = sample_aether_file_transfer();
        bad_xfer_id.transfer_id = "xfer 1".to_owned();
        assert!(matches!(
            ControlMessage::FileTransferV2(bad_xfer_id).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let oversize_root = "a".repeat(MAX_AETHER_ROOT_NAME_BYTES + 1);
        for bad_root in [
            "../secret.txt",
            "dir/file.txt",
            "dir\\file.txt",
            "C:drive.txt",
            "file.txt:ads",
            "..",
            ".",
            "bad\0name",
            oversize_root.as_str(),
        ] {
            let mut f = sample_aether_file_transfer();
            f.root_name = bad_root.to_owned();
            assert!(
                matches!(
                    ControlMessage::FileTransferV2(f).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected FileTransferV2 to reject root_name {bad_root:?}"
            );
        }

        let bad_hex_64 = "g".repeat(64);
        for bad_sha in ["", "deadbeef", bad_hex_64.as_str()] {
            let mut f = sample_aether_file_transfer();
            f.sha256_hex = Some(bad_sha.to_owned());
            assert!(matches!(
                ControlMessage::FileTransferV2(f).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        // 5. ClipboardV2: oversized content/fields, NUL/control chars, malformed mime/sha256.
        let mut big_clip = sample_aether_clipboard();
        big_clip.content_utf8 = "a".repeat(MAX_AETHER_CLIPBOARD_UTF8_BYTES + 1);
        assert!(matches!(
            ControlMessage::ClipboardV2(big_clip).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut nul_clip = sample_aether_clipboard();
        nul_clip.content_utf8 = "secret\0leak".to_owned();
        assert!(matches!(
            ControlMessage::ClipboardV2(nul_clip).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_clip_id = sample_aether_clipboard();
        bad_clip_id.entry_id = "bad\0id".to_owned();
        assert!(matches!(
            ControlMessage::ClipboardV2(bad_clip_id).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        for bad_mime in ["", "not-a-mime", "text/", "/plain", "text/ plain"] {
            let mut clip = sample_aether_clipboard();
            clip.mime = bad_mime.to_owned();
            assert!(matches!(
                ControlMessage::ClipboardV2(clip).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        let mut bad_clip_sha = sample_aether_clipboard();
        bad_clip_sha.sha256_hex = "1234".to_owned();
        assert!(matches!(
            ControlMessage::ClipboardV2(bad_clip_sha).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut big_clip_src = sample_aether_clipboard();
        big_clip_src.source_device = "s".repeat(MAX_AETHER_ID_BYTES + 1);
        assert!(matches!(
            ControlMessage::ClipboardV2(big_clip_src).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // 6. MediaControlV2: invalid volume_percent, oversized title/artist.
        let mut bad_vol = sample_aether_media();
        bad_vol.volume_percent = Some(101);
        assert!(matches!(
            ControlMessage::MediaControlV2(bad_vol).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_title = sample_aether_media();
        if let Some(ref mut st) = bad_title.playback_state {
            st.title = "t".repeat(MAX_AETHER_TITLE_BYTES + 1);
        }
        assert!(matches!(
            ControlMessage::MediaControlV2(bad_title).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_artist = sample_aether_media();
        if let Some(ref mut st) = bad_artist.playback_state {
            st.artist = "a".repeat(MAX_AETHER_ARTIST_BYTES + 1);
        }
        assert!(matches!(
            ControlMessage::MediaControlV2(bad_artist).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // 7. KvmV2: monitor_count > 16 and out-of-range display_index.
        let mut too_many_mons = sample_aether_kvm();
        too_many_mons.monitor_count = MAX_AETHER_KVM_MONITORS + 1;
        assert!(matches!(
            ControlMessage::KvmV2(too_many_mons).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_disp_idx = sample_aether_kvm();
        bad_disp_idx.monitor_count = 2;
        bad_disp_idx.display_index = 2;
        assert!(matches!(
            ControlMessage::KvmV2(bad_disp_idx).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_disp_zero_cnt = sample_aether_kvm();
        bad_disp_zero_cnt.monitor_count = 0;
        bad_disp_zero_cnt.display_index = MAX_AETHER_KVM_MONITORS;
        assert!(matches!(
            ControlMessage::KvmV2(bad_disp_zero_cnt).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // 8. NotificationV2: NUL/control in app_name/id, oversized strings, empty QuickReply.
        let mut bad_notif_id = sample_aether_notification();
        bad_notif_id.notification_id = "notif\0id".to_owned();
        assert!(matches!(
            ControlMessage::NotificationV2(bad_notif_id).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_app = sample_aether_notification();
        bad_app.app_name = "Evil\u{202E}App".to_owned();
        assert!(matches!(
            ControlMessage::NotificationV2(bad_app).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut big_app = sample_aether_notification();
        big_app.app_name = "a".repeat(MAX_AETHER_APP_NAME_BYTES + 1);
        assert!(matches!(
            ControlMessage::NotificationV2(big_app).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_pkg = sample_aether_notification();
        bad_pkg.package_name = "com.bad pkg".to_owned();
        assert!(matches!(
            ControlMessage::NotificationV2(bad_pkg).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut big_body = sample_aether_notification();
        big_body.body = "b".repeat(MAX_AETHER_NOTIFICATION_BODY_BYTES + 1);
        assert!(matches!(
            ControlMessage::NotificationV2(big_body).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut big_reply = sample_aether_notification();
        big_reply.action = AetherNotificationAction::QuickReply;
        big_reply.reply_text = Some("r".repeat(MAX_AETHER_REPLY_TEXT_BYTES + 1));
        assert!(matches!(
            ControlMessage::NotificationV2(big_reply).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        for empty_opt in [None, Some(String::new())] {
            let mut empty_reply = sample_aether_notification();
            empty_reply.action = AetherNotificationAction::QuickReply;
            empty_reply.reply_text = empty_opt;
            assert!(matches!(
                ControlMessage::NotificationV2(empty_reply).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        // 9. DropV2: schema_version, message_id, sender/target, text/Link URL, file_name traversal/Bidi, sha256.
        for bad_ver in [0u8, 99u8] {
            let mut d = sample_aether_drop();
            d.schema_version = bad_ver;
            assert!(matches!(
                ControlMessage::DropV2(d).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        let long_id = "d".repeat(MAX_AETHER_ID_BYTES + 1);
        for bad_id in ["", "bad id", "bad\0id", "drop\u{202E}id", "non-ascii-é", long_id.as_str()] {
            let mut d = sample_aether_drop();
            d.message_id = bad_id.to_owned();
            assert!(
                matches!(
                    ControlMessage::DropV2(d).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected DropV2 to reject message_id {bad_id:?}"
            );
        }

        let long_dev = "x".repeat(MAX_AETHER_ID_BYTES + 1);
        for bad_sender in ["", "   ", "bad\0dev", "Evil\u{202E}PC", long_dev.as_str()] {
            let mut d = sample_aether_drop();
            d.sender_device = bad_sender.to_owned();
            assert!(matches!(
                ControlMessage::DropV2(d).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        for bad_target in ["", "   ", "bad\0dev", "Evil\u{202E}PC", long_dev.as_str()] {
            let mut d = sample_aether_drop();
            d.target_device = Some(bad_target.to_owned());
            assert!(matches!(
                ControlMessage::DropV2(d).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        let mut big_drop_text = sample_aether_drop();
        big_drop_text.text = "a".repeat(MAX_AETHER_DROP_TEXT_BYTES + 1);
        assert!(matches!(
            ControlMessage::DropV2(big_drop_text).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bidi_drop_text = sample_aether_drop();
        bidi_drop_text.text = "hello\u{202E}world".to_owned();
        assert!(matches!(
            ControlMessage::DropV2(bidi_drop_text).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        // Link kind requires safe HTTP(S) URL.
        let mut valid_link = sample_aether_drop();
        valid_link.kind = AetherDropKind::Link;
        valid_link.text = "https://velox.app/docs".to_owned();
        valid_link.target_device = None;
        ControlMessage::DropV2(valid_link)
            .validate()
            .expect("valid link drop");

        for bad_url in ["", "javascript:alert(1)", "file:///etc/passwd", "https://ex.com/%TEMP%"] {
            let mut bad_link = sample_aether_drop();
            bad_link.kind = AetherDropKind::Link;
            bad_link.text = bad_url.to_owned();
            assert!(matches!(
                ControlMessage::DropV2(bad_link).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        // FileNotice / ImageNotice with valid file_name + sha256 passes; bad file_name / sha256 fails.
        let mut valid_file_notice = sample_aether_drop();
        valid_file_notice.kind = AetherDropKind::FileNotice;
        valid_file_notice.text.clear();
        valid_file_notice.file_name = Some("report_2026.pdf".to_owned());
        valid_file_notice.file_size = Some(4096);
        valid_file_notice.sha256_hex = Some("a".repeat(64));
        ControlMessage::DropV2(valid_file_notice)
            .validate()
            .expect("valid file notice drop");

        let long_fname = "f".repeat(MAX_AETHER_DROP_FILE_NAME_BYTES + 1);
        for bad_fname in [
            "",
            ".",
            "..",
            "a..b.txt",
            "dir/file.txt",
            "dir\\file.txt",
            "bad\0file.txt",
            "bad\nfile.txt",
            "spoof\u{202E}gpj.exe",
            "C:ads.txt",
            long_fname.as_str(),
        ] {
            let mut d = sample_aether_drop();
            d.kind = AetherDropKind::ImageNotice;
            d.file_name = Some(bad_fname.to_owned());
            assert!(
                matches!(
                    ControlMessage::DropV2(d).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected DropV2 to reject file_name {bad_fname:?}"
            );
        }

        let bad_hex = "z".repeat(64);
        for bad_sha in ["", "deadbeef", bad_hex.as_str()] {
            let mut d = sample_aether_drop();
            d.sha256_hex = Some(bad_sha.to_owned());
            assert!(matches!(
                ControlMessage::DropV2(d).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        // 10. PhoneControlV2 (tag 34): roundtrip all action variants + negative validation.
        let phone_actions = [
            AetherPhoneAction::RequestState,
            AetherPhoneAction::RingPhone,
            AetherPhoneAction::StopRing,
            AetherPhoneAction::SetDnd { enabled: true },
            AetherPhoneAction::SetTorch { enabled: false },
            AetherPhoneAction::SetRingerMode {
                mode: AetherRingerMode::Silent,
            },
            AetherPhoneAction::SetMediaVolume { level_pct: 100 },
            AetherPhoneAction::FollowDndSync { enabled: true },
            sample_aether_phone_control().action,
        ];
        for action in phone_actions {
            let msg = ControlMessage::PhoneControlV2(AetherPhoneControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                action,
                timestamp_unix: 1_735_469_001,
            });
            msg.validate().expect("valid PhoneControlV2 action");
            let wire = encode_message(&msg).expect("encode PhoneControlV2");
            assert_eq!(wire[0], 34u8);
            let decoded: ControlMessage = decode_message(&wire).expect("decode PhoneControlV2");
            assert_eq!(decoded, msg);
        }

        for bad_ver in [0u8, 2u8, 99u8] {
            let mut p = sample_aether_phone_control();
            p.schema_version = bad_ver;
            assert!(matches!(
                ControlMessage::PhoneControlV2(p).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }

        let bad_vol = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::SetMediaVolume { level_pct: 101 },
            timestamp_unix: 1_735_469_002,
        };
        assert!(matches!(
            ControlMessage::PhoneControlV2(bad_vol).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_report_vol = sample_aether_phone_control();
        if let AetherPhoneAction::StateReport {
            ref mut media_volume_pct,
            ..
        } = bad_report_vol.action
        {
            *media_volume_pct = 101;
        }
        assert!(matches!(
            ControlMessage::PhoneControlV2(bad_report_vol).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let mut bad_battery = sample_aether_phone_control();
        if let AetherPhoneAction::StateReport {
            ref mut battery_pct,
            ..
        } = bad_battery.action
        {
            *battery_pct = Some(101);
        }
        assert!(matches!(
            ControlMessage::PhoneControlV2(bad_battery).validate(),
            Err(ProtocolError::InvalidField(_))
        ));

        let long_caller = "c".repeat(MAX_AETHER_CALLER_LABEL_BYTES + 1);
        for bad_caller in ["bad\0caller", "bad\ncaller", "Evil\u{202E}Caller", long_caller.as_str()] {
            let mut p = sample_aether_phone_control();
            if let AetherPhoneAction::StateReport {
                ref mut caller_label,
                ..
            } = p.action
            {
                *caller_label = Some(bad_caller.to_owned());
            }
            assert!(
                matches!(
                    ControlMessage::PhoneControlV2(p).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected PhoneControlV2 to reject caller_label {bad_caller:?}"
            );
        }

        let long_net = "n".repeat(MAX_AETHER_NETWORK_LABEL_BYTES + 1);
        for bad_net in ["5G\0net", "WiFi\r\n", "Net\u{202E}5G", long_net.as_str()] {
            let mut p = sample_aether_phone_control();
            if let AetherPhoneAction::StateReport {
                ref mut network_label,
                ..
            } = p.action
            {
                *network_label = Some(bad_net.to_owned());
            }
            assert!(
                matches!(
                    ControlMessage::PhoneControlV2(p).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected PhoneControlV2 to reject network_label {bad_net:?}"
            );
        }
    }

    #[test]
    fn phone_data_v2_roundtrip_all_variants_and_negative_validation() {
        let all_payloads = [
            AetherPhoneDataPayload::RequestSmsThreads { limit: 20 },
            sample_aether_phone_data().payload,
            AetherPhoneDataPayload::SendSms {
                address: "+39 333-123 4567".to_owned(),
                body: "Ciao!\nConfermato.".to_owned(),
            },
            AetherPhoneDataPayload::SendSmsResult {
                ok: true,
                detail: "Inviato".to_owned(),
            },
            AetherPhoneDataPayload::RequestPhotoList {
                album: Some("Camera".to_owned()),
                offset: 0,
                limit: 24,
            },
            AetherPhoneDataPayload::PhotoListResponse {
                items: vec![AetherPhotoItem {
                    photo_id: "img-901".to_owned(),
                    file_name: "IMG_20261230_120000.jpg".to_owned(),
                    album: "Camera".to_owned(),
                    width: 4032,
                    height: 3024,
                    size_bytes: 3_500_000,
                    timestamp_unix: 1_735_469_200,
                    thumb_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
                }],
                total_count: 142,
                permission_missing: false,
            },
            AetherPhoneDataPayload::RequestPhotoFull {
                photo_id: "img-901".to_owned(),
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "img-901".to_owned(),
                file_name: "IMG_20261230_120000.jpg".to_owned(),
                total_size: 1024,
                offset: 0,
                data: vec![0xAB; 1024],
                eof: true,
                sha256_hex: Some("a".repeat(64)),
            },
            AetherPhoneDataPayload::RequestContacts {
                query: "Luca".to_owned(),
                limit: 50,
            },
            AetherPhoneDataPayload::ContactsResponse {
                contacts: vec![AetherContactEntry {
                    contact_id: "cnt-7".to_owned(),
                    display_name: "Luca Bianchi".to_owned(),
                    phone_number: "+39 333 1234567".to_owned(),
                }],
                permission_missing: false,
            },
            AetherPhoneDataPayload::DialPhone {
                phone_number: "*#06#".to_owned(),
            },
            AetherPhoneDataPayload::TakeRemotePhoto {
                mode: AetherRemoteCaptureMode::DocumentScan,
            },
            AetherPhoneDataPayload::RemotePhotoStatus {
                ok: true,
                detail: "Saved scan".to_owned(),
            },
        ];

        for (idx, payload) in all_payloads.into_iter().enumerate() {
            let msg = ControlMessage::PhoneDataV2(AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: format!("req-{idx}"),
                payload,
                timestamp_unix: 1_735_469_300 + idx as u64,
            });
            msg.validate().expect("valid PhoneDataV2 payload");
            let wire = encode_message(&msg).expect("encode PhoneDataV2");
            assert_eq!(wire[0], 35u8, "PhoneDataV2 wire tag must stay 35");
            assert!(wire.len() <= MAX_CONTROL_MESSAGE_BYTES);
            let decoded: ControlMessage = decode_message(&wire).expect("decode PhoneDataV2");
            assert_eq!(decoded, msg);
        }

        // Max-budget PhotoListResponse (16 items * 32 KiB = 512 KiB thumbs) fits within MAX_CONTROL_MESSAGE_BYTES.
        let max_thumb_items: Vec<AetherPhotoItem> = (0..16)
            .map(|i| AetherPhotoItem {
                photo_id: format!("p-{i}"),
                file_name: format!("IMG_{i:04}.jpg"),
                album: "Camera".to_owned(),
                width: 4000,
                height: 3000,
                size_bytes: 4_000_000,
                timestamp_unix: 1_735_469_400,
                thumb_jpeg: vec![0x55; MAX_AETHER_PHOTO_THUMB_BYTES],
            })
            .collect();
        let max_photo_msg = ControlMessage::PhoneDataV2(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-max-photos".to_owned(),
            payload: AetherPhoneDataPayload::PhotoListResponse {
                items: max_thumb_items,
                total_count: 16,
                permission_missing: false,
            },
            timestamp_unix: 1_735_469_401,
        });
        max_photo_msg
            .validate()
            .expect("512 KiB PhotoListResponse valid");
        let max_photo_wire =
            encode_message(&max_photo_msg).expect("512 KiB PhotoListResponse encodes under limit");
        assert_eq!(max_photo_wire[0], 35u8);
        assert!(max_photo_wire.len() <= MAX_CONTROL_MESSAGE_BYTES);

        // Max-size PhotoFullChunk (64 KiB) encodes cleanly.
        let max_chunk_msg = ControlMessage::PhoneDataV2(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-max-chunk".to_owned(),
            payload: AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-0".to_owned(),
                file_name: "full.jpg".to_owned(),
                total_size: MAX_AETHER_PHOTO_FULL_TOTAL_BYTES,
                offset: MAX_AETHER_PHOTO_FULL_TOTAL_BYTES - MAX_AETHER_PHOTO_FULL_CHUNK_BYTES as u64,
                data: vec![0xAA; MAX_AETHER_PHOTO_FULL_CHUNK_BYTES],
                eof: true,
                sha256_hex: Some("f".repeat(64)),
            },
            timestamp_unix: 1_735_469_402,
        });
        max_chunk_msg.validate().expect("64 KiB PhotoFullChunk valid");
        let max_chunk_wire = encode_message(&max_chunk_msg).expect("encode max PhotoFullChunk");
        assert!(max_chunk_wire.len() <= MAX_CONTROL_MESSAGE_BYTES);

        // Negative checks: schema_version & request_id
        for bad_ver in [0u8, 2u8, 255u8] {
            let mut d = sample_aether_phone_data();
            d.schema_version = bad_ver;
            assert!(matches!(
                ControlMessage::PhoneDataV2(d).validate(),
                Err(ProtocolError::InvalidField(_))
            ));
        }
        let long_id = "r".repeat(MAX_AETHER_ID_BYTES + 1);
        for bad_req in ["", "req 1", "req\0id", "req\u{202E}1", long_id.as_str()] {
            let mut d = sample_aether_phone_data();
            d.request_id = bad_req.to_owned();
            assert!(
                matches!(
                    ControlMessage::PhoneDataV2(d).validate(),
                    Err(ProtocolError::InvalidField(_))
                ),
                "expected rejection for request_id {bad_req:?}"
            );
        }

        // Negative checks: SMS thread & message limits, SendSms address & body
        for bad_limit in [0u8, 21u8, 255u8] {
            let d = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-lim".to_owned(),
                payload: AetherPhoneDataPayload::RequestSmsThreads { limit: bad_limit },
                timestamp_unix: 1,
            };
            assert!(d.validate().is_err());
        }

        let too_many_threads: Vec<AetherSmsThread> = (0..=MAX_AETHER_SMS_THREADS)
            .map(|i| AetherSmsThread {
                thread_id: format!("t-{i}"),
                address: "+39333000111".to_owned(),
                contact_name: None,
                snippet: "hi".to_owned(),
                unread_count: 0,
                timestamp_unix: 1,
                messages: Vec::new(),
            })
            .collect();
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-thr".to_owned(),
            payload: AetherPhoneDataPayload::SmsThreadsResponse {
                threads: too_many_threads,
                permission_missing: false,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());

        let too_many_msgs: Vec<AetherSmsMessage> = (0..=MAX_AETHER_SMS_MESSAGES_PER_THREAD)
            .map(|i| AetherSmsMessage {
                id: format!("m-{i}"),
                address: "+39333000111".to_owned(),
                contact_name: None,
                body: "ok".to_owned(),
                incoming: true,
                timestamp_unix: 1,
            })
            .collect();
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-msgs".to_owned(),
            payload: AetherPhoneDataPayload::SmsThreadsResponse {
                threads: vec![AetherSmsThread {
                    thread_id: "t-0".to_owned(),
                    address: "+39333000111".to_owned(),
                    contact_name: None,
                    snippet: "hi".to_owned(),
                    unread_count: 0,
                    timestamp_unix: 1,
                    messages: too_many_msgs,
                }],
                permission_missing: false,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());

        let long_sms_addr = "1".repeat(MAX_AETHER_SEND_SMS_ADDRESS_BYTES + 1);
        for bad_addr in [
            "",
            "   ",
            "+++",
            "---",
            "123+456",
            "+39(333)1234",
            "abc123",
            "123\x00456",
            long_sms_addr.as_str(),
        ] {
            let d = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-sms".to_owned(),
                payload: AetherPhoneDataPayload::SendSms {
                    address: bad_addr.to_owned(),
                    body: "hello".to_owned(),
                },
                timestamp_unix: 1,
            };
            assert!(
                d.validate().is_err(),
                "expected SendSms to reject address {bad_addr:?}"
            );
        }
        let long_body = "x".repeat(MAX_AETHER_SMS_BODY_BYTES + 1);
        for bad_body in ["", "   \n\t ", "bad\0body", "bidi\u{202E}txt", long_body.as_str()] {
            let d = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-sms".to_owned(),
                payload: AetherPhoneDataPayload::SendSms {
                    address: "+39 333 1234567".to_owned(),
                    body: bad_body.to_owned(),
                },
                timestamp_unix: 1,
            };
            assert!(
                d.validate().is_err(),
                "expected SendSms to reject body {bad_body:?}"
            );
        }

        // Negative checks: PhotoListResponse caps, unsafe filenames, total thumbnail > 512 KiB
        let long_fname = "f".repeat(MAX_AETHER_PHOTO_FILE_NAME_BYTES + 1);
        for bad_fname in [
            "",
            "   ",
            ".",
            "..",
            "a..b.jpg",
            "sub/pic.jpg",
            "sub\\pic.jpg",
            "C:ads.jpg",
            "pic.jpg.",
            " leading.jpg",
            "bad*.jpg",
            "bad?.jpg",
            "bad\0.jpg",
            "bad\n.jpg",
            "evil\u{202E}gpj.exe",
            long_fname.as_str(),
        ] {
            let d = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-fn".to_owned(),
                payload: AetherPhoneDataPayload::PhotoListResponse {
                    items: vec![AetherPhotoItem {
                        photo_id: "p-1".to_owned(),
                        file_name: bad_fname.to_owned(),
                        album: "Camera".to_owned(),
                        width: 100,
                        height: 100,
                        size_bytes: 100,
                        timestamp_unix: 1,
                        thumb_jpeg: Vec::new(),
                    }],
                    total_count: 1,
                    permission_missing: false,
                },
                timestamp_unix: 1,
            };
            assert!(
                d.validate().is_err(),
                "expected PhotoListResponse to reject file_name {bad_fname:?}"
            );
        }

        // Single thumbnail > 32 KiB rejected
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-thumb1".to_owned(),
            payload: AetherPhoneDataPayload::PhotoListResponse {
                items: vec![AetherPhotoItem {
                    photo_id: "p-1".to_owned(),
                    file_name: "ok.jpg".to_owned(),
                    album: "Camera".to_owned(),
                    width: 100,
                    height: 100,
                    size_bytes: 100,
                    timestamp_unix: 1,
                    thumb_jpeg: vec![0u8; MAX_AETHER_PHOTO_THUMB_BYTES + 1],
                }],
                total_count: 1,
                permission_missing: false,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());

        // Aggregate thumbnails > 512 KiB rejected (17 * 32 KiB = 544 KiB)
        let over_budget_items: Vec<AetherPhotoItem> = (0..17)
            .map(|i| AetherPhotoItem {
                photo_id: format!("p-{i}"),
                file_name: format!("ok_{i}.jpg"),
                album: "Camera".to_owned(),
                width: 100,
                height: 100,
                size_bytes: 100,
                timestamp_unix: 1,
                thumb_jpeg: vec![0u8; MAX_AETHER_PHOTO_THUMB_BYTES],
            })
            .collect();
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-thumbs-over".to_owned(),
            payload: AetherPhoneDataPayload::PhotoListResponse {
                items: over_budget_items,
                total_count: 17,
                permission_missing: false,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());

        // PhotoFullChunk negative checks: >64 KiB data, >25 MiB total_size, offset+len > total_size, empty non-eof, bad sha256
        let bad_chunks = [
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "ok.jpg".to_owned(),
                total_size: MAX_AETHER_PHOTO_FULL_TOTAL_BYTES + 1,
                offset: 0,
                data: vec![1u8; 8],
                eof: false,
                sha256_hex: None,
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "ok.jpg".to_owned(),
                total_size: 100_000,
                offset: 0,
                data: vec![1u8; MAX_AETHER_PHOTO_FULL_CHUNK_BYTES + 1],
                eof: false,
                sha256_hex: None,
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "ok.jpg".to_owned(),
                total_size: 100,
                offset: 90,
                data: vec![1u8; 20],
                eof: true,
                sha256_hex: None,
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "ok.jpg".to_owned(),
                total_size: 100,
                offset: 0,
                data: Vec::new(),
                eof: false,
                sha256_hex: None,
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "../evil.jpg".to_owned(),
                total_size: 100,
                offset: 0,
                data: vec![1u8; 10],
                eof: true,
                sha256_hex: None,
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "p-1".to_owned(),
                file_name: "ok.jpg".to_owned(),
                total_size: 100,
                offset: 0,
                data: vec![1u8; 10],
                eof: true,
                sha256_hex: Some("not-a-sha256".to_owned()),
            },
        ];
        for payload in bad_chunks {
            assert!(
                AetherPhoneData {
                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                    request_id: "req-bad-chunk".to_owned(),
                    payload,
                    timestamp_unix: 1,
                }
                .validate()
                .is_err()
            );
        }

        // Contacts & DialPhone negative checks
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-cnt".to_owned(),
            payload: AetherPhoneDataPayload::RequestContacts {
                query: "a".repeat(MAX_AETHER_CONTACTS_QUERY_BYTES + 1),
                limit: 10,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());
        assert!(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-cnt2".to_owned(),
            payload: AetherPhoneDataPayload::RequestContacts {
                query: String::new(),
                limit: 51,
            },
            timestamp_unix: 1,
        }
        .validate()
        .is_err());

        let long_dial = "9".repeat(MAX_AETHER_PHONE_NUMBER_BYTES + 1);
        for bad_dial in ["", "   ", "()", "---", "tel:123", "123;456", "abc", long_dial.as_str()] {
            assert!(
                AetherPhoneData {
                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                    request_id: "req-dial".to_owned(),
                    payload: AetherPhoneDataPayload::DialPhone {
                        phone_number: bad_dial.to_owned(),
                    },
                    timestamp_unix: 1,
                }
                .validate()
                .is_err(),
                "expected DialPhone to reject {bad_dial:?}"
            );
        }
    }

    #[test]
    fn aether_safe_file_name_rejects_windows_reserved_device_stems() {
        for reserved in [
            "CON",
            "con",
            "Con.jpg",
            "CON .jpg",
            "PRN",
            "prn.png",
            "AUX.heic",
            "NUL",
            "nul.tar.gz",
            "COM1",
            "com1.jpg",
            "COM5.png",
            "COM9.webp",
            "LPT1",
            "lpt1.jpg",
            "LPT4.heic",
            "LPT9.bin",
        ] {
            let chunk = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-reserved".to_owned(),
                payload: AetherPhoneDataPayload::PhotoFullChunk {
                    photo_id: "p-1".to_owned(),
                    file_name: reserved.to_owned(),
                    total_size: 10,
                    offset: 0,
                    data: vec![1u8; 10],
                    eof: true,
                    sha256_hex: None,
                },
                timestamp_unix: 1,
            };
            assert!(
                chunk.validate().is_err(),
                "expected PhotoFullChunk to reject Windows reserved file name {reserved:?}"
            );
        }

        // Non-reserved stems containing similar prefixes remain valid.
        for ok_name in ["CONSOLE.jpg", "COM10.jpg", "COM0.png", "photo_nul.heic"] {
            let chunk = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-ok".to_owned(),
                payload: AetherPhoneDataPayload::PhotoFullChunk {
                    photo_id: "p-1".to_owned(),
                    file_name: ok_name.to_owned(),
                    total_size: 10,
                    offset: 0,
                    data: vec![1u8; 10],
                    eof: true,
                    sha256_hex: None,
                },
                timestamp_unix: 1,
            };
            assert!(
                chunk.validate().is_ok(),
                "expected PhotoFullChunk to allow safe file name {ok_name:?}"
            );
        }
    }

    #[test]
    fn host_wol_info_tag_36_discriminant_roundtrip_and_validation() {
        // Confirm tag 35 remains PhoneDataV2 and tag 36 is strictly HostWolInfo.
        let prev_wire = encode_message(&ControlMessage::PhoneDataV2(sample_aether_phone_data()))
            .expect("encode PhoneDataV2");
        assert_eq!(prev_wire[0], 35u8, "PhoneDataV2 tag must remain 35");

        for (mac, lan_ip) in [
            ("D8:BB:C1:12:34:56", Some("192.168.1.44")),
            ("02-1a-2b-3c-4d-5e", Some("10.0.5.12")),
            ("AA:BB:CC:DD:EE:FF", Some("172.16.8.9")),
            ("AA:BB:CC:DD:EE:FF", Some("169.254.10.20")),
            ("AA:BB:CC:DD:EE:FF", None),
        ] {
            let msg = ControlMessage::HostWolInfo {
                mac_address: mac.to_owned(),
                lan_ip: lan_ip.map(str::to_owned),
            };
            msg.validate().expect("valid HostWolInfo");
            let wire = encode_message(&msg).expect("encode HostWolInfo");
            assert_eq!(wire[0], 36u8, "HostWolInfo wire tag must be 36");
            let decoded: ControlMessage = decode_message(&wire).expect("decode HostWolInfo");
            decoded.validate().expect("decoded HostWolInfo valid");
            assert_eq!(decoded, msg);
        }

        // Reject invalid, zero, broadcast, multicast, or whitespace-padded MACs.
        for bad_mac in [
            "",
            "00:00:00:00:00:00",
            "FF:FF:FF:FF:FF:FF",
            "01:00:5E:00:00:01",
            " AA:BB:CC:DD:EE:FF",
            "AA:BB:CC:DD:EE:FF ",
            "AA:BB:CC:DD:EE:FF\n",
            "not-a-mac",
        ] {
            let msg = ControlMessage::HostWolInfo {
                mac_address: bad_mac.to_owned(),
                lan_ip: Some("192.168.1.44".to_owned()),
            };
            assert!(
                msg.validate().is_err(),
                "HostWolInfo must reject invalid mac_address {bad_mac:?}"
            );
        }

        // Reject WAN, Tailscale CGNAT, loopback, multicast, broadcast, unspecified, IPv6, and malformed lan_ip.
        for bad_ip in [
            "",
            " 192.168.1.44",
            "192.168.1.44 ",
            "192.168.1.44\n",
            "8.8.8.8",
            "203.0.113.10",
            "100.64.0.10",
            "127.0.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "192.168.1.44:47984",
            "not-an-ip",
        ] {
            let msg = ControlMessage::HostWolInfo {
                mac_address: "D8:BB:C1:12:34:56".to_owned(),
                lan_ip: Some(bad_ip.to_owned()),
            };
            assert!(
                msg.validate().is_err(),
                "HostWolInfo must reject invalid lan_ip {bad_ip:?}"
            );
        }
    }

    #[test]
    fn companion_v3_tag_37_discriminant_roundtrip_and_strict_validation() {
        // Confirm tag 36 remains HostWolInfo and tag 37 is strictly CompanionV3.
        let prev_wol = encode_message(&ControlMessage::HostWolInfo {
            mac_address: "D8:BB:C1:12:34:56".to_owned(),
            lan_ip: Some("192.168.1.44".to_owned()),
        })
        .expect("encode HostWolInfo");
        assert_eq!(prev_wol[0], 36u8, "HostWolInfo wire tag must remain 36");

        let mut valid_png = PNG_MAGIC.to_vec();
        valid_png.extend_from_slice(&[0u8; 16]);
        let valid_jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
        let valid_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        let valid_payloads = vec![
            AetherCompanionPayload::RequestAppIcon {
                package_name: "com.whatsapp".to_owned(),
            },
            AetherCompanionPayload::AppIconReport {
                package_name: "org.telegram.messenger_v2".to_owned(),
                png_bytes: valid_png.clone(),
            },
            AetherCompanionPayload::CallControl {
                action: AetherCallControlAction::Answer,
            },
            AetherCompanionPayload::CallControl {
                action: AetherCallControlAction::Reject,
            },
            AetherCompanionPayload::CallControl {
                action: AetherCallControlAction::SilenceRinger,
            },
            AetherCompanionPayload::PcNotification {
                id: "notif-101".to_owned(),
                app_name: "Visual Studio Code".to_owned(),
                title: "Build completata".to_owned(),
                body: "Tutti i test sono verdi\n0 errori".to_owned(),
                timestamp_unix: 1_760_000_000,
            },
            AetherCompanionPayload::GamepadModeRequest {
                enabled: true,
                controller_idx: 3,
            },
            AetherCompanionPayload::PhoneAppsRequest,
            AetherCompanionPayload::PhoneAppsReport {
                apps: vec![AetherPhoneAppEntry {
                    package_name: "com.spotify.music".to_owned(),
                    label: "Spotify".to_owned(),
                }],
            },
            AetherCompanionPayload::LaunchPhoneApp {
                package_name: "com.spotify.music".to_owned(),
                mirror_window: true,
            },
            AetherCompanionPayload::WebcamControl {
                enabled: true,
                front_camera: false,
                max_dim: 1280,
                fps: 30,
            },
            AetherCompanionPayload::WebcamControl {
                enabled: false,
                front_camera: false,
                max_dim: 0,
                fps: 0,
            },
            AetherCompanionPayload::WebcamJpegFrame {
                seq: 42,
                width: 1280,
                height: 720,
                jpeg_bytes: valid_jpeg.clone(),
            },
            AetherCompanionPayload::BiometricUnlockRequest {
                challenge_nonce: [0xA5; 16],
                reason: "Sblocca PC-Fisso".to_owned(),
            },
            AetherCompanionPayload::BiometricUnlockResponse {
                challenge_nonce: [0xA5; 16],
                approved: true,
            },
            AetherCompanionPayload::DriveManifestRequest,
            AetherCompanionPayload::DriveManifestReport {
                entries: vec![AetherDriveEntry {
                    rel_path: "docs/spec.pdf".to_owned(),
                    size_bytes: 4096,
                    mtime_unix: 1_760_000_123,
                    sha256_hex: valid_sha.to_owned(),
                }],
            },
            AetherCompanionPayload::DrivePullFile {
                rel_path: "docs/spec.pdf".to_owned(),
            },
        ];

        for payload in valid_payloads {
            let msg = ControlMessage::CompanionV3(AetherCompanionPacket {
                schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
                payload,
            });
            msg.validate().expect("valid CompanionV3");
            let wire = encode_message(&msg).expect("encode CompanionV3");
            assert_eq!(wire[0], 37u8, "CompanionV3 wire tag must be strictly 37");
            let decoded: ControlMessage = decode_message(&wire).expect("decode CompanionV3");
            decoded.validate().expect("decoded CompanionV3 valid");
            assert_eq!(decoded, msg);
        }

        // Negative validation checks.
        let bad_schema = ControlMessage::CompanionV3(AetherCompanionPacket {
            schema_version: 2,
            payload: AetherCompanionPayload::PhoneAppsRequest,
        });
        assert!(bad_schema.validate().is_err());

        let invalid_payloads = vec![
            // Bad package names
            AetherCompanionPayload::RequestAppIcon {
                package_name: String::new(),
            },
            AetherCompanionPayload::RequestAppIcon {
                package_name: "../evil.pkg".to_owned(),
            },
            AetherCompanionPayload::RequestAppIcon {
                package_name: "com..double".to_owned(),
            },
            AetherCompanionPayload::RequestAppIcon {
                package_name: "a".repeat(129),
            },
            // Bad PNG magic / size
            AetherCompanionPayload::AppIconReport {
                package_name: "com.valid.app".to_owned(),
                png_bytes: vec![0u8; 20],
            },
            AetherCompanionPayload::AppIconReport {
                package_name: "com.valid.app".to_owned(),
                png_bytes: PNG_MAGIC.to_vec(), // < 16 bytes
            },
            AetherCompanionPayload::AppIconReport {
                package_name: "com.valid.app".to_owned(),
                png_bytes: {
                    let mut over = PNG_MAGIC.to_vec();
                    over.resize(MAX_APP_ICON_PNG_BYTES + 1, 0);
                    over
                },
            },
            // PcNotification with Bidi override or NUL
            AetherCompanionPayload::PcNotification {
                id: "n-1".to_owned(),
                app_name: "App".to_owned(),
                title: "Spoof\u{202E}gpj.exe".to_owned(),
                body: "ok".to_owned(),
                timestamp_unix: 1,
            },
            AetherCompanionPayload::PcNotification {
                id: "n-1".to_owned(),
                app_name: "App".to_owned(),
                title: "Title".to_owned(),
                body: "has\0nul".to_owned(),
                timestamp_unix: 1,
            },
            // Gamepad index out of range
            AetherCompanionPayload::GamepadModeRequest {
                enabled: true,
                controller_idx: MAX_GAMEPAD_CONTROLLERS,
            },
            // PhoneAppsReport > 250
            AetherCompanionPayload::PhoneAppsReport {
                apps: (0..=MAX_PHONE_APPS_LIST)
                    .map(|i| AetherPhoneAppEntry {
                        package_name: format!("com.app.item_{i}"),
                        label: "App".to_owned(),
                    })
                    .collect(),
            },
            // WebcamControl enabled with invalid bounds
            AetherCompanionPayload::WebcamControl {
                enabled: true,
                front_camera: true,
                max_dim: 120,
                fps: 15,
            },
            AetherCompanionPayload::WebcamControl {
                enabled: true,
                front_camera: true,
                max_dim: 720,
                fps: 60,
            },
            // WebcamJpegFrame bad magic, dim, or size
            AetherCompanionPayload::WebcamJpegFrame {
                seq: 1,
                width: 640,
                height: 480,
                jpeg_bytes: vec![0x89, 0x50, 0x4E, 0x47],
            },
            AetherCompanionPayload::WebcamJpegFrame {
                seq: 1,
                width: 32,
                height: 480,
                jpeg_bytes: valid_jpeg.clone(),
            },
            AetherCompanionPayload::WebcamJpegFrame {
                seq: 1,
                width: 640,
                height: 480,
                jpeg_bytes: {
                    let mut over = vec![0xFF, 0xD8];
                    over.resize(MAX_WEBCAM_JPEG_BYTES + 1, 0);
                    over
                },
            },
            // Drive traversal, Windows reserved names, uppercase SHA-256
            AetherCompanionPayload::DrivePullFile {
                rel_path: "../secret.txt".to_owned(),
            },
            AetherCompanionPayload::DrivePullFile {
                rel_path: "docs/CON.txt".to_owned(),
            },
            AetherCompanionPayload::DrivePullFile {
                rel_path: "/etc/passwd".to_owned(),
            },
            AetherCompanionPayload::DrivePullFile {
                rel_path: "C:secret.txt".to_owned(),
            },
            AetherCompanionPayload::DriveManifestReport {
                entries: vec![AetherDriveEntry {
                    rel_path: "docs/spec.pdf".to_owned(),
                    size_bytes: 10,
                    mtime_unix: 1,
                    sha256_hex: valid_sha.to_ascii_uppercase(),
                }],
            },
        ];

        for bad in invalid_payloads {
            let pkt = AetherCompanionPacket {
                schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
                payload: bad,
            };
            assert!(
                pkt.validate().is_err(),
                "expected CompanionV3 validation to reject invalid payload: {pkt:?}"
            );
        }
    }
}
