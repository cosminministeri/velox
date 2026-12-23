mod probe;

use std::ffi::OsString;
use std::process::ExitCode;

use thiserror::Error;
use tracing_subscriber::EnvFilter;
use velox_core::packetizer::{packetize_frame, FrameReassembler, PacketizerError};
use velox_core::protocol::{CodecId, MediaKind};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};

use crate::probe::{init_dpi_awareness, probe_capabilities};

const SELF_TEST_FRAME_LEN: usize = 4096;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_667;

const USAGE: &str = "\
velox-host - Velox native Windows remote desktop host

USAGE:
    velox-host [OPTIONS]

OPTIONS:
    --check         Run host capability probe and packetizer self-test
    -h, --help      Print this help message and exit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Default,
    Check,
    Help,
}

impl RunMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Check => "check",
            Self::Help => "help",
        }
    }
}

#[derive(Debug, Error)]
enum HostError {
    #[error("unknown CLI argument: {0} (supported: --check, -h, --help)")]
    UnknownArgument(String),
    #[error("packetizer self-test failed: {0}")]
    Packetizer(#[from] PacketizerError),
    #[error("packetizer self-test failed: {0}")]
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

fn parse_args<I, S>(args: I) -> Result<RunMode, HostError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    match iter.next() {
        None => Ok(RunMode::Default),
        Some(arg) => match arg.to_str() {
            Some("--check") => match iter.next() {
                None => Ok(RunMode::Check),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("-h" | "--help") => match iter.next() {
                None => Ok(RunMode::Help),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            _ => Err(HostError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            )),
        },
    }
}

fn verify_packetizer_roundtrip() -> Result<usize, HostError> {
    let payload: Vec<u8> = (0..SELF_TEST_FRAME_LEN)
        .map(|idx| ((idx.wrapping_mul(29) ^ 0x5A) & 0xFF) as u8)
        .collect();

    let datagrams = packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::H264,
        true,
        &payload,
    )?;

    let expected_fragments = SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD);
    if datagrams.len() != expected_fragments {
        return Err(HostError::SelfTestMismatch("unexpected fragment count"));
    }

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    // Feed datagrams in reverse order so out-of-order reassembly is verified on the host.
    for datagram in datagrams.iter().rev() {
        if let Some(frame) = reassembler.push_datagram(datagram)? {
            if assembled.is_some() {
                return Err(HostError::SelfTestMismatch(
                    "reassembler emitted duplicate frames",
                ));
            }
            assembled = Some(frame);
        }
    }

    let frame = assembled.ok_or(HostError::SelfTestMismatch(
        "reassembler did not produce a complete frame",
    ))?;

    if frame.frame_id != SELF_TEST_FRAME_ID
        || frame.timestamp_us != SELF_TEST_TIMESTAMP_US
        || frame.media != MediaKind::Video
        || frame.codec != CodecId::H264
        || !frame.is_keyframe
        || frame.payload != payload
    {
        return Err(HostError::SelfTestMismatch(
            "reassembled frame metadata or payload mismatch",
        ));
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return Err(HostError::SelfTestMismatch(
            "reassembler left pending frames or buffered bytes after completion",
        ));
    }

    Ok(datagrams.len())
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

    if mode == RunMode::Help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    init_dpi_awareness();
    let caps = probe_capabilities();
    let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);

    match verify_packetizer_roundtrip() {
        Ok(fragments) => {
            tracing::info!(
                mode = mode.as_str(),
                version = CORE_VERSION,
                protocol = PROTOCOL_VERSION,
                default_port = DEFAULT_PORT,
                resolution = %resolution,
                display_ready = caps.has_valid_display(),
                nvenc_ready = caps.nvenc_dll_available,
                self_test = "ok",
                fragments,
                "velox-host ready"
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(
                mode = mode.as_str(),
                version = CORE_VERSION,
                protocol = PROTOCOL_VERSION,
                default_port = DEFAULT_PORT,
                resolution = %resolution,
                display_ready = caps.has_valid_display(),
                nvenc_ready = caps.nvenc_dll_available,
                self_test = "failed",
                error = %err,
                "velox-host self-test failed"
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packetizer_roundtrip_self_test_passes() {
        let fragments =
            verify_packetizer_roundtrip().expect("4096-byte out-of-order roundtrip succeeds");
        assert!(
            fragments > 1,
            "self-test must span multiple fragments to verify out-of-order reassembly"
        );
        assert_eq!(fragments, SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD));
    }

    #[test]
    fn parse_args_handles_default_check_help_and_invalid() {
        let default_mode = parse_args(["velox-host"]).expect("default args");
        assert_eq!(default_mode, RunMode::Default);

        let check_mode = parse_args(["velox-host", "--check"]).expect("--check arg");
        assert_eq!(check_mode, RunMode::Check);

        let short_help = parse_args(["velox-host", "-h"]).expect("-h arg");
        assert_eq!(short_help, RunMode::Help);

        let long_help = parse_args(["velox-host", "--help"]).expect("--help arg");
        assert_eq!(long_help, RunMode::Help);

        assert!(matches!(
            parse_args(["velox-host", "--unknown"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--check", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--help", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
    }

    #[cfg(windows)]
    #[test]
    fn parse_args_handles_invalid_utf16_without_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_utf16 = OsString::from_wide(&[0xD800]);
        let err = parse_args([OsString::from("velox-host"), invalid_utf16])
            .expect_err("invalid UTF-16 arg should return UnknownArgument error");
        assert!(matches!(err, HostError::UnknownArgument(_)));
    }
}
