use std::path::Path;

use rattler_conda_types::{RepoDataRecord, Subdir};
use rattler_lock::{CondaPackageData, LockFile, PypiPackageData, UrlOrPath};
use url::Url;

use crate::error::{PkgError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct EnvPlatformRecords {
    pub(crate) conda: Vec<RepoDataRecord>,
    pub(crate) pypi: Vec<PypiPackageData>,
    pub(crate) virtual_packages: Vec<String>,
}

pub(crate) fn strip_url_credentials(url: &Url) -> Url {
    let mut clean = url.clone();
    if !clean.username().is_empty() || clean.password().is_some() {
        // `Url::set_username` and `set_password` fail only on cannot-be-a-base URLs without host authority.
        clean.set_username("").ok();
        clean.set_password(None).ok();
    }
    clean
}

pub(crate) fn redact_url_or_path(location: &UrlOrPath) -> String {
    match location {
        UrlOrPath::Url(url) => strip_url_credentials(url).to_string(),
        UrlOrPath::Path(path) => path.as_str().to_string(),
    }
}

pub fn read_lockfile(path: &Path) -> Result<LockFile> {
    let raw = read_file_bounded(path, MAX_LOCK_BYTES)?;
    LockFile::from_str_with_base_directory(&raw, None)
        .map_err(|err| PkgError::Lock(err.to_string()))
}

pub(crate) fn extract_env_records(
    lock: &LockFile,
    env_name: &str,
    subdir: Subdir,
) -> Result<(Vec<RepoDataRecord>, Vec<PypiPackageData>)> {
    let Some(env) = lock.environment(env_name) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let Some(platform) = env.platforms().find(|platform| platform.subdir() == subdir) else {
        return Ok((Vec::new(), Vec::new()));
    };

    extract_records_for_platform(env, platform, env_name, subdir)
}

pub(crate) fn require_env_records(
    lock: &LockFile,
    env_name: &str,
    subdir: Subdir,
) -> Result<EnvPlatformRecords> {
    let env = lock.environment(env_name).ok_or_else(|| {
        PkgError::Lock(format!("environment `{env_name}` is absent from lockfile"))
    })?;
    let Some(platform) = env.platforms().find(|platform| platform.subdir() == subdir) else {
        let has_subdir_in_lock = lock.platforms().any(|platform| platform.subdir() == subdir);
        if has_subdir_in_lock {
            return Err(PkgError::Lock(format!(
                "platform `{subdir}` is absent from environment `{env_name}` in lockfile"
            )));
        }
        return Err(PkgError::Lock(format!(
            "platform `{subdir}` is absent from lockfile"
        )));
    };

    let virtual_packages = platform.virtual_packages().to_vec();
    let (conda, pypi) = extract_records_for_platform(env, platform, env_name, subdir)?;
    Ok(EnvPlatformRecords {
        conda,
        pypi,
        virtual_packages,
    })
}

fn extract_records_for_platform(
    env: rattler_lock::Environment<'_>,
    platform: rattler_lock::Platform<'_>,
    env_name: &str,
    subdir: Subdir,
) -> Result<(Vec<RepoDataRecord>, Vec<PypiPackageData>)> {
    let mut conda = Vec::new();
    if let Some(packages) = env.conda_packages(platform) {
        for pkg in packages {
            match pkg {
                CondaPackageData::Binary(binary) => {
                    let record = RepoDataRecord::try_from(binary.as_ref()).map_err(|err| {
                        PkgError::Lock(format!(
                            "failed to read `{env_name}` ({subdir}) conda record {:?}: {err}",
                            redact_url_or_path(&binary.location)
                        ))
                    })?;
                    conda.push(record);
                }
                CondaPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported conda source entry {:?} in `{env_name}` ({subdir})",
                        redact_url_or_path(&source.location)
                    )));
                }
            }
        }
    }

    let mut pypi = Vec::new();
    if let Some(packages) = env.pypi_packages(platform) {
        for pkg in packages {
            match pkg {
                PypiPackageData::Distribution(_) => pypi.push(pkg.clone()),
                PypiPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported PyPI source entry {:?} in `{env_name}` ({subdir})",
                        redact_url_or_path(source.location.inner())
                    )));
                }
            }
        }
    }

    Ok((conda, pypi))
}
