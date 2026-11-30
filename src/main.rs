//! Aeron Cache Bridge — CLI entry point.
//!
//! Subcommands:
//! - `serve` — run the REST daemon and start any bridges declared in the config.
//! - `run` — run a single bridge spec to completion (one-shot / migrate) or until Ctrl-C.
//! - `openapi` — print the REST API's OpenAPI document (yaml or json).

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};

use aeron_cache_bridge::api;
use aeron_cache_bridge::bridge::registry::BridgeRegistry;
use aeron_cache_bridge::bridge::{BridgeMode, BridgeState};
use aeron_cache_bridge::config::{self, Config};
use aeron_cache_bridge::telemetry;

#[derive(Parser)]
#[command(name = "aeron-cache-bridge", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the REST daemon; start bridges declared in the config file.
    Serve {
        /// Path to the YAML config file.
        #[arg(long, default_value = "bridges.yaml")]
        config: PathBuf,
    },
    /// Run a single bridge spec from a YAML file.
    Run {
        /// Path to a YAML file describing one bridge.
        #[arg(long)]
        spec: PathBuf,
    },
    /// Print the REST API's OpenAPI document to stdout.
    Openapi {
        /// Output format: `yaml` (default) or `json`.
        #[arg(long, default_value = "yaml")]
        format: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Serve { config } => {
            telemetry::init();
            serve(config).await
        }
        Command::Run { spec } => {
            telemetry::init();
            run(spec).await
        }
        // No telemetry init: keep stdout clean for redirection to a file.
        Command::Openapi { format } => dump_openapi(&format),
    }
}

/// Print the OpenAPI document generated from the handlers/DTOs.
fn dump_openapi(format: &str) -> Result<()> {
    use utoipa::OpenApi;
    let doc = api::openapi::ApiDoc::openapi();
    let out = match format {
        "json" => doc.to_pretty_json()?,
        "yaml" | "yml" => doc.to_yaml()?,
        other => anyhow::bail!("unknown format '{other}' (expected yaml|json)"),
    };
    println!("{out}");
    Ok(())
}

async fn serve(config_path: PathBuf) -> Result<()> {
    let cfg = Config::load(&config_path)?;
    let registry = BridgeRegistry::new();

    for spec in cfg.bridges {
        let id = registry.create(spec);
        tracing::info!(id, "started bridge from config");
    }

    let app = api::router(registry.clone());
    let listener = tokio::net::TcpListener::bind(&cfg.server.rest_addr).await?;
    tracing::info!(addr = %cfg.server.rest_addr, "REST API listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    tracing::info!("shutting down; stopping bridges");
    registry.shutdown();
    Ok(())
}

async fn run(spec_path: PathBuf) -> Result<()> {
    let spec = config::load_spec(&spec_path)?;
    let continuous = spec.mode == BridgeMode::Continuous;
    let registry = BridgeRegistry::new();
    let id = registry.create(spec);

    if continuous {
        tracing::info!(id, "continuous bridge running; press Ctrl-C to stop");
        shutdown_signal().await;
        registry.remove(&id);
        return Ok(());
    }

    // One-shot / migrate: poll until the bridge reaches a terminal state.
    while let Some(info) = registry.get(&id) {
        if matches!(
            info.status.state,
            BridgeState::Completed | BridgeState::Failed | BridgeState::Stopped
        ) {
            println!("{}", serde_json::to_string_pretty(&info)?);
            if info.status.state == BridgeState::Failed {
                std::process::exit(1);
            }
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    registry.remove(&id);
    Ok(())
}

/// Resolve when the process receives Ctrl-C (SIGINT).
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
