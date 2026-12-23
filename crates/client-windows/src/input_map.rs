use velox_core::protocol::{AndroidAction, InputEvent, MouseButton, PlatformKind, TouchPhase};
use velox_core::stats::SessionStats;

pub const VK_ESCAPE_CODE: u16 = 0x1B;
pub const VK_H_CODE: u16 = 0x48;
pub const VK_L_CODE: u16 = 0x4C;
pub const VK_N_CODE: u16 = 0x4E;
pub const VK_R_CODE: u16 = 0x52;

/// Target rectangle inside the viewer client area where the remote video stream is rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Platform-agnostic pointer action extracted from Win32 mouse messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEventKind {
    Move { left_button_down: bool },
    Button { button: MouseButton, pressed: bool },
    Wheel { dx: i16, dy: i16 },
}

/// Computes the centered aspect-ratio-preserving destination rectangle inside `(client_w, client_h)`
/// for a remote stream of dimensions `(video_w, video_h)`.
///
/// Supports both landscape PC streams (e.g. 16:9) and portrait Android phone streams (e.g. 9:20).
pub fn compute_letterbox_rect(
    client_w: i32,
    client_h: i32,
    video_w: u16,
    video_h: u16,
) -> VideoRect {
    if client_w <= 0 || client_h <= 0 {
        return VideoRect::default();
    }
    if video_w == 0 || video_h == 0 {
        return VideoRect {
            x: 0,
            y: 0,
            width: client_w,
            height: client_h,
        };
    }

    let cw = i64::from(client_w);
    let ch = i64::from(client_h);
    let vw = i64::from(video_w);
    let vh = i64::from(video_h);

    if cw * vh > ch * vw {
        // Client area is wider than video -> pillarbox (left/right bars).
        let height = client_h;
        let width = ((ch * vw + vh / 2) / vh).clamp(1, cw) as i32;
        let x = (client_w - width) / 2;
        VideoRect {
            x,
            y: 0,
            width,
            height,
        }
    } else {
        // Client area is taller than or equal to video aspect -> letterbox (top/bottom bars).
        let width = client_w;
        let height = ((cw * vh + vw / 2) / vw).clamp(1, ch) as i32;
        let y = (client_h - height) / 2;
        VideoRect {
            x: 0,
            y,
            width,
            height,
        }
    }
}

/// Maps a client-area pixel point `(px, py)` into normalized `[0..=65535]` remote coordinates
/// clamped inside `rect`. Returns `None` if `rect` has non-positive dimensions.
pub fn map_client_point_to_norm(px: i32, py: i32, rect: VideoRect) -> Option<(u16, u16)> {
    if rect.width <= 0 || rect.height <= 0 {
        return None;
    }

    let x_norm = axis_to_norm(px, rect.x, rect.width);
    let y_norm = axis_to_norm(py, rect.y, rect.height);
    Some((x_norm, y_norm))
}

fn axis_to_norm(coord: i32, origin: i32, extent: i32) -> u16 {
    if extent <= 1 {
        return 0;
    }
    let max_idx = i64::from(extent) - 1;
    let rel = (i64::from(coord) - i64::from(origin)).clamp(0, max_idx);
    ((rel * 65_535 + max_idx / 2) / max_idx) as u16
}

/// Translates a Win32 pointer event into one or more protocol `InputEvent`s tailored for the
/// remote host platform (`PlatformKind::Windows` vs `PlatformKind::Android`).
pub fn translate_win32_pointer_for_platform(
    platform: PlatformKind,
    kind: PointerEventKind,
    px: i32,
    py: i32,
    rect: VideoRect,
) -> Vec<InputEvent> {
    match platform {
        PlatformKind::Windows => match kind {
            PointerEventKind::Move { .. } => map_client_point_to_norm(px, py, rect)
                .map(|(x_norm, y_norm)| vec![InputEvent::MouseMoveAbs { x_norm, y_norm }])
                .unwrap_or_default(),
            PointerEventKind::Button { button, pressed } => {
                let mut events = Vec::with_capacity(2);
                if let Some((x_norm, y_norm)) = map_client_point_to_norm(px, py, rect) {
                    events.push(InputEvent::MouseMoveAbs { x_norm, y_norm });
                }
                events.push(InputEvent::MouseButton { button, pressed });
                events
            }
            PointerEventKind::Wheel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    vec![InputEvent::MouseScroll { dx, dy }]
                } else {
                    Vec::new()
                }
            }
        },
        PlatformKind::Android => match kind {
            PointerEventKind::Move { left_button_down } => {
                if !left_button_down {
                    return Vec::new();
                }
                map_client_point_to_norm(px, py, rect)
                    .map(|(x_norm, y_norm)| {
                        vec![InputEvent::Touch {
                            pointer_id: 0,
                            phase: TouchPhase::Move,
                            x_norm,
                            y_norm,
                        }]
                    })
                    .unwrap_or_default()
            }
            PointerEventKind::Button { button, pressed } => match button {
                MouseButton::Left => map_client_point_to_norm(px, py, rect)
                    .map(|(x_norm, y_norm)| {
                        let phase = if pressed {
                            TouchPhase::Down
                        } else {
                            TouchPhase::Up
                        };
                        vec![InputEvent::Touch {
                            pointer_id: 0,
                            phase,
                            x_norm,
                            y_norm,
                        }]
                    })
                    .unwrap_or_default(),
                MouseButton::Right | MouseButton::Back if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Back,
                    }]
                }
                MouseButton::Middle if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Home,
                    }]
                }
                MouseButton::Forward if !pressed => {
                    vec![InputEvent::AndroidAction {
                        action: AndroidAction::Recents,
                    }]
                }
                _ => Vec::new(),
            },
            PointerEventKind::Wheel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    vec![InputEvent::MouseScroll { dx, dy }]
                } else {
                    Vec::new()
                }
            }
        },
    }
}

/// Maps Win32 virtual-key shortcuts into Android system navigation actions.
pub const fn translate_android_shortcut(vk: u16, alt_down: bool) -> Option<AndroidAction> {
    if vk == VK_ESCAPE_CODE {
        return Some(AndroidAction::Back);
    }
    if alt_down {
        return match vk {
            VK_H_CODE => Some(AndroidAction::Home),
            VK_R_CODE => Some(AndroidAction::Recents),
            VK_N_CODE => Some(AndroidAction::Notifications),
            VK_L_CODE => Some(AndroidAction::LockScreen),
            _ => None,
        };
    }
    None
}

/// Computes an ergonomic initial client window size adapted to either portrait Android or
/// landscape PC remote streams, fitting comfortably within the local monitor bounds.
pub fn compute_initial_window_size(
    screen_w: i32,
    screen_h: i32,
    video_w: u16,
    video_h: u16,
) -> (i32, i32) {
    let max_w = if screen_w > 0 {
        ((i64::from(screen_w) * 78) / 100).max(480) as i32
    } else {
        1280
    };
    let max_h = if screen_h > 0 {
        ((i64::from(screen_h) * 80) / 100).max(480) as i32
    } else {
        720
    };

    if video_w == 0 || video_h == 0 {
        return (max_w.min(1280), max_h.min(720));
    }

    let fit = compute_letterbox_rect(max_w, max_h, video_w, video_h);
    (fit.width.max(320), fit.height.max(240))
}

/// Formats the live viewer window title HUD string.
pub fn format_hud_title(
    platform: PlatformKind,
    width: u32,
    height: u32,
    stats: Option<SessionStats>,
) -> String {
    let platform_label = match platform {
        PlatformKind::Windows => "Windows",
        PlatformKind::Android => "Android",
    };
    match stats {
        Some(s) => {
            let mbps = f64::from(s.bitrate_kbps) / 1000.0;
            format!(
                "Velox Viewer [{platform_label}] - {width}x{height} | {:.1} FPS | {:.1} ms | {:.2} Mbps | {:.1}%",
                s.fps, s.rtt_ms, mbps, s.packet_loss_pct
            )
        }
        None => format!("Velox Viewer [{platform_label}] - {width}x{height} | Waiting for stream..."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_handles_landscape_pc_and_portrait_android_screens() {
        // Exact 16:9 fit.
        assert_eq!(
            compute_letterbox_rect(1920, 1080, 2560, 1440),
            VideoRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }
        );

        // Portrait Android 9:20 (1080x2400) inside landscape 1600x900 desktop window -> centered pillarbox.
        let android_rect = compute_letterbox_rect(1600, 900, 1080, 2400);
        assert_eq!(android_rect.y, 0);
        assert_eq!(android_rect.height, 900);
        assert_eq!(android_rect.width, 405);
        assert_eq!(android_rect.x, (1600 - 405) / 2);

        // Landscape 16:9 PC inside narrow 800x900 window -> centered letterbox.
        let pc_tall = compute_letterbox_rect(800, 900, 1920, 1080);
        assert_eq!(pc_tall.x, 0);
        assert_eq!(pc_tall.width, 800);
        assert_eq!(pc_tall.height, 450);
        assert_eq!(pc_tall.y, (900 - 450) / 2);

        // Degenerate inputs.
        assert_eq!(compute_letterbox_rect(0, 1080, 1920, 1080), VideoRect::default());
        assert_eq!(compute_letterbox_rect(1920, -10, 1920, 1080), VideoRect::default());
        assert_eq!(
            compute_letterbox_rect(1280, 720, 0, 0),
            VideoRect {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            }
        );
    }

    #[test]
    fn client_point_mapping_clamps_boundaries_and_rejects_empty_rect() {
        assert_eq!(map_client_point_to_norm(10, 10, VideoRect::default()), None);

        let rect = VideoRect {
            x: 100,
            y: 50,
            width: 401,
            height: 201,
        };
        // Exact corners and center.
        assert_eq!(map_client_point_to_norm(100, 50, rect), Some((0, 0)));
        assert_eq!(map_client_point_to_norm(500, 250, rect), Some((65_535, 65_535)));
        assert_eq!(map_client_point_to_norm(300, 150, rect), Some((32_768, 32_768)));

        // Out-of-bounds points clamp smoothly to edge coordinates (0 or 65535).
        assert_eq!(map_client_point_to_norm(-50, -20, rect), Some((0, 0)));
        assert_eq!(map_client_point_to_norm(9999, 9999, rect), Some((65_535, 65_535)));

        // 1x1 viewport never divides by zero.
        let tiny = VideoRect {
            x: 10,
            y: 20,
            width: 1,
            height: 1,
        };
        assert_eq!(map_client_point_to_norm(10, 20, tiny), Some((0, 0)));
    }

    #[test]
    fn pointer_translation_matches_windows_and_android_contracts() {
        let rect = VideoRect {
            x: 200,
            y: 0,
            width: 401,
            height: 801,
        };

        // Windows host receives absolute mouse moves, buttons, and wheel.
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Move {
                    left_button_down: false
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::MouseMoveAbs {
                x_norm: 32_768,
                y_norm: 32_768,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Button {
                    button: MouseButton::Right,
                    pressed: true,
                },
                200,
                0,
                rect,
            ),
            vec![
                InputEvent::MouseMoveAbs {
                    x_norm: 0,
                    y_norm: 0,
                },
                InputEvent::MouseButton {
                    button: MouseButton::Right,
                    pressed: true,
                },
            ]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Windows,
                PointerEventKind::Wheel { dx: 0, dy: 120 },
                0,
                0,
                rect,
            ),
            vec![InputEvent::MouseScroll { dx: 0, dy: 120 }]
        );

        // Android host ignores unpressed hover, maps left press/drag/release to Touch,
        // right release to Back, middle release to Home, and wheel to MouseScroll.
        assert!(translate_win32_pointer_for_platform(
            PlatformKind::Android,
            PointerEventKind::Move {
                left_button_down: false
            },
            400,
            400,
            rect,
        )
        .is_empty());

        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Left,
                    pressed: true,
                },
                200,
                0,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Down,
                x_norm: 0,
                y_norm: 0,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Move {
                    left_button_down: true
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Move,
                x_norm: 32_768,
                y_norm: 32_768,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Left,
                    pressed: false,
                },
                600,
                800,
                rect,
            ),
            vec![InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Up,
                x_norm: 65_535,
                y_norm: 65_535,
            }]
        );

        assert!(translate_win32_pointer_for_platform(
            PlatformKind::Android,
            PointerEventKind::Button {
                button: MouseButton::Right,
                pressed: true,
            },
            400,
            400,
            rect,
        )
        .is_empty());
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Right,
                    pressed: false,
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::AndroidAction {
                action: AndroidAction::Back,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Button {
                    button: MouseButton::Middle,
                    pressed: false,
                },
                400,
                400,
                rect,
            ),
            vec![InputEvent::AndroidAction {
                action: AndroidAction::Home,
            }]
        );
        assert_eq!(
            translate_win32_pointer_for_platform(
                PlatformKind::Android,
                PointerEventKind::Wheel { dx: 0, dy: -120 },
                400,
                400,
                rect,
            ),
            vec![InputEvent::MouseScroll { dx: 0, dy: -120 }]
        );
    }

    #[test]
    fn android_keyboard_shortcuts_map_expected_actions() {
        assert_eq!(
            translate_android_shortcut(VK_ESCAPE_CODE, false),
            Some(AndroidAction::Back)
        );
        assert_eq!(
            translate_android_shortcut(VK_ESCAPE_CODE, true),
            Some(AndroidAction::Back)
        );
        assert_eq!(
            translate_android_shortcut(VK_H_CODE, true),
            Some(AndroidAction::Home)
        );
        assert_eq!(
            translate_android_shortcut(VK_R_CODE, true),
            Some(AndroidAction::Recents)
        );
        assert_eq!(
            translate_android_shortcut(VK_N_CODE, true),
            Some(AndroidAction::Notifications)
        );
        assert_eq!(
            translate_android_shortcut(VK_L_CODE, true),
            Some(AndroidAction::LockScreen)
        );

        assert_eq!(translate_android_shortcut(VK_H_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_R_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_N_CODE, false), None);
        assert_eq!(translate_android_shortcut(VK_L_CODE, false), None);
        assert_eq!(translate_android_shortcut(0x41, true), None);
    }

    #[test]
    fn initial_window_size_and_hud_title_adapt_to_platform() {
        let (pw, ph) = compute_initial_window_size(2560, 1440, 1080, 2400);
        assert!(ph > pw, "Android portrait stream should produce portrait window ({pw}x{ph})");
        assert!(ph <= 1440 && pw >= 320);

        let (lw, lh) = compute_initial_window_size(2560, 1440, 2560, 1440);
        assert!(lw > lh, "PC landscape stream should produce landscape window ({lw}x{lh})");

        let title = format_hud_title(
            PlatformKind::Android,
            1080,
            2400,
            Some(SessionStats {
                rtt_ms: 8.5,
                fps: 59.8,
                bitrate_kbps: 12_500,
                packet_loss_pct: 0.2,
            }),
        );
        assert_eq!(
            title,
            "Velox Viewer [Android] - 1080x2400 | 59.8 FPS | 8.5 ms | 12.50 Mbps | 0.2%"
        );

        let initial_title = format_hud_title(PlatformKind::Windows, 2560, 1440, None);
        assert!(initial_title.starts_with("Velox Viewer [Windows] - 2560x1440 |"));
    }
}
