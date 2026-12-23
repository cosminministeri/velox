use std::ffi::OsString;
use std::net::SocketAddr;
use std::process::ExitCode;

use thiserror::Error;
use tracing_subscriber::EnvFilter;
use velox_signaling::{SignalingServer, SignalingServerConfig, DEFAULT_SIGNALING_PORT};

const USAGE: &str = "\
velox-signaling - Self-hosted P2P STUN and UDP hole-punching signaling server

USAGE:
    velox-signaling [OPTIONS]

OPTIONS:
    --bind <addr>   UDP listen address (default: 0.0.0.0:47985)
    -h, --help      Print this help message and exit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Run(SocketAddr),
    Help,
}

#[derive(Debug, Error)]
enum CliError {
    #[error("unknown CLI argument: {0} (supported: --bind <addr>, -h, --help)")]
    UnknownArgument(String),
    #[error("--bind requires a <host:port> socket address argument")]
    MissingBindAddress,
    #[error("--bind specified more than once")]
    DuplicateBindAddress,
    #[error("--bind argument is not valid UTF-8")]
    InvalidBindEncoding,
    #[error("invalid --bind socket address '{value}': {source}")]
    InvalidBindAddress {
        value: String,
        #[source]
        source: std::net::AddrParseError,
    },
}

fn default_bind_addr() -> SocketAddr {
    SocketAddr::from(([0u8, 0, 0, 0], DEFAULT_SIGNALING_PORT))
}

fn init_tracing() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .try_init();
}

fn parse_bind_value(value: &str) -> Result<SocketAddr, CliError> {
    if value.is_empty() {
        return Err(CliError::MissingBindAddress);
    }
    value
        .parse::<SocketAddr>()
        .map_err(|source| CliError::InvalidBindAddress {
            value: value.to_owned(),
            source,
        })
}

fn parse_args<I, S>(args: I) -> Result<RunMode, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    let mut bind_addr: Option<SocketAddr> = None;

    while let Some(arg) = iter.next() {
        let Some(arg_str) = arg.to_str() else {
            return Err(CliError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            ));
        };

        match arg_str {
            "-h" | "--help" => {
                if bind_addr.is_some() {
                    return Err(CliError::UnknownArgument(arg_str.to_owned()));
                }
                if let Some(extra) = iter.next() {
                    return Err(CliError::UnknownArgument(
                        extra.to_string_lossy().into_owned(),
                    ));
                }
                return Ok(RunMode::Help);
            }
            "--bind" => {
                if bind_addr.is_some() {
                    return Err(CliError::DuplicateBindAddress);
                }
                let value_os = iter.next().ok_or(CliError::MissingBindAddress)?;
                let value = value_os.to_str().ok_or(CliError::InvalidBindEncoding)?;
                bind_addr = Some(parse_bind_value(value)?);
            }
            _ => {
                if let Some(value) = arg_str.strip_prefix("--bind=") {
                    if bind_addr.is_some() {
                        return Err(CliError::DuplicateBindAddress);
                    }
                    bind_addr = Some(parse_bind_value(value)?);
                } else {
                    return Err(CliError::UnknownArgument(arg_str.to_owned()));
                }
            }
        }
    }

    Ok(RunMode::Run(bind_addr.unwrap_or_else(default_bind_addr)))
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    let bind_addr = match parse_args(std::env::args_os()) {
        Ok(RunMode::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(RunMode::Run(addr)) => addr,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            eprintln!("error: {err}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    let config = SignalingServerConfig::default();
    let server = match SignalingServer::bind(bind_addr, config).await {
        Ok(server) => server,
        Err(err) => {
            tracing::error!(%bind_addr, error = %err, "failed to bind signaling server");
            return ExitCode::FAILURE;
        }
    };

    let bound_addr = server.local_addr();
    tracing::info!(
        local_addr = %bound_addr,
        max_peers = config.max_peers,
        peer_ttl_secs = config.peer_ttl.as_secs(),
        "velox-signaling listening"
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let mut server_task = tokio::spawn(server.run(shutdown_rx));

    let run_result = tokio::select! {
        ctrl = tokio::signal::ctrl_c() => {
            match ctrl {
                Ok(()) => tracing::info!("received Ctrl+C; shutting down signaling server"),
                Err(err) => tracing::warn!(error = %err, "failed to listen for Ctrl+C"),
            }
            let _ = shutdown_tx.send(true);
            match server_task.await {
                Ok(res) => res,
                Err(join_err) => {
                    tracing::error!(error = %join_err, "signaling server task aborted");
                    return ExitCode::FAILURE;
                }
            }
        }
        res = &mut server_task => {
            match res {
                Ok(inner) => inner,
                Err(join_err) => {
                    tracing::error!(error = %join_err, "signaling server task aborted");
                    return ExitCode::FAILURE;
                }
            }
        }
    };

    match run_result {
        Ok(()) => {
            tracing::info!(local_addr = %bound_addr, "velox-signaling stopped cleanly");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %err, "velox-signaling terminated with error");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn parse_args_supports_default_bind_and_help() {
        assert_eq!(
            parse_args(["velox-signaling"]).expect("default args"),
            RunMode::Run(SocketAddr::from((
                Ipv4Addr::UNSPECIFIED,
                DEFAULT_SIGNALING_PORT
            )))
        );
        assert_eq!(
            parse_args(["velox-signaling", "--help"]).expect("--help"),
            RunMode::Help
        );
        assert_eq!(
            parse_args(["velox-signaling", "-h"]).expect("-h"),
            RunMode::Help
        );
        assert_eq!(
            parse_args(["velox-signaling", "--bind", "127.0.0.1:9999"]).expect("--bind v4"),
            RunMode::Run(SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)))
        );
        assert_eq!(
            parse_args(["velox-signaling", "--bind=[::1]:47985"]).expect("--bind= v6"),
            RunMode::Run(SocketAddr::from((Ipv6Addr::LOCALHOST, 47985)))
        );
    }

    #[test]
    fn parse_args_rejects_invalid_invocations() {
        assert!(matches!(
            parse_args(["velox-signaling", "--bind"]),
            Err(CliError::MissingBindAddress)
        ));
        assert!(matches!(
            parse_args(["velox-signaling", "--bind="]),
            Err(CliError::MissingBindAddress)
        ));
        assert!(matches!(
            parse_args(["velox-signaling", "--bind", "not-an-addr"]),
            Err(CliError::InvalidBindAddress { .. })
        ));
        assert!(matches!(
            parse_args([
                "velox-signaling",
                "--bind",
                "127.0.0.1:1000",
                "--bind",
                "127.0.0.1:2000"
            ]),
            Err(CliError::DuplicateBindAddress)
        ));
        assert!(matches!(
            parse_args(["velox-signaling", "--bogus"]),
            Err(CliError::UnknownArgument(_))
        ));
    }
}
