//! The channels of a build environment, and the channel that each package must come from.
//!
//! Strict channel priority alone does not hold this rule: rattler-build does not load the records
//! of the first channel that a direct requirement excludes, and then takes the next channel.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use inflexa_pkg::rendered::ResolvedRecord;
use serde::{Deserialize, Serialize};

use crate::dag_plan::{BuildOrder, MAX_PLAN_BYTES};
use crate::lock::RuntimePackage;
use crate::{CatalogError, Result, read_file_bounded};

const CONDA_FORGE: &str = "conda-forge";

/// `build.sh` and `precheck` read the channels from here, and each solved environment is compared
/// with the same value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildChannels {
    /// The channels that hold our packages, the outputs of this build first.
    own: Vec<String>,
    /// The channel with only the records of the runtime (`write_lock_channel`).
    lock: String,
    own_names: BTreeSet<String>,
    runtime_names: BTreeSet<String>,
}

impl BuildChannels {
    pub fn new(
        own: Vec<String>,
        lock: String,
        order: &BuildOrder,
        runtime: &[RuntimePackage],
    ) -> Self {
        let trimmed = |url: String| url.trim_end_matches('/').to_string();
        Self {
            own: own.into_iter().map(trimmed).collect(),
            lock: trimmed(lock),
            own_names: order.names().map(str::to_string).collect(),
            runtime_names: runtime.iter().map(|package| package.name.clone()).collect(),
        }
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string(self)
            .map_err(|err| CatalogError::Dag(format!("failed serializing channels: {err}")))?;
        fs::write(path, json).map_err(|source| CatalogError::Io {
            path: path.display().to_string(),
            source,
        })
    }

    pub fn read(path: &Path) -> Result<Self> {
        serde_json::from_str(&read_file_bounded(path, MAX_PLAN_BYTES)?)
            .map_err(|err| CatalogError::Dag(format!("invalid {}: {err}", path.display())))
    }

    /// The channels, with the highest priority first.
    pub fn in_order(&self) -> Vec<String> {
        let mut channels = self.own.clone();
        channels.push(self.lock.clone());
        channels.push(CONDA_FORGE.to_string());
        channels
    }

    /// The packages of a solved environment that come from another channel than they must: a
    /// package of ours from our channels, and a package of the runtime from the lock.
    pub fn foreign<'a>(
        &self,
        resolved: impl Iterator<Item = &'a ResolvedRecord>,
    ) -> BTreeSet<&'a str> {
        resolved
            .filter(|record| {
                let sources = if self.own_names.contains(&record.name) {
                    self.own.as_slice()
                } else if self.runtime_names.contains(&record.name) {
                    std::slice::from_ref(&self.lock)
                } else {
                    return false;
                };
                let channel = record.channel.as_deref().unwrap_or_default();
                !sources
                    .iter()
                    .any(|source| source == channel.trim_end_matches('/'))
            })
            .map(|record| record.url.as_deref().unwrap_or(&record.name))
            .collect()
    }
}
