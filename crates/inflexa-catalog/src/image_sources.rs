//! The upstream archives of the conda packages in an image, from the recipe in each package.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use futures_util::{StreamExt, TryStreamExt, stream};
use serde::Deserialize;

use crate::cache_prep::fetch_verified_archive;
use crate::dag_common::{build_http_client, set_mode_0644, url_filename};
use crate::dag_plan::MAX_RECIPE_BYTES;
use crate::r_sources::is_valid_sha256;
use crate::sources::{DOWNLOAD_TIMEOUT_SECS, SOURCE_WORKERS, io_error};
use crate::{CatalogError, Result, read_file_bounded};

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(item) => vec![item],
            Self::Many(items) => items,
        }
    }
}

#[derive(Deserialize)]
struct Source {
    url: Option<OneOrMany<String>>,
    sha256: Option<String>,
}

/// `meta.yaml` of `conda-build` has `source`. `rendered_recipe.yaml` of `rattler-build` has the two
/// other fields, and the second one is for a package that comes from a staging cache.
#[derive(Deserialize)]
struct Recipe {
    source: Option<OneOrMany<Source>>,
    finalized_sources: Option<Vec<Source>>,
    finalized_cache_sources: Option<Vec<Source>>,
}

struct Archive {
    file: String,
    urls: Vec<String>,
}

fn read_recipe(recipe_dir: &Path) -> Result<Vec<Source>> {
    let rendered = recipe_dir.join("rendered_recipe.yaml");
    let path = if rendered.exists() {
        rendered
    } else {
        recipe_dir.join("meta.yaml")
    };
    let refuse = |why: String| CatalogError::Dag(format!("{}: {why}", path.display()));
    let text = read_file_bounded(&path, MAX_RECIPE_BYTES)?;
    let recipe: Recipe =
        yaml_serde::from_str(&text).map_err(|err| refuse(format!("invalid recipe: {err}")))?;
    let mut sources = recipe.source.map_or_else(Vec::new, OneOrMany::into_vec);
    sources.extend(recipe.finalized_sources.into_iter().flatten());
    sources.extend(recipe.finalized_cache_sources.into_iter().flatten());
    if sources.is_empty() {
        return Err(refuse("the recipe names no source".to_string()));
    }
    Ok(sources)
}

/// An archive that no recipe names as a source of its own.
struct Pin {
    sha256: String,
    file: String,
    url: String,
    source_names: Vec<String>,
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Read the lines `<sha256>  <url>  <source names>`.
fn read_pins(path: &Path) -> Result<Vec<Pin>> {
    read_file_bounded(path, MAX_RECIPE_BYTES)?
        .lines()
        .map(|line| match *line.split_whitespace().collect::<Vec<_>>() {
            [sha256, url, ref names @ ..]
                if is_valid_sha256(sha256) && is_http(url) && !names.is_empty() =>
            {
                Ok(Pin {
                    sha256: sha256.to_string(),
                    file: url_filename(url)?,
                    url: url.to_string(),
                    source_names: names.iter().map(ToString::to_string).collect(),
                })
            }
            _ => Err(CatalogError::Dag(format!(
                "{}: not a line `<sha256>  <url>  <source names>`: {line:?}",
                path.display()
            ))),
        })
        .collect()
}

/// Many packages name the same archive. It gets the smallest of its file names, thus the order of
/// the packages changes nothing.
fn add_archive(
    archives: &mut BTreeMap<String, Archive>,
    sha256: &str,
    file: &str,
    urls: &[String],
) {
    let archive = archives
        .entry(sha256.to_string())
        .or_insert_with(|| Archive {
            file: file.to_string(),
            urls: Vec::new(),
        });
    if file < archive.file.as_str() {
        archive.file = file.to_string();
    }
    for url in urls {
        if !archive.urls.contains(url) {
            archive.urls.push(url.clone());
        }
    }
}

/// Write `<sha256>-<file name>` into the new directory `out_dir` for each source archive that a
/// recipe of `recipes_dirs` names (`<recipes dir>/<package>/`), and for each line of `pins`. The
/// source name of a pin is the file name of a source in a recipe. For a binary RPM it is the name
/// without `.<arch>.rpm`, and the pin is the source RPM that takes its place.
pub async fn fetch_recipe_sources(
    recipes_dirs: &[PathBuf],
    pins: &Path,
    out_dir: &Path,
) -> Result<usize> {
    let pins = read_pins(pins)?;
    let mut archives: BTreeMap<String, Archive> = BTreeMap::new();
    let mut source_names: BTreeSet<String> = BTreeSet::new();
    for recipes_dir in recipes_dirs {
        for entry in fs::read_dir(recipes_dir).map_err(io_error(recipes_dir))? {
            let recipe_dir = entry.map_err(io_error(recipes_dir))?.path();
            for source in read_recipe(&recipe_dir)? {
                let refuse =
                    |why: String| CatalogError::Dag(format!("{}: {why}", recipe_dir.display()));
                let urls = source.url.map_or_else(Vec::new, OneOrMany::into_vec);
                let (Some(first), Some(sha256)) = (urls.first(), source.sha256) else {
                    return Err(refuse("a source has no URL or no sha256".to_string()));
                };
                if let Some(url) = urls.iter().find(|url| !is_http(url)) {
                    return Err(refuse(format!("the source {url} is not at a http URL")));
                }
                let file = url_filename(first)?;
                let binary_rpm = file
                    .strip_suffix(".rpm")
                    .and_then(|stem| stem.rsplit_once('.'))
                    .filter(|(_, arch)| *arch != "src")
                    .map(|(name, _)| name.to_string());
                let name = binary_rpm.as_ref().unwrap_or(&file);
                let mut pinned = pins
                    .iter()
                    .filter(|pin| pin.source_names.contains(name))
                    .peekable();
                if binary_rpm.is_none() {
                    add_archive(&mut archives, &sha256, &file, &urls);
                } else if pinned.peek().is_none() {
                    return Err(refuse(format!("no source RPM is pinned for {file}")));
                }
                for pin in pinned {
                    if binary_rpm.is_some() && !pin.file.ends_with(".src.rpm") {
                        return Err(refuse(format!("{} is not a source RPM", pin.file)));
                    }
                    let urls = std::slice::from_ref(&pin.url);
                    add_archive(&mut archives, &pin.sha256, &pin.file, urls);
                }
                source_names.insert(name.clone());
            }
        }
    }
    let unused = pins
        .iter()
        .flat_map(|pin| &pin.source_names)
        .find(|name| !source_names.contains(*name));
    if let Some(name) = unused {
        return Err(CatalogError::Dag(format!(
            "a pin is stale: no recipe has the source {name}"
        )));
    }

    fs::create_dir(out_dir).map_err(io_error(out_dir))?;
    let client = build_http_client(DOWNLOAD_TIMEOUT_SECS)?;
    let count = archives.len();
    stream::iter(archives)
        .map(|(sha256, Archive { file, urls })| {
            let client = client.clone();
            async move {
                let archive =
                    fetch_verified_archive(&client, &urls, &sha256, out_dir, "", out_dir, &[])
                        .await
                        .map_err(|err| CatalogError::Dag(format!("{file}: {err}")))?;
                let dest = out_dir.join(format!("{sha256}-{file}"));
                fs::rename(&archive, &dest).map_err(io_error(&dest))?;
                set_mode_0644(&dest)
            }
        })
        .buffer_unordered(SOURCE_WORKERS)
        .try_collect::<()>()
        .await?;
    Ok(count)
}
