use std::path::{Component, Path, PathBuf};

use rattler_conda_types::{RepoDataRecord, Subdir};
use rattler_lock::{CondaPackageData, LockFile, PypiPackageData, UrlOrPath};
use url::Url;
use uv_platform_tags::{Arch, Os, Platform as UvPlatform, Tags, TagsOptions};

use crate::error::{PkgError, Result, read_file_bounded};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const DEFAULT_GLIBC_VERSION: (u16, u16) = (2, 28);
pub(crate) const DEFAULT_OSX_VERSION: (u16, u16) = (14, 0);

pub(crate) struct EnvPlatformRecords {
    pub(crate) conda: Vec<RepoDataRecord>,
    pub(crate) pypi: Vec<PypiPackageData>,
    pub(crate) virtual_packages: Vec<String>,
}

pub(crate) fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !normalized.is_absolute() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

pub(crate) fn parse_major_minor_version(raw: &str) -> Option<(u16, u16)> {
    let ver_part = raw.split('=').next().unwrap_or(raw).trim();
    let mut parts = ver_part.split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = match parts.next() {
        Some(minor_s) => minor_s.parse::<u16>().ok()?,
        None => 0,
    };
    Some((major, minor))
}

pub(crate) fn extract_virtual_version_from_strs(
    virtual_packages: &[String],
    pkg_name: &str,
    default: (u16, u16),
) -> (u16, u16) {
    let prefix = format!("{pkg_name}=");
    for spec in virtual_packages {
        if let Some(rest) = spec.strip_prefix(&prefix)
            && let Some(parsed) = parse_major_minor_version(rest)
        {
            return parsed;
        }
    }
    default
}

pub(crate) fn build_uv_platform_tags(
    subdir: Subdir,
    python_version: (u8, u8),
    glibc: (u16, u16),
    osx: (u16, u16),
) -> Result<(UvPlatform, Tags)> {
    let uv_platform = if subdir == Subdir::Linux64 {
        UvPlatform::new(
            Os::Manylinux {
                major: glibc.0,
                minor: glibc.1,
            },
            Arch::X86_64,
        )
    } else if subdir == Subdir::LinuxAarch64 {
        UvPlatform::new(
            Os::Manylinux {
                major: glibc.0,
                minor: glibc.1,
            },
            Arch::Aarch64,
        )
    } else if subdir == Subdir::OsxArm64 {
        UvPlatform::new(
            Os::Macos {
                major: osx.0,
                minor: osx.1,
            },
            Arch::Aarch64,
        )
    } else if subdir == Subdir::Osx64 {
        UvPlatform::new(
            Os::Macos {
                major: osx.0,
                minor: osx.1,
            },
            Arch::X86_64,
        )
    } else {
        return Err(PkgError::Usage(format!(
            "unsupported platform `{subdir}` for PyPI wheel tags"
        )));
    };

    let tags = Tags::from_env(
        uv_platform.clone(),
        python_version,
        "cpython",
        python_version,
        TagsOptions {
            // `TagsOptions::default()` disables manylinux tags; enable them so Linux wheels match.
            manylinux_compatible: true,
            ..TagsOptions::default()
        },
    )
    .map_err(|err| PkgError::Lock(format!("failed to build PyPI platform tags: {err}")))?;

    Ok((uv_platform, tags))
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
                    let mut record = RepoDataRecord::try_from(binary.as_ref()).map_err(|err| {
                        PkgError::Lock(format!(
                            "failed to read `{env_name}` ({subdir}) conda record {:?}: {err}",
                            redact_url_or_path(&binary.location)
                        ))
                    })?;
                    record.url = strip_url_credentials(&record.url);
                    if let Some(ch) = &record.channel
                        && let Ok(parsed) = Url::parse(ch)
                    {
                        record.channel = Some(strip_url_credentials(&parsed).to_string());
                    }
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
