use mousiki::{Application, Bitrate, Channels, Decoder, Encoder};
use thiserror::Error;

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;
/// 20 ms frame at 48 kHz = 960 samples per channel = 1920 interleaved i16 samples.
pub const AUDIO_FRAME_SAMPLES_PER_CH: usize = 960;
pub const AUDIO_FRAME_PCM_LEN: usize = AUDIO_FRAME_SAMPLES_PER_CH * AUDIO_CHANNELS;
pub const AUDIO_DEFAULT_BITRATE_BPS: i32 = 96_000;
/// 48 kHz mono 20 ms microphone frame = 960 i16 samples (1920 bytes LE).
pub const MIC_CHANNELS: usize = 1;
pub const MIC_FRAME_SAMPLES: usize = AUDIO_FRAME_SAMPLES_PER_CH;
pub const MIC_FRAME_PCM_LE_BYTES: usize = MIC_FRAME_SAMPLES * 2;
pub const MIC_DEFAULT_BITRATE_BPS: i32 = 48_000;
const MAX_OPUS_PACKET_BYTES: usize = 1024;

#[derive(Debug, Error)]
pub enum AudioCodecError {
    #[error("failed to initialize Opus encoder: {0}")]
    EncoderInit(String),
    #[error("failed to encode Opus frame: {0}")]
    Encode(String),
    #[error("failed to initialize Opus decoder: {0}")]
    DecoderInit(String),
    #[error("failed to decode Opus frame: {0}")]
    Decode(String),
    #[error("invalid PCM frame length: expected {expected}, got {actual}")]
    InvalidFrameLen { expected: usize, actual: usize },
}

/// Pure-Rust low-delay 48 kHz stereo Opus encoder (RFC 6716 via `mousiki`).
pub struct OpusAudioEncoder {
    inner: Encoder,
}

impl OpusAudioEncoder {
    pub fn new(bitrate_bps: i32) -> Result<Self, AudioCodecError> {
        let clamped_bps = bitrate_bps.clamp(24_000, 256_000);
        let inner = Encoder::builder(AUDIO_SAMPLE_RATE, Channels::Stereo, Application::LowDelay)
            .bitrate(Bitrate::Bits(clamped_bps))
            .complexity(5)
            .inband_fec(true)
            .build()
            .map_err(|e| AudioCodecError::EncoderInit(format!("{e:?}")))?;
        Ok(Self { inner })
    }

    pub fn encode_i16(&mut self, pcm_interleaved: &[i16]) -> Result<Vec<u8>, AudioCodecError> {
        if pcm_interleaved.len() != AUDIO_FRAME_PCM_LEN {
            return Err(AudioCodecError::InvalidFrameLen {
                expected: AUDIO_FRAME_PCM_LEN,
                actual: pcm_interleaved.len(),
            });
        }
        self.inner
            .encode_vec(pcm_interleaved, MAX_OPUS_PACKET_BYTES)
            .map_err(|e| AudioCodecError::Encode(format!("{e:?}")))
    }
}

/// Pure-Rust 48 kHz stereo Opus decoder (RFC 6716 via `mousiki`).
pub struct OpusAudioDecoder {
    inner: Decoder,
}

impl OpusAudioDecoder {
    pub fn new() -> Result<Self, AudioCodecError> {
        let inner = Decoder::new(AUDIO_SAMPLE_RATE, Channels::Stereo)
            .map_err(|e| AudioCodecError::DecoderInit(format!("{e:?}")))?;
        Ok(Self { inner })
    }

    pub fn decode_i16(&mut self, opus_packet: &[u8]) -> Result<Vec<i16>, AudioCodecError> {
        if opus_packet.is_empty() || opus_packet.len() > MAX_OPUS_PACKET_BYTES {
            return Err(AudioCodecError::Decode("invalid packet size".to_owned()));
        }
        let mut pcm = vec![0i16; AUDIO_FRAME_PCM_LEN];
        let samples_per_ch = self
            .inner
            .decode(opus_packet, &mut pcm, false)
            .map_err(|e| AudioCodecError::Decode(format!("{e:?}")))?;
        pcm.truncate(samples_per_ch * AUDIO_CHANNELS);
        Ok(pcm)
    }
}

/// Pure-Rust low-delay 48 kHz mono Opus encoder for bidirectional microphone passthrough.
pub struct OpusMonoEncoder {
    inner: Encoder,
}

impl OpusMonoEncoder {
    pub fn new(bitrate_bps: i32) -> Result<Self, AudioCodecError> {
        let clamped_bps = bitrate_bps.clamp(16_000, 128_000);
        let inner = Encoder::builder(AUDIO_SAMPLE_RATE, Channels::Mono, Application::LowDelay)
            .bitrate(Bitrate::Bits(clamped_bps))
            .complexity(5)
            .inband_fec(true)
            .build()
            .map_err(|e| AudioCodecError::EncoderInit(format!("{e:?}")))?;
        Ok(Self { inner })
    }

    pub fn encode_i16(&mut self, pcm_mono: &[i16]) -> Result<Vec<u8>, AudioCodecError> {
        if pcm_mono.len() != MIC_FRAME_SAMPLES {
            return Err(AudioCodecError::InvalidFrameLen {
                expected: MIC_FRAME_SAMPLES,
                actual: pcm_mono.len(),
            });
        }
        self.inner
            .encode_vec(pcm_mono, MAX_OPUS_PACKET_BYTES)
            .map_err(|e| AudioCodecError::Encode(format!("{e:?}")))
    }

    /// Encodes a 20 ms 48 kHz mono PCM frame provided as 1920 little-endian bytes (960 `i16` samples).
    pub fn encode_pcm_le(&mut self, pcm_i16_le: &[u8]) -> Result<Vec<u8>, AudioCodecError> {
        if pcm_i16_le.len() != MIC_FRAME_PCM_LE_BYTES {
            return Err(AudioCodecError::InvalidFrameLen {
                expected: MIC_FRAME_PCM_LE_BYTES,
                actual: pcm_i16_le.len(),
            });
        }
        let mut samples = [0i16; MIC_FRAME_SAMPLES];
        let (chunks, _) = pcm_i16_le.as_chunks::<2>();
        for (dst, chunk) in samples.iter_mut().zip(chunks) {
            *dst = i16::from_le_bytes(*chunk);
        }
        self.encode_i16(&samples)
    }
}

/// Pure-Rust 48 kHz mono Opus decoder for bidirectional microphone passthrough.
pub struct OpusMonoDecoder {
    inner: Decoder,
}

impl OpusMonoDecoder {
    pub fn new() -> Result<Self, AudioCodecError> {
        let inner = Decoder::new(AUDIO_SAMPLE_RATE, Channels::Mono)
            .map_err(|e| AudioCodecError::DecoderInit(format!("{e:?}")))?;
        Ok(Self { inner })
    }

    pub fn decode_i16(&mut self, opus_packet: &[u8]) -> Result<Vec<i16>, AudioCodecError> {
        if opus_packet.is_empty() || opus_packet.len() > MAX_OPUS_PACKET_BYTES {
            return Err(AudioCodecError::Decode("invalid packet size".to_owned()));
        }
        let mut pcm = vec![0i16; MIC_FRAME_SAMPLES];
        let samples = self
            .inner
            .decode(opus_packet, &mut pcm, false)
            .map_err(|e| AudioCodecError::Decode(format!("{e:?}")))?;
        pcm.truncate(samples);
        Ok(pcm)
    }
}

/// Fast non-cryptographic FNV-1a 64-bit hash used for clipboard anti-loop detection.
pub fn clipboard_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_pure_rust_stereo_roundtrip() {
        let mut enc = OpusAudioEncoder::new(AUDIO_DEFAULT_BITRATE_BPS).expect("enc");
        let mut dec = OpusAudioDecoder::new().expect("dec");

        // Synthesize 20ms 440 Hz stereo sine wave.
        let mut pcm = vec![0i16; AUDIO_FRAME_PCM_LEN];
        for i in 0..AUDIO_FRAME_SAMPLES_PER_CH {
            let t = i as f32 / AUDIO_SAMPLE_RATE as f32;
            let sample = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12_000.0) as i16;
            pcm[i * 2] = sample;
            pcm[i * 2 + 1] = sample;
        }

        let opus_bytes = enc.encode_i16(&pcm).expect("encode opus");
        assert!(!opus_bytes.is_empty());
        assert!(opus_bytes.len() < 400);

        let decoded = dec.decode_i16(&opus_bytes).expect("decode opus");
        assert_eq!(decoded.len(), AUDIO_FRAME_PCM_LEN);
        // Verify non-silent energy survived encoding/decoding.
        let peak = decoded.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 1000, "expected audible sine wave energy, got peak={peak}");
    }

    #[test]
    fn opus_pure_rust_mono_mic_roundtrip_and_len_validation() {
        let mut enc = OpusMonoEncoder::new(MIC_DEFAULT_BITRATE_BPS).expect("mono enc");
        let mut dec = OpusMonoDecoder::new().expect("mono dec");

        let mut pcm_le = Vec::with_capacity(MIC_FRAME_PCM_LE_BYTES);
        for i in 0..MIC_FRAME_SAMPLES {
            let t = i as f32 / AUDIO_SAMPLE_RATE as f32;
            let sample = ((2.0 * std::f32::consts::PI * 660.0 * t).sin() * 10_000.0) as i16;
            pcm_le.extend_from_slice(&sample.to_le_bytes());
        }
        assert_eq!(pcm_le.len(), 1920);

        let opus_bytes = enc.encode_pcm_le(&pcm_le).expect("encode mono pcm");
        assert!(!opus_bytes.is_empty());
        assert!(opus_bytes.len() <= MAX_OPUS_PACKET_BYTES);

        let decoded = dec.decode_i16(&opus_bytes).expect("decode mono opus");
        assert_eq!(decoded.len(), MIC_FRAME_SAMPLES);
        let peak = decoded.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 1000, "expected audible mono sine wave, got peak={peak}");

        assert!(enc.encode_pcm_le(&[0u8; 100]).is_err());
    }
}
