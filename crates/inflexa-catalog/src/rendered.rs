//! The environments that rattler-build solved. It writes them in the same form before the build
//! (`--render-only --with-solve`) and into the archive (`info/recipe/rendered_recipe.yaml`).

use serde::Deserialize;

use crate::{CatalogError, Result};

/// The render of one wave holds each package of each environment of its recipes.
pub const MAX_RENDERED_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct SolvedEnvironment {
    pub resolved: Vec<ResolvedRecord>,
}

#[derive(Debug, Deserialize)]
pub struct ResolvedRecord {
    pub name: String,
    pub sha256: Option<String>,
    pub channel: Option<String>,
    pub url: Option<String>,
}

/// The solved environments of one output.
#[derive(Debug, Deserialize)]
pub struct SolvedOutput {
    pub recipe: SolvedRecipe,
    pub finalized_dependencies: SolvedEnvironments,
}

#[derive(Debug, Deserialize)]
pub struct SolvedRecipe {
    pub package: SolvedPackage,
}

#[derive(Debug, Deserialize)]
pub struct SolvedPackage {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct SolvedEnvironments {
    pub build: Option<SolvedEnvironment>,
    pub host: Option<SolvedEnvironment>,
}

impl SolvedEnvironments {
    pub fn resolved(&self) -> impl Iterator<Item = &ResolvedRecord> {
        [&self.build, &self.host]
            .into_iter()
            .flatten()
            .flat_map(|environment| &environment.resolved)
    }
}

/// Read the JSON list of a render, or the YAML document of one archive.
pub fn parse_rendered(text: &str, label: &str) -> Result<Vec<SolvedOutput>> {
    let parsed = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).map_err(|err| err.to_string())
    } else {
        yaml_serde::from_str(text)
            .map(|output| vec![output])
            .map_err(|err| err.to_string())
    };
    parsed.map_err(|err| CatalogError::Dag(format!("invalid render {label}: {err}")))
}
