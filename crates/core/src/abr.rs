use serde::{Deserialize, Serialize};

use crate::stats::SessionStats;

/// Quality/resolution profiles tailored for 4G/5G cellular vs high-speed LAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum QualityProfile {
    #[default]
    Auto,
    CellularLow,
    Balanced,
    LanUltra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileParams {
    pub target_width: u16,
    pub target_height: u16,
    pub target_fps: u8,
    pub initial_kbps: u32,
    pub min_kbps: u32,
    pub max_kbps: u32,
}

impl QualityProfile {
    pub const fn params(self) -> ProfileParams {
        match self {
            Self::Auto => ProfileParams {
                target_width: 1920,
                target_height: 1080,
                target_fps: 60,
                initial_kbps: 8_000,
                min_kbps: 1_500,
                max_kbps: 25_000,
            },
            Self::CellularLow => ProfileParams {
                target_width: 1280,
                target_height: 720,
                target_fps: 30,
                initial_kbps: 2_500,
                min_kbps: 800,
                max_kbps: 5_000,
            },
            Self::Balanced => ProfileParams {
                target_width: 1920,
                target_height: 1080,
                target_fps: 60,
                initial_kbps: 10_000,
                min_kbps: 2_500,
                max_kbps: 18_000,
            },
            Self::LanUltra => ProfileParams {
                target_width: 2560,
                target_height: 1440,
                target_fps: 60,
                initial_kbps: 20_000,
                min_kbps: 6_000,
                max_kbps: 45_000,
            },
        }
    }
}

/// AIMD Adaptive Bitrate Controller driven by live RTT and packet loss telemetry.
#[derive(Debug, Clone)]
pub struct AbrController {
    profile: QualityProfile,
    current_kbps: u32,
    last_reported_kbps: u32,
    stable_ticks: u32,
}

impl AbrController {
    pub fn new(profile: QualityProfile) -> Self {
        let p = profile.params();
        Self {
            profile,
            current_kbps: p.initial_kbps,
            last_reported_kbps: p.initial_kbps,
            stable_ticks: 0,
        }
    }

    pub fn profile(&self) -> QualityProfile {
        self.profile
    }

    pub fn current_kbps(&self) -> u32 {
        self.current_kbps
    }

    pub fn set_profile(&mut self, profile: QualityProfile) -> u32 {
        self.profile = profile;
        let p = profile.params();
        self.current_kbps = p.initial_kbps;
        self.last_reported_kbps = p.initial_kbps;
        self.stable_ticks = 0;
        self.current_kbps
    }

    /// Evaluates latest telemetry and returns `Some(new_kbps)` when bitrate should be adjusted.
    pub fn update(&mut self, stats: SessionStats) -> Option<u32> {
        let p = self.profile.params();
        let severe_loss = stats.packet_loss_pct >= 1.5;
        let high_latency = stats.rtt_ms >= 110.0;
        let mild_congestion = stats.packet_loss_pct >= 0.6 || stats.rtt_ms >= 80.0;

        if severe_loss || high_latency {
            self.stable_ticks = 0;
            // Multiplicative decrease (25% drop) for fast congestion relief.
            self.current_kbps = ((self.current_kbps as u64 * 3) / 4) as u32;
        } else if mild_congestion {
            self.stable_ticks = 0;
            // Gentle 10% backoff.
            self.current_kbps = ((self.current_kbps as u64 * 9) / 10) as u32;
        } else if stats.packet_loss_pct < 0.3 && stats.rtt_ms < 65.0 {
            self.stable_ticks = self.stable_ticks.saturating_add(1);
            if self.stable_ticks >= 2 {
                // Additive increase (+750 kbps per stable interval).
                self.current_kbps = self.current_kbps.saturating_add(750);
            }
        } else {
            self.stable_ticks = 0;
        }

        self.current_kbps = self.current_kbps.clamp(p.min_kbps, p.max_kbps);

        let delta = self.current_kbps.abs_diff(self.last_reported_kbps);
        let threshold = (self.last_reported_kbps / 12).max(250);
        if delta >= threshold
            || (self.current_kbps == p.min_kbps && self.last_reported_kbps != p.min_kbps)
            || (self.current_kbps == p.max_kbps && self.last_reported_kbps != p.max_kbps)
        {
            self.last_reported_kbps = self.current_kbps;
            Some(self.current_kbps)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aimd_drops_on_loss_and_recovers_smoothly() {
        let mut abr = AbrController::new(QualityProfile::Balanced);
        let initial = abr.current_kbps();

        // High packet loss triggers immediate multiplicative decrease.
        let lowered = abr.update(SessionStats {
            rtt_ms: 40.0,
            fps: 60.0,
            bitrate_kbps: initial,
            packet_loss_pct: 3.5,
        });
        assert!(lowered.is_some());
        let after_drop = abr.current_kbps();
        assert!(after_drop < initial);

        // Consecutive healthy ticks gradually increase bitrate without exceeding max.
        for _ in 0..40 {
            let _ = abr.update(SessionStats {
                rtt_ms: 15.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }
        assert_eq!(abr.current_kbps(), QualityProfile::Balanced.params().max_kbps);
    }

    #[test]
    fn respects_cellular_profile_floor() {
        let mut abr = AbrController::new(QualityProfile::CellularLow);
        for _ in 0..20 {
            let _ = abr.update(SessionStats {
                rtt_ms: 250.0,
                fps: 20.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 10.0,
            });
        }
        assert_eq!(
            abr.current_kbps(),
            QualityProfile::CellularLow.params().min_kbps
        );
    }
}
