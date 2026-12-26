pub mod abr;
pub mod audio;
pub mod clipboard_history;
pub mod cloud_signaling;
pub mod fec;
pub mod file_sync;
pub mod friends;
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

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL_VERSION: u16 = 1;
pub const VIDEO_HEADER_LEN: usize = 16;
pub const MAX_DATAGRAM_PAYLOAD: usize = 1120;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FRAGMENTS: u16 = MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) as u16;
pub const DEFAULT_PORT: u16 = 47984;

const _: () = assert!(MAX_DATAGRAM_PAYLOAD <= u16::MAX as usize);
const _: () = assert!(MAX_FRAME_BYTES.div_ceil(MAX_DATAGRAM_PAYLOAD) <= u16::MAX as usize);
