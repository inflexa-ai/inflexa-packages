//! The packages of our channel in `pixi.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::dag_plan::load_recipes;
use crate::r_lock::{RLock, conda_name, conda_version};
use crate::{CatalogError, Result, read_file_bounded};

const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

/// The rows below this line are generated, the text above it belongs to a person.
const FIRST_LINE: &str = "# The packages of our channel. `inflexa-catalog channel-packages` writes each line from here to the end.";

/// Write the feature `inflexa` at the end of `manifest`: each package of `r_lock` and of `recipes_dir`
/// from `channel`. The result is the number of the packages.
pub fn write_channel_packages(
    manifest: &Path,
    r_lock: &Path,
    recipes_dir: &Path,
    channel: &str,
) -> Result<usize> {
    let old = read_file_bounded(manifest, MAX_MANIFEST_BYTES)?;
    let own_text = old.split_once(FIRST_LINE).map_or(&*old, |(own, _)| own);

    let recipes = load_recipes(recipes_dir)?;
    let mut versions = BTreeMap::new();
    let mut constraints: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for recipe in recipes.values() {
        versions.insert(recipe.name.clone(), recipe.version.clone());
        for constraint in &recipe.run_constraints {
            let (name, bounds) = constraint.split_once(' ').unwrap_or((constraint, ""));
            let all = constraints.entry(name.to_string()).or_default();
            all.extend(bounds.split(',').filter(|b| !b.is_empty()).map(Into::into));
        }
    }
    for row in RLock::read(r_lock)?.packages {
        versions.insert(conda_name(&row.name), conda_version(&row.version));
    }

    let mut text = format!(
        "{}\n\n{FIRST_LINE}\n[feature.inflexa]\nchannels = [\"{channel}\", \"conda-forge\"]\n\n[feature.inflexa.dependencies]\n",
        own_text.trim_end()
    );
    // conda-forge has some of the names too, and it must not hide an absent package.
    for (name, version) in &versions {
        text.push_str(&format!(
            "\"{name}\" = {{ version = \"=={version}\", channel = \"{channel}\" }}\n"
        ));
    }
    text.push_str(
        "\n# The Python requirements that the packages above do not have as conda packages.\n[feature.inflexa.pypi-dependencies]\n",
    );
    for (name, bounds) in &constraints {
        let bounds: Vec<&str> = bounds.iter().map(String::as_str).collect();
        let bounds = if bounds.is_empty() {
            "*".to_string()
        } else {
            bounds.join(",")
        };
        text.push_str(&format!("\"{name}\" = \"{bounds}\"\n"));
    }
    text.push_str(&format!(
        "\n# Without these names, pixi takes the same packages from PyPI too.\n[workspace.conda-pypi-map.\"{channel}\"]\nmapping-mode = \"replace\"\n\n[workspace.conda-pypi-map.\"{channel}\".mapping]\n"
    ));
    for name in recipes.keys() {
        text.push_str(&format!("\"{name}\" = \"{}\"\n", name.replace('_', "-")));
    }

    fs::write(manifest, text).map_err(|source| CatalogError::Io {
        path: manifest.display().to_string(),
        source,
    })?;
    Ok(versions.len())
}
