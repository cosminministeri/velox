use std::collections::{HashMap, HashSet, VecDeque};

use thiserror::Error;

use crate::protocol::{CodecId, MediaKind, ProtocolError, VideoPacketHeader};
use crate::{MAX_DATAGRAM_PAYLOAD, MAX_FRAGMENTS, MAX_FRAME_BYTES, VIDEO_HEADER_LEN};

pub const MAX_PENDING_FRAMES: usize = 16;
pub const MAX_PENDING_CAP: usize = 64;
pub const MAX_TOTAL_BUFFERED_BYTES: usize = 16 * 1024 * 1024;
const COMPLETED_HISTORY_CAP: usize = 256;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PacketizerError {
    #[error("payload must not be empty")]
    EmptyPayload,
    #[error("frame exceeds maximum size ({size} > {MAX_FRAME_BYTES})")]
    FrameTooLarge { size: usize },
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("datagram length mismatch: header declares {expected} payload bytes, got {actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("inconsistent metadata for {media:?} frame {frame_id}")]
    InconsistentFrameMetadata { media: MediaKind, frame_id: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledFrame {
    pub frame_id: u32,
    pub timestamp_us: u32,
    pub media: MediaKind,
    pub codec: CodecId,
    pub is_keyframe: bool,
    pub payload: Vec<u8>,
}

/// Splits an encoded media frame into MTU-safe datagrams (16-byte header + payload chunk).
pub fn packetize_frame(
    frame_id: u32,
    timestamp_us: u32,
    media: MediaKind,
    codec: CodecId,
    is_keyframe: bool,
    payload: &[u8],
) -> Result<Vec<Vec<u8>>, PacketizerError> {
    packetize_frame_with_mtu(
        frame_id,
        timestamp_us,
        media,
        codec,
        is_keyframe,
        payload,
        VIDEO_HEADER_LEN + MAX_DATAGRAM_PAYLOAD,
    )
}

/// Splits an encoded media frame into datagrams capped at `max_datagram_bytes`
/// (including the 16-byte header, clamped to `VIDEO_HEADER_LEN + MAX_DATAGRAM_PAYLOAD`).
pub fn packetize_frame_with_mtu(
    frame_id: u32,
    timestamp_us: u32,
    media: MediaKind,
    codec: CodecId,
    is_keyframe: bool,
    payload: &[u8],
    max_datagram_bytes: usize,
) -> Result<Vec<Vec<u8>>, PacketizerError> {
    if payload.is_empty() {
        return Err(PacketizerError::EmptyPayload);
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(PacketizerError::FrameTooLarge {
            size: payload.len(),
        });
    }

    let max_payload = max_datagram_bytes
        .saturating_sub(VIDEO_HEADER_LEN)
        .min(MAX_DATAGRAM_PAYLOAD);
    if max_payload == 0 {
        return Err(PacketizerError::Protocol(ProtocolError::InvalidPayloadLen(0)));
    }

    let chunks = payload.chunks(max_payload);
    let frag_count_usize = chunks.len();
    let frag_count = u16::try_from(frag_count_usize).map_err(|_| PacketizerError::FrameTooLarge {
        size: payload.len(),
    })?;
    if frag_count > MAX_FRAGMENTS {
        return Err(PacketizerError::Protocol(
            ProtocolError::InvalidFragmentRange {
                frag_idx: 0,
                frag_count,
            },
        ));
    }

    let mut datagrams = Vec::with_capacity(frag_count_usize);
    for (idx, chunk) in chunks.enumerate() {
        let frag_idx = u16::try_from(idx).map_err(|_| PacketizerError::FrameTooLarge {
            size: payload.len(),
        })?;
        let payload_len = u16::try_from(chunk.len())
            .map_err(|_| ProtocolError::InvalidPayloadLen(u16::MAX))?;

        let header = VideoPacketHeader {
            media,
            is_keyframe,
            is_end_of_frame: frag_idx + 1 == frag_count,
            codec,
            frame_id,
            frag_idx,
            frag_count,
            timestamp_us,
            payload_len,
        };
        let header_bytes = header.to_bytes()?;
        let mut datagram = Vec::with_capacity(VIDEO_HEADER_LEN + chunk.len());
        datagram.extend_from_slice(&header_bytes);
        datagram.extend_from_slice(chunk);
        datagrams.push(datagram);
    }

    Ok(datagrams)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FrameKey {
    media: MediaKind,
    frame_id: u32,
}

struct PendingFrame {
    timestamp_us: u32,
    media: MediaKind,
    codec: CodecId,
    is_keyframe: bool,
    frag_count: u16,
    total_bytes: usize,
    /// Sparse storage prevents eager pre-allocation DoS on crafted high `frag_count` headers.
    fragments: HashMap<u16, Vec<u8>>,
}

/// Bounded, DoS-resistant, out-of-order datagram reassembler for media frames.
pub struct FrameReassembler {
    max_pending: usize,
    max_total_bytes: usize,
    total_buffered_bytes: usize,
    pending: HashMap<FrameKey, PendingFrame>,
    order: VecDeque<FrameKey>,
    completed_set: HashSet<FrameKey>,
    completed_order: VecDeque<FrameKey>,
}

impl Default for FrameReassembler {
    fn default() -> Self {
        Self::with_limits(MAX_PENDING_FRAMES, MAX_TOTAL_BUFFERED_BYTES)
    }
}

impl FrameReassembler {
    pub fn new(max_pending: usize) -> Self {
        Self::with_limits(max_pending, MAX_TOTAL_BUFFERED_BYTES)
    }

    pub fn with_limits(max_pending: usize, max_total_bytes: usize) -> Self {
        let bounded_pending = max_pending.clamp(1, MAX_PENDING_CAP);
        let bounded_bytes = max_total_bytes.clamp(MAX_DATAGRAM_PAYLOAD, MAX_TOTAL_BUFFERED_BYTES);
        Self {
            max_pending: bounded_pending,
            max_total_bytes: bounded_bytes,
            total_buffered_bytes: 0,
            pending: HashMap::with_capacity(bounded_pending),
            order: VecDeque::with_capacity(bounded_pending),
            completed_set: HashSet::with_capacity(COMPLETED_HISTORY_CAP),
            completed_order: VecDeque::with_capacity(COMPLETED_HISTORY_CAP),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn buffered_bytes(&self) -> usize {
        self.total_buffered_bytes
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.order.clear();
        self.total_buffered_bytes = 0;
        self.completed_set.clear();
        self.completed_order.clear();
    }

    fn record_completed(&mut self, key: FrameKey) {
        if self.completed_set.insert(key) {
            self.completed_order.push_back(key);
            while self.completed_order.len() > COMPLETED_HISTORY_CAP {
                if let Some(old) = self.completed_order.pop_front() {
                    self.completed_set.remove(&old);
                }
            }
        }
    }

    fn remove_pending(&mut self, key: FrameKey) -> Option<PendingFrame> {
        let removed = self.pending.remove(&key);
        if let Some(ref entry) = removed {
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_sub(entry.total_bytes);
            self.order.retain(|&k| k != key);
        }
        removed
    }

    fn evict_oldest_except(&mut self, protected: FrameKey) -> bool {
        let target = self.order.iter().copied().find(|&k| k != protected);
        if let Some(evict_key) = target {
            self.remove_pending(evict_key);
            true
        } else {
            false
        }
    }

    pub fn push_datagram(
        &mut self,
        datagram: &[u8],
    ) -> Result<Option<AssembledFrame>, PacketizerError> {
        let header = VideoPacketHeader::decode(datagram)?;
        let payload = &datagram[VIDEO_HEADER_LEN..];
        let expected_len = usize::from(header.payload_len);
        if payload.len() != expected_len {
            return Err(PacketizerError::LengthMismatch {
                expected: expected_len,
                actual: payload.len(),
            });
        }

        let key = FrameKey {
            media: header.media,
            frame_id: header.frame_id,
        };

        // Drop delayed duplicate or replayed fragments for recently completed frames.
        if self.completed_set.contains(&key) {
            return Ok(None);
        }

        // Fast-path for single-fragment frames, still guarding against colliding pending frames.
        if header.frag_count == 1 {
            if self.pending.contains_key(&key) {
                return Err(PacketizerError::InconsistentFrameMetadata {
                    media: header.media,
                    frame_id: header.frame_id,
                });
            }
            self.record_completed(key);
            return Ok(Some(AssembledFrame {
                frame_id: header.frame_id,
                timestamp_us: header.timestamp_us,
                media: header.media,
                codec: header.codec,
                is_keyframe: header.is_keyframe,
                payload: payload.to_vec(),
            }));
        }

        if let Some(entry) = self.pending.get(&key) {
            if entry.frag_count != header.frag_count
                || entry.timestamp_us != header.timestamp_us
                || entry.codec != header.codec
                || entry.is_keyframe != header.is_keyframe
            {
                return Err(PacketizerError::InconsistentFrameMetadata {
                    media: header.media,
                    frame_id: header.frame_id,
                });
            }
            // Idempotent ignore for duplicate fragment before doing any allocation or eviction.
            if entry.fragments.contains_key(&header.frag_idx) {
                return Ok(None);
            }
            let next_frame_bytes = entry.total_bytes.saturating_add(payload.len());
            let effective_frame_cap = MAX_FRAME_BYTES.min(self.max_total_bytes);
            if next_frame_bytes > effective_frame_cap {
                self.remove_pending(key);
                return Err(PacketizerError::FrameTooLarge {
                    size: next_frame_bytes,
                });
            }
        } else {
            while self.pending.len() >= self.max_pending {
                if !self.evict_oldest_except(key) {
                    break;
                }
            }
            let initial_cap = usize::from(header.frag_count).min(16);
            self.pending.insert(
                key,
                PendingFrame {
                    timestamp_us: header.timestamp_us,
                    media: header.media,
                    codec: header.codec,
                    is_keyframe: header.is_keyframe,
                    frag_count: header.frag_count,
                    total_bytes: 0,
                    fragments: HashMap::with_capacity(initial_cap),
                },
            );
            self.order.push_back(key);
        }

        // Enforce global buffered byte cap across all incomplete frames.
        while self.total_buffered_bytes.saturating_add(payload.len()) > self.max_total_bytes {
            if !self.evict_oldest_except(key) {
                let current_size = self
                    .pending
                    .get(&key)
                    .map_or(0, |e| e.total_bytes)
                    .saturating_add(payload.len());
                self.remove_pending(key);
                return Err(PacketizerError::FrameTooLarge { size: current_size });
            }
        }

        let is_complete = {
            let entry =
                self.pending
                    .get_mut(&key)
                    .ok_or(PacketizerError::InconsistentFrameMetadata {
                        media: header.media,
                        frame_id: header.frame_id,
                    })?;
            entry.fragments.insert(header.frag_idx, payload.to_vec());
            entry.total_bytes = entry.total_bytes.saturating_add(payload.len());
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_add(payload.len());
            entry.fragments.len() == usize::from(entry.frag_count)
        };

        if !is_complete {
            return Ok(None);
        }

        let mut completed =
            self.remove_pending(key)
                .ok_or(PacketizerError::InconsistentFrameMetadata {
                    media: header.media,
                    frame_id: header.frame_id,
                })?;
        self.record_completed(key);

        let mut assembled = Vec::with_capacity(completed.total_bytes);
        for idx in 0..completed.frag_count {
            let chunk = completed.fragments.remove(&idx).ok_or(
                PacketizerError::InconsistentFrameMetadata {
                    media: completed.media,
                    frame_id: header.frame_id,
                },
            )?;
            assembled.extend_from_slice(&chunk);
        }

        Ok(Some(AssembledFrame {
            frame_id: header.frame_id,
            timestamp_us: completed.timestamp_us,
            media: completed.media,
            codec: completed.codec,
            is_keyframe: completed.is_keyframe,
            payload: assembled,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_out_of_order_duplicate_and_post_completion_replay() {
        let original: Vec<u8> = (0..5000usize)
            .map(|i| (i.wrapping_mul(31) % 251) as u8)
            .collect();
        let mut packets = packetize_frame(
            42,
            1_000_000,
            MediaKind::Video,
            CodecId::H264,
            true,
            &original,
        )
        .expect("packetize succeeds");
        assert_eq!(packets.len(), 5);

        packets.reverse();
        let duplicate = packets[1].clone();

        let mut reassembler = FrameReassembler::default();
        assert!(reassembler.push_datagram(&packets[0]).expect("ok").is_none());
        assert!(reassembler.push_datagram(&packets[1]).expect("ok").is_none());
        assert!(reassembler.push_datagram(&duplicate).expect("dup ignored").is_none());
        assert!(reassembler.push_datagram(&packets[2]).expect("ok").is_none());
        assert!(reassembler.push_datagram(&packets[3]).expect("ok").is_none());

        let frame = reassembler
            .push_datagram(&packets[4])
            .expect("final fragment")
            .expect("frame assembled");
        assert_eq!(frame.frame_id, 42);
        assert_eq!(frame.timestamp_us, 1_000_000);
        assert_eq!(frame.media, MediaKind::Video);
        assert_eq!(frame.codec, CodecId::H264);
        assert!(frame.is_keyframe);
        assert_eq!(frame.payload, original);
        assert_eq!(reassembler.pending_count(), 0);
        assert_eq!(reassembler.buffered_bytes(), 0);

        // Delayed replay of an already-completed frame must not recreate a zombie PendingFrame.
        assert!(reassembler
            .push_datagram(&duplicate)
            .expect("replay ignored")
            .is_none());
        assert_eq!(reassembler.pending_count(), 0);
        assert_eq!(reassembler.buffered_bytes(), 0);
    }

    #[test]
    fn single_fragment_fast_path_and_replay_guard() {
        let audio = vec![7u8; 160];
        let packets = packetize_frame(9, 20_000, MediaKind::Audio, CodecId::Opus, false, &audio)
            .expect("packetize audio");
        assert_eq!(packets.len(), 1);

        let mut reassembler = FrameReassembler::default();
        let frame = reassembler
            .push_datagram(&packets[0])
            .expect("ok")
            .expect("assembled immediately");
        assert_eq!(frame.payload, audio);
        assert_eq!(reassembler.pending_count(), 0);

        // Duplicate single-fragment datagram is ignored instead of re-emitting.
        assert!(reassembler
            .push_datagram(&packets[0])
            .expect("dup audio ignored")
            .is_none());
    }

    #[test]
    fn audio_and_video_frame_ids_do_not_collide() {
        let video_data = vec![0x11; MAX_DATAGRAM_PAYLOAD + 100];
        let audio_data = vec![0x22; 128];

        let video_pkts =
            packetize_frame(7, 100, MediaKind::Video, CodecId::Hevc, true, &video_data)
                .expect("video");
        let audio_pkts =
            packetize_frame(7, 100, MediaKind::Audio, CodecId::Opus, false, &audio_data)
                .expect("audio");

        let mut reassembler = FrameReassembler::default();
        assert!(reassembler.push_datagram(&video_pkts[0]).expect("v0").is_none());
        let audio = reassembler
            .push_datagram(&audio_pkts[0])
            .expect("audio ok")
            .expect("audio assembled");
        assert_eq!(audio.media, MediaKind::Audio);
        let video = reassembler
            .push_datagram(&video_pkts[1])
            .expect("v1 ok")
            .expect("video assembled");
        assert_eq!(video.payload, video_data);
    }

    #[test]
    fn rejects_timestamp_mismatch_and_single_fragment_collision() {
        let data = vec![0x33; MAX_DATAGRAM_PAYLOAD * 2];
        let mut pkts = packetize_frame(10, 500, MediaKind::Video, CodecId::H264, false, &data)
            .expect("packetize");
        // Corrupt timestamp_us on fragment 1 (bytes 10..14).
        pkts[1][10..14].copy_from_slice(&999u32.to_be_bytes());

        let mut reassembler = FrameReassembler::default();
        assert!(reassembler.push_datagram(&pkts[0]).expect("ok").is_none());
        assert!(matches!(
            reassembler.push_datagram(&pkts[1]),
            Err(PacketizerError::InconsistentFrameMetadata {
                media: MediaKind::Video,
                frame_id: 10
            })
        ));

        // Single-fragment frame with same frame_id as in-flight multi-fragment must error.
        let single =
            packetize_frame(10, 500, MediaKind::Video, CodecId::H264, false, &[1, 2, 3])
                .expect("single");
        assert!(matches!(
            reassembler.push_datagram(&single[0]),
            Err(PacketizerError::InconsistentFrameMetadata {
                media: MediaKind::Video,
                frame_id: 10
            })
        ));
    }

    #[test]
    fn sparse_storage_and_global_byte_cap_prevent_dos() {
        // Crafting a max-valid-frag-count single fragment must only buffer its actual 1-byte payload.
        let header = VideoPacketHeader {
            media: MediaKind::Video,
            is_keyframe: false,
            is_end_of_frame: false,
            codec: CodecId::H264,
            frame_id: 1,
            frag_idx: 0,
            frag_count: MAX_FRAGMENTS,
            timestamp_us: 10,
            payload_len: 1,
        }
        .to_bytes()
        .expect("header");
        let mut dgram = Vec::with_capacity(VIDEO_HEADER_LEN + 1);
        dgram.extend_from_slice(&header);
        dgram.push(0xAB);

        let mut reassembler = FrameReassembler::with_limits(usize::MAX, MAX_DATAGRAM_PAYLOAD * 2);
        assert!(reassembler.push_datagram(&dgram).expect("sparse ok").is_none());
        assert_eq!(reassembler.buffered_bytes(), 1);
        assert_eq!(reassembler.pending_count(), 1);

        // Exceeding global byte cap evicts older pending frames cleanly.
        let chunk_frame = vec![0xCD; MAX_DATAGRAM_PAYLOAD * 2];
        for fid in 10..14u32 {
            let pkts =
                packetize_frame(fid, fid * 100, MediaKind::Video, CodecId::H264, false, &chunk_frame)
                    .expect("pkts");
            assert!(reassembler.push_datagram(&pkts[0]).expect("ok").is_none());
        }
        assert!(reassembler.buffered_bytes() <= MAX_DATAGRAM_PAYLOAD * 2);
    }

    #[test]
    fn rejects_empty_payload_and_length_mismatch() {
        assert!(matches!(
            packetize_frame(1, 0, MediaKind::Video, CodecId::H264, false, &[]),
            Err(PacketizerError::EmptyPayload)
        ));

        let mut packets = packetize_frame(1, 0, MediaKind::Video, CodecId::H264, false, &[1, 2, 3])
            .expect("packetize");
        packets[0].push(0xFF);
        let mut reassembler = FrameReassembler::default();
        assert!(matches!(
            reassembler.push_datagram(&packets[0]),
            Err(PacketizerError::LengthMismatch { expected: 3, actual: 4 })
        ));
    }

    #[test]
    fn evicts_oldest_pending_frames_when_bounded() {
        let mut reassembler = FrameReassembler::new(2);
        let big = vec![0xAA; MAX_DATAGRAM_PAYLOAD * 2];
        for frame_id in 1..=4u32 {
            let pkts = packetize_frame(
                frame_id,
                frame_id * 1000,
                MediaKind::Video,
                CodecId::Hevc,
                false,
                &big,
            )
            .expect("packetize");
            assert!(reassembler.push_datagram(&pkts[0]).expect("ok").is_none());
        }
        assert_eq!(reassembler.pending_count(), 2);
    }

    #[test]
    fn evicts_pending_frame_immediately_on_frame_too_large() {
        let mut reassembler = FrameReassembler::with_limits(4, MAX_DATAGRAM_PAYLOAD * 2);
        let other = vec![0x11; MAX_DATAGRAM_PAYLOAD + 10];
        let other_pkts =
            packetize_frame(1, 100, MediaKind::Video, CodecId::H264, false, &other).expect("other");
        assert!(reassembler.push_datagram(&other_pkts[0]).expect("ok").is_none());
        assert_eq!(reassembler.pending_count(), 1);

        // Oversized frame exceeding max_total_bytes must be evicted without evicting unrelated frames.
        let oversized = vec![0x22; MAX_DATAGRAM_PAYLOAD * 2 + 100];
        let over_pkts =
            packetize_frame(2, 200, MediaKind::Video, CodecId::H264, false, &oversized)
                .expect("oversized");
        assert!(reassembler.push_datagram(&over_pkts[0]).expect("f0").is_none());
        assert!(reassembler.push_datagram(&over_pkts[1]).expect("f1").is_none());
        assert!(matches!(
            reassembler.push_datagram(&over_pkts[2]),
            Err(PacketizerError::FrameTooLarge { .. })
        ));
        assert_eq!(reassembler.pending_count(), 0);
        assert_eq!(reassembler.buffered_bytes(), 0);
    }

    #[test]
    fn packetize_with_smaller_mtu_respects_cap_and_reassembles() {
        let payload: Vec<u8> = (0..2500usize).map(|i| (i % 251) as u8).collect();
        let max_dgram = 516; // 16B header + 500B payload
        let pkts = packetize_frame_with_mtu(
            99,
            12_345,
            MediaKind::Video,
            CodecId::H264,
            true,
            &payload,
            max_dgram,
        )
        .expect("smaller MTU packetize");
        assert_eq!(pkts.len(), 5);
        assert!(pkts.iter().all(|p| p.len() <= max_dgram));

        let mut reassembler = FrameReassembler::default();
        let mut assembled = None;
        for pkt in pkts {
            if let Some(frame) = reassembler.push_datagram(&pkt).expect("push ok") {
                assembled = Some(frame);
            }
        }
        let frame = assembled.expect("reassembled");
        assert_eq!(frame.payload, payload);

        // Rejects max_datagram_bytes <= VIDEO_HEADER_LEN.
        assert!(matches!(
            packetize_frame_with_mtu(1, 0, MediaKind::Video, CodecId::H264, false, &[1, 2], VIDEO_HEADER_LEN),
            Err(PacketizerError::Protocol(ProtocolError::InvalidPayloadLen(0)))
        ));
    }
}
