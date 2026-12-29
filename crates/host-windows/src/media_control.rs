//! Native Windows host media volume (WASAPI `IAudioEndpointVolume`) and Now Playing
//! (WinRT SMTC `GlobalSystemMediaTransportControlsSessionManager`) helpers for Aether `MediaControlV2`.

use velox_core::protocol::{
    AetherMediaControl, AetherMediaPlaybackState, AETHER_CONTROL_SCHEMA_VERSION,
    HOST_VOLUME_KEEP_LEVEL, MAX_AETHER_ARTIST_BYTES, MAX_AETHER_TITLE_BYTES,
};

/// Real host master audio endpoint volume (`0..=100%`) and mute state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostVolumeState {
    pub level_percent: u8,
    pub muted: bool,
}

/// Converts a WASAPI scalar master volume (`0.0..=1.0`) to a clamped integer percentage (`0..=100`).
/// Returns `None` on non-finite (`NaN`/`inf`) values.
pub(crate) fn scalar_to_percent(scalar: f32) -> Option<u8> {
    if !scalar.is_finite() {
        return None;
    }
    let pct = (scalar.clamp(0.0, 1.0) * 100.0).round();
    Some(pct.clamp(0.0, 100.0) as u8)
}

/// Resolves an optional incoming volume percentage against protocol bounds, ignoring
/// [`HOST_VOLUME_KEEP_LEVEL`] (`255`) and any out-of-range value (`> 100`).
pub(crate) fn normalize_requested_volume_percent(level_percent: Option<u8>) -> Option<u8> {
    match level_percent {
        Some(v) if v != HOST_VOLUME_KEEP_LEVEL && v <= 100 => Some(v),
        _ => None,
    }
}

fn is_disallowed_media_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strips control and Unicode Bidi/invisible format characters, collapses whitespace, and caps
/// cleanly on a UTF-8 character boundary within `max_bytes`.
pub(crate) fn sanitize_media_metadata_field(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        let is_ws = matches!(ch, '\n' | '\r' | '\t')
            || (!ch.is_control() && !is_disallowed_media_format_char(ch) && ch.is_whitespace());
        if !is_ws && (ch.is_control() || is_disallowed_media_format_char(ch)) {
            continue;
        }
        let next = if is_ws {
            if prev_space {
                continue;
            }
            prev_space = true;
            ' '
        } else {
            prev_space = false;
            ch
        };
        if out.len() + next.len_utf8() > max_bytes {
            break;
        }
        out.push(next);
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out
}

/// Converts WinRT 100-nanosecond `TimeSpan` ticks (`start`, `end`, `position`) into
/// safe `(position_ms, duration_ms)` values clamped within `[0, duration_ms]` when duration > 0.
pub(crate) fn smtc_ticks_to_ms(start_ticks: i64, end_ticks: i64, pos_ticks: i64) -> (u64, u64) {
    let duration_ticks = end_ticks.saturating_sub(start_ticks).max(0) as u64;
    let rel_pos_ticks = pos_ticks.saturating_sub(start_ticks).max(0) as u64;
    let duration_ms = duration_ticks / 10_000;
    let mut position_ms = rel_pos_ticks / 10_000;
    if duration_ms > 0 {
        position_ms = position_ms.min(duration_ms);
    }
    (position_ms, duration_ms)
}

/// Builds a sanitized, validated [`AetherMediaPlaybackState`] from raw SMTC metadata fields.
/// Returns `None` when no active track metadata is present and playback is stopped/idle.
pub(crate) fn build_sanitized_playback_state(
    is_playing: bool,
    raw_title: &str,
    raw_artist: &str,
    position_ms: u64,
    duration_ms: u64,
) -> Option<AetherMediaPlaybackState> {
    let title = sanitize_media_metadata_field(raw_title, MAX_AETHER_TITLE_BYTES);
    let artist = sanitize_media_metadata_field(raw_artist, MAX_AETHER_ARTIST_BYTES);
    if !is_playing && title.is_empty() && artist.is_empty() {
        return None;
    }
    let pos = if duration_ms > 0 {
        position_ms.min(duration_ms)
    } else {
        position_ms
    };
    let state = AetherMediaPlaybackState {
        is_playing,
        title,
        artist,
        position_ms: pos,
        duration_ms,
    };
    state.validate().ok()?;
    Some(state)
}

/// Builds a protocol-valid [`AetherMediaControl`] state snapshot (`command: None`) from optional
/// host volume and Now Playing playback state.
pub fn build_media_control_snapshot(
    volume: Option<HostVolumeState>,
    playback: Option<AetherMediaPlaybackState>,
) -> AetherMediaControl {
    let validated_playback = playback.and_then(|st| {
        if st.validate().is_ok() {
            Some(st)
        } else {
            build_sanitized_playback_state(
                st.is_playing,
                &st.title,
                &st.artist,
                st.position_ms,
                st.duration_ms,
            )
        }
    });
    AetherMediaControl {
        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
        command: None,
        volume_percent: volume.map(|v| v.level_percent.min(100)),
        muted: volume.map(|v| v.muted),
        playback_state: validated_playback,
    }
}

/// Reads the real master volume (`0..=100%`) and mute state of the default Windows render audio
/// endpoint via WASAPI `IMMDeviceEnumerator` + `IAudioEndpointVolume`.
pub fn read_host_volume_state() -> Option<HostVolumeState> {
    #[cfg(windows)]
    {
        platform::read_host_volume_state_win()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Applies optional master volume percentage (`0..=100`, ignoring [`HOST_VOLUME_KEEP_LEVEL`] == `255`)
/// and/or mute state to the default Windows render audio endpoint, then re-reads and returns the
/// real resulting [`HostVolumeState`].
pub fn apply_host_volume_state(
    level_percent: Option<u8>,
    muted: Option<bool>,
) -> Option<HostVolumeState> {
    #[cfg(windows)]
    {
        platform::apply_host_volume_state_win(level_percent, muted)
    }
    #[cfg(not(windows))]
    {
        let _ = (level_percent, muted);
        None
    }
}

/// Best-effort bounded query of the current Windows Now Playing session via WinRT SMTC
/// (`GlobalSystemMediaTransportControlsSessionManager`).
///
/// Strictly bounded to `<= 150ms` (never stalls host loops) and returns `None` immediately when
/// running under `NT AUTHORITY\SYSTEM` Session 0 or when no active media session exists.
pub fn read_local_now_playing() -> Option<AetherMediaPlaybackState> {
    #[cfg(windows)]
    {
        platform::read_local_now_playing_win()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    use velox_core::protocol::AetherMediaPlaybackState;
    use windows::core::{IUnknown, IUnknown_Vtbl, Interface, RuntimeType, GUID, HRESULT};
    use windows::Foundation::{AsyncStatus, IAsyncOperation};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };
    use windows::Win32::Foundation::{BOOL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    use super::{
        build_sanitized_playback_state, normalize_requested_volume_percent, scalar_to_percent,
        smtc_ticks_to_ms, HostVolumeState,
    };

    // Official Windows Core Audio `IAudioEndpointVolume` IID & COM vtable layout
    // (exact match to `endpointvolume.h` / `Win32::Media::Audio::Endpoints`).
    const IID_IAUDIO_ENDPOINT_VOLUME: GUID =
        GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);

    const SMTC_TOTAL_BUDGET: Duration = Duration::from_millis(120);
    const SMTC_POLL_SLEEP: Duration = Duration::from_millis(4);

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct AudioEndpointVolumeVtbl {
        base__: IUnknown_Vtbl,
        RegisterControlChangeNotify:
            unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        UnregisterControlChangeNotify:
            unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
        GetChannelCount: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        SetMasterVolumeLevel: unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> HRESULT,
        SetMasterVolumeLevelScalar:
            unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> HRESULT,
        GetMasterVolumeLevel: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT,
        GetMasterVolumeLevelScalar: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT,
        SetChannelVolumeLevel:
            unsafe extern "system" fn(*mut c_void, u32, f32, *const GUID) -> HRESULT,
        SetChannelVolumeLevelScalar:
            unsafe extern "system" fn(*mut c_void, u32, f32, *const GUID) -> HRESULT,
        GetChannelVolumeLevel: unsafe extern "system" fn(*mut c_void, u32, *mut f32) -> HRESULT,
        GetChannelVolumeLevelScalar:
            unsafe extern "system" fn(*mut c_void, u32, *mut f32) -> HRESULT,
        SetMute: unsafe extern "system" fn(*mut c_void, BOOL, *const GUID) -> HRESULT,
        GetMute: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,
    }

    struct ComMtaGuard(bool);

    impl ComMtaGuard {
        fn init() -> Option<Self> {
            // SAFETY: Initializes COM MTA on the calling thread. If COM is already initialized in
            // another apartment (`RPC_E_CHANGED_MODE`), keep going without calling `CoUninitialize`.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Some(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Some(Self(false))
            } else {
                None
            }
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Paired strictly with successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Owning wrapper around a live `IAudioEndpointVolume` COM pointer (`Release` on drop).
    struct EndpointVolumeHandle {
        _owner: IUnknown,
        raw: *mut c_void,
    }

    impl EndpointVolumeHandle {
        fn activate_default_render() -> Option<Self> {
            // SAFETY: Creates the system `MMDeviceEnumerator` COM object and activates
            // `IAudioEndpointVolume` on the default console render endpoint.
            let enumerator: IMMDeviceEnumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
            let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;

            let mut raw_vol: *mut c_void = std::ptr::null_mut();
            let hr_act = unsafe {
                (Interface::vtable(&device).Activate)(
                    Interface::as_raw(&device),
                    &IID_IAUDIO_ENDPOINT_VOLUME,
                    CLSCTX_ALL,
                    std::ptr::null(),
                    &mut raw_vol,
                )
            };
            if hr_act.is_err() || raw_vol.is_null() {
                return None;
            }
            // SAFETY: `IMMDevice::Activate` returns an owned COM pointer (refcount = 1).
            let owner = unsafe { IUnknown::from_raw(raw_vol) };
            Some(Self {
                _owner: owner,
                raw: raw_vol,
            })
        }

        fn vtbl(&self) -> &AudioEndpointVolumeVtbl {
            // SAFETY: Valid COM object whose first pointer-sized field is its vtable pointer.
            unsafe { &*(*(self.raw as *const *const AudioEndpointVolumeVtbl)) }
        }

        fn read_state(&self) -> Option<HostVolumeState> {
            let vtbl = self.vtbl();
            let mut scalar: f32 = 0.0;
            let mut mute_bool = BOOL(0);
            // SAFETY: Valid `IAudioEndpointVolume` interface pointer and aligned out pointers.
            unsafe { (vtbl.GetMasterVolumeLevelScalar)(self.raw, &mut scalar) }
                .ok()
                .ok()?;
            unsafe { (vtbl.GetMute)(self.raw, &mut mute_bool) }
                .ok()
                .ok()?;
            let level_percent = scalar_to_percent(scalar)?;
            Some(HostVolumeState {
                level_percent,
                muted: mute_bool.as_bool(),
            })
        }

        fn set_scalar(&self, level_percent: u8) -> bool {
            let scalar = (f32::from(level_percent.min(100)) / 100.0).clamp(0.0, 1.0);
            // SAFETY: Valid `IAudioEndpointVolume` interface pointer.
            unsafe { (self.vtbl().SetMasterVolumeLevelScalar)(self.raw, scalar, std::ptr::null()) }
                .is_ok()
        }

        fn set_mute(&self, muted: bool) -> bool {
            let mute_bool = BOOL::from(muted);
            // SAFETY: Valid `IAudioEndpointVolume` interface pointer.
            unsafe { (self.vtbl().SetMute)(self.raw, mute_bool, std::ptr::null()) }.is_ok()
        }
    }

    pub(super) fn read_host_volume_state_win() -> Option<HostVolumeState> {
        let _com = ComMtaGuard::init()?;
        let endpoint = EndpointVolumeHandle::activate_default_render()?;
        endpoint.read_state()
    }

    pub(super) fn apply_host_volume_state_win(
        level_percent: Option<u8>,
        muted: Option<bool>,
    ) -> Option<HostVolumeState> {
        let _com = ComMtaGuard::init()?;
        let endpoint = EndpointVolumeHandle::activate_default_render()?;
        let normalized_level = normalize_requested_volume_percent(level_percent);

        match muted {
            Some(true) => {
                // Mute first to prevent any brief audible spike before lowering/changing volume.
                let _ = endpoint.set_mute(true);
                if let Some(pct) = normalized_level {
                    let _ = endpoint.set_scalar(pct);
                }
            }
            Some(false) => {
                // Apply target scalar before unmuting to avoid a transient burst at the old level.
                if let Some(pct) = normalized_level {
                    let _ = endpoint.set_scalar(pct);
                }
                let _ = endpoint.set_mute(false);
            }
            None => {
                if let Some(pct) = normalized_level {
                    let _ = endpoint.set_scalar(pct);
                }
            }
        }

        endpoint.read_state()
    }

    fn await_async_op_bounded<T: RuntimeType>(
        op: &IAsyncOperation<T>,
        deadline: Instant,
    ) -> Option<T> {
        loop {
            match op.Status().ok()? {
                AsyncStatus::Completed => return op.GetResults().ok(),
                AsyncStatus::Started => {
                    if Instant::now() >= deadline {
                        let _ = op.Cancel();
                        return None;
                    }
                    std::thread::sleep(SMTC_POLL_SLEEP);
                }
                _ => return None,
            }
        }
    }

    pub(super) fn read_local_now_playing_win() -> Option<AetherMediaPlaybackState> {
        // Under `NT AUTHORITY\SYSTEM` (Session 0), WinRT SMTC has no interactive user session;
        // the elevated Dashboard in the user session publishes `now_playing.json` instead.
        if crate::service::is_running_as_system() {
            return None;
        }

        let _com = ComMtaGuard::init()?;
        let deadline = Instant::now() + SMTC_TOTAL_BUDGET;

        let manager_op = GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?;
        let manager = await_async_op_bounded(&manager_op, deadline)?;
        let session = manager.GetCurrentSession().ok()?;

        let playback_info = session.GetPlaybackInfo().ok()?;
        let status = playback_info.PlaybackStatus().ok()?;
        if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed {
            return None;
        }
        let is_playing =
            status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;

        let props_op = session.TryGetMediaPropertiesAsync().ok()?;
        let props = await_async_op_bounded(&props_op, deadline)?;
        let raw_title = props
            .Title()
            .ok()
            .map(|h| h.to_string_lossy())
            .unwrap_or_default();
        let mut raw_artist = props
            .Artist()
            .ok()
            .map(|h| h.to_string_lossy())
            .unwrap_or_default();
        if raw_artist.trim().is_empty() {
            raw_artist = props
                .AlbumArtist()
                .ok()
                .map(|h| h.to_string_lossy())
                .unwrap_or_default();
        }

        let (position_ms, duration_ms) = session
            .GetTimelineProperties()
            .ok()
            .map(|tl| {
                let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
                let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
                let pos = tl.Position().map(|t| t.Duration).unwrap_or(0);
                smtc_ticks_to_ms(start, end, pos)
            })
            .unwrap_or((0, 0));

        build_sanitized_playback_state(is_playing, &raw_title, &raw_artist, position_ms, duration_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_media_metadata_strips_control_bidi_and_caps_utf8_boundary() {
        let raw = "  \u{202E}Song\t\nTitle\u{0007}\u{200F}\u{FEFF}  —  Live \u{2066}Mix  ";
        let clean = sanitize_media_metadata_field(raw, MAX_AETHER_TITLE_BYTES);
        assert_eq!(clean, "Song Title — Live Mix");

        // Multi-byte UTF-8 boundary capping must never panic or split a scalar value.
        let emoji_heavy = "🎵".repeat(100);
        let capped = sanitize_media_metadata_field(&emoji_heavy, MAX_AETHER_TITLE_BYTES);
        assert!(capped.len() <= MAX_AETHER_TITLE_BYTES);
        assert!(capped.chars().all(|c| c == '🎵'));
        assert_eq!(capped.len(), (MAX_AETHER_TITLE_BYTES / 4) * 4);
    }

    #[test]
    fn volume_normalization_clamps_and_honors_keep_level_sentinel() {
        assert_eq!(normalize_requested_volume_percent(None), None);
        assert_eq!(
            normalize_requested_volume_percent(Some(HOST_VOLUME_KEEP_LEVEL)),
            None
        );
        assert_eq!(normalize_requested_volume_percent(Some(101)), None);
        assert_eq!(normalize_requested_volume_percent(Some(0)), Some(0));
        assert_eq!(normalize_requested_volume_percent(Some(50)), Some(50));
        assert_eq!(normalize_requested_volume_percent(Some(100)), Some(100));

        assert_eq!(scalar_to_percent(0.0), Some(0));
        assert_eq!(scalar_to_percent(0.504), Some(50));
        assert_eq!(scalar_to_percent(0.506), Some(51));
        assert_eq!(scalar_to_percent(1.0), Some(100));
        assert_eq!(scalar_to_percent(-0.2), Some(0));
        assert_eq!(scalar_to_percent(1.5), Some(100));
        assert_eq!(scalar_to_percent(f32::NAN), None);
        assert_eq!(scalar_to_percent(f32::INFINITY), None);
    }

    #[test]
    fn smtc_ticks_conversion_and_playback_validation_handle_edge_cases() {
        // 10_000 ticks = 1 ms.
        assert_eq!(smtc_ticks_to_ms(0, 1_800_000_000, 450_000_000), (45_000, 180_000));
        // Position past end clamps to duration; negative offsets clamp to 0.
        assert_eq!(smtc_ticks_to_ms(100_000, 500_000, 999_999), (40, 40));
        assert_eq!(smtc_ticks_to_ms(500_000, 100_000, 50_000), (0, 0));

        // Idle with empty title & artist returns None.
        assert!(build_sanitized_playback_state(false, "  \u{202E}", "\t\n", 0, 0).is_none());

        // Playing with dirty title/artist yields validated state.
        let st = build_sanitized_playback_state(
            true,
            "Track\u{202E}\nOne",
            "Artist\u{0000}Name",
            99_000,
            60_000,
        )
        .expect("sanitized playback state");
        assert!(st.is_playing);
        assert_eq!(st.title, "Track One");
        assert_eq!(st.artist, "ArtistName");
        assert_eq!(st.position_ms, 60_000);
        assert_eq!(st.duration_ms, 60_000);
        assert!(st.validate().is_ok());
    }

    #[test]
    fn build_media_control_snapshot_sets_schema_version_and_clamps_volume() {
        let playback = AetherMediaPlaybackState {
            is_playing: true,
            title: "Bohemian Rhapsody".to_owned(),
            artist: "Queen".to_owned(),
            position_ms: 12_345,
            duration_ms: 354_000,
        };
        let snap = build_media_control_snapshot(
            Some(HostVolumeState {
                level_percent: 142,
                muted: true,
            }),
            Some(playback.clone()),
        );
        assert_eq!(snap.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert_eq!(snap.command, None);
        assert_eq!(snap.volume_percent, Some(100));
        assert_eq!(snap.muted, Some(true));
        assert_eq!(snap.playback_state, Some(playback));
        assert!(snap.validate().is_ok());

        let empty_snap = build_media_control_snapshot(None, None);
        assert_eq!(empty_snap.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert_eq!(empty_snap.command, None);
        assert_eq!(empty_snap.volume_percent, None);
        assert_eq!(empty_snap.muted, None);
        assert_eq!(empty_snap.playback_state, None);
        assert!(empty_snap.validate().is_ok());
    }
}
