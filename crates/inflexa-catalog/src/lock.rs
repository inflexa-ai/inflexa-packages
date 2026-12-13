use std::path::Path;

use rattler_lock::{LockFile, UrlOrPath};

use crate::{CatalogError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

// Held inactive until #7 publishes R packages on Cloudflare R2 and activates it
// in the `default` conda allowlist.
pub const R2_CHANNEL_URL: &str = "https://packages.inflexa.dev";

const CONDA_HOST: &str = "conda.anaconda.org";
const CONDA_FORGE_PREFIX: &str = "/conda-forge/";
const BIOCONDA_PREFIX: &str = "/bioconda/";
const PYPI_HOST: &str = "files.pythonhosted.org";

pub fn verify_lock_file(path: &Path) -> Result<()> {
    let lock_yaml = read_file_bounded(path, MAX_LOCK_BYTES)?;
    verify_lock_str(&lock_yaml)
}

pub fn verify_lock_str(lock_yaml: &str) -> Result<()> {
    let lock = LockFile::from_str_with_base_directory(lock_yaml, None)
        .map_err(|err| CatalogError::Lock(err.to_string()))?;

    let mut errors = Vec::new();
    for required in ["default", "tools"] {
        if lock.environment(required).is_none() {
            errors.push(format!(
                "pixi.lock is missing required environment `{required}`"
            ));
        }
    }

    for (env_name, env) in lock.environments() {
        let allow_bioconda = env_name == "tools";

        for (platform, packages) in env.conda_packages_by_platform() {
            for conda in packages {
                let name = conda.name().as_normalized();
                if allow_bioconda && is_forbidden_tools_r_package(name) {
                    errors.push(format!(
                        "environment `tools` ({}) must not contain R package {name:?}",
                        platform.name()
                    ));
                }

                if !is_allowed_conda_location(conda.location(), allow_bioconda) {
                    errors.push(format!(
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
                    errors.push(format!(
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
        errors.sort();
        Err(CatalogError::Validation(errors))
    }
}

fn is_forbidden_tools_r_package(name: &str) -> bool {
    name == "r"
        || name.starts_with("r-")
        || name.starts_with("_r-")
        || name.starts_with("bioconductor-")
}

fn is_allowed_conda_location(location: &UrlOrPath, allow_bioconda: bool) -> bool {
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
    if url.host_str() != Some(CONDA_HOST) {
        return false;
    }
    let path = url.path();
    path.starts_with(CONDA_FORGE_PREFIX) || (allow_bioconda && path.starts_with(BIOCONDA_PREFIX))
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
