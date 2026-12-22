use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use inflexa_pkg::config::parse_supported_platform;
use inflexa_pkg::error::create_dir_all_with_mode;
use inflexa_pkg::lockfile::{read_lockfile, require_env_records};
use rattler_lock::{LockFile, UrlOrPath};
use serde::Deserialize;

use crate::dag_common::set_mode_0644;
use crate::{CatalogError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

pub const R2_CHANNEL_URL: &str = "https://packages.inflexa.dev";

const CONDA_HOST: &str = "conda.anaconda.org";
const CONDA_FORGE_PREFIX: &str = "/conda-forge/";
const BIOCONDA_PREFIX: &str = "/bioconda/";
const R2_HOST: &str = "packages.inflexa.dev";
const PYPI_HOST: &str = "files.pythonhosted.org";

/// The environment of `pixi.lock` that the runtime image installs at `/opt/env`.
pub const RUNTIME_ENV: &str = "default";

#[derive(Deserialize)]
struct RawLockFile {
    #[serde(default)]
    environments: BTreeMap<String, RawEnvironment>,
    #[serde(default)]
    packages: Vec<RawPackageEntry>,
}

#[derive(Deserialize)]
struct RawEnvironment {
    #[serde(default)]
    packages: BTreeMap<String, Vec<RawPackageEntry>>,
}

#[derive(Deserialize)]
struct RawPackageEntry {
    conda: Option<String>,
    pypi: Option<String>,
}

pub fn verify_lock_file(path: &Path) -> Result<()> {
    let lock_yaml = read_file_bounded(path, MAX_LOCK_BYTES)?;
    verify_lock_str(&lock_yaml)
}

pub fn verify_lock_str(lock_yaml: &str) -> Result<()> {
    let lock = LockFile::from_str_with_base_directory(lock_yaml, None)
        .map_err(|err| CatalogError::Lock(err.to_string()))?;
    // Parse original YAML URL strings BEFORE `url::Url` normalizes away `:443`, `..`, or `.` (CF14).
    let raw_lock: RawLockFile =
        yaml_serde::from_str(lock_yaml).map_err(|err| CatalogError::Lock(err.to_string()))?;

    let mut errors = BTreeSet::new();
    for required in ["default", "tools"] {
        if lock.environment(required).is_none() {
            errors.insert(format!(
                "pixi.lock is missing required environment `{required}`"
            ));
        }
    }

    for (env_name, env) in &raw_lock.environments {
        let allow_bioconda = env_name == "tools";
        let allow_r2 = env_name == "default";
        for (platform, entries) in &env.packages {
            for entry in entries {
                if let Some(raw_conda) = &entry.conda
                    && !is_allowed_raw_conda_url(raw_conda, allow_bioconda, allow_r2)
                {
                    errors.insert(format!(
                        "environment `{env_name}` ({platform}) has disallowed conda URL {raw_conda:?}"
                    ));
                }
                if let Some(raw_pypi) = &entry.pypi
                    && !is_allowed_raw_pypi_url(raw_pypi)
                {
                    errors.insert(format!(
                        "environment `{env_name}` ({platform}) has disallowed PyPI URL {raw_pypi:?}"
                    ));
                }
            }
        }
    }

    for entry in &raw_lock.packages {
        if let Some(raw_conda) = &entry.conda
            && !is_allowed_raw_conda_url(raw_conda, true, true)
        {
            errors.insert(format!(
                "packages section has disallowed conda URL {raw_conda:?}"
            ));
        }
        if let Some(raw_pypi) = &entry.pypi
            && !is_allowed_raw_pypi_url(raw_pypi)
        {
            errors.insert(format!(
                "packages section has disallowed PyPI URL {raw_pypi:?}"
            ));
        }
    }

    for (env_name, env) in lock.environments() {
        let allow_bioconda = env_name == "tools";
        let allow_r2 = env_name == "default";

        for (platform, packages) in env.conda_packages_by_platform() {
            for conda in packages {
                let name = conda.name().as_normalized();
                if allow_bioconda && is_forbidden_tools_r_package(name) {
                    errors.insert(format!(
                        "environment `tools` ({}) must not contain R package {name:?}",
                        platform.name()
                    ));
                }

                if !is_allowed_conda_location(conda.location(), allow_bioconda, allow_r2) {
                    errors.insert(format!(
                        "environment `{env_name}` ({}) has disallowed conda URL {:?}",
                        platform.name(),
                        conda.location().as_str()
                    ));
                }
            }
        }

        for (platform, packages) in env.pypi_packages_by_platform() {
            for pypi in packages {
                let location = pypi.location().inner();
                if !is_allowed_pypi_location(location) {
                    errors.insert(format!(
                        "environment `{env_name}` ({}) has disallowed PyPI URL {:?}",
                        platform.name(),
                        location.as_str()
                    ));
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(CatalogError::Validation(errors.into_iter().collect()))
    }
}

/// One conda-forge package of the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePackage {
    pub name: String,
    pub version: String,
    pub build: String,
}

/// Write a channel that holds only the conda-forge records of the runtime environment of `lock_path`.
/// Ahead of conda-forge with strict priority, it makes the lock the only source of each package
/// name that the runtime holds. The channel holds no archive: `info.base_url` (CEP 15) points at
/// conda-forge, and each record has the sha256 of the lock.
///
/// The records of our own channel are left out, because a build can replace them.
pub fn write_lock_channel(
    lock_path: &Path,
    platform: &str,
    out_dir: &Path,
) -> Result<Vec<RuntimePackage>> {
    let subdir = parse_supported_platform(platform)
        .map_err(|err| CatalogError::Lock(format!("unsupported platform: {err}")))?;
    let lock = read_lockfile(lock_path)?;
    let mut subdirs = BTreeMap::from([
        ("noarch", serde_json::Map::new()),
        (platform, serde_json::Map::new()),
    ]);
    let mut runtime = Vec::new();
    for record in require_env_records(&lock, RUNTIME_ENV, subdir)?.conda {
        let url = record.url.as_str();
        if url.starts_with(&format!("{R2_CHANNEL_URL}/")) {
            continue;
        }
        let package = &record.package_record;
        let entry = url
            .strip_prefix(&format!("https://{CONDA_HOST}{CONDA_FORGE_PREFIX}"))
            .and_then(|rel| rel.split_once('/'))
            .and_then(|(subdir, file)| Some((subdirs.get_mut(subdir)?, file)))
            .filter(|_| package.sha256.is_some());
        let Some((records, file)) = entry else {
            return Err(CatalogError::Lock(format!(
                "environment `{RUNTIME_ENV}` has a record that is not a conda-forge archive of {platform} with a sha256: {url}"
            )));
        };
        let value = serde_json::to_value(package)
            .map_err(|err| CatalogError::Lock(format!("cannot serialize {url}: {err}")))?;
        records.insert(file.to_string(), value);
        runtime.push(RuntimePackage {
            name: package.name.as_normalized().to_string(),
            version: package.version.to_string(),
            build: package.build.to_string(),
        });
    }

    for (subdir, records) in subdirs {
        let base_url = format!("https://{CONDA_HOST}{CONDA_FORGE_PREFIX}{subdir}/");
        write_repodata(out_dir, subdir, Some(&base_url), records)?;
    }
    Ok(runtime)
}

/// Write `<channel_dir>/<subdir>/repodata.json` with `records`, keyed by archive file name.
pub fn write_repodata(
    channel_dir: &Path,
    subdir: &str,
    base_url: Option<&str>,
    records: serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    let mut info = serde_json::json!({ "subdir": subdir });
    if let Some(base_url) = base_url {
        info["base_url"] = base_url.into();
    }
    let (conda, tar_bz2): (serde_json::Map<_, _>, serde_json::Map<_, _>) = records
        .into_iter()
        .partition(|(file, _)| file.ends_with(".conda"));
    let doc = serde_json::json!({
        "info": info,
        "packages": tar_bz2,
        "packages.conda": conda,
        "repodata_version": 2,
    });
    let dir = channel_dir.join(subdir);
    create_dir_all_with_mode(&dir, 0o755)?;
    let path = dir.join("repodata.json");
    fs::write(&path, doc.to_string()).map_err(|source| CatalogError::Io {
        path: path.display().to_string(),
        source,
    })?;
    set_mode_0644(&path)
}

fn has_raw_path_smuggling(path: &str) -> bool {
    if path.is_empty()
        || path.contains('\\')
        || path.contains('%')
        || path.contains('?')
        || path.contains('#')
        || path
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return true;
    }
    path.split('/').any(|seg| matches!(seg, "" | "." | ".."))
}

fn is_allowed_raw_conda_url(raw: &str, allow_bioconda: bool, allow_r2: bool) -> bool {
    if let Some(rest) = raw.strip_prefix("https://conda.anaconda.org/") {
        if has_raw_path_smuggling(rest) {
            return false;
        }
        return rest.starts_with("conda-forge/")
            || (allow_bioconda && rest.starts_with("bioconda/"));
    }
    if allow_r2 && let Some(rest) = raw.strip_prefix("https://packages.inflexa.dev/") {
        if has_raw_path_smuggling(rest) {
            return false;
        }
        let segments: Vec<&str> = rest.split('/').collect();
        if segments.len() != 2 {
            return false;
        }
        if !matches!(segments[0], "noarch" | "linux-64" | "linux-aarch64") {
            return false;
        }
        let filename = segments[1];
        return filename.ends_with(".conda")
            && filename.len() > ".conda".len()
            && !filename.starts_with('.')
            && !filename.contains("..")
            && filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'));
    }
    false
}

fn is_allowed_raw_pypi_url(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("https://files.pythonhosted.org/") else {
        return false;
    };
    !has_raw_path_smuggling(rest)
}

fn is_forbidden_tools_r_package(name: &str) -> bool {
    name == "r"
        || name.starts_with("r-")
        || name.starts_with("_r-")
        || name.starts_with("bioconductor-")
}

fn is_allowed_conda_location(location: &UrlOrPath, allow_bioconda: bool, allow_r2: bool) -> bool {
    let UrlOrPath::Url(url) = location else {
        return false;
    };
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    if url.host_str() == Some(CONDA_HOST) {
        let path = url.path();
        return path.starts_with(CONDA_FORGE_PREFIX)
            || (allow_bioconda && path.starts_with(BIOCONDA_PREFIX));
    }
    if allow_r2 && url.host_str() == Some(R2_HOST) {
        return is_allowed_raw_conda_url(url.as_str(), false, true);
    }
    false
}

fn is_allowed_pypi_location(location: &UrlOrPath) -> bool {
    let UrlOrPath::Url(url) = location else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str() == Some(PYPI_HOST)
        && url.path().starts_with('/')
}
