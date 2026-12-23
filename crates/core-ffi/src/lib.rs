use velox_core::packetizer::{packetize_frame, FrameReassembler};
use velox_core::protocol::{CodecId, MediaKind};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};

uniffi::setup_scaffolding!();

const MAX_SELF_TEST_BYTES: u32 = 262_144;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_666;
const _: () = assert!(MAX_DATAGRAM_PAYLOAD <= u16::MAX as usize);

#[derive(Debug, Clone, uniffi::Record)]
pub struct ProbeReport {
    pub ok: bool,
    pub fragment_count: u32,
    pub bytes_verified: u32,
    pub summary: String,
}

#[uniffi::export]
pub fn core_version() -> String {
    CORE_VERSION.to_owned()
}

#[uniffi::export]
pub fn protocol_version() -> u16 {
    PROTOCOL_VERSION
}

#[uniffi::export]
pub fn max_datagram_payload() -> u16 {
    MAX_DATAGRAM_PAYLOAD as u16
}

#[uniffi::export]
pub fn default_port() -> u16 {
    DEFAULT_PORT
}

#[uniffi::export]
pub fn run_packetizer_self_test(payload_bytes: u32) -> ProbeReport {
    if payload_bytes == 0 || payload_bytes > MAX_SELF_TEST_BYTES {
        return ProbeReport {
            ok: false,
            fragment_count: 0,
            bytes_verified: 0,
            summary: format!("payload_bytes must be within 1..={MAX_SELF_TEST_BYTES}"),
        };
    }

    let len = payload_bytes as usize;
    let payload: Vec<u8> = (0..len)
        .map(|i| (i.wrapping_mul(37).wrapping_add(13) & 0xFF) as u8)
        .collect();

    let mut packets = match packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::Hevc,
        true,
        &payload,
    ) {
        Ok(pkts) => pkts,
        Err(err) => {
            return ProbeReport {
                ok: false,
                fragment_count: 0,
                bytes_verified: 0,
                summary: format!("packetize failed: {err}"),
            };
        }
    };

    let Ok(fragment_count) = u32::try_from(packets.len()) else {
        return ProbeReport {
            ok: false,
            fragment_count: 0,
            bytes_verified: 0,
            summary: "fragment count overflow".to_owned(),
        };
    };
    packets.reverse();

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    for (idx, packet) in packets.iter().enumerate() {
        match reassembler.push_datagram(packet) {
            Ok(Some(frame)) => {
                if assembled.is_some() || idx + 1 != packets.len() {
                    return ProbeReport {
                        ok: false,
                        fragment_count,
                        bytes_verified: 0,
                        summary: "unexpected premature or duplicate frame assembly".to_owned(),
                    };
                }
                assembled = Some(frame);
            }
            Ok(None) => {}
            Err(err) => {
                return ProbeReport {
                    ok: false,
                    fragment_count,
                    bytes_verified: 0,
                    summary: format!("reassemble failed: {err}"),
                };
            }
        }
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "reassembler leaked pending state after frame completion".to_owned(),
        };
    }

    match assembled {
        Some(frame)
            if frame.frame_id == SELF_TEST_FRAME_ID
                && frame.timestamp_us == SELF_TEST_TIMESTAMP_US
                && frame.media == MediaKind::Video
                && frame.codec == CodecId::Hevc
                && frame.is_keyframe
                && frame.payload == payload =>
        {
            ProbeReport {
                ok: true,
                fragment_count,
                bytes_verified: payload_bytes,
                summary: format!(
                    "Verified {payload_bytes} B across {fragment_count} out-of-order datagrams"
                ),
            }
        }
        Some(_) => ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "frame metadata or payload mismatch after reassembly".to_owned(),
        },
        None => ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "frame did not complete reassembly".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_self_test_succeeds_and_validates_bounds() {
        let report = run_packetizer_self_test(65_536);
        assert!(report.ok);
        assert_eq!(report.bytes_verified, 65_536);
        assert!(report.fragment_count > 1);

        let single = run_packetizer_self_test(100);
        assert!(single.ok);
        assert_eq!(single.fragment_count, 1);

        let zero = run_packetizer_self_test(0);
        assert!(!zero.ok);

        let oversized = run_packetizer_self_test(MAX_SELF_TEST_BYTES + 1);
        assert!(!oversized.ok);
    }
}
