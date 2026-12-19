//! `$NUNCHI_HOME/config.toml`: which transport each agent uses, plus adapter-specific keys.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::model::Transport;
use crate::{Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub agents: BTreeMap<String, AgentConfig>,
}

/// One `[agents.<id>]` table. Keys other than `transport` are left for the adapter to read.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AgentConfig {
    pub transport: Transport,
    #[serde(flatten)]
    pub extra: toml::Table,
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

impl Config {
    /// Reads the home's config file; a missing file means the defaults.
    pub fn load(home: &Path) -> Result<Self> {
        let path = config_path(home);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|err| Error::Config(format!("{}: {err}", path.display()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|err| Error::Config(err.to_string()))
    }
}
