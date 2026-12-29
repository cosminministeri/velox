pub mod abr;
pub mod audio;
pub mod clipboard_history;
pub mod cloud_signaling;
pub mod fec;
pub mod file_sync;
pub mod friends;
pub mod i18n;
pub mod mdns;
pub mod nat;
pub mod packetizer;
pub mod protocol;
pub mod qr;
pub mod security;
pub mod settings;
pub mod stats;
pub mod transport;
pub mod wol;

pub use abr::QualityProfile;
pub use audio::{OpusAudioDecoder, OpusAudioEncoder, OpusMonoDecoder, OpusMonoEncoder};
pub use protocol::{
    decode_gamepad_datagram, decode_mic_datagram, encode_gamepad_datagram, encode_mic_datagram,
    ChromaMode, CodecId, CursorShapeData, GamepadState, GAMEPAD_DATAGRAM_LEN,
    GAMEPAD_DATAGRAM_MAGIC, MAX_CURSOR_RGBA_BYTES, MAX_CURSOR_SHAPE_DIM, MAX_GAMEPAD_CONTROLLERS,
    MAX_MIC_DATAGRAM_LEN, MAX_MIC_OPUS_BYTES, MIC_DATAGRAM_HEADER_LEN, MIC_DATAGRAM_MAGIC,
};
pub use transport::{
    bind_dual_stack_udp, derive_relay_session_token, resolve_canonical_relay_token, AccessLevel,
    ConnectedClientInfo, RelayUdpBridge, RELAY_HEADER_LEN, RELAY_MAGIC, RELAY_MAX_PACKET_BYTES,
    RELAY_MAX_PAYLOAD_BYTES, RELAY_TOKEN_LEN,
};

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL_VERSION: u16 = 1;
pub const VIDEO_HEADER_LEN: usize = 16;
pub const MAX_DATAGRAM_PAYLOAD: usize = 1120;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FRAGMENTS: u16 = MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) as u16;
pub const DEFAULT_PORT: u16 = 47984;

const _: () = assert!(MAX_DATAGRAM_PAYLOAD <= u16::MAX as usize);
const _: () = assert!(MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) <= u16::MAX as usize);
