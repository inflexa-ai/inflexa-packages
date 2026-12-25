use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use inflexa_pkg::config::{DEFAULT_PYPI_INDEX, parse_supported_platform};
use inflexa_pkg::lockfile::{read_lockfile, require_env_records};
use inflexa_pkg::repodata::write_repodata;
use pep508_rs::ExtraName;
use rattler_conda_types::PackageRecord;
use rattler_lock::{LockFile, UrlOrPath};
use serde::Deserialize;
use uv_normalize::PackageName as PypiName;

use crate::repodata::validate_repodata_file;
use crate::{CatalogError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

pub use inflexa_pkg::config::INFLEXA_CHANNEL as R2_CHANNEL_URL;

const CONDA_HOST: &str = "conda.anaconda.org";
const CONDA_FORGE_PREFIX: &str = "/conda-forge/";
const BIOCONDA_PREFIX: &str = "/bioconda/";
const R2_HOST: &str = "packages.inflexa.dev";
const PYPI_PREFIX: &str = "https://files.pythonhosted.org/";
const TORCH_CPU_PREFIX: &str = "https://download-r2.pytorch.org/whl/cpu/";
const TORCH_CPU_INDEX: &str = "https://download.pytorch.org/whl/cpu";
const TORCH_CPU_WHEELS: [&str; 3] = ["torch-", "torchaudio-", "torchvision-"];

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
                    && !is_allowed_pypi_url(raw_pypi)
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
            && !is_allowed_pypi_url(raw_pypi)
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

        if let Some(found) = env.pypi_indexes()
            && !matches!(found.indexes.as_slice(), [only] if only.as_str() == DEFAULT_PYPI_INDEX)
        {
            // `solve` takes a package of an index in this list from the index of the user.
            errors.insert(format!(
                "environment `{env_name}` must have the one PyPI index {DEFAULT_PYPI_INDEX}"
            ));
        }

        for (platform, packages) in env.pypi_packages_by_platform() {
            for pypi in packages {
                let location = pypi.location().inner();
                if !is_allowed_pypi_url(location.as_str()) {
                    errors.insert(format!(
                        "environment `{env_name}` ({}) has disallowed PyPI URL {:?}",
                        platform.name(),
                        location.as_str()
                    ));
                }
                // `inflexa-pkg solve` gets the package of each user from the index of its record.
                let expected = if location.as_str().starts_with(TORCH_CPU_PREFIX) {
                    TORCH_CPU_INDEX
                } else {
                    DEFAULT_PYPI_INDEX
                };
                if let Some(index) = pypi.as_wheel().and_then(|wheel| wheel.index_url.as_ref())
                    && index.as_str() != expected
                {
                    errors.insert(format!(
                        "environment `{env_name}` ({}) takes `{}` from the disallowed index {:?}",
                        platform.name(),
                        pypi.name(),
                        index.as_str()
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

/// The TOML lines that give the packages of the channel `local_channel` their Python requirements in the
/// `pixi.toml` of the package gate, after its `[dependencies]`.
///
/// `default` takes many Python packages as wheels, and a conda package cannot depend on a wheel. Thus a
/// recipe names them in `run_constraints`. The result has each such wheel of the lock with its locked
/// version, and each package of the lock that these wheels need. It takes a requirement of an extra only
/// when another requirement asks for the extra: with all extras, `anndata` brings `torch`.
pub fn gate_requirements(lock_path: &Path, platform: &str, local_channel: &Path) -> Result<String> {
    let subdir = parse_supported_platform(platform)
        .map_err(|err| CatalogError::Lock(format!("unsupported platform: {err}")))?;
    let mut built = BTreeSet::new();
    let mut pending = Vec::new();
    for record in channel_records(local_channel, platform)? {
        built.extend(pypi_name(record.name.as_normalized()));
        pending.extend(
            record
                .constrains
                .iter()
                .filter_map(|spec| pypi_name(spec.split_whitespace().next()?)),
        );
    }

    let records = require_env_records(&read_lockfile(lock_path)?, RUNTIME_ENV, subdir)?;
    let wheels: BTreeMap<PypiName, _> = records
        .pypi
        .iter()
        .filter(|package| package.location().inner().as_str().ends_with(".whl"))
        .filter_map(|package| Some((pypi_name(package.name().as_ref())?, package)))
        .collect();
    let mut conda = BTreeMap::new();
    for record in &records.conda {
        let package = &record.package_record;
        for purl in package.purls.iter().flatten() {
            conda.extend(pypi_name(purl.name()).map(|name| (name, package.name.as_normalized())));
        }
    }

    let mut pending: Vec<(PypiName, Vec<ExtraName>)> = pending
        .into_iter()
        .filter(|name| wheels.contains_key(name))
        .map(|name| (name, Vec::new()))
        .collect();
    let mut seen = BTreeSet::new();
    let mut dependencies = BTreeSet::new();
    let mut pypi_dependencies = BTreeSet::new();
    while let Some((name, extras)) = pending.pop() {
        if built.contains(&name) || !seen.insert((name.clone(), extras.clone())) {
            continue;
        }
        if let Some(package) = conda.get(&name) {
            dependencies.insert(format!("\"{package}\" = \"*\"\n"));
        } else if let Some(wheel) = wheels.get(&name) {
            let version = wheel.version().ok_or_else(|| {
                CatalogError::Lock(format!("the wheel of {name} has no version in the lock"))
            })?;
            let index = wheel.as_wheel().and_then(|wheel| wheel.index_url.as_ref());
            pypi_dependencies.insert(match index {
                Some(index) if index.as_str() != DEFAULT_PYPI_INDEX => {
                    format!("\"{name}\" = {{ version = \"=={version}\", index = \"{index}\" }}\n")
                }
                _ => format!("\"{name}\" = \"=={version}\"\n"),
            });
            pending.extend(
                wheel
                    .requires_dist()
                    .iter()
                    .filter(|requirement| requirement.marker.evaluate_extras(&extras))
                    .filter_map(|requirement| {
                        let name = pypi_name(requirement.name.as_ref())?;
                        Some((name, requirement.extras.clone()))
                    }),
            );
        }
    }
    let mut toml: String = dependencies.into_iter().collect();
    if !pypi_dependencies.is_empty() {
        toml.push_str("\n[pypi-dependencies]\n");
        toml.extend(pypi_dependencies);
        // `pixi lock` runs the build of a source archive to read its requirements.
        toml.push_str("\n[pypi-options]\nno-build = true\n");
    }
    Ok(toml)
}

/// The rows of `check-exceptions.toml` for the package gate, without the rows of each PyPI package of the
/// lock that a package of the channel `local_channel` replaces: such a row is for the files of the PyPI
/// package. Each other row of a package that we build stays, because `inflexa-pkg` refuses it.
pub fn gate_exceptions(
    exceptions: &Path,
    lock_path: &Path,
    platform: &str,
    local_channel: &Path,
) -> Result<String> {
    let subdir = parse_supported_platform(platform)
        .map_err(|err| CatalogError::Lock(format!("unsupported platform: {err}")))?;
    let records = require_env_records(&read_lockfile(lock_path)?, RUNTIME_ENV, subdir)?;
    let in_lock: BTreeSet<PypiName> = records
        .pypi
        .iter()
        .filter_map(|package| pypi_name(package.name().as_ref()))
        .collect();
    let replaced: BTreeSet<PypiName> = channel_records(local_channel, platform)?
        .iter()
        .filter_map(|record| pypi_name(record.name.as_normalized()))
        .filter(|name| in_lock.contains(name))
        .collect();
    let invalid =
        |why: String| CatalogError::Lock(format!("invalid {}: {why}", exceptions.display()));
    let mut doc: toml::Table = toml::from_str(&read_file_bounded(exceptions, MAX_LOCK_BYTES)?)
        .map_err(|err| invalid(err.to_string()))?;
    if let Some(rows) = doc.get_mut("exception") {
        rows.as_array_mut()
            .ok_or_else(|| invalid("`exception` is not a list".to_string()))?
            .retain(|row| {
                row.get("package")
                    .and_then(toml::Value::as_str)
                    .and_then(pypi_name)
                    .is_none_or(|name| !replaced.contains(&name))
            });
    }
    toml::to_string(&doc).map_err(|err| invalid(err.to_string()))
}

fn channel_records(channel: &Path, platform: &str) -> Result<Vec<PackageRecord>> {
    let mut records = Vec::new();
    for subdir in ["noarch", platform] {
        let path = channel.join(subdir).join("repodata.json");
        records.extend(
            validate_repodata_file(subdir, &path, "local channel")?
                .conda_packages
                .into_values(),
        );
    }
    Ok(records)
}

/// The normalized name, or `None` for a conda name that no Python package can have, for example `__glibc`.
fn pypi_name(name: &str) -> Option<PypiName> {
    PypiName::from_str(name).ok()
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

fn is_allowed_pypi_url(raw: &str) -> bool {
    if let Some(file) = raw.strip_prefix(TORCH_CPU_PREFIX) {
        // The URL writes the `+` of the local version `+cpu` as `%2B`.
        let file = file.replacen("%2B", "+", 1);
        return TORCH_CPU_WHEELS.iter().any(|name| file.starts_with(name))
            && file.contains("+cpu-")
            && file.ends_with(".whl")
            && !file.contains('/')
            && !has_raw_path_smuggling(&file);
    }
    raw.strip_prefix(PYPI_PREFIX)
        .is_some_and(|rest| !has_raw_path_smuggling(rest))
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
