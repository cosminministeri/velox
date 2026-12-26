use std::ffi::OsString;
use std::net::SocketAddr;
use std::process::ExitCode;

use thiserror::Error;
use tracing_subscriber::EnvFilter;
use velox_signaling::{
    RelayServerConfig, SignalingServer, SignalingServerConfig, VeloxSignalingRelay,
    DEFAULT_RELAY_PORT, DEFAULT_SIGNALING_PORT,
};

const USAGE: &str = "\
velox-signaling - Self-hosted P2P STUN, UDP hole-punching signaling & E2E UDP relay server

USAGE:
    velox-signaling [OPTIONS]

OPTIONS:
    --bind <addr>         Signaling UDP listen address (default: 0.0.0.0:47985)
    --enable-relay        Enable built-in zero-knowledge RLY1 UDP relay (default: 0.0.0.0:47988)
    --relay               Alias for --enable-relay
    --relay-bind <addr>   Enable relay and listen on <addr> (default: 0.0.0.0:47988)
    -h, --help            Print this help message and exit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CliRunConfig {
    bind_addr: SocketAddr,
    relay_bind_addr: Option<SocketAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Run(CliRunConfig),
    Help,
}

#[derive(Debug, Error)]
enum CliError {
    #[error(
        "unknown CLI argument: {0} (supported: --bind <addr>, --enable-relay, --relay, --relay-bind <addr>, -h, --help)"
    )]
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
    #[error("--relay-bind requires a <host:port> socket address argument")]
    MissingRelayBindAddress,
    #[error("--relay-bind specified more than once")]
    DuplicateRelayBindAddress,
    #[error("--relay-bind argument is not valid UTF-8")]
    InvalidRelayBindEncoding,
    #[error("invalid --relay-bind socket address '{value}': {source}")]
    InvalidRelayBindAddress {
        value: String,
        #[source]
        source: std::net::AddrParseError,
    },
}

fn default_bind_addr() -> SocketAddr {
    SocketAddr::from(([0u8, 0, 0, 0], DEFAULT_SIGNALING_PORT))
}

fn default_relay_bind_addr() -> SocketAddr {
    SocketAddr::from(([0u8, 0, 0, 0], DEFAULT_RELAY_PORT))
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

fn parse_relay_bind_value(value: &str) -> Result<SocketAddr, CliError> {
    if value.is_empty() {
        return Err(CliError::MissingRelayBindAddress);
    }
    value
        .parse::<SocketAddr>()
        .map_err(|source| CliError::InvalidRelayBindAddress {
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
    let mut relay_enabled = false;
    let mut relay_bind_addr: Option<SocketAddr> = None;

    while let Some(arg) = iter.next() {
        let Some(arg_str) = arg.to_str() else {
            return Err(CliError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            ));
        };

        match arg_str {
            "-h" | "--help" => {
                if bind_addr.is_some() || relay_enabled || relay_bind_addr.is_some() {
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
            "--enable-relay" | "--relay" => {
                relay_enabled = true;
            }
            "--relay-bind" => {
                if relay_bind_addr.is_some() {
                    return Err(CliError::DuplicateRelayBindAddress);
                }
                let value_os = iter.next().ok_or(CliError::MissingRelayBindAddress)?;
                let value = value_os
                    .to_str()
                    .ok_or(CliError::InvalidRelayBindEncoding)?;
                relay_bind_addr = Some(parse_relay_bind_value(value)?);
                relay_enabled = true;
            }
            _ => {
                if let Some(value) = arg_str.strip_prefix("--bind=") {
                    if bind_addr.is_some() {
                        return Err(CliError::DuplicateBindAddress);
                    }
                    bind_addr = Some(parse_bind_value(value)?);
                } else if let Some(value) = arg_str.strip_prefix("--relay-bind=") {
                    if relay_bind_addr.is_some() {
                        return Err(CliError::DuplicateRelayBindAddress);
                    }
                    relay_bind_addr = Some(parse_relay_bind_value(value)?);
                    relay_enabled = true;
                } else {
                    return Err(CliError::UnknownArgument(arg_str.to_owned()));
                }
            }
        }
    }

    Ok(RunMode::Run(CliRunConfig {
        bind_addr: bind_addr.unwrap_or_else(default_bind_addr),
        relay_bind_addr: if relay_enabled {
            Some(relay_bind_addr.unwrap_or_else(default_relay_bind_addr))
        } else {
            None
        },
    }))
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    let cli = match parse_args(std::env::args_os()) {
        Ok(RunMode::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(RunMode::Run(cfg)) => cfg,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            eprintln!("error: {err}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    let config = SignalingServerConfig::default();
    let server = match SignalingServer::bind(cli.bind_addr, config).await {
        Ok(server) => server,
        Err(err) => {
            tracing::error!(bind_addr = %cli.bind_addr, error = %err, "failed to bind signaling server");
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

    let relay_task = if let Some(relay_addr) = cli.relay_bind_addr {
        let relay_cfg = RelayServerConfig::default();
        let relay = match VeloxSignalingRelay::bind(relay_addr, relay_cfg).await {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(%relay_addr, error = %err, "failed to bind E2E UDP relay");
                return ExitCode::FAILURE;
            }
        };
        tracing::info!(
            relay_addr = %relay.local_addr(),
            max_sessions = relay_cfg.max_sessions,
            ttl_secs = relay_cfg.session_ttl.as_secs(),
            "velox-signaling E2E RLY1 UDP relay listening"
        );
        Some(tokio::spawn(relay.run(shutdown_rx.clone())))
    } else {
        None
    };

    let mut server_task = tokio::spawn(server.run(shutdown_rx));

    let run_result = tokio::select! {
        ctrl = tokio::signal::ctrl_c() => {
            match ctrl {
                Ok(()) => tracing::info!("received Ctrl+C; shutting down signaling server"),
                Err(err) => tracing::warn!(error = %err, "failed to listen for Ctrl+C"),
            }
            let _ = shutdown_tx.send(true);
            let srv_res = match server_task.await {
                Ok(res) => res,
                Err(join_err) => {
                    tracing::error!(error = %join_err, "signaling server task aborted");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(rtask) = relay_task {
                if let Ok(Err(err)) = rtask.await {
                    tracing::error!(error = %err, "E2E UDP relay terminated with error");
                    return ExitCode::FAILURE;
                }
            }
            srv_res
        }
        res = &mut server_task => {
            let _ = shutdown_tx.send(true);
            if let Some(rtask) = relay_task {
                let _ = rtask.await;
            }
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
    fn parse_args_supports_default_bind_relay_and_help() {
        assert_eq!(
            parse_args(["velox-signaling"]).expect("default args"),
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_SIGNALING_PORT)),
                relay_bind_addr: None,
            })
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
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
                relay_bind_addr: None,
            })
        );
        assert_eq!(
            parse_args(["velox-signaling", "--bind=[::1]:47985"]).expect("--bind= v6"),
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv6Addr::LOCALHOST, 47985)),
                relay_bind_addr: None,
            })
        );
        assert_eq!(
            parse_args(["velox-signaling", "--enable-relay"]).expect("--enable-relay"),
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_SIGNALING_PORT)),
                relay_bind_addr: Some(SocketAddr::from((
                    Ipv4Addr::UNSPECIFIED,
                    DEFAULT_RELAY_PORT
                ))),
            })
        );
        assert_eq!(
            parse_args([
                "velox-signaling",
                "--relay-bind",
                "127.0.0.1:47988"
            ])
            .expect("--relay-bind"),
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_SIGNALING_PORT)),
                relay_bind_addr: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 47988))),
            })
        );
        assert_eq!(
            parse_args([
                "velox-signaling",
                "--relay",
                "--relay-bind=[::1]:49000"
            ])
            .expect("--relay --relay-bind="),
            RunMode::Run(CliRunConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_SIGNALING_PORT)),
                relay_bind_addr: Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 49000))),
            })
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
            parse_args(["velox-signaling", "--relay-bind"]),
            Err(CliError::MissingRelayBindAddress)
        ));
        assert!(matches!(
            parse_args(["velox-signaling", "--relay-bind=bad"]),
            Err(CliError::InvalidRelayBindAddress { .. })
        ));
        assert!(matches!(
            parse_args(["velox-signaling", "--bogus"]),
            Err(CliError::UnknownArgument(_))
        ));
    }
}
