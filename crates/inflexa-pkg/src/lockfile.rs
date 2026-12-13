use std::path::Path;

use rattler_conda_types::{RepoDataRecord, Subdir};
use rattler_lock::{CondaPackageData, LockFile, PypiPackageData};

use crate::error::{PkgError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;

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
    let Some(platform) = lock
        .platforms()
        .find(|platform| platform.subdir() == subdir)
    else {
        return Ok((Vec::new(), Vec::new()));
    };

    extract_records_for_platform(env, platform, env_name, subdir)
}

pub(crate) fn require_env_records(
    lock: &LockFile,
    env_name: &str,
    subdir: Subdir,
) -> Result<(Vec<RepoDataRecord>, Vec<PypiPackageData>)> {
    let env = lock.environment(env_name).ok_or_else(|| {
        PkgError::Lock(format!("environment `{env_name}` is absent from lockfile"))
    })?;
    let platform = lock
        .platforms()
        .find(|platform| platform.subdir() == subdir)
        .ok_or_else(|| PkgError::Lock(format!("platform `{subdir}` is absent from lockfile")))?;
    if !env.platforms().any(|p| p == platform) {
        return Err(PkgError::Lock(format!(
            "platform `{subdir}` is absent from environment `{env_name}` in lockfile"
        )));
    }

    extract_records_for_platform(env, platform, env_name, subdir)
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
                            binary.location.as_str()
                        ))
                    })?;
                    conda.push(record);
                }
                CondaPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported conda source entry {:?} in `{env_name}` ({subdir})",
                        source.location.as_str()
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
                        source.location.inner().as_str()
                    )));
                }
            }
        }
    }

    Ok((conda, pypi))
}
