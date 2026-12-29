//! The published recipe of a package. conda-forge and bioconda keep the
//! recipe of each package in `info/recipe/` of its archive: the requirements
//! as the maintainer wrote them (`meta.yaml.template`), the build script, and
//! the patches. This module pins the archives, reads a recipe as data, and
//! tells which parts of it apply to our source.

pub(crate) mod patch;
mod template;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Component, Path};
use std::str::FromStr;

use inflexa_catalog::r_lock::{BIOCONDA, CONDA_FORGE, PublishedPin, published_channel_url};
use inflexa_pkg::bounded::Bounded;
use rattler_conda_types::Version;
use rattler_digest::{Sha256, compute_file_digest};
use serde::Deserialize;

use crate::error::{RecipeError, Result};
use crate::fetch::{
    Fetch, FetchError, FetchResult, MAX_DOCUMENT_BYTES, from_io, map_fetch_error, read_bounded, url,
};
use crate::resolve::Package;
use crate::sysreqs::Mapped;
use patch::SourceTree;
use template::Declared;

/// A published archive. The largest of the compiled closure, `r-duckdb`, is
/// 20 MiB (2026-12-21).
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
/// The expanded `info` part of an archive.
const MAX_INFO_BYTES: usize = 256 * 1024 * 1024;
/// The files of `info/recipe/`. The largest set of the compiled closure,
/// `r-nanonext`, is 49 KiB (2026-12-21).
const MAX_RECIPE_BYTES: usize = 1024 * 1024;
const TEMPLATE: &str = "meta.yaml.template";
pub const SCRIPT: &str = "build.sh";
/// The license text of the copied files, as conda-forge names it.
const LICENSE: &str = "recipe-scripts-license.txt";
/// `LICENSE` of https://github.com/bioconda/bioconda-recipes: its archives
/// ship no license of the recipe.
static BIOCONDA_LICENSE: &str = include_str!("published/bioconda-recipes-license.txt");

/// Whether `DESCRIPTION`, and not the published recipe, decides a requirement
/// with this name. A conda name has no case.
fn is_r_package(name: &str) -> bool {
    ["r-", "bioconductor-"].iter().any(|prefix| {
        name.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    })
}

/// The lowercase R name of the package `name` of `channel`.
fn r_name<'a>(channel: &str, name: &'a str) -> Option<&'a str> {
    match name.strip_prefix("r-") {
        None if channel == BIOCONDA => name.strip_prefix("bioconductor-"),
        r_name => r_name,
    }
}

/// The version, whether the channel is conda-forge, the build number, and the
/// timestamp: the largest one is the newest.
type Rank = (Version, bool, u64, Option<i64>);

/// The newest published archive of each R package of `names` (lowercase R
/// names), by R name. conda-forge wins for the same version.
pub async fn newest(
    fetch: &dyn Fetch,
    names: &BTreeSet<String>,
) -> Result<BTreeMap<String, PublishedPin>> {
    let mut newest: BTreeMap<String, (Rank, PublishedPin)> = BTreeMap::new();
    for channel in [CONDA_FORGE, BIOCONDA] {
        let prefixes: &[&str] = if channel == BIOCONDA {
            &["r-", "bioconductor-"]
        } else {
            &["r-"]
        };
        let conda_names = names
            .iter()
            .flat_map(|name| prefixes.iter().map(move |prefix| format!("{prefix}{name}")))
            .collect();
        let records = fetch
            .published_records(channel, &conda_names)
            .await
            .map_err(|err| map_fetch_error(&published_channel_url(channel), err))?;
        for record in records {
            let package = &record.package_record;
            let (Some(r_name), Some(sha256)) = (
                r_name(channel, package.name.as_normalized()),
                package.sha256,
            ) else {
                continue;
            };
            let pin = PublishedPin {
                url: record.url.to_string(),
                sha256: hex::encode(sha256),
            };
            // Each compiled package of the closure has a `.conda` archive on
            // both channels, thus the `.tar.bz2` records stay out.
            if pin.parts().is_none() {
                continue;
            }
            let key = (
                package.version.version().clone(),
                channel == CONDA_FORGE,
                package.build_number,
                package.timestamp.map(|time| time.timestamp_millis()),
            );
            if newest.get(r_name).is_none_or(|(best, _)| *best < key) {
                newest.insert(r_name.to_string(), (key, pin));
            }
        }
    }
    Ok(newest
        .into_iter()
        .map(|(name, (_, pin))| (name, pin))
        .collect())
}

/// A published archive that `read` can use, or the reason why not.
pub enum Published {
    Usable(Box<PublishedRecipe>),
    Unusable(String),
    /// The archive is the one of the pin, but its recipe is not one that we can read. A catalog
    /// must correct it, and a user cannot.
    Refused(RecipeError),
}

/// The recipe of one published archive.
pub struct PublishedRecipe {
    conda_name: String,
    version: Version,
    bioconda: bool,
    declared: Declared,
    files: BTreeMap<String, Vec<u8>>,
}

/// What our recipe takes from a published recipe.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Taken {
    /// The packages that are not R packages, by section.
    pub system: Mapped,
    pub rpaths: Vec<String>,
    /// `None` when the script names another source tree than ours.
    pub copied: Option<Copied>,
    /// What the report tells about the parts that do not apply.
    pub notes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    /// The patches that apply to our source, in order.
    pub patches: Vec<String>,
    /// The files of the recipe directory, by relative path.
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Copied {
    /// The patches, and the files of the recipe directory that the script names. A package with
    /// such a file can fail because the file is for another version.
    pub fn changes(&self) -> Vec<String> {
        let script = self
            .files
            .get(SCRIPT)
            .map(|text| String::from_utf8_lossy(text));
        let script = script.unwrap_or_default();
        let named = below_recipe_dir(&script);
        let is_named = |path: &str| path != SCRIPT && named.iter().any(|of| has_path(of, path));
        let is_change = |path: &&String| self.patches.contains(path) || is_named(path);
        self.files.keys().filter(is_change).cloned().collect()
    }
}

/// Each path of `script` below `RECIPE_DIR`. A path with another variable is not known.
fn below_recipe_dir(script: &str) -> Vec<String> {
    let paths = script.split("RECIPE_DIR").skip(1).filter_map(|rest| {
        let rest = rest
            .trim_start_matches(['}', '"', '\''])
            .strip_prefix('/')?;
        let ends = |of: char| of.is_whitespace() || ";|&()<>".contains(of);
        let path = rest.split(ends).next().unwrap_or(rest);
        let path = path.replace(['"', '\''], "");
        (!path.contains('$')).then(|| path.trim_start_matches("./").to_string())
    });
    paths.collect()
}

/// Whether `named` is `path`, a folder above it, or a pattern for one of the two.
fn has_path(named: &str, path: &str) -> bool {
    if let Some((start, _)) = named.split_once(['*', '?', '[']) {
        return path.starts_with(start);
    }
    let folder = named.trim_end_matches(['/', '.']);
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Download the archive of `pin` to `path` and read its recipe. No part of
/// the archive is read before its sha256 agrees.
pub async fn fetch_recipe(
    fetch: &dyn Fetch,
    pin: &PublishedPin,
    conda_name: &str,
    path: &Path,
) -> Result<Published> {
    fetch
        .download(&url(pin.url.clone()), MAX_ARCHIVE_BYTES, path)
        .await
        .map_err(|err| map_fetch_error(&pin.url, err))?;
    let refuse =
        |detail: String| RecipeError::source(format!("{conda_name}: {}: {detail}", pin.url));
    let sha256 = compute_file_digest::<Sha256>(path)
        .map(hex::encode)
        .map_err(|err| RecipeError::io(path.display(), err))?;
    if sha256 != pin.sha256 {
        return Err(refuse(format!(
            "the archive has the sha256 {sha256}, and its pin says {}",
            pin.sha256
        )));
    }
    let (channel, file) = pin
        .parts()
        .ok_or_else(|| refuse("not a pin of a published archive".to_string()))?;
    let (index, files) = match read_archive(path) {
        Ok(read) => read,
        Err(err) => return Ok(Published::Refused(refuse(err.to_string()))),
    };
    let Some(r_name) =
        r_name(channel, &index.name).filter(|name| Some(*name) == conda_name.strip_prefix("r-"))
    else {
        return Err(refuse(format!(
            "the archive holds the package {}",
            index.name
        )));
    };
    let recipe = read_recipe(
        conda_name,
        r_name,
        channel,
        file,
        index.version,
        files,
        &refuse,
    );
    Ok(recipe.unwrap_or_else(Published::Refused))
}

/// The recipe in the files of the archive `file` of `channel`.
fn read_recipe(
    conda_name: &str,
    r_name: &str,
    channel: &str,
    file: &str,
    version: Version,
    files: BTreeMap<String, Vec<u8>>,
    refuse: &impl Fn(String) -> RecipeError,
) -> Result<Published> {
    let Some(template) = files.get(TEMPLATE) else {
        return Ok(Published::Unusable(format!(
            "{file} has no info/recipe/{TEMPLATE}"
        )));
    };
    let text = |bytes: &[u8]| {
        String::from_utf8(bytes.to_vec()).map_err(|err| refuse(format!("not UTF-8: {err}")))
    };
    let template = text(template)?;
    if template.lines().any(|line| line.starts_with("outputs:")) {
        return Ok(Published::Unusable(format!("{file} has outputs")));
    }
    let config = match files.get("conda_build_config.yaml") {
        Some(config) => text(config)?,
        None => String::new(),
    };
    let declared = template::declared(&template, &config, r_name).map_err(refuse)?;
    if declared.builds_r_archive && !files.contains_key(SCRIPT) {
        return Ok(Published::Unusable(format!("{file} has no {SCRIPT}")));
    }
    Ok(Published::Usable(Box::new(PublishedRecipe {
        conda_name: conda_name.to_string(),
        version,
        bioconda: channel == BIOCONDA,
        declared,
        files,
    })))
}

/// The part of an `info/index.json` that `fetch_recipe` reads.
#[derive(Deserialize)]
struct Index {
    name: String,
    version: Version,
}

/// The identity of an archive, and the files of its `info/recipe/`.
fn read_archive(path: &Path) -> FetchResult<(Index, BTreeMap<String, Vec<u8>>)> {
    let file = File::open(path).map_err(from_io)?;
    let info = rattler_package_streaming::seek::stream_conda_info(BufReader::new(file))
        .map_err(|err| FetchError::Api(err.to_string()))?;
    let mut archive = tar::Archive::new(Bounded::new(info.into_inner(), MAX_INFO_BYTES));
    let mut index = None;
    let mut files = BTreeMap::new();
    let mut left = MAX_RECIPE_BYTES;
    for entry in archive.entries().map_err(from_io)? {
        let mut entry = entry.map_err(from_io)?;
        let path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if path == "info/index.json" {
            let bytes = read_bounded(&mut entry, MAX_DOCUMENT_BYTES)?;
            index = Some(
                serde_json::from_slice(&bytes)
                    .map_err(|err| FetchError::Api(format!("{path}: {err}")))?,
            );
            continue;
        }
        let kind = entry.header().entry_type();
        let Some(relative) = path.strip_prefix("info/recipe/") else {
            continue;
        };
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() || !is_inside(Path::new(relative)) {
            return Err(FetchError::Invalid {
                path,
                detail: "not a regular file of the recipe directory".to_string(),
            });
        }
        let bytes = read_bounded(&mut entry, left)?;
        left -= bytes.len();
        files.insert(relative.to_string(), bytes);
    }
    let index = index.ok_or_else(|| FetchError::Api("no info/index.json".to_string()))?;
    Ok((index, files))
}

/// A relative path that does not leave its root.
fn is_inside(path: &Path) -> bool {
    path.file_name().is_some()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// Whether a file goes into our recipe directory. The build tools read YAML
/// files there with no request of the recipe, such as a nested `recipe.yaml`
/// or the variants in `variants.yaml`, and conda runs the link scripts at the
/// user.
fn is_copied(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    !(name.starts_with("meta.yaml")
        || name.ends_with(".yaml")
        || name.ends_with(".yml")
        || name.ends_with("-link.sh")
        || name.ends_with("-unlink.sh")
        || name == "bld.bat")
}

impl PublishedRecipe {
    /// The parts that apply to our `package`. `source` is our R source
    /// archive, and `None` when our source is a git tree.
    pub fn take(self, package: &Package, source: Option<&Path>) -> Result<Taken> {
        let refuse = |detail: String| RecipeError::source(format!("{}: {detail}", self.conda_name));
        let Declared {
            system,
            rpaths,
            patches,
            builds_r_archive,
            mut notes,
        } = self.declared;
        let Some(source) = source.filter(|_| builds_r_archive) else {
            notes.push(
                "only the requirements of the published recipe apply: its source or ours is not the R source archive, or it has a build.script"
                    .to_string(),
            );
            return Ok(Taken {
                system,
                rpaths,
                copied: None,
                notes,
            });
        };
        let mut files = self.files;
        let mut kept = Vec::new();
        if !patches.is_empty() {
            let mut tree = SourceTree::unpack(source, &package.name).map_err(refuse)?;
            for path in patches {
                let patch = files
                    .get(&path)
                    .filter(|_| is_copied(&path))
                    .ok_or_else(|| {
                        refuse(format!("the published recipe has no patch file {path}"))
                    })?;
                let Err(detail) = tree.apply(patch) else {
                    kept.push(path);
                    continue;
                };
                let (published, ours) = (&self.version, &package.version);
                if Version::from_str(ours).is_ok_and(|ours| ours == *published) {
                    return Err(refuse(format!(
                        "the patch {path} of the published recipe does not apply to the same version {ours}: {detail}"
                    )));
                }
                files.remove(&path);
                notes.push(format!(
                    "the patch {path} of the published version {published} does not apply to {ours}, thus it is left out: {detail}"
                ));
            }
        }
        files.retain(|path, _| is_copied(path));
        if self.bioconda {
            files
                .entry(LICENSE.to_string())
                .or_insert_with(|| BIOCONDA_LICENSE.as_bytes().to_vec());
        } else if !files.contains_key(LICENSE) {
            return Err(refuse(format!("the published recipe has no {LICENSE}")));
        }
        Ok(Taken {
            system,
            rpaths,
            copied: Some(Copied {
                patches: kept,
                files,
            }),
            notes,
        })
    }
}
