//! YAML configuration: server settings plus a list of bridges started at boot.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::bridge::BridgeSpec;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    /// Bridges to create at startup.
    #[serde(default)]
    pub bridges: Vec<BridgeSpec>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    /// Address the REST API binds to.
    #[serde(default = "default_rest_addr")]
    pub rest_addr: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            rest_addr: default_rest_addr(),
        }
    }
}

fn default_rest_addr() -> String {
    "0.0.0.0:8080".to_string()
}

impl Config {
    /// Load and parse a YAML config file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let cfg: Config = serde_yaml::from_str(&text)
            .with_context(|| format!("parsing config file {}", path.display()))?;
        Ok(cfg)
    }
}

/// Load a single bridge spec from a YAML file (used by `run --spec`).
pub fn load_spec(path: &Path) -> Result<BridgeSpec> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading spec file {}", path.display()))?;
    let spec: BridgeSpec = serde_yaml::from_str(&text)
        .with_context(|| format!("parsing spec file {}", path.display()))?;
    Ok(spec)
}
