use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use thiserror::Error;

use crate::packetizer::AssembledFrame;
use crate::protocol::{CodecId, MediaKind};

pub const FEC_DATAGRAM_MAGIC: u8 = 0xFE;
pub const FEC_HEADER_LEN: usize = 20;
pub const FEC_MAX_DATA_SHARDS: usize = 48;
pub const FEC_MAX_PARITY_SHARDS: usize = 16;
pub const FEC_MAX_SHARD_PAYLOAD: usize = 1100;
pub const FEC_MAX_FRAME_BYTES: usize = 48 * 1024;
pub const FEC_MAX_PENDING_FRAMES: usize = 16;
pub const FEC_MAX_PENDING_CAP: usize = 64;
pub const FEC_MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;

const FEC_FLAG_KEYFRAME: u8 = 0x10;
const FEC_CODEC_MASK: u8 = 0x0F;
const FEC_RESERVED_FLAGS_MASK: u8 = 0xE0;
const FEC_COMPLETED_HISTORY_CAP: usize = 256;
const FEC_DEFAULT_MAX_PARITY_CLAMP: usize = 12;
const GF_PRIM_POLY: u16 = 0x11D;

const _: () = assert!(FEC_MAX_DATA_SHARDS + FEC_MAX_PARITY_SHARDS <= 255);
const _: () = assert!(FEC_MAX_DATA_SHARDS * FEC_MAX_SHARD_PAYLOAD >= FEC_MAX_FRAME_BYTES);
const _: () = assert!(FEC_DEFAULT_MAX_PARITY_CLAMP <= FEC_MAX_PARITY_SHARDS);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FecError {
    #[error("payload must not be empty")]
    EmptyPayload,
    #[error("video codec must be H264 or Hevc, got {0:?}")]
    UnsupportedCodec(CodecId),
    #[error("frame exceeds FEC maximum size ({size} > {FEC_MAX_FRAME_BYTES})")]
    FrameTooLarge { size: usize },
    #[error("MTU too small for FEC header ({mtu} <= {FEC_HEADER_LEN})")]
    MtuTooSmall { mtu: usize },
    #[error("frame requires {required} data shards (max {FEC_MAX_DATA_SHARDS})")]
    TooManyDataShards { required: usize },
    #[error("FEC datagram too short: expected at least {expected} bytes, got {actual}")]
    BufferTooShort { expected: usize, actual: usize },
    #[error("invalid FEC magic byte: 0x{0:02x}")]
    InvalidMagic(u8),
    #[error("invalid FEC header: {0}")]
    InvalidHeader(&'static str),
    #[error("FEC datagram length mismatch: header declares {expected} payload bytes, got {actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("inconsistent FEC metadata for frame {frame_id}")]
    InconsistentFrameMetadata { frame_id: u32 },
    #[error("FEC buffered frame exceeds memory cap ({size} bytes)")]
    MemoryCapExceeded { size: usize },
    #[error("GF(256) matrix inversion failed")]
    SingularMatrix,
}

// --- GF(2^8) arithmetic with primitive polynomial 0x11D (x^8 + x^4 + x^3 + x^2 + 1) ---

struct GfTables {
    exp: [u8; 512],
    log: [u8; 256],
}

const fn build_gf_tables() -> GfTables {
    let mut exp = [0u8; 512];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    let mut i = 0usize;
    while i < 255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if (x & 0x100) != 0 {
            x ^= GF_PRIM_POLY;
        }
        i += 1;
    }
    exp[510] = exp[0];
    exp[511] = exp[1];
    GfTables { exp, log }
}

const GF: GfTables = build_gf_tables();

#[inline]
fn gf_mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        GF.exp[usize::from(GF.log[usize::from(a)]) + usize::from(GF.log[usize::from(b)])]
    }
}

#[inline]
fn gf_inv(a: u8) -> u8 {
    debug_assert!(a != 0, "cannot invert 0 in GF(256)");
    if a == 0 {
        0
    } else {
        GF.exp[255 - usize::from(GF.log[usize::from(a)])]
    }
}

fn mul_table() -> &'static [[u8; 256]; 256] {
    static TABLE: OnceLock<Box<[[u8; 256]; 256]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Box::new([[0u8; 256]; 256]);
        for a in 1usize..256 {
            let log_a = usize::from(GF.log[a]);
            let row = &mut t[a];
            for b in 1usize..256 {
                row[b] = GF.exp[log_a + usize::from(GF.log[b])];
            }
        }
        t
    })
}

#[inline]
fn gf_mul_add_slice(dst: &mut [u8], src: &[u8], coeff: u8) {
    debug_assert_eq!(dst.len(), src.len());
    if coeff == 0 {
        return;
    }
    if coeff == 1 {
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            *d ^= s;
        }
        return;
    }
    let row = &mul_table()[usize::from(coeff)];
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d ^= row[usize::from(s)];
    }
}

/// Systematic Cauchy parity matrix entry `C[p][d] = inv(d ^ (FEC_MAX_DATA_SHARDS + p))`.
/// Because `d in 0..48` and `(48 + p) in 48..64` are disjoint sets of distinct elements in GF(256),
/// `d ^ (48 + p)` is always non-zero and every `K x K` submatrix of `[I_K; C]` is invertible.
#[inline]
fn cauchy_coeff(parity_idx: usize, data_idx: usize) -> u8 {
    debug_assert!(parity_idx < FEC_MAX_PARITY_SHARDS);
    debug_assert!(data_idx < FEC_MAX_DATA_SHARDS);
    let denom = (data_idx ^ (FEC_MAX_DATA_SHARDS + parity_idx)) as u8;
    gf_inv(denom)
}

/// Fixed 20-byte big-endian FEC video shard header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FecDatagramHeader {
    pub codec: CodecId,
    pub is_keyframe: bool,
    pub frame_id: u32,
    pub timestamp_us: u32,
    pub orig_frame_len: u32,
    pub data_shards: u8,
    pub parity_shards: u8,
    pub shard_idx: u8,
    pub shard_len: u16,
}

impl FecDatagramHeader {
    pub fn validate(&self) -> Result<(), FecError> {
        if !matches!(self.codec, CodecId::H264 | CodecId::Hevc) {
            return Err(FecError::UnsupportedCodec(self.codec));
        }
        let orig_len = self.orig_frame_len as usize;
        if orig_len == 0 || orig_len > FEC_MAX_FRAME_BYTES {
            return Err(FecError::InvalidHeader("orig_frame_len out of range"));
        }
        let k = usize::from(self.data_shards);
        let p = usize::from(self.parity_shards);
        if k == 0 || k > FEC_MAX_DATA_SHARDS {
            return Err(FecError::InvalidHeader("data_shards out of range"));
        }
        if p == 0 || p > FEC_MAX_PARITY_SHARDS {
            return Err(FecError::InvalidHeader("parity_shards out of range"));
        }
        if usize::from(self.shard_idx) >= k + p {
            return Err(FecError::InvalidHeader("shard_idx out of range"));
        }
        let slen = usize::from(self.shard_len);
        if slen == 0 || slen > FEC_MAX_SHARD_PAYLOAD {
            return Err(FecError::InvalidHeader("shard_len out of range"));
        }
        // Prevent bloated padding / impossible length combinations.
        let total_cap = k.saturating_mul(slen);
        let prev_cap = (k - 1).saturating_mul(slen);
        if total_cap < orig_len || prev_cap >= orig_len {
            return Err(FecError::InvalidHeader(
                "orig_frame_len inconsistent with data_shards and shard_len",
            ));
        }
        Ok(())
    }

    pub fn encode_into(&self, out: &mut [u8; FEC_HEADER_LEN]) -> Result<(), FecError> {
        self.validate()?;
        let mut flags_codec = (self.codec as u8) & FEC_CODEC_MASK;
        if self.is_keyframe {
            flags_codec |= FEC_FLAG_KEYFRAME;
        }
        out[0] = FEC_DATAGRAM_MAGIC;
        out[1] = flags_codec;
        out[2..6].copy_from_slice(&self.frame_id.to_be_bytes());
        out[6..10].copy_from_slice(&self.timestamp_us.to_be_bytes());
        out[10..14].copy_from_slice(&self.orig_frame_len.to_be_bytes());
        out[14] = self.data_shards;
        out[15] = self.parity_shards;
        out[16] = self.shard_idx;
        out[17] = 0; // reserved
        out[18..20].copy_from_slice(&self.shard_len.to_be_bytes());
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, FecError> {
        if bytes.len() < FEC_HEADER_LEN {
            return Err(FecError::BufferTooShort {
                expected: FEC_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        if bytes[0] != FEC_DATAGRAM_MAGIC {
            return Err(FecError::InvalidMagic(bytes[0]));
        }
        let flags_codec = bytes[1];
        if (flags_codec & FEC_RESERVED_FLAGS_MASK) != 0 {
            return Err(FecError::InvalidHeader("reserved flag bits set"));
        }
        let codec = CodecId::try_from(flags_codec & FEC_CODEC_MASK)
            .map_err(|_| FecError::InvalidHeader("unknown codec id"))?;
        let is_keyframe = (flags_codec & FEC_FLAG_KEYFRAME) != 0;
        let frame_id = u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
        let timestamp_us = u32::from_be_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
        let orig_frame_len = u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
        let data_shards = bytes[14];
        let parity_shards = bytes[15];
        let shard_idx = bytes[16];
        if bytes[17] != 0 {
            return Err(FecError::InvalidHeader("reserved header byte non-zero"));
        }
        let shard_len = u16::from_be_bytes([bytes[18], bytes[19]]);

        let header = Self {
            codec,
            is_keyframe,
            frame_id,
            timestamp_us,
            orig_frame_len,
            data_shards,
            parity_shards,
            shard_idx,
            shard_len,
        };
        header.validate()?;
        Ok(header)
    }
}

/// Encodes a video frame (`1..=FEC_MAX_FRAME_BYTES`) into systematic Reed-Solomon FEC datagrams
/// using the standard maximum shard payload (`FEC_MAX_SHARD_PAYLOAD`).
pub fn encode_fec_video_frame(
    frame_id: u32,
    timestamp_us: u32,
    codec: CodecId,
    is_keyframe: bool,
    payload: &[u8],
    parity_percent: u8,
) -> Result<Vec<Vec<u8>>, FecError> {
    encode_fec_video_frame_with_mtu(
        frame_id,
        timestamp_us,
        codec,
        is_keyframe,
        payload,
        parity_percent,
        FEC_HEADER_LEN + FEC_MAX_SHARD_PAYLOAD,
    )
}

/// Encodes a video frame into systematic Reed-Solomon FEC datagrams capped at `max_datagram_bytes`
/// (including the 20-byte FEC header).
pub fn encode_fec_video_frame_with_mtu(
    frame_id: u32,
    timestamp_us: u32,
    codec: CodecId,
    is_keyframe: bool,
    payload: &[u8],
    parity_percent: u8,
    max_datagram_bytes: usize,
) -> Result<Vec<Vec<u8>>, FecError> {
    if !matches!(codec, CodecId::H264 | CodecId::Hevc) {
        return Err(FecError::UnsupportedCodec(codec));
    }
    if payload.is_empty() {
        return Err(FecError::EmptyPayload);
    }
    if payload.len() > FEC_MAX_FRAME_BYTES {
        return Err(FecError::FrameTooLarge {
            size: payload.len(),
        });
    }
    let max_shard_payload = max_datagram_bytes
        .saturating_sub(FEC_HEADER_LEN)
        .min(FEC_MAX_SHARD_PAYLOAD);
    if max_shard_payload == 0 {
        return Err(FecError::MtuTooSmall {
            mtu: max_datagram_bytes,
        });
    }

    let data_shards = payload.len().div_ceil(max_shard_payload);
    if data_shards > FEC_MAX_DATA_SHARDS {
        return Err(FecError::TooManyDataShards {
            required: data_shards,
        });
    }
    let shard_len = payload.len().div_ceil(data_shards);
    let parity_shards = (data_shards * usize::from(parity_percent))
        .div_ceil(100)
        .clamp(1, FEC_DEFAULT_MAX_PARITY_CLAMP);

    let orig_frame_len = u32::try_from(payload.len()).map_err(|_| FecError::FrameTooLarge {
        size: payload.len(),
    })?;
    let data_shards_u8 = data_shards as u8;
    let parity_shards_u8 = parity_shards as u8;
    let shard_len_u16 = shard_len as u16;

    let mut datagrams = Vec::with_capacity(data_shards + parity_shards);

    // 1. Emit systematic data shards (0..data_shards), zero-padding the tail of the last shard.
    for d in 0..data_shards {
        let start = d * shard_len;
        let end = (start + shard_len).min(payload.len());
        let header = FecDatagramHeader {
            codec,
            is_keyframe,
            frame_id,
            timestamp_us,
            orig_frame_len,
            data_shards: data_shards_u8,
            parity_shards: parity_shards_u8,
            shard_idx: d as u8,
            shard_len: shard_len_u16,
        };
        let mut hdr_bytes = [0u8; FEC_HEADER_LEN];
        header.encode_into(&mut hdr_bytes)?;

        let mut dgram = vec![0u8; FEC_HEADER_LEN + shard_len];
        dgram[..FEC_HEADER_LEN].copy_from_slice(&hdr_bytes);
        if start < end {
            dgram[FEC_HEADER_LEN..FEC_HEADER_LEN + (end - start)]
                .copy_from_slice(&payload[start..end]);
        }
        datagrams.push(dgram);
    }

    // 2. Emit Cauchy parity shards (data_shards..data_shards + parity_shards).
    for p in 0..parity_shards {
        let header = FecDatagramHeader {
            codec,
            is_keyframe,
            frame_id,
            timestamp_us,
            orig_frame_len,
            data_shards: data_shards_u8,
            parity_shards: parity_shards_u8,
            shard_idx: (data_shards + p) as u8,
            shard_len: shard_len_u16,
        };
        let mut hdr_bytes = [0u8; FEC_HEADER_LEN];
        header.encode_into(&mut hdr_bytes)?;

        let mut dgram = vec![0u8; FEC_HEADER_LEN + shard_len];
        dgram[..FEC_HEADER_LEN].copy_from_slice(&hdr_bytes);
        let parity_out = &mut dgram[FEC_HEADER_LEN..];
        for (d, data_dgram) in datagrams.iter().take(data_shards).enumerate() {
            let coeff = cauchy_coeff(p, d);
            gf_mul_add_slice(parity_out, &data_dgram[FEC_HEADER_LEN..], coeff);
        }
        datagrams.push(dgram);
    }

    Ok(datagrams)
}

/// Solves a `k x k` linear system over GF(256) via Gauss-Jordan elimination and returns `M^{-1}`.
fn invert_gf_matrix(matrix: &[u8], k: usize) -> Result<Vec<u8>, FecError> {
    let cols = 2 * k;
    let mut aug = vec![0u8; k * cols];
    for r in 0..k {
        aug[r * cols..r * cols + k].copy_from_slice(&matrix[r * k..(r + 1) * k]);
        aug[r * cols + k + r] = 1;
    }

    for col in 0..k {
        let mut pivot = col;
        while pivot < k && aug[pivot * cols + col] == 0 {
            pivot += 1;
        }
        if pivot == k {
            return Err(FecError::SingularMatrix);
        }
        if pivot != col {
            for c in col..cols {
                aug.swap(col * cols + c, pivot * cols + c);
            }
        }

        let inv_diag = gf_inv(aug[col * cols + col]);
        if inv_diag != 1 {
            let row_start = col * cols;
            for c in col..cols {
                aug[row_start + c] = gf_mul(aug[row_start + c], inv_diag);
            }
        }

        for r in 0..k {
            if r == col {
                continue;
            }
            let factor = aug[r * cols + col];
            if factor == 0 {
                continue;
            }
            let pivot_start = col * cols;
            let row_start = r * cols;
            for c in col..cols {
                let p_val = aug[pivot_start + c];
                if p_val != 0 {
                    aug[row_start + c] ^= gf_mul(factor, p_val);
                }
            }
        }
    }

    let mut inv = vec![0u8; k * k];
    for r in 0..k {
        inv[r * k..(r + 1) * k].copy_from_slice(&aug[r * cols + k..r * cols + cols]);
    }
    Ok(inv)
}

struct PendingFecFrame {
    timestamp_us: u32,
    codec: CodecId,
    is_keyframe: bool,
    orig_frame_len: usize,
    data_shards: u8,
    parity_shards: u8,
    shard_len: u16,
    total_bytes: usize,
    shards: HashMap<u8, Vec<u8>>,
}

/// Bounded, DoS-resistant Reed-Solomon FEC video datagram decoder.
///
/// Reconstructs lost video shards in 0 RTT as soon as any `K` out of `K + P` shards arrive,
/// with a zero-overhead fast path when all `K` data shards arrive intact.
pub struct FecVideoDecoder {
    max_pending: usize,
    max_buffered_bytes: usize,
    total_buffered_bytes: usize,
    pending: HashMap<u32, PendingFecFrame>,
    order: VecDeque<u32>,
    completed_set: HashSet<u32>,
    completed_order: VecDeque<u32>,
}

impl Default for FecVideoDecoder {
    fn default() -> Self {
        Self::with_limits(FEC_MAX_PENDING_FRAMES, FEC_MAX_BUFFERED_BYTES)
    }
}

impl FecVideoDecoder {
    pub fn new(max_pending: usize) -> Self {
        Self::with_limits(max_pending, FEC_MAX_BUFFERED_BYTES)
    }

    pub fn with_limits(max_pending: usize, max_buffered_bytes: usize) -> Self {
        let bounded_pending = max_pending.clamp(1, FEC_MAX_PENDING_CAP);
        let bounded_bytes =
            max_buffered_bytes.clamp(FEC_MAX_SHARD_PAYLOAD, FEC_MAX_BUFFERED_BYTES);
        Self {
            max_pending: bounded_pending,
            max_buffered_bytes: bounded_bytes,
            total_buffered_bytes: 0,
            pending: HashMap::with_capacity(bounded_pending),
            order: VecDeque::with_capacity(bounded_pending),
            completed_set: HashSet::with_capacity(FEC_COMPLETED_HISTORY_CAP),
            completed_order: VecDeque::with_capacity(FEC_COMPLETED_HISTORY_CAP),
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

    fn record_completed(&mut self, frame_id: u32) {
        if self.completed_set.insert(frame_id) {
            self.completed_order.push_back(frame_id);
            while self.completed_order.len() > FEC_COMPLETED_HISTORY_CAP {
                if let Some(old) = self.completed_order.pop_front() {
                    self.completed_set.remove(&old);
                }
            }
        }
    }

    fn remove_pending(&mut self, frame_id: u32) -> Option<PendingFecFrame> {
        let removed = self.pending.remove(&frame_id);
        if let Some(ref entry) = removed {
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_sub(entry.total_bytes);
            self.order.retain(|&id| id != frame_id);
        }
        removed
    }

    fn evict_oldest_except(&mut self, protected: u32) -> bool {
        let target = self.order.iter().copied().find(|&id| id != protected);
        if let Some(evict_id) = target {
            self.remove_pending(evict_id);
            true
        } else {
            false
        }
    }

    pub fn push_datagram(&mut self, bytes: &[u8]) -> Result<Option<AssembledFrame>, FecError> {
        let header = FecDatagramHeader::decode(bytes)?;
        let payload = &bytes[FEC_HEADER_LEN..];
        let expected_len = usize::from(header.shard_len);
        if payload.len() != expected_len {
            return Err(FecError::LengthMismatch {
                expected: expected_len,
                actual: payload.len(),
            });
        }

        // Ignore redundant/late parity or duplicate shards for recently completed frames.
        if self.completed_set.contains(&header.frame_id) {
            return Ok(None);
        }

        // Fast-path for K = 1 (single data shard, optionally recovered from a single parity shard).
        if header.data_shards == 1 {
            if self.pending.contains_key(&header.frame_id) {
                return Err(FecError::InconsistentFrameMetadata {
                    frame_id: header.frame_id,
                });
            }
            let orig_len = header.orig_frame_len as usize;
            let frame_payload = if header.shard_idx == 0 {
                payload[..orig_len].to_vec()
            } else {
                let p = usize::from(header.shard_idx - 1);
                let inv_coeff = gf_inv(cauchy_coeff(p, 0));
                let mut recovered = vec![0u8; expected_len];
                gf_mul_add_slice(&mut recovered, payload, inv_coeff);
                recovered.truncate(orig_len);
                recovered
            };
            self.record_completed(header.frame_id);
            return Ok(Some(AssembledFrame {
                frame_id: header.frame_id,
                timestamp_us: header.timestamp_us,
                media: MediaKind::Video,
                codec: header.codec,
                is_keyframe: header.is_keyframe,
                payload: frame_payload,
            }));
        }

        let frame_id = header.frame_id;
        let orig_len = header.orig_frame_len as usize;

        if let Some(entry) = self.pending.get(&frame_id) {
            if entry.timestamp_us != header.timestamp_us
                || entry.codec != header.codec
                || entry.is_keyframe != header.is_keyframe
                || entry.orig_frame_len != orig_len
                || entry.data_shards != header.data_shards
                || entry.parity_shards != header.parity_shards
                || entry.shard_len != header.shard_len
            {
                return Err(FecError::InconsistentFrameMetadata { frame_id });
            }
            if entry.shards.contains_key(&header.shard_idx) {
                return Ok(None);
            }
            let next_frame_bytes = entry.total_bytes.saturating_add(payload.len());
            if next_frame_bytes > self.max_buffered_bytes {
                self.remove_pending(frame_id);
                return Err(FecError::MemoryCapExceeded {
                    size: next_frame_bytes,
                });
            }
        } else {
            while self.pending.len() >= self.max_pending {
                if !self.evict_oldest_except(frame_id) {
                    break;
                }
            }
            self.pending.insert(
                frame_id,
                PendingFecFrame {
                    timestamp_us: header.timestamp_us,
                    codec: header.codec,
                    is_keyframe: header.is_keyframe,
                    orig_frame_len: orig_len,
                    data_shards: header.data_shards,
                    parity_shards: header.parity_shards,
                    shard_len: header.shard_len,
                    total_bytes: 0,
                    shards: HashMap::with_capacity(usize::from(header.data_shards).min(16)),
                },
            );
            self.order.push_back(frame_id);
        }

        while self.total_buffered_bytes.saturating_add(payload.len()) > self.max_buffered_bytes {
            if !self.evict_oldest_except(frame_id) {
                let current_size = self
                    .pending
                    .get(&frame_id)
                    .map_or(0, |e| e.total_bytes)
                    .saturating_add(payload.len());
                self.remove_pending(frame_id);
                return Err(FecError::MemoryCapExceeded { size: current_size });
            }
        }

        let ready = {
            let entry = self
                .pending
                .get_mut(&frame_id)
                .ok_or(FecError::InconsistentFrameMetadata { frame_id })?;
            entry.shards.insert(header.shard_idx, payload.to_vec());
            entry.total_bytes = entry.total_bytes.saturating_add(payload.len());
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_add(payload.len());
            entry.shards.len() >= usize::from(entry.data_shards)
        };

        if !ready {
            return Ok(None);
        }

        let completed = self
            .remove_pending(frame_id)
            .ok_or(FecError::InconsistentFrameMetadata { frame_id })?;
        let assembled_payload = reconstruct_frame_payload(&completed)?;
        self.record_completed(frame_id);

        Ok(Some(AssembledFrame {
            frame_id,
            timestamp_us: completed.timestamp_us,
            media: MediaKind::Video,
            codec: completed.codec,
            is_keyframe: completed.is_keyframe,
            payload: assembled_payload,
        }))
    }
}

fn reconstruct_frame_payload(entry: &PendingFecFrame) -> Result<Vec<u8>, FecError> {
    let k = usize::from(entry.data_shards);
    let shard_len = usize::from(entry.shard_len);

    // Fast path: all K systematic data shards are present -> direct concatenation (0 GF ops!).
    let all_data_present = (0..entry.data_shards).all(|idx| entry.shards.contains_key(&idx));
    if all_data_present {
        let mut out = Vec::with_capacity(k * shard_len);
        for idx in 0..entry.data_shards {
            if let Some(shard) = entry.shards.get(&idx) {
                out.extend_from_slice(shard);
            }
        }
        out.truncate(entry.orig_frame_len);
        return Ok(out);
    }

    // Recovery path: collect K received shards (sorted for deterministic behavior),
    // build the K x K encoding submatrix M, invert via Gauss-Jordan, and reconstruct missing data shards.
    let mut present_indices: Vec<u8> = entry.shards.keys().copied().collect();
    present_indices.sort_unstable();
    present_indices.truncate(k);
    if present_indices.len() != k {
        return Err(FecError::SingularMatrix);
    }

    let mut matrix = vec![0u8; k * k];
    let mut received: Vec<&[u8]> = Vec::with_capacity(k);
    for (row, &shard_idx) in present_indices.iter().enumerate() {
        let shard = entry
            .shards
            .get(&shard_idx)
            .ok_or(FecError::SingularMatrix)?;
        received.push(shard.as_slice());

        let idx = usize::from(shard_idx);
        if idx < k {
            matrix[row * k + idx] = 1;
        } else {
            let p = idx - k;
            for d in 0..k {
                matrix[row * k + d] = cauchy_coeff(p, d);
            }
        }
    }

    let inv = invert_gf_matrix(&matrix, k)?;
    let mut out = vec![0u8; k * shard_len];
    for d in 0..k {
        let dst = &mut out[d * shard_len..(d + 1) * shard_len];
        if let Some(existing) = entry.shards.get(&(d as u8)) {
            dst.copy_from_slice(existing);
        } else {
            for (i, recv_shard) in received.iter().enumerate() {
                let coeff = inv[d * k + i];
                if coeff != 0 {
                    gf_mul_add_slice(dst, recv_shard, coeff);
                }
            }
        }
    }
    out.truncate(entry.orig_frame_len);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_payload(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| ((i.wrapping_mul(73).wrapping_add(19)) ^ (i >> 3)) as u8)
            .collect()
    }

    #[test]
    fn gf256_tables_and_cauchy_submatrix_invertibility() {
        // Verify 0x11D generator 2 produces all 255 non-zero field elements.
        let mut seen = [false; 256];
        for (i, &v) in GF.exp.iter().take(255).enumerate() {
            assert_ne!(v, 0);
            assert!(!seen[usize::from(v)], "duplicate GF exp at {i}");
            seen[usize::from(v)] = true;
            assert_eq!(GF.log[usize::from(v)] as usize, i);
            assert_eq!(gf_mul(v, gf_inv(v)), 1);
        }
        assert_eq!(GF.exp[255], 1);

        // Spot-check Cauchy matrix entries are always non-zero.
        for p in 0..FEC_MAX_PARITY_SHARDS {
            for d in 0..FEC_MAX_DATA_SHARDS {
                assert_ne!(cauchy_coeff(p, d), 0);
            }
        }
    }

    #[test]
    fn roundtrip_without_loss_and_late_parity_ignored() {
        let payload = synthetic_payload(18_500);
        let dgrams = encode_fec_video_frame(42, 1_234_567, CodecId::H264, false, &payload, 15)
            .expect("encode fec");
        let hdr0 = FecDatagramHeader::decode(&dgrams[0]).expect("hdr0");
        assert_eq!(hdr0.data_shards, 17);
        assert_eq!(hdr0.parity_shards, 3); // ceil(17 * 15 / 100) = 3
        assert_eq!(dgrams.len(), 20);

        let mut dec = FecVideoDecoder::default();
        let mut assembled = None;
        for (idx, dgram) in dgrams.iter().enumerate() {
            let res = dec.push_datagram(dgram).expect("push ok");
            if idx + 1 == usize::from(hdr0.data_shards) {
                assembled = res;
            } else {
                assert!(res.is_none(), "unexpected emission at shard {idx}");
            }
        }
        let frame = assembled.expect("frame assembled at K-th data shard");
        assert_eq!(frame.frame_id, 42);
        assert_eq!(frame.timestamp_us, 1_234_567);
        assert_eq!(frame.codec, CodecId::H264);
        assert!(!frame.is_keyframe);
        assert_eq!(frame.payload, payload);
        assert_eq!(dec.pending_count(), 0);
        assert_eq!(dec.buffered_bytes(), 0);
    }

    #[test]
    fn recovers_1_2_4_6_lost_data_and_mixed_shards() {
        // 42 KiB frame -> 40 data shards, with 20% parity -> 8 parity shards.
        let payload = synthetic_payload(42_123);
        let dgrams = encode_fec_video_frame(100, 999_000, CodecId::Hevc, true, &payload, 20)
            .expect("encode");
        let hdr = FecDatagramHeader::decode(&dgrams[0]).expect("hdr");
        assert_eq!(hdr.data_shards, 39);
        assert_eq!(hdr.parity_shards, 8);

        let drop_sets: &[&[usize]] = &[
            &[0],                         // 1 lost data shard
            &[3, 19],                     // 2 lost data shards
            &[0, 11, 24, 38],             // 4 lost data shards (incl. first & padded last)
            &[1, 5, 14, 21, 30, 37],      // 6 lost data shards
            &[2, 7, 15, 29, 39, 41, 45],  // mixed 4 data + 3 parity lost (still >= K remain)
        ];

        for (case_idx, drops) in drop_sets.iter().enumerate() {
            let mut dec = FecVideoDecoder::default();
            let mut out = None;
            for (idx, dgram) in dgrams.iter().enumerate() {
                if drops.contains(&idx) {
                    continue;
                }
                if let Some(frame) = dec.push_datagram(dgram).expect("push ok") {
                    assert!(out.is_none(), "duplicate emit in case {case_idx}");
                    out = Some(frame);
                }
            }
            let frame = out.unwrap_or_else(|| panic!("failed to recover in case {case_idx}"));
            assert_eq!(frame.payload, payload, "payload mismatch in case {case_idx}");
            assert_eq!(frame.codec, CodecId::Hevc);
            assert!(frame.is_keyframe);
            assert_eq!(dec.pending_count(), 0);
            assert_eq!(dec.buffered_bytes(), 0);
        }
    }

    #[test]
    fn single_shard_frame_recovers_from_parity_only() {
        let payload = synthetic_payload(512);
        let dgrams =
            encode_fec_video_frame(7, 16_666, CodecId::H264, false, &payload, 15).expect("encode");
        assert_eq!(dgrams.len(), 2); // 1 data + 1 parity

        let mut dec = FecVideoDecoder::default();
        // Drop data shard 0; deliver only parity shard 1.
        let frame = dec
            .push_datagram(&dgrams[1])
            .expect("push parity")
            .expect("recovered from parity");
        assert_eq!(frame.payload, payload);
        // Late data shard 0 must be ignored.
        assert!(dec.push_datagram(&dgrams[0]).expect("late ignored").is_none());
    }

    #[test]
    fn out_of_order_and_duplicate_shards_reconstruct_cleanly() {
        let payload = synthetic_payload(12_345);
        let mut dgrams =
            encode_fec_video_frame(55, 55_000, CodecId::Hevc, false, &payload, 25).expect("encode");
        // Drop two data shards and reverse all remaining datagrams.
        dgrams.remove(4);
        dgrams.remove(1);
        dgrams.reverse();
        let dup = dgrams[2].clone();

        let mut dec = FecVideoDecoder::default();
        let mut assembled = None;
        for (i, dgram) in dgrams.iter().enumerate() {
            if i == 3 {
                assert!(dec.push_datagram(&dup).expect("dup ok").is_none());
            }
            if let Some(frame) = dec.push_datagram(dgram).expect("push ok") {
                assembled = Some(frame);
            }
        }
        assert_eq!(assembled.expect("assembled").payload, payload);
        assert_eq!(dec.pending_count(), 0);
        assert_eq!(dec.buffered_bytes(), 0);
    }

    #[test]
    fn rejects_corrupted_oversized_and_malformed_packets() {
        assert!(matches!(
            encode_fec_video_frame(1, 0, CodecId::H264, false, &[], 15),
            Err(FecError::EmptyPayload)
        ));
        assert!(matches!(
            encode_fec_video_frame(1, 0, CodecId::Opus, false, &[1, 2, 3], 15),
            Err(FecError::UnsupportedCodec(CodecId::Opus))
        ));
        let oversized = vec![0xAA; FEC_MAX_FRAME_BYTES + 1];
        assert!(matches!(
            encode_fec_video_frame(1, 0, CodecId::H264, false, &oversized, 15),
            Err(FecError::FrameTooLarge { .. })
        ));

        let mut dec = FecVideoDecoder::default();
        assert!(matches!(
            dec.push_datagram(&[0xFE; 10]),
            Err(FecError::BufferTooShort { .. })
        ));
        assert!(matches!(
            dec.push_datagram(&[0x01; 25]),
            Err(FecError::InvalidMagic(0x01))
        ));

        let mut valid = encode_fec_video_frame(9, 100, CodecId::H264, false, &[1; 3000], 15)
            .expect("valid");
        // Trailing byte mismatch
        let mut extended = valid[0].clone();
        extended.push(0x99);
        assert!(matches!(
            dec.push_datagram(&extended),
            Err(FecError::LengthMismatch { .. })
        ));
        // Reserved flag bit set
        let mut bad_flags = valid[0].clone();
        bad_flags[1] |= 0x80;
        assert!(matches!(
            dec.push_datagram(&bad_flags),
            Err(FecError::InvalidHeader(_))
        ));
        // Reserved header byte 17 non-zero
        let mut bad_reserved = valid[0].clone();
        bad_reserved[17] = 1;
        assert!(matches!(
            dec.push_datagram(&bad_reserved),
            Err(FecError::InvalidHeader(_))
        ));
        // Metadata mismatch across shards of same frame_id
        assert!(dec.push_datagram(&valid[0]).expect("shard 0").is_none());
        valid[1][6..10].copy_from_slice(&999u32.to_be_bytes());
        assert!(matches!(
            dec.push_datagram(&valid[1]),
            Err(FecError::InconsistentFrameMetadata { frame_id: 9 })
        ));
    }

    #[test]
    fn enforces_pending_frame_and_memory_caps_anti_dos() {
        let mut dec = FecVideoDecoder::with_limits(4, FEC_MAX_SHARD_PAYLOAD * 3);
        let payload = synthetic_payload(6000);

        for fid in 1..=20u32 {
            let dgrams =
                encode_fec_video_frame(fid, fid * 1000, CodecId::H264, false, &payload, 15)
                    .expect("encode");
            assert!(dec.push_datagram(&dgrams[0]).expect("push 0").is_none());
        }
        assert!(dec.pending_count() <= 4);
        assert!(dec.buffered_bytes() <= FEC_MAX_SHARD_PAYLOAD * 3);

        // Single frame exceeding decoder byte cap is evicted immediately with MemoryCapExceeded.
        let big_payload = synthetic_payload(10_000);
        let big_dgrams =
            encode_fec_video_frame(999, 100, CodecId::H264, false, &big_payload, 15).expect("big");
        let mut saw_cap_err = false;
        for d in &big_dgrams {
            if let Err(FecError::MemoryCapExceeded { .. }) = dec.push_datagram(d) {
                saw_cap_err = true;
                break;
            }
        }
        assert!(saw_cap_err);
        assert!(dec.buffered_bytes() <= FEC_MAX_SHARD_PAYLOAD * 3);
    }
}
