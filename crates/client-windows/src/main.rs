mod probe;
mod target;

use std::ffi::OsString;
use std::process::ExitCode;

use thiserror::Error;
use tracing_subscriber::EnvFilter;
use velox_core::packetizer::{packetize_frame, FrameReassembler, PacketizerError};
use velox_core::protocol::{
    decode_message, encode_message, AndroidAction, CodecId, ControlMessage, InputEvent, MediaKind,
    PlatformKind, ProtocolError, TouchPhase,
};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};

use crate::probe::{init_dpi_awareness, probe_capabilities};
use crate::target::{parse_target, TargetEndpoint, TargetParseError};

const SELF_TEST_FRAME_LEN: usize = 4096;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_667;

const USAGE: &str = "\
velox-client - Velox native Windows remote viewer client

USAGE:
    velox-client [OPTIONS]

OPTIONS:
    --check                     Run GPU/Media Foundation probe and protocol self-test (default)
    --connect <host[:port]>     Validate remote PC/Android target and check viewer readiness
    -h, --help                  Print this help message and exit";

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    Default,
    Check,
    Connect(TargetEndpoint),
    Help,
}

impl RunMode {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Check => "check",
            Self::Connect(_) => "connect",
            Self::Help => "help",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SelfTestSummary {
    fragments: usize,
    control_messages: usize,
    input_events: usize,
}

#[derive(Debug, Error)]
enum ClientError {
    #[error("unknown CLI argument: {0} (supported: --check, --connect <host[:port]>, -h, --help)")]
    UnknownArgument(String),
    #[error("--connect requires a <host[:port]> target argument")]
    MissingConnectTarget,
    #[error("--connect target argument is not valid UTF-8")]
    InvalidTargetEncoding,
    #[error("invalid connect target: {0}")]
    InvalidTarget(#[from] TargetParseError),
    #[error("packetizer self-test failed: {0}")]
    Packetizer(#[from] PacketizerError),
    #[error("protocol self-test failed: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("self-test verification failed: {0}")]
    SelfTestMismatch(&'static str),
}

fn init_tracing() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .try_init();
}

fn print_usage() {
    println!("{USAGE}");
}

fn parse_args<I, S>(args: I) -> Result<RunMode, ClientError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    let Some(first) = iter.next() else {
        return Ok(RunMode::Default);
    };

    let Some(first_str) = first.to_str() else {
        return Err(ClientError::UnknownArgument(
            first.to_string_lossy().into_owned(),
        ));
    };

    match first_str {
        "--check" => match iter.next() {
            None => Ok(RunMode::Check),
            Some(extra) => Err(ClientError::UnknownArgument(
                extra.to_string_lossy().into_owned(),
            )),
        },
        "-h" | "--help" => match iter.next() {
            None => Ok(RunMode::Help),
            Some(extra) => Err(ClientError::UnknownArgument(
                extra.to_string_lossy().into_owned(),
            )),
        },
        "--connect" => {
            let target_os = iter.next().ok_or(ClientError::MissingConnectTarget)?;
            if let Some(extra) = iter.next() {
                return Err(ClientError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                ));
            }
            let target_str = target_os
                .to_str()
                .ok_or(ClientError::InvalidTargetEncoding)?;
            let endpoint = parse_target(target_str, DEFAULT_PORT)?;
            Ok(RunMode::Connect(endpoint))
        }
        other => {
            if let Some(raw_target) = other.strip_prefix("--connect=") {
                if let Some(extra) = iter.next() {
                    return Err(ClientError::UnknownArgument(
                        extra.to_string_lossy().into_owned(),
                    ));
                }
                let endpoint = parse_target(raw_target, DEFAULT_PORT)?;
                Ok(RunMode::Connect(endpoint))
            } else {
                Err(ClientError::UnknownArgument(other.to_owned()))
            }
        }
    }
}

fn verify_packetizer_roundtrip() -> Result<usize, ClientError> {
    let payload: Vec<u8> = (0..SELF_TEST_FRAME_LEN)
        .map(|idx| ((idx.wrapping_mul(29) ^ 0x5A) & 0xFF) as u8)
        .collect();

    let datagrams = packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::Hevc,
        true,
        &payload,
    )?;

    let expected_fragments = SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD);
    if datagrams.len() != expected_fragments {
        return Err(ClientError::SelfTestMismatch("unexpected fragment count"));
    }

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    // Feed datagrams in reverse order to verify out-of-order reassembly on the viewer.
    for datagram in datagrams.iter().rev() {
        if let Some(frame) = reassembler.push_datagram(datagram)? {
            if assembled.is_some() {
                return Err(ClientError::SelfTestMismatch(
                    "reassembler emitted duplicate frames",
                ));
            }
            assembled = Some(frame);
        }
    }

    let frame = assembled.ok_or(ClientError::SelfTestMismatch(
        "reassembler did not produce a complete frame",
    ))?;

    if frame.frame_id != SELF_TEST_FRAME_ID
        || frame.timestamp_us != SELF_TEST_TIMESTAMP_US
        || frame.media != MediaKind::Video
        || frame.codec != CodecId::Hevc
        || !frame.is_keyframe
        || frame.payload != payload
    {
        return Err(ClientError::SelfTestMismatch(
            "reassembled frame metadata or payload mismatch",
        ));
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return Err(ClientError::SelfTestMismatch(
            "reassembler left pending frames or buffered bytes after completion",
        ));
    }

    Ok(datagrams.len())
}

fn verify_protocol_roundtrip() -> Result<(usize, usize), ClientError> {
    // Verify Windows viewer Hello handshake contract (works for both PC->PC and PC->Android).
    let hello = ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_platform: PlatformKind::Windows,
        client_name: "velox-client-windows".to_owned(),
        preferred_codec: CodecId::Hevc,
        max_width: 2560,
        max_height: 1440,
        max_fps: 120,
    };

    let wire_hello = encode_message(&hello)?;
    let decoded_hello: ControlMessage = decode_message(&wire_hello)?;
    if decoded_hello != hello {
        return Err(ClientError::SelfTestMismatch(
            "decoded ControlMessage::Hello mismatch",
        ));
    }

    let mut trailing_wire = wire_hello;
    trailing_wire.push(0xFF);
    if !matches!(
        decode_message::<ControlMessage>(&trailing_wire),
        Err(ProtocolError::TrailingBytes(1))
    ) {
        return Err(ClientError::SelfTestMismatch(
            "control decoder failed to reject trailing byte",
        ));
    }

    // Verify Touch and AndroidAction input contracts for PC->Android and PC->PC control.
    let input_events = [
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Down,
            x_norm: 32_768,
            y_norm: 16_384,
        },
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Move,
            x_norm: 36_000,
            y_norm: 20_000,
        },
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Up,
            x_norm: 36_000,
            y_norm: 20_000,
        },
        InputEvent::AndroidAction {
            action: AndroidAction::Back,
        },
        InputEvent::AndroidAction {
            action: AndroidAction::Home,
        },
    ];

    let input_count = input_events.len();
    for event in input_events {
        let wire = encode_message(&event)?;
        let decoded: InputEvent = decode_message(&wire)?;
        if decoded != event {
            return Err(ClientError::SelfTestMismatch(
                "decoded InputEvent mismatch",
            ));
        }
    }

    Ok((1, input_count))
}

fn run_self_tests() -> Result<SelfTestSummary, ClientError> {
    let fragments = verify_packetizer_roundtrip()?;
    let (control_messages, input_events) = verify_protocol_roundtrip()?;
    Ok(SelfTestSummary {
        fragments,
        control_messages,
        input_events,
    })
}

fn main() -> ExitCode {
    init_tracing();

    let mode = match parse_args(std::env::args_os()) {
        Ok(mode) => mode,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            return ExitCode::FAILURE;
        }
    };

    let mode_name = mode.as_str();
    match mode {
        RunMode::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        RunMode::Default | RunMode::Check => {
            init_dpi_awareness();
            let caps = probe_capabilities();
            let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);
            let dxgi_adapter = caps.dxgi_adapter_name.as_deref().unwrap_or("unavailable");

            match run_self_tests() {
                Ok(summary) => {
                    tracing::info!(
                        mode = mode_name,
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        dxgi_adapter = %dxgi_adapter,
                        media_foundation_ready = caps.media_foundation_available,
                        self_test = "ok",
                        fragments = summary.fragments,
                        control_messages_verified = summary.control_messages,
                        input_events_verified = summary.input_events,
                        "velox-client ready"
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    tracing::error!(
                        mode = mode_name,
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        dxgi_adapter = %dxgi_adapter,
                        media_foundation_ready = caps.media_foundation_available,
                        self_test = "failed",
                        error = %err,
                        "velox-client self-test failed"
                    );
                    ExitCode::FAILURE
                }
            }
        }
        RunMode::Connect(endpoint) => {
            init_dpi_awareness();
            let caps = probe_capabilities();
            let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);
            let dxgi_adapter = caps.dxgi_adapter_name.as_deref().unwrap_or("unavailable");

            tracing::info!(
                mode = mode_name,
                version = CORE_VERSION,
                protocol = PROTOCOL_VERSION,
                target = %endpoint,
                target_host = %endpoint.host,
                target_port = endpoint.port,
                resolution = %resolution,
                display_ready = caps.has_valid_display(),
                dxgi_adapter = %dxgi_adapter,
                media_foundation_ready = caps.media_foundation_available,
                phase = "phase2-quic-d3d11-pending",
                "velox-client target validated; ready for Phase 2 QUIC+D3D11 viewer window"
            );
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_tests_verify_packetizer_and_protocol_contracts() {
        let summary = run_self_tests().expect("packetizer and protocol self-tests succeed");
        assert!(
            summary.fragments > 1,
            "self-test must span multiple fragments to verify out-of-order reassembly"
        );
        assert_eq!(
            summary.fragments,
            SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD)
        );
        assert_eq!(summary.control_messages, 1);
        assert!(summary.input_events >= 5);
    }

    #[test]
    fn parse_args_handles_default_check_connect_help_and_errors() {
        let default_mode = parse_args(["velox-client"]).expect("default args");
        assert_eq!(default_mode, RunMode::Default);
        assert_eq!(default_mode.as_str(), "default");

        let check_mode = parse_args(["velox-client", "--check"]).expect("--check arg");
        assert_eq!(check_mode, RunMode::Check);
        assert_eq!(check_mode.as_str(), "check");

        let short_help = parse_args(["velox-client", "-h"]).expect("-h arg");
        assert_eq!(short_help, RunMode::Help);
        assert_eq!(short_help.as_str(), "help");

        let long_help = parse_args(["velox-client", "--help"]).expect("--help arg");
        assert_eq!(long_help, RunMode::Help);

        let connect_default_port =
            parse_args(["velox-client", "--connect", "192.168.1.50"]).expect("--connect IPv4");
        assert_eq!(
            connect_default_port,
            RunMode::Connect(TargetEndpoint {
                host: "192.168.1.50".to_owned(),
                port: DEFAULT_PORT,
            })
        );
        assert_eq!(connect_default_port.as_str(), "connect");

        let connect_ipv6 =
            parse_args(["velox-client", "--connect", "[fe80::1%wlan0]:47984"])
                .expect("--connect bracketed IPv6");
        assert_eq!(
            connect_ipv6,
            RunMode::Connect(TargetEndpoint {
                host: "fe80::1%wlan0".to_owned(),
                port: 47984,
            })
        );

        let connect_unbracketed_ipv6 =
            parse_args(["velox-client", "--connect", "::1"]).expect("--connect unbracketed IPv6");
        assert_eq!(
            connect_unbracketed_ipv6,
            RunMode::Connect(TargetEndpoint {
                host: "::1".to_owned(),
                port: DEFAULT_PORT,
            })
        );

        let connect_equals = parse_args(["velox-client", "--connect=phone.local:50000"])
            .expect("--connect= form");
        assert_eq!(
            connect_equals,
            RunMode::Connect(TargetEndpoint {
                host: "phone.local".to_owned(),
                port: 50000,
            })
        );

        assert!(matches!(
            parse_args(["velox-client", "--connect"]),
            Err(ClientError::MissingConnectTarget)
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50:0"]),
            Err(ClientError::InvalidTarget(TargetParseError::ZeroPort))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect="]),
            Err(ClientError::InvalidTarget(TargetParseError::EmptyHost))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect=192.168.1.50", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--unknown"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--check", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--help", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
    }

    #[cfg(windows)]
    #[test]
    fn parse_args_handles_invalid_utf16_without_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_flag = OsString::from_wide(&[0xD800]);
        let err = parse_args([OsString::from("velox-client"), invalid_flag])
            .expect_err("invalid UTF-16 flag should return UnknownArgument error");
        assert!(matches!(err, ClientError::UnknownArgument(_)));

        let invalid_target = OsString::from_wide(&[0xD800]);
        let err = parse_args([
            OsString::from("velox-client"),
            OsString::from("--connect"),
            invalid_target,
        ])
        .expect_err("invalid UTF-16 connect target should return InvalidTargetEncoding error");
        assert!(matches!(err, ClientError::InvalidTargetEncoding));
    }
}
