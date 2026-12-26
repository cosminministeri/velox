use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::stats::SessionStats;

/// Quality/resolution profiles tailored for 4G/5G cellular vs high-speed LAN & 120 FPS Warp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum QualityProfile {
    #[default]
    Auto,
    CellularLow,
    Balanced,
    LanUltra,
    Ultra120,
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

const BASELINE_WINDOW_TICKS: usize = 20;
const SEVERE_LOSS_PCT: f32 = 3.5;
const SEVERE_QUEUING_MS: f32 = 90.0;
const MILD_LOSS_PCT: f32 = 1.2;
const MILD_QUEUING_MS: f32 = 45.0;
const HEALTHY_LOSS_PCT: f32 = 0.5;
const HEALTHY_QUEUING_MS: f32 = 25.0;
const CONGESTION_HYSTERESIS_TICKS: u32 = 2;
const RECOVERY_STABLE_TICKS: u32 = 2;
const RECOVERY_STEP_KBPS: u32 = 1_200;
const MIN_REPORT_DELTA_KBPS: u32 = 500;

impl QualityProfile {
    pub const fn params(self) -> ProfileParams {
        match self {
            Self::Auto => ProfileParams {
                target_width: 1920,
                target_height: 1080,
                target_fps: 60,
                initial_kbps: 12_000,
                min_kbps: 4_000,
                max_kbps: 30_000,
            },
            Self::CellularLow => ProfileParams {
                target_width: 1280,
                target_height: 720,
                target_fps: 30,
                initial_kbps: 3_000,
                min_kbps: 1_000,
                max_kbps: 6_000,
            },
            Self::Balanced => ProfileParams {
                target_width: 1920,
                target_height: 1080,
                target_fps: 60,
                initial_kbps: 15_000,
                min_kbps: 6_000,
                max_kbps: 25_000,
            },
            Self::LanUltra => ProfileParams {
                target_width: 2560,
                target_height: 1440,
                target_fps: 60,
                initial_kbps: 25_000,
                min_kbps: 14_000,
                max_kbps: 50_000,
            },
            Self::Ultra120 => ProfileParams {
                target_width: 2560,
                target_height: 1440,
                target_fps: 120,
                initial_kbps: 35_000,
                min_kbps: 16_000,
                max_kbps: 80_000,
            },
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::CellularLow => "cellular_low",
            Self::Balanced => "balanced",
            Self::LanUltra => "lan_ultra",
            Self::Ultra120 => "ultra120",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "cellular_low" | "cellularlow" | "cellular" | "4g" => Some(Self::CellularLow),
            "balanced" => Some(Self::Balanced),
            "lan_ultra" | "lanultra" | "ultra" => Some(Self::LanUltra),
            "ultra120" | "ultra_120" | "120" | "120fps" | "warp" => Some(Self::Ultra120),
            _ => None,
        }
    }

    pub const fn target_fps(self) -> u8 {
        self.params().target_fps
    }
}

impl std::str::FromStr for QualityProfile {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s).ok_or("unknown quality profile")
    }
}

/// Queuing-delay Adaptive Bitrate Controller with anti-jitter hysteresis driven by live RTT and
/// packet loss telemetry.
#[derive(Debug, Clone)]
pub struct AbrController {
    profile: QualityProfile,
    current_kbps: u32,
    last_reported_kbps: u32,
    stable_ticks: u32,
    congested_ticks: u32,
    rtt_window: VecDeque<f32>,
}

impl AbrController {
    pub fn new(profile: QualityProfile) -> Self {
        let p = profile.params();
        Self {
            profile,
            current_kbps: p.initial_kbps,
            last_reported_kbps: p.initial_kbps,
            stable_ticks: 0,
            congested_ticks: 0,
            rtt_window: VecDeque::with_capacity(BASELINE_WINDOW_TICKS),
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
        self.congested_ticks = 0;
        self.rtt_window.clear();
        self.current_kbps
    }

    /// Evaluates latest telemetry and returns `Some(new_kbps)` when bitrate should be adjusted.
    pub fn update(&mut self, stats: SessionStats) -> Option<u32> {
        let p = self.profile.params();
        let loss_pct = if stats.packet_loss_pct.is_finite() {
            stats.packet_loss_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };

        let valid_rtt = stats.rtt_ms.is_finite() && stats.rtt_ms > 0.0;
        let queuing_ms = if valid_rtt {
            if self.rtt_window.len() >= BASELINE_WINDOW_TICKS {
                self.rtt_window.pop_front();
            }
            self.rtt_window.push_back(stats.rtt_ms);
            let baseline = self
                .rtt_window
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min);
            (stats.rtt_ms - baseline).max(0.0)
        } else {
            0.0
        };

        let severe_loss = loss_pct >= SEVERE_LOSS_PCT;
        let severe_queuing = queuing_ms >= SEVERE_QUEUING_MS;
        let mild_congestion = loss_pct >= MILD_LOSS_PCT || queuing_ms >= MILD_QUEUING_MS;

        if severe_loss || severe_queuing {
            self.stable_ticks = 0;
            self.congested_ticks = self.congested_ticks.saturating_add(1);
            if severe_loss || self.congested_ticks >= CONGESTION_HYSTERESIS_TICKS {
                // Multiplicative decrease (-20%) for fast congestion relief.
                self.current_kbps = ((u64::from(self.current_kbps) * 4) / 5) as u32;
            }
        } else if mild_congestion {
            self.stable_ticks = 0;
            self.congested_ticks = self.congested_ticks.saturating_add(1);
            if self.congested_ticks >= CONGESTION_HYSTERESIS_TICKS {
                // Gentle -10% backoff only after sustained congestion (anti-jitter hysteresis).
                self.current_kbps = ((u64::from(self.current_kbps) * 9) / 10) as u32;
            }
        } else if valid_rtt && loss_pct < HEALTHY_LOSS_PCT && queuing_ms < HEALTHY_QUEUING_MS {
            self.congested_ticks = 0;
            self.stable_ticks = self.stable_ticks.saturating_add(1);
            if self.stable_ticks >= RECOVERY_STABLE_TICKS {
                // Additive increase (+1,200 kbps per stable interval).
                self.current_kbps = self.current_kbps.saturating_add(RECOVERY_STEP_KBPS);
            }
        } else {
            // Neutral hysteresis band (or invalid RTT sample without loss): hold bitrate steady.
            self.stable_ticks = 0;
            self.congested_ticks = 0;
        }

        self.current_kbps = self.current_kbps.clamp(p.min_kbps, p.max_kbps);

        let delta = self.current_kbps.abs_diff(self.last_reported_kbps);
        let threshold = (self.last_reported_kbps / 10).max(MIN_REPORT_DELTA_KBPS);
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
        assert_eq!(initial, 15_000);

        // Severe packet loss (>= 3.5%) triggers immediate -20% multiplicative decrease.
        let lowered = abr.update(SessionStats {
            rtt_ms: 40.0,
            fps: 60.0,
            bitrate_kbps: initial,
            packet_loss_pct: 3.5,
        });
        assert_eq!(lowered, Some(12_000));
        assert_eq!(abr.current_kbps(), 12_000);

        // Consecutive healthy ticks gradually increase bitrate up to max_kbps.
        for _ in 0..30 {
            let _ = abr.update(SessionStats {
                rtt_ms: 40.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }
        assert_eq!(
            abr.current_kbps(),
            QualityProfile::Balanced.params().max_kbps
        );
    }

    #[test]
    fn wan_73ms_baseline_recovers_to_max_without_false_drops() {
        let mut ultra = AbrController::new(QualityProfile::LanUltra);
        let rtt_samples = [73.0, 76.0, 82.0, 74.5, 79.0, 73.5, 81.5, 75.0];
        let mut prev = ultra.current_kbps();

        for i in 0..32 {
            let rtt_ms = rtt_samples[i % rtt_samples.len()];
            let _ = ultra.update(SessionStats {
                rtt_ms,
                fps: 60.0,
                bitrate_kbps: ultra.current_kbps(),
                packet_loss_pct: 0.0,
            });
            assert!(
                ultra.current_kbps() >= prev,
                "bitrate dropped on stable 73-82ms WAN at tick {i}: {} < {prev}",
                ultra.current_kbps()
            );
            prev = ultra.current_kbps();
        }
        assert_eq!(
            ultra.current_kbps(),
            QualityProfile::LanUltra.params().max_kbps
        );

        let mut auto = AbrController::new(QualityProfile::Auto);
        let mut prev_auto = auto.current_kbps();
        for i in 0..25 {
            let rtt_ms = rtt_samples[i % rtt_samples.len()];
            let _ = auto.update(SessionStats {
                rtt_ms,
                fps: 60.0,
                bitrate_kbps: auto.current_kbps(),
                packet_loss_pct: 0.0,
            });
            assert!(auto.current_kbps() >= prev_auto);
            prev_auto = auto.current_kbps();
        }
        assert_eq!(auto.current_kbps(), QualityProfile::Auto.params().max_kbps);
    }

    #[test]
    fn hysteresis_ignores_single_jitter_spike_and_drops_on_sustained_queuing() {
        let mut abr = AbrController::new(QualityProfile::LanUltra);
        let initial = abr.current_kbps();
        assert_eq!(initial, 25_000);

        // Establish 73 ms WAN baseline.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 73.0,
                fps: 60.0,
                bitrate_kbps: initial,
                packet_loss_pct: 0.0,
            }),
            None
        );

        // Single mild queuing spike (+57 ms) is ignored.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 130.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );
        assert_eq!(abr.current_kbps(), initial);

        // Healthy tick resets congestion streak without ramping on tick 1.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 73.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );

        // Single severe queuing spike (+107 ms, 0% loss) is also ignored by 2-tick hysteresis.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 180.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );
        assert_eq!(abr.current_kbps(), initial);

        // Return to baseline to reset streak.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 73.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );

        // Two consecutive ticks of mild queuing (+57 ms) trigger -10% backoff.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 130.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 130.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            Some(22_500)
        );

        // Return to baseline, then two consecutive ticks of severe queuing (+107 ms) trigger -20%.
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 73.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 180.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            None
        );
        assert_eq!(
            abr.update(SessionStats {
                rtt_ms: 180.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            }),
            Some(18_000)
        );

        // NaN and non-positive RTT samples hold bitrate steady without false ramp-up or corruption.
        let _ = abr.update(SessionStats {
            rtt_ms: f32::NAN,
            fps: 60.0,
            bitrate_kbps: abr.current_kbps(),
            packet_loss_pct: 0.0,
        });
        let _ = abr.update(SessionStats {
            rtt_ms: 0.0,
            fps: 60.0,
            bitrate_kbps: abr.current_kbps(),
            packet_loss_pct: 0.0,
        });
        let _ = abr.update(SessionStats {
            rtt_ms: -10.0,
            fps: 60.0,
            bitrate_kbps: abr.current_kbps(),
            packet_loss_pct: 0.0,
        });
        assert_eq!(abr.current_kbps(), 18_000);
    }

    #[test]
    fn baseline_window_adapts_after_network_shift_and_profile_reset() {
        let mut abr = AbrController::new(QualityProfile::Auto);
        // Start on low-latency LAN (5 ms).
        for _ in 0..3 {
            let _ = abr.update(SessionStats {
                rtt_ms: 5.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }

        // Shift abruptly to stable 75 ms 4G/DERP route (0% loss).
        // After BASELINE_WINDOW_TICKS (20), old 5 ms samples expire and bitrate recovers cleanly.
        for _ in 0..(BASELINE_WINDOW_TICKS + 25) {
            let _ = abr.update(SessionStats {
                rtt_ms: 75.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }
        assert_eq!(abr.current_kbps(), QualityProfile::Auto.params().max_kbps);

        // Switching profile clears stale RTT baseline immediately.
        let _ = abr.update(SessionStats {
            rtt_ms: 5.0,
            fps: 60.0,
            bitrate_kbps: abr.current_kbps(),
            packet_loss_pct: 0.0,
        });
        assert_eq!(
            abr.set_profile(QualityProfile::LanUltra),
            QualityProfile::LanUltra.params().initial_kbps
        );
        for _ in 0..3 {
            let _ = abr.update(SessionStats {
                rtt_ms: 80.0,
                fps: 60.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }
        assert!(abr.current_kbps() >= QualityProfile::LanUltra.params().initial_kbps);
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

    #[test]
    fn ultra120_profile_params_parsing_and_target_fps() {
        let p = QualityProfile::Ultra120.params();
        assert_eq!(p.target_width, 2560);
        assert_eq!(p.target_height, 1440);
        assert_eq!(p.target_fps, 120);
        assert_eq!(QualityProfile::Ultra120.target_fps(), 120);
        assert_eq!(p.initial_kbps, 35_000);
        assert_eq!(p.min_kbps, 16_000);
        assert_eq!(p.max_kbps, 80_000);
        assert_eq!(QualityProfile::Ultra120.as_str(), "ultra120");
        assert_eq!(
            "ultra120".parse::<QualityProfile>(),
            Ok(QualityProfile::Ultra120)
        );
        assert_eq!(
            QualityProfile::parse_str("ULTRA120"),
            Some(QualityProfile::Ultra120)
        );
        assert_eq!(QualityProfile::parse_str("auto"), Some(QualityProfile::Auto));
        assert_eq!(QualityProfile::parse_str("bogus"), None);

        let mut abr = AbrController::new(QualityProfile::Ultra120);
        assert_eq!(abr.current_kbps(), 35_000);
        for _ in 0..50 {
            let _ = abr.update(SessionStats {
                rtt_ms: 4.0,
                fps: 120.0,
                bitrate_kbps: abr.current_kbps(),
                packet_loss_pct: 0.0,
            });
        }
        assert_eq!(abr.current_kbps(), 80_000);
    }
}
