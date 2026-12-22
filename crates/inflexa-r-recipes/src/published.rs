//! The published recipe of a package. conda-forge and bioconda keep the
//! recipe of each package in `info/recipe/` of its archive: the requirements
//! as the maintainer wrote them (`meta.yaml.template`), the build script, and
//! the patches. This module pins the archives, reads a recipe as data, and
//! tells which parts of it apply to our source.

mod patch;
mod template;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::{Component, Path};
use std::str::FromStr;

use inflexa_pkg::bounded::Bounded;
use rattler_conda_types::Version;
use rattler_digest::{Sha256, compute_file_digest};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::error::{RecipeError, Result};
use crate::fetch::{
    Fetch, FetchError, FetchResult, MAX_DOCUMENT_BYTES, from_io, map_fetch_error, read_bounded, url,
};
use crate::resolve::Package;
use crate::sysreqs::Mapped;
use patch::SourceTree;
use template::Declared;

const HOST: &str = "https://conda.anaconda.org";
const CONDA_FORGE: &str = "conda-forge";
const BIOCONDA: &str = "bioconda";
const SUBDIRS: [&str; 2] = ["linux-64", "noarch"];

/// A published archive. The largest of the compiled closure, `r-duckdb`, is
/// 20 MiB (2026-12-21).
const MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
/// The expanded `info` part of an archive.
const MAX_INFO_BYTES: usize = 256 * 1024 * 1024;
/// The files of `info/recipe/`. The largest set of the compiled closure,
/// `r-nanonext`, is 49 KiB (2026-12-21).
const MAX_RECIPE_BYTES: usize = 1024 * 1024;
/// A `repodata.json.zst`, compressed and expanded. `conda-forge/linux-64` is
/// 63 MiB and 460 MiB (2026-12-21).
const MAX_INDEX_BYTES: usize = 256 * 1024 * 1024;
const MAX_EXPANDED_INDEX_BYTES: usize = 2 * 1024 * 1024 * 1024;

const TEMPLATE: &str = "meta.yaml.template";
pub const SCRIPT: &str = "build.sh";
/// The license text of the copied files, as conda-forge names it.
const LICENSE: &str = "recipe-scripts-license.txt";
/// `LICENSE` of https://github.com/bioconda/bioconda-recipes: its archives
/// ship no license of the recipe.
static BIOCONDA_LICENSE: &str = include_str!("published/bioconda-recipes-license.txt");

/// One archive of conda-forge or bioconda.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    url: String,
    sha256: String,
}

impl Pin {
    /// The channel, the subdir, and the file name of a valid pin.
    fn parts(&self) -> Option<(&str, &str, &str)> {
        let path = self.url.strip_prefix(HOST)?.strip_prefix('/')?;
        let mut parts = path.split('/');
        let (channel, subdir, file) = (parts.next()?, parts.next()?, parts.next()?);
        let valid = parts.next().is_none()
            && [CONDA_FORGE, BIOCONDA].contains(&channel)
            && SUBDIRS.contains(&subdir)
            && file.ends_with(".conda")
            && file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+!".contains(&b))
            && inflexa_catalog::r_sources::is_valid_sha256(&self.sha256);
        valid.then_some((channel, subdir, file))
    }
}

/// `r-published.json`: the pin of each compiled package of the catalog, by
/// conda name. An empty row says that no usable recipe is published.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Pins(pub BTreeMap<String, Row>);

pub type Row = Option<Pin>;

impl Pins {
    pub fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).map_err(|err| RecipeError::io(path.display(), err))?;
        let invalid = |detail: String| RecipeError::Parse {
            file: path.display().to_string(),
            detail,
        };
        let pins: Self = serde_json::from_str(&text).map_err(|err| invalid(err.to_string()))?;
        for (name, pin) in &pins.0 {
            if pin.as_ref().is_some_and(|pin| pin.parts().is_none()) {
                return Err(invalid(format!(
                    "the row {name} is not a .conda archive of {CONDA_FORGE} or {BIOCONDA} at {HOST} with a sha256"
                )));
            }
        }
        Ok(pins)
    }
}

/// One line for each row, so that git merges the changes of different rows.
impl fmt::Display for Pins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{\n")?;
        for (i, (name, pin)) in self.0.iter().enumerate() {
            let comma = if i == 0 { "" } else { ",\n" };
            write!(f, "{comma}  \"{name}\": ")?;
            match pin {
                Some(Pin { url, sha256 }) => {
                    write!(f, "{{\"url\": \"{url}\", \"sha256\": \"{sha256}\"}}")?;
                }
                None => f.write_str("null")?,
            }
        }
        f.write_str("\n}\n")
    }
}

/// The records of the R packages of a `repodata.json`: the rest of
/// conda-forge does not stay in memory.
#[derive(Default)]
struct RRecords(Vec<(String, Record)>);

#[derive(Deserialize)]
struct Record {
    name: String,
    version: String,
    build_number: u64,
    #[serde(default)]
    timestamp: Option<u64>,
    sha256: String,
}

impl<'de> Deserialize<'de> for RRecords {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Files;
        impl<'de> Visitor<'de> for Files {
            type Value = RRecords;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the records of a repodata.json by file name")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<RRecords, A::Error> {
                let mut records = Vec::new();
                while let Some(file) = map.next_key::<String>()? {
                    if is_r_package(&file) {
                        records.push((file, map.next_value()?));
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(RRecords(records))
            }
        }
        deserializer.deserialize_map(Files)
    }
}

/// Each compiled package of the closure has a `.conda` archive on both
/// channels, thus the `.tar.bz2` records stay out.
#[derive(Deserialize)]
struct Repodata {
    #[serde(default, rename = "packages.conda")]
    archives: RRecords,
}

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
type Rank = (Version, bool, u64, Option<u64>);

/// The newest published archive of each R package of `names` (lowercase R
/// names), by R name. conda-forge wins for the same version.
pub async fn newest(fetch: &dyn Fetch, names: &BTreeSet<String>) -> Result<BTreeMap<String, Pin>> {
    let mut newest: BTreeMap<String, (Rank, Pin)> = BTreeMap::new();
    for channel in [CONDA_FORGE, BIOCONDA] {
        for subdir in SUBDIRS {
            let index = format!("{HOST}/{channel}/{subdir}/repodata.json.zst");
            let failed = |err| map_fetch_error(&index, err);
            let bytes = fetch
                .get(&url(index.clone()), MAX_INDEX_BYTES)
                .await
                .map_err(failed)?;
            let expanded =
                zstd::Decoder::new(bytes.as_slice()).map_err(|err| failed(from_io(err)))?;
            let reader = BufReader::new(Bounded::new(expanded, MAX_EXPANDED_INDEX_BYTES));
            let repodata: Repodata = serde_json::from_reader(reader)
                .map_err(|err| failed(FetchError::Api(err.to_string())))?;
            for (file, record) in repodata.archives.0 {
                let Some(r_name) = r_name(channel, &record.name) else {
                    continue;
                };
                let pin = Pin {
                    url: format!("{HOST}/{channel}/{subdir}/{file}"),
                    sha256: record.sha256,
                };
                let Ok(version) = Version::from_str(&record.version) else {
                    continue;
                };
                if !names.contains(r_name) || pin.parts().is_none() {
                    continue;
                }
                let key = (
                    version,
                    channel == CONDA_FORGE,
                    record.build_number,
                    record.timestamp,
                );
                if newest.get(r_name).is_none_or(|(best, _)| *best < key) {
                    newest.insert(r_name.to_string(), (key, pin));
                }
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

/// Download the archive of `pin` to `path` and read its recipe. No part of
/// the archive is read before its sha256 agrees.
pub async fn fetch_recipe(
    fetch: &dyn Fetch,
    pin: &Pin,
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
    let (channel, _, file) = pin
        .parts()
        .ok_or_else(|| refuse("not a pin of a published archive".to_string()))?;
    let (index, files) = read_archive(path).map_err(|err| refuse(err.to_string()))?;
    let Some(r_name) =
        r_name(channel, &index.name).filter(|name| Some(*name) == conda_name.strip_prefix("r-"))
    else {
        return Err(refuse(format!(
            "the archive holds the package {}",
            index.name
        )));
    };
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
        version: index.version,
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
