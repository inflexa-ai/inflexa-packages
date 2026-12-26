use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Serialize;

use super::check::environments_to_check;
use super::{InstallDir, Plan};
use crate::error::Result;
use crate::materialize::{materialize_layer, refuse_existing_prefix};
use crate::output::Report;

#[derive(Debug, Clone)]
pub struct LayerRequest {
    pub dir: InstallDir,
    pub base: PathBuf,
    /// Empty folders that receive the layers of `default` and `tools`.
    pub env_prefix: PathBuf,
    pub tools_prefix: PathBuf,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LayerSummary {
    /// Each environment that `check` loads.
    pub environments: Vec<EnvironmentLayer>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentLayer {
    pub environment: String,
    /// Null when the environment has a layer, else why `check` needs the complete environment.
    pub complete_because: Option<String>,
}

impl Report for LayerSummary {
    fn format_report(&self) -> String {
        let line = |of: &EnvironmentLayer| match &of.complete_because {
            None => format!("wrote the layer of `{}`\n", of.environment),
            Some(reason) => format!("no layer for `{}`: {reason}\n", of.environment),
        };
        self.environments.iter().map(line).collect()
    }
}

/// Write the new packages of each environment that `check` loads as a layer on the ready environment
/// of the base. It runs no code of a package.
pub async fn layer(request: LayerRequest) -> Result<LayerSummary> {
    for prefix in [&request.env_prefix, &request.tools_prefix] {
        refuse_existing_prefix(prefix)?;
    }
    let dir = &request.dir;
    let plan = Plan::read(dir)?;
    let base = &request.base;
    let to_check = environments_to_check(dir, &plan, &base.join("base.lock"))?;
    let has_named = to_check.iter().any(|of| of.is_named());
    let mut environments = Vec::new();
    for of in &to_check {
        let prefix = match of.is_tools() {
            true => &request.tools_prefix,
            false => &request.env_prefix,
        };
        let complete_because = if has_named && !of.is_tools() {
            Some("the check of a named environment has the same prefix".to_string())
        } else {
            let materialize = of.materialize(dir, &plan, base.join("pkg-cache"), prefix);
            materialize_layer(&materialize, base).await?.err()
        };
        environments.push(EnvironmentLayer {
            environment: of.name().to_string(),
            complete_because,
        });
    }
    Ok(LayerSummary { environments })
}
