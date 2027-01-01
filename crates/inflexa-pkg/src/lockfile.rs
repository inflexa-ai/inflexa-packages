use std::path::{Component, Path, PathBuf};

use rattler_conda_types::{MatchSpec, PackageRecord, ParseStrictness, RepoDataRecord, Subdir};
use rattler_digest::Sha256Hash;
use rattler_lock::{
    CondaPackageData, LockFile, LockFileBuilder, PlatformData, PypiPackageData, UrlOrPath,
};
use url::Url;
use uv_platform_tags::{Arch, Os, Platform as UvPlatform, Tags, TagsOptions};

use crate::error::{PkgError, Result, read_file_bounded};
use crate::solve::Ecosystem;

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const DEFAULT_GLIBC_VERSION: (u16, u16) = (2, 28);
pub(crate) const DEFAULT_OSX_VERSION: (u16, u16) = (14, 0);

pub struct EnvPlatformRecords {
    pub conda: Vec<RepoDataRecord>,
    pub pypi: Vec<PypiPackageData>,
    pub virtual_packages: Vec<String>,
}

/// The text of `lock` without the packages that `is_left` names.
pub(crate) fn without_packages(
    lock: &LockFile,
    is_left: impl Fn(Ecosystem, &str) -> bool,
) -> Result<String> {
    let failed = |err: rattler_lock::ParseCondaLockError| PkgError::Lock(err.to_string());
    let platforms = lock.platforms().map(|of| PlatformData {
        name: of.name().clone(),
        subdir: of.subdir(),
        virtual_packages: of.virtual_packages().to_vec(),
    });
    let mut builder = LockFileBuilder::new()
        .with_platforms(platforms.collect())
        .map_err(failed)?;
    for (name, environment) in lock.environments() {
        builder.set_channels(name, environment.channels().to_vec());
        if let Some(indexes) = environment.pypi_indexes() {
            builder.set_pypi_indexes(name, indexes.clone());
        }
        for (platform, packages) in environment.packages_by_platform() {
            let platform = platform.name().as_str();
            builder
                .add_environment_platform(name, platform)
                .map_err(failed)?;
            for package in packages {
                let is_conda = package.as_conda().is_some();
                let ecosystem = if is_conda {
                    Ecosystem::Conda
                } else {
                    Ecosystem::Pypi
                };
                if !is_left(ecosystem, package.name()) {
                    builder
                        .add_package(name, platform, package.clone())
                        .map_err(failed)?;
                }
            }
        }
    }
    let text = builder.finish().render_to_string();
    text.map_err(|err| PkgError::Lock(err.to_string()))
}

pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(_)) => {
                    normalized.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => normalized.push(".."),
            },
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

/// The unpacked wheel directory name in `pkg-cache/`: the URL path basename without `.whl`,
/// matching `scripts/base-catalog/lock-packages.py`.
pub(crate) fn wheel_cache_dir_name(url: &Url) -> Option<&str> {
    let file_name = url.path_segments()?.next_back()?;
    let stem = file_name.strip_suffix(".whl")?;
    let mut components = Path::new(stem).components();
    (matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none())
        .then_some(stem)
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
    parse_lockfile(&read_file_bounded(path, MAX_LOCK_BYTES)?)
}

pub(crate) fn parse_lockfile(raw: &str) -> Result<LockFile> {
    LockFile::from_str_with_base_directory(raw, None).map_err(|err| PkgError::Lock(err.to_string()))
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

/// The names of the packages that a conda package requires.
pub(crate) fn required_names(package: &PackageRecord) -> impl Iterator<Item = String> {
    package.depends.iter().filter_map(|depend| {
        let spec = MatchSpec::from_str(depend, ParseStrictness::Lenient).ok()?;
        Some(spec.name.as_exact()?.as_normalized().to_string())
    })
}

pub(crate) fn pypi_sha256(package: &PypiPackageData) -> Option<Sha256Hash> {
    match package {
        PypiPackageData::Distribution(dist) => {
            dist.hash.as_ref().and_then(|hash| hash.sha256()).copied()
        }
        PypiPackageData::Source(_) => None,
    }
}

pub fn require_env_records(
    lock: &LockFile,
    env_name: &str,
    subdir: Subdir,
) -> Result<EnvPlatformRecords> {
    let env = lock.environment(env_name).ok_or_else(|| {
        PkgError::Lock(format!("environment `{env_name}` is absent from lockfile"))
    })?;
    let Some(platform) = env.platforms().find(|platform| platform.subdir() == subdir) else {
        return Err(PkgError::Lock(format!(
            "platform `{subdir}` of environment `{env_name}` is absent from lockfile"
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

pub(crate) fn without_credentials(mut record: RepoDataRecord) -> RepoDataRecord {
    record.url = strip_url_credentials(&record.url);
    if let Some(ch) = &record.channel
        && let Ok(parsed) = Url::parse(ch)
    {
        record.channel = Some(strip_url_credentials(&parsed).to_string());
    }
    record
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
                    conda.push(without_credentials(record));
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{normalize_lexical_path, wheel_cache_dir_name};
    use url::Url;

    #[test]
    fn a_normalized_path_stays_outside_of_its_start() {
        for (path, normalized) in [
            ("../lib", "../lib"),
            ("a/../../b", "../b"),
            ("../../x", "../../x"),
            ("./a/./b/../c", "a/c"),
            ("/../x", "/x"),
            ("/a/../../x", "/x"),
        ] {
            assert_eq!(
                normalize_lexical_path(Path::new(path)),
                Path::new(normalized),
                "{path}"
            );
        }
    }

    #[test]
    fn wheel_cache_dir_name_handles_plain_build_tag_local_version_and_second_index() {
        let cases = [
            (
                "https://files.pythonhosted.org/packages/ab/cd/alpha-1.2.3-py3-none-any.whl",
                Some("alpha-1.2.3-py3-none-any"),
            ),
            (
                "https://files.pythonhosted.org/packages/ab/cd/PyYAML-6.0.2-cp312-cp312-manylinux_2_17_x86_64.whl",
                Some("PyYAML-6.0.2-cp312-cp312-manylinux_2_17_x86_64"),
            ),
            (
                "https://files.pythonhosted.org/packages/ab/cd/numpy-2.1.0-1-cp312-cp312-manylinux_2_17_x86_64.whl",
                Some("numpy-2.1.0-1-cp312-cp312-manylinux_2_17_x86_64"),
            ),
            (
                "https://download.pytorch.org/whl/cu124/torch-2.6.0+cu124-cp312-cp312-linux_x86_64.whl",
                Some("torch-2.6.0+cu124-cp312-cp312-linux_x86_64"),
            ),
            (
                "https://packages.inflexa.dev/pypi/simple/my_pkg-1.0.0-py3-none-any.whl",
                Some("my_pkg-1.0.0-py3-none-any"),
            ),
            (
                "https://files.pythonhosted.org/packages/ab/cd/delta-3.1.0.tar.gz",
                None,
            ),
            (
                "https://files.pythonhosted.org/packages/ab/cd/alpha-1.2.3-py3-none-any.WHL",
                None,
            ),
            ("https://example.com/.whl", None),
            ("https://example.com/..whl", None),
            ("https://example.com/...whl", None),
            (
                "https://example.com/packages/alpha-1.2.3-py3-none-any.whl/",
                None,
            ),
        ];
        for (raw, expected) in cases {
            let url = Url::parse(raw).expect("valid url");
            assert_eq!(wheel_cache_dir_name(&url), expected, "url: {raw}");
        }
    }

    #[test]
    fn wheel_cache_dir_name_matches_lock_packages_py_on_same_inputs() {
        use std::process::Command;

        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/base-catalog/lock-packages.py");
        assert!(
            script.is_file(),
            "missing parity script: {}",
            script.display()
        );

        let inputs = [
            "https://files.pythonhosted.org/packages/ab/cd/alpha-1.2.3-py3-none-any.whl",
            "https://files.pythonhosted.org/packages/ab/cd/PyYAML-6.0.2-cp312-cp312-manylinux_2_17_x86_64.whl",
            "https://files.pythonhosted.org/packages/ab/cd/numpy-2.1.0-1-cp312-cp312-manylinux_2_17_x86_64.whl",
            "https://download.pytorch.org/whl/cu124/torch-2.6.0+cu124-cp312-cp312-linux_x86_64.whl",
            "https://download-r2.pytorch.org/whl/cpu/torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl",
            "https://packages.inflexa.dev/pypi/simple/my_pkg-1.0.0-py3-none-any.whl",
            "https://example.com/packages/alpha-1.2.3-py3-none-any.whl?token=abc#frag",
            "https://files.pythonhosted.org/packages/ab/cd/delta-3.1.0.tar.gz",
            "https://files.pythonhosted.org/packages/ab/cd/alpha-1.2.3-py3-none-any.WHL",
            "https://example.com/.whl",
            "https://example.com/..whl",
            "https://example.com/...whl",
            "https://example.com/packages/.",
            "https://example.com/packages/..",
            "https://example.com/packages/./..",
            "https://example.com/packages/./..whl",
            "https://example.com/packages/a/../.whl",
            "https://example.com/packages/./alpha-1.2.3-py3-none-any.whl",
            "https://example.com/packages/a/../alpha-1.2.3-py3-none-any.whl",
            "https://example.com/packages/alpha-1.2.3-py3-none-any.whl/",
        ];

        let py_code = r#"
import importlib.util, json, sys, types
sys.modules["yaml"] = types.ModuleType("yaml")
spec = importlib.util.spec_from_file_location("lock_packages", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
out = []
for raw in sys.argv[2:]:
    try:
        out.append(mod.directory("pypi", raw))
    except (mod.Refusal, ValueError):
        out.append(None)
print(json.dumps(out))
"#;

        let output = Command::new("python3")
            .arg("-c")
            .arg(py_code)
            .arg(&script)
            .args(inputs)
            .output()
            .expect("run python3 parity check against lock-packages.py");
        assert!(
            output.status.success(),
            "python3 failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let py_results: Vec<Option<String>> =
            serde_json::from_slice(&output.stdout).expect("parse python parity JSON");
        assert_eq!(py_results.len(), inputs.len());

        for (raw, py_res) in inputs.iter().zip(py_results.iter()) {
            let url = Url::parse(raw).expect("valid url");
            let rust_res = wheel_cache_dir_name(&url);
            assert_eq!(
                rust_res.map(str::as_bytes),
                py_res.as_deref().map(str::as_bytes),
                "Rust vs lock-packages.py parity mismatch for {raw}: rust={rust_res:?} python={py_res:?}"
            );
        }
    }
}
