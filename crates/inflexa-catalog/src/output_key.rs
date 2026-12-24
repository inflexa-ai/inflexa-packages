//! The key of a build output: a hash of each input that can change the output.
//!
//! A dry run keeps its outputs under this key for the next dry run (`build.sh --kept-outputs`).
//! An output is kept only when its archive gives the same key as the render before the build. Code
//! of the package can write the archive, thus the archive alone does not select the key.

use std::path::{Path, PathBuf};

use inflexa_pkg::rendered::parse_rendered;
use walkdir::WalkDir;

use crate::dag_common::{is_valid_platform, sha256_bytes, sha256_file};
use crate::{CatalogError, Result, read_file_bounded};

/// The render of one wave holds each package of each environment of its recipes.
pub(crate) const MAX_RENDERED_BYTES: usize = 512 * 1024 * 1024;

/// The inputs that are the same for each recipe of a build.
#[derive(Debug, Clone)]
pub struct BuildInputs<'a> {
    pub image: &'a str,
    pub target_platform: &'a str,
    pub noarch_build_platform: &'a str,
    /// The jobs of one build.
    pub jobs: usize,
    /// The scripts that set the container and the flags of rattler-build.
    pub build_scripts: &'a [PathBuf],
}

/// The `(package name, key)` of each output in `rendered`. The recipe of a package is the directory
/// `<recipes_dir>/<package name>`.
pub fn output_keys(
    rendered: &Path,
    recipes_dir: &Path,
    inputs: &BuildInputs<'_>,
) -> Result<Vec<(String, String)>> {
    if !inputs.image.contains("@sha256:") {
        return Err(CatalogError::Dag(format!(
            "an output key needs a builder image with a digest: {:?}",
            inputs.image
        )));
    }
    for platform in [inputs.target_platform, inputs.noarch_build_platform] {
        if !is_valid_platform(platform) {
            return Err(CatalogError::Dag(format!(
                "unsupported platform: {platform:?}"
            )));
        }
    }
    let text = read_file_bounded(rendered, MAX_RENDERED_BYTES)?;
    let outputs = parse_rendered(&text).map_err(|err| {
        CatalogError::Dag(format!("invalid render {}: {err}", rendered.display()))
    })?;

    let mut common = vec![
        format!("image {}", inputs.image),
        format!("target-platform {}", inputs.target_platform),
        format!("noarch-build-platform {}", inputs.noarch_build_platform),
        format!("jobs {}", inputs.jobs),
    ];
    for script in inputs.build_scripts {
        common.push(format!("build-script {}", sha256_file(script)?));
    }
    outputs
        .into_iter()
        .map(|output| {
            let name = output.recipe.package.name;
            let mut lines = common.clone();
            lines.extend(recipe_files(&recipes_dir.join(&name))?);
            let environments = output.finalized_dependencies;
            for (label, environment) in [("build", environments.build), ("host", environments.host)]
            {
                let mut packages = Vec::new();
                for package in environment.into_iter().flat_map(|env| env.resolved) {
                    let sha256 = package.sha256.ok_or_else(|| {
                        CatalogError::Dag(format!(
                            "{name}: the {label} package {} has no sha256",
                            package.name
                        ))
                    })?;
                    packages.push(format!("{label} {} {sha256}", package.name));
                }
                packages.sort();
                lines.extend(packages);
            }
            Ok((name, sha256_bytes(lines.join("\n").as_bytes())))
        })
        .collect()
}

fn recipe_files(recipe_dir: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in WalkDir::new(recipe_dir).sort_by_file_name() {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!("failed walking {}: {err}", recipe_dir.display()))
        })?;
        if entry.file_type().is_dir() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(recipe_dir)
            .unwrap_or(entry.path());
        files.push(format!(
            "recipe {:?} {}",
            relative.display().to_string(),
            sha256_file(entry.path())?
        ));
    }
    Ok(files)
}
