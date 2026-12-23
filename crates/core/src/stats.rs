use serde::{Deserialize, Serialize};

/// Live telemetry snapshot shared between core transport and client HUD.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionStats {
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub packet_loss_pct: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{decode_message, encode_message};

    #[test]
    fn session_stats_postcard_roundtrip() {
        let stats = SessionStats {
            rtt_ms: 4.25,
            fps: 119.5,
            bitrate_kbps: 25_000,
            packet_loss_pct: 0.12,
        };
        let wire = encode_message(&stats).expect("encode stats");
        let parsed: SessionStats = decode_message(&wire).expect("decode stats");
        assert_eq!(stats, parsed);
    }
}
