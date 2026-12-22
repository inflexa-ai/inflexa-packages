use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use rattler::install::PythonInfo;
use rattler_conda_types::{PackageRecord, RepoDataRecord, Subdir};
use rattler_digest::{Md5, Md5Hash, Sha256, Sha256Hash, compute_file_digest};
use rattler_lock::{PackageHashes, PypiPackageData};
use schemars::JsonSchema;
use serde::Serialize;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uv_distribution_filename::WheelFilename;
use uv_normalize::PackageName as UvPackageName;
use uv_pep440::Version as UvVersion;
use walkdir::WalkDir;

use crate::error::{PkgError, Result, create_dir_all_with_mode, format_error_chain};
use crate::lockfile::{
    normalize_lexical_path, read_lockfile, redact_url_or_path, require_env_records,
};
use crate::materialize::conda::{
    CondaIndexExpectation, CondaReadOptions, cache_dir_name, parse_conda_archive_cache_key,
    read_conda_package_dir,
};
use crate::materialize::pypi::{
    WheelEnvTarget, WheelFilenameTarget, extract_locked_wheel_filename, locked_wheel_dir_name,
    unlocked_wheel_dir_name, validate_extracted_wheel_dir, validate_wheel_filename,
};
use crate::materialize::resolve_target_platform;
use crate::materialize::wheel_identity::{Wanted, WheelName, check_wheel_identity};
use crate::output::{ErrorReport, Report, serialize_path};

const EXTRACT_CONCURRENCY_LIMIT: usize = 8;

#[derive(Debug, Clone)]
pub enum ExtractSource {
    Lockfile {
        lock_path: PathBuf,
        archives_dirs: Vec<PathBuf>,
        environments: Vec<String>,
        built_wheels: Vec<PathBuf>,
    },
    Archives(Vec<PathBuf>),
}

#[derive(Debug, Clone)]
pub struct ExtractRequest {
    pub source: ExtractSource,
    pub out_dir: PathBuf,
    pub platform: Option<Subdir>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ExtractSummary {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub out: PathBuf,
    #[schemars(with = "String")]
    pub platform: Subdir,
    pub environments: Vec<String>,
    pub conda_packages: usize,
    pub pypi_wheels: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum ExtractResult {
    Extracted(ExtractSummary),
    Error { error: ErrorReport },
}

impl ExtractResult {
    pub fn from_run(run: Result<ExtractSummary>) -> Self {
        match run {
            Ok(summary) => Self::Extracted(summary),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

impl Report for ExtractSummary {
    fn format_report(&self) -> String {
        let envs = if self.environments.is_empty() {
            "archives".to_string()
        } else {
            self.environments.join(",")
        };
        format!(
            "extracted `{envs}` ({}) -> {} ({} conda, {} pypi wheels)\n",
            self.platform,
            self.out.display(),
            self.conda_packages,
            self.pypi_wheels
        )
    }
}

pub async fn extract_pkg_cache(request: ExtractRequest) -> Result<ExtractSummary> {
    let target_platform = resolve_target_platform(request.platform)?;
    let out_dir = resolve_out_dir(request.out_dir)?;
    refuse_non_empty_out_dir(&out_dir)?;

    match request.source {
        ExtractSource::Lockfile {
            lock_path,
            archives_dirs,
            environments,
            built_wheels,
        } => {
            extract_from_lockfile(
                &lock_path,
                &archives_dirs,
                &out_dir,
                target_platform,
                environments,
                &built_wheels,
            )
            .await
        }
        ExtractSource::Archives(archives) => {
            extract_standalone_archives(&archives, &out_dir, target_platform).await
        }
    }
}

struct CondaExtractTask {
    archive_path: PathBuf,
    dest_dir: PathBuf,
    expected_sha256: Option<Sha256Hash>,
    expected_md5: Option<Md5Hash>,
    expected_record: Option<PackageRecord>,
    cache_key: String,
    is_conda_format: bool,
    verify_paths_sha256: bool,
}

struct WheelExtractTask {
    archive_path: PathBuf,
    dest_dir: PathBuf,
    wheel_filename: WheelFilename,
    expected_sha256: Option<Sha256Hash>,
    /// `None` for a built wheel and for an archive without a lockfile.
    locked_hash: Option<PackageHashes>,
    /// The environments that lock the wheel. Without one, the platform alone decides.
    env_targets: Vec<WheelEnvTarget>,
}

fn locate_content_addressed_archive(archives_dirs: &[PathBuf], rel: &Path) -> Result<PathBuf> {
    for root in archives_dirs {
        let candidate = root.join(rel);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(PkgError::Extract(format!(
                        "archive `{}` is not a regular file",
                        candidate.display()
                    )));
                }
                return Ok(candidate);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(PkgError::Io {
                    path: candidate.display().to_string(),
                    source,
                });
            }
        }
    }
    let searched: Vec<String> = archives_dirs
        .iter()
        .map(|d| d.display().to_string())
        .collect();
    Err(PkgError::Extract(format!(
        "locked archive `{}` not found in --archives-dir [{}]",
        rel.display(),
        searched.join(", ")
    )))
}

async fn extract_from_lockfile(
    lock_path: &Path,
    archives_dirs: &[PathBuf],
    out_dir: &Path,
    target_platform: Subdir,
    environments: Vec<String>,
    built_wheels: &[PathBuf],
) -> Result<ExtractSummary> {
    if archives_dirs.is_empty() {
        return Err(PkgError::Usage(
            "at least one `--archives-dir` is required with `--lock`".to_string(),
        ));
    }
    for dir in archives_dirs {
        if !dir.is_dir() {
            return Err(PkgError::Extract(format!(
                "archives directory `{}` does not exist or is not a directory",
                dir.display()
            )));
        }
    }

    let lock = read_lockfile(lock_path)?;

    let mut built_by_name: BTreeMap<UvPackageName, Vec<(PathBuf, WheelName)>> = BTreeMap::new();
    let mut built_all: Vec<(PathBuf, WheelFilename)> = Vec::with_capacity(built_wheels.len());
    for wheel_path in built_wheels {
        let meta = fs::symlink_metadata(wheel_path).map_err(|source| PkgError::Io {
            path: wheel_path.display().to_string(),
            source,
        })?;
        if !meta.file_type().is_file() {
            return Err(PkgError::Extract(format!(
                "built wheel `{}` is not a regular file",
                wheel_path.display()
            )));
        }
        let file_name = wheel_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                PkgError::Extract(format!(
                    "built wheel `{}` has non-UTF-8 filename",
                    wheel_path.display()
                ))
            })?;
        let wf = WheelFilename::from_str(file_name).map_err(|err| {
            PkgError::Extract(format!("invalid built wheel filename `{file_name}`: {err}"))
        })?;
        built_by_name
            .entry(wf.name.clone())
            .or_default()
            .push((wheel_path.clone(), WheelName::File(wf.clone())));
        built_all.push((wheel_path.clone(), wf));
    }

    let mut conda_tasks_by_key: BTreeMap<String, CondaExtractTask> = BTreeMap::new();
    // The key is in lower case: on a filesystem that ignores case, two names that differ only in
    // case are one directory.
    let mut wheel_tasks_by_key: BTreeMap<String, WheelExtractTask> = BTreeMap::new();
    let mut used_built_wheels: BTreeSet<PathBuf> = BTreeSet::new();

    for env_name in &environments {
        let env_records = require_env_records(&lock, env_name, target_platform)?;

        for record in &env_records.conda {
            let file_name = record.identifier.to_file_name();
            let expected_sha256 = record.package_record.sha256.ok_or_else(|| {
                PkgError::Lock(format!(
                    "locked conda package `{file_name}` in `{env_name}` ({target_platform}) is missing sha256",
                ))
            })?;
            let (ext, _, is_conda_format) = parse_conda_archive_cache_key(&file_name)?;
            let cache_key = cache_dir_name(&record.package_record)?;
            let archive_path = locate_content_addressed_archive(
                archives_dirs,
                &Path::new("conda").join(format!("{}{ext}", sha256_hex(&expected_sha256))),
            )?;

            if let Some(existing) = conda_tasks_by_key.get(&cache_key) {
                if existing.expected_sha256 != Some(expected_sha256) {
                    return Err(PkgError::Extract(format!(
                        "conflicting locked conda archives for `{cache_key}` across environments"
                    )));
                }
                continue;
            }
            conda_tasks_by_key.insert(
                cache_key.clone(),
                CondaExtractTask {
                    archive_path,
                    dest_dir: out_dir.join(&cache_key),
                    expected_sha256: Some(expected_sha256),
                    expected_md5: record.package_record.md5,
                    expected_record: Some(record.package_record.clone()),
                    cache_key,
                    is_conda_format,
                    verify_paths_sha256: false,
                },
            );
        }

        if env_records.pypi.is_empty() {
            continue;
        }

        let py_info = python_info_for_env(&env_records.conda, target_platform, env_name)?;
        let env_target = WheelEnvTarget::from_python_info(
            target_platform,
            &py_info,
            &env_records.virtual_packages,
        )?;

        for pkg in &env_records.pypi {
            let dist = match pkg {
                PypiPackageData::Distribution(dist) => dist,
                PypiPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported PyPI source entry {:?} in `{env_name}` ({target_platform})",
                        redact_url_or_path(source.location.inner())
                    )));
                }
            };
            let name = UvPackageName::from_str(dist.name.as_ref()).map_err(|err| {
                PkgError::Lock(format!("invalid PyPI package name `{}`: {err}", dist.name))
            })?;
            let version = UvVersion::from_str(&dist.version.to_string()).map_err(|err| {
                PkgError::Lock(format!(
                    "invalid PyPI package version `{} {}`: {err}",
                    dist.name, dist.version
                ))
            })?;

            if let Some(locked_wf) = extract_locked_wheel_filename(dist, &name, &version)? {
                let hashes = dist.hash.as_ref().ok_or_else(|| {
                    PkgError::Lock(format!(
                        "locked PyPI wheel `{locked_wf}` in `{env_name}` ({target_platform}) is missing sha256"
                    ))
                })?;
                let expected_sha256 = *hashes.sha256().ok_or_else(|| {
                    PkgError::Lock(format!(
                        "locked PyPI wheel `{locked_wf}` in `{env_name}` ({target_platform}) is missing sha256"
                    ))
                })?;
                check_wheel_identity(
                    &WheelName::File(locked_wf.clone()),
                    None,
                    None,
                    WheelFilenameTarget::Env(&env_target),
                )
                .map_err(|err| {
                    PkgError::Extract(format!(
                        "locked PyPI wheel `{locked_wf}` in `{env_name}` ({target_platform}): {err}"
                    ))
                })?;
                let archive_path = locate_content_addressed_archive(
                    archives_dirs,
                    &Path::new("pypi").join(format!("{}.whl", sha256_hex(&expected_sha256))),
                )?;
                let cache_key = locked_wheel_dir_name(dist, &locked_wf)?;

                if let Some(existing) = wheel_tasks_by_key.get_mut(&cache_key.to_lowercase()) {
                    if existing.expected_sha256 != Some(expected_sha256) {
                        return Err(PkgError::Extract(format!(
                            "conflicting PyPI wheels for `{cache_key}` across environments"
                        )));
                    }
                    existing.env_targets.push(env_target.clone());
                } else {
                    wheel_tasks_by_key.insert(
                        cache_key.to_lowercase(),
                        WheelExtractTask {
                            archive_path,
                            dest_dir: out_dir.join("wheels").join(&cache_key),
                            wheel_filename: locked_wf,
                            expected_sha256: Some(expected_sha256),
                            locked_hash: Some(hashes.clone()),
                            env_targets: vec![env_target.clone()],
                        },
                    );
                }
            } else {
                let built = built_by_name.get(&name).cloned().unwrap_or_default();
                let mut matched = Wanted::Sdist(&name, &version).select(built, |(_, wheel)| wheel);
                if matched.is_empty() {
                    return Err(PkgError::Extract(format!(
                        "locked PyPI sdist `{name} {version}` in `{env_name}` ({target_platform}) has no matching `--wheel` archive"
                    )));
                }
                if matched.len() > 1 {
                    let labels: Vec<String> = matched
                        .iter()
                        .map(|(p, _)| p.display().to_string())
                        .collect();
                    return Err(PkgError::Extract(format!(
                        "ambiguous `--wheel` archives for locked sdist `{name} {version}`: {}",
                        labels.join(", ")
                    )));
                }
                let (wheel_path, wheel) = matched.remove(0);
                let wf =
                    check_wheel_identity(&wheel, None, None, WheelFilenameTarget::Env(&env_target))
                        .map_err(|err| {
                            PkgError::Extract(format!(
                                "built wheel `{}` in `{env_name}` ({target_platform}): {err}",
                                wheel_path.display()
                            ))
                        })?;
                used_built_wheels.insert(wheel_path.clone());
                let actual_sha256 =
                    compute_file_digest::<Sha256>(&wheel_path).map_err(|source| PkgError::Io {
                        path: wheel_path.display().to_string(),
                        source,
                    })?;
                let cache_key = unlocked_wheel_dir_name(&wf)?;

                if let Some(existing) = wheel_tasks_by_key.get_mut(&cache_key.to_lowercase()) {
                    if existing.expected_sha256 != Some(actual_sha256) {
                        return Err(PkgError::Extract(format!(
                            "conflicting built PyPI wheels for `{cache_key}` across environments; extract each environment into its own `--out` directory"
                        )));
                    }
                    existing.env_targets.push(env_target.clone());
                } else {
                    wheel_tasks_by_key.insert(
                        cache_key.to_lowercase(),
                        WheelExtractTask {
                            archive_path: wheel_path,
                            dest_dir: out_dir.join("wheels").join(&cache_key),
                            wheel_filename: wf,
                            expected_sha256: Some(actual_sha256),
                            locked_hash: None,
                            env_targets: vec![env_target.clone()],
                        },
                    );
                }
            }
        }
    }

    for (path, wf) in &built_all {
        if !used_built_wheels.contains(path) {
            return Err(PkgError::Extract(format!(
                "unused `--wheel` archive `{}` (`{wf}`) does not match any locked sdist in {:?}",
                path.display(),
                environments
            )));
        }
    }

    create_dir_all_with_mode(out_dir, 0o755)?;
    if !wheel_tasks_by_key.is_empty() {
        create_dir_all_with_mode(&out_dir.join("wheels"), 0o755)?;
    }

    let conda_count = conda_tasks_by_key.len();
    let wheel_count = wheel_tasks_by_key.len();
    run_extract_tasks(
        conda_tasks_by_key.into_values().collect(),
        wheel_tasks_by_key.into_values().collect(),
        target_platform,
    )
    .await?;

    Ok(ExtractSummary {
        out: out_dir.to_path_buf(),
        platform: target_platform,
        environments,
        conda_packages: conda_count,
        pypi_wheels: wheel_count,
    })
}

async fn extract_standalone_archives(
    archives: &[PathBuf],
    out_dir: &Path,
    target_platform: Subdir,
) -> Result<ExtractSummary> {
    let mut conda_tasks = Vec::new();
    let mut wheel_tasks = Vec::new();
    let mut seen_conda_keys = BTreeSet::new();
    let mut seen_wheel_keys = BTreeSet::new();

    for archive_path in archives {
        ensure_regular_archive_file(archive_path)?;
        let file_name = archive_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                PkgError::Usage(format!(
                    "archive `{}` has non-UTF-8 filename",
                    archive_path.display()
                ))
            })?;

        if file_name.ends_with(".conda") || file_name.ends_with(".tar.bz2") {
            let (_ext, cache_key, is_conda_format) = parse_conda_archive_cache_key(file_name)?;
            if !seen_conda_keys.insert(cache_key.clone()) {
                return Err(PkgError::Extract(format!(
                    "duplicate `--archive` key `{cache_key}`"
                )));
            }
            conda_tasks.push(CondaExtractTask {
                archive_path: archive_path.clone(),
                dest_dir: out_dir.join(&cache_key),
                expected_sha256: None,
                expected_md5: None,
                expected_record: None,
                cache_key,
                is_conda_format,
                verify_paths_sha256: is_conda_format,
            });
        } else if file_name.ends_with(".whl") {
            let wf = validate_wheel_filename(
                file_name,
                None,
                WheelFilenameTarget::Platform(target_platform),
            )?;
            let cache_key = unlocked_wheel_dir_name(&wf)?;
            if !seen_wheel_keys.insert(cache_key.clone()) {
                return Err(PkgError::Extract(format!(
                    "duplicate `--archive` wheel key `{cache_key}`"
                )));
            }
            wheel_tasks.push(WheelExtractTask {
                archive_path: archive_path.clone(),
                dest_dir: out_dir.join("wheels").join(&cache_key),
                wheel_filename: wf,
                expected_sha256: None,
                locked_hash: None,
                env_targets: Vec::new(),
            });
        } else {
            return Err(PkgError::Usage(format!(
                "unsupported archive extension for `{}` (expected .conda, .tar.bz2, or .whl)",
                archive_path.display()
            )));
        }
    }

    create_dir_all_with_mode(out_dir, 0o755)?;
    if !wheel_tasks.is_empty() {
        create_dir_all_with_mode(&out_dir.join("wheels"), 0o755)?;
    }

    let conda_count = conda_tasks.len();
    let wheel_count = wheel_tasks.len();
    run_extract_tasks(conda_tasks, wheel_tasks, target_platform).await?;

    Ok(ExtractSummary {
        out: out_dir.to_path_buf(),
        platform: target_platform,
        environments: Vec::new(),
        conda_packages: conda_count,
        pypi_wheels: wheel_count,
    })
}

async fn run_extract_tasks(
    conda_tasks: Vec<CondaExtractTask>,
    wheel_tasks: Vec<WheelExtractTask>,
    target_platform: Subdir,
) -> Result<()> {
    let sem = Arc::new(Semaphore::new(EXTRACT_CONCURRENCY_LIMIT));
    let mut join_set: JoinSet<Result<()>> = JoinSet::new();

    for task in conda_tasks {
        let permit = Arc::clone(&sem)
            .acquire_owned()
            .await
            .map_err(|err| PkgError::Extract(format!("extract semaphore closed: {err}")))?;
        join_set.spawn_blocking(move || {
            let _permit = permit;
            extract_one_conda(task, target_platform)
        });
    }

    for task in wheel_tasks {
        let permit = Arc::clone(&sem)
            .acquire_owned()
            .await
            .map_err(|err| PkgError::Extract(format!("extract semaphore closed: {err}")))?;
        join_set.spawn_blocking(move || {
            let _permit = permit;
            extract_one_wheel(task, target_platform)
        });
    }

    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                join_set.abort_all();
                return Err(err);
            }
            Err(err) => {
                join_set.abort_all();
                return Err(PkgError::Extract(format!("extract worker failed: {err}")));
            }
        }
    }

    Ok(())
}

fn extract_one_conda(task: CondaExtractTask, target_platform: Subdir) -> Result<()> {
    if let Some(expected_sha256) = task.expected_sha256 {
        let actual_sha256 =
            compute_file_digest::<Sha256>(&task.archive_path).map_err(|source| PkgError::Io {
                path: task.archive_path.display().to_string(),
                source,
            })?;
        if actual_sha256 != expected_sha256 {
            return Err(PkgError::Extract(format!(
                "conda archive `{}` (`{}`) sha256 mismatch: expected `{}`, got `{}`",
                task.cache_key,
                task.archive_path.display(),
                sha256_hex(&expected_sha256),
                sha256_hex(&actual_sha256),
            )));
        }
    }

    create_dir_all_with_mode(&task.dest_dir, 0o755)?;
    let extract_result = rattler_package_streaming::fs::extract(&task.archive_path, &task.dest_dir)
        .map_err(|err| {
            PkgError::Extract(format!(
                "failed to extract conda archive `{}`: {}",
                task.archive_path.display(),
                format_error_chain(&err)
            ))
        })?;

    if let Some(expected_sha256) = task.expected_sha256
        && extract_result.sha256 != expected_sha256
    {
        return Err(PkgError::Extract(format!(
            "conda archive `{}` changed sha256 digest during extraction",
            task.archive_path.display()
        )));
    }
    if let Some(expected_md5) = task.expected_md5
        && extract_result.md5 != expected_md5
    {
        return Err(PkgError::Extract(format!(
            "conda archive `{}` md5 mismatch during extraction",
            task.archive_path.display()
        )));
    }

    let expectation = match &task.expected_record {
        Some(expected) => CondaIndexExpectation::LockedRecord {
            expected,
            target_platform,
        },
        None => CondaIndexExpectation::TargetPlatform {
            expected_cache_key: Some(&task.cache_key),
            target_platform,
        },
    };
    let _ = read_conda_package_dir(
        &task.dest_dir,
        &task.cache_key,
        "conda archive",
        CondaReadOptions {
            require_paths_json: task.is_conda_format,
            verify_paths_sha256: task.verify_paths_sha256,
            enforce_install_rules: false,
        },
        expectation,
    )?;

    normalize_extracted_permissions(&task.dest_dir)?;
    Ok(())
}

fn extract_one_wheel(task: WheelExtractTask, target_platform: Subdir) -> Result<()> {
    if let Some(expected_sha256) = task.expected_sha256 {
        let actual_sha256 =
            compute_file_digest::<Sha256>(&task.archive_path).map_err(|source| PkgError::Io {
                path: task.archive_path.display().to_string(),
                source,
            })?;
        if actual_sha256 != expected_sha256 {
            return Err(PkgError::Extract(format!(
                "wheel `{}` (`{}`) sha256 mismatch: expected `{}`, got `{}`",
                task.wheel_filename,
                task.archive_path.display(),
                sha256_hex(&expected_sha256),
                sha256_hex(&actual_sha256),
            )));
        }
    }
    if let Some(expected_md5) = task.locked_hash.as_ref().and_then(PackageHashes::md5) {
        let actual_md5 =
            compute_file_digest::<Md5>(&task.archive_path).map_err(|source| PkgError::Io {
                path: task.archive_path.display().to_string(),
                source,
            })?;
        if actual_md5 != *expected_md5 {
            return Err(PkgError::Extract(format!(
                "wheel `{}` (`{}`) md5 mismatch",
                task.wheel_filename,
                task.archive_path.display()
            )));
        }
    }

    create_dir_all_with_mode(&task.dest_dir, 0o755)?;
    let extract_file = fs_err::File::open(&task.archive_path).map_err(|source| PkgError::Io {
        path: task.archive_path.display().to_string(),
        source,
    })?;
    let (hashed_files, _) =
        uv_extract::unzip_and_hash(extract_file, &task.dest_dir).map_err(|err| {
            PkgError::Extract(format!(
                "failed to extract wheel `{}`: {}",
                task.archive_path.display(),
                format_error_chain(&err)
            ))
        })?;

    let hashed_pairs: Vec<(&Path, u64)> =
        hashed_files.iter().map(|f| (f.path(), f.size())).collect();
    validate_extracted_wheel_dir(
        &task.dest_dir,
        &task.wheel_filename,
        task.locked_hash.as_ref(),
        &hashed_pairs,
        target_platform,
        &task.env_targets,
        &task.archive_path.display().to_string(),
    )?;

    normalize_extracted_permissions(&task.dest_dir)?;
    Ok(())
}

fn python_info_for_env(
    conda_records: &[RepoDataRecord],
    target_platform: Subdir,
    env_name: &str,
) -> Result<PythonInfo> {
    let py_rec = conda_records
        .iter()
        .find(|rec| rec.package_record.name.as_normalized() == "python")
        .ok_or_else(|| {
            PkgError::Extract(format!(
                "environment `{env_name}` contains PyPI packages but no `python` conda package"
            ))
        })?;
    PythonInfo::from_version(&py_rec.package_record.version, None, target_platform).map_err(|_| {
        PkgError::Lock(format!(
            "conda package `python` version `{}` in `{env_name}` has no numeric major.minor",
            py_rec.package_record.version
        ))
    })
}

// `rattler_digest 2.1` returns `hybrid_array::Array` which does not implement `LowerHex`, and
// `inflexa-pkg/Cargo.toml` is frozen without `hex`. Keep one shared encoder here for crate & tests.
pub fn sha256_hex(hash: &Sha256Hash) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(hash.len() * 2);
    for &byte in hash.as_slice() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn ensure_regular_archive_file(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(|source| PkgError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(PkgError::Extract(format!(
            "archive `{}` is not a regular file",
            path.display()
        )));
    }
    Ok(())
}

fn resolve_out_dir(raw: PathBuf) -> Result<PathBuf> {
    if raw.as_os_str().is_empty() {
        return Err(PkgError::Usage("`--out` must not be empty".to_string()));
    }
    let raw_str = raw
        .to_str()
        .ok_or_else(|| PkgError::Usage("`--out` must be valid UTF-8".to_string()))?;
    if raw_str.chars().any(char::is_control) {
        return Err(PkgError::Usage(
            "`--out` must not contain control characters".to_string(),
        ));
    }
    let absolute = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map_err(|source| PkgError::Io {
                path: ".".to_string(),
                source,
            })?
            .join(raw)
    };
    let normalized = normalize_lexical_path(&absolute);
    if normalized.as_os_str().is_empty() {
        return Err(PkgError::Usage(
            "`--out` resolved to an empty path".to_string(),
        ));
    }
    Ok(normalized)
}

fn refuse_non_empty_out_dir(out_dir: &Path) -> Result<()> {
    let is_empty_dir = match fs::symlink_metadata(out_dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PkgError::Io {
                path: out_dir.display().to_string(),
                source,
            });
        }
        Ok(meta) if meta.file_type().is_dir() => fs::read_dir(out_dir)
            .map_err(|source| PkgError::Io {
                path: out_dir.display().to_string(),
                source,
            })?
            .next()
            .is_none(),
        Ok(_) => false,
    };
    if is_empty_dir {
        return Ok(());
    }
    Err(PkgError::Usage(format!(
        "`--out` `{}` already exists and is not an empty directory; `extract` writes only into a fresh directory",
        out_dir.display()
    )))
}

// Guarantee `--user 1000:1000` inside `runtime` can traverse extracted directories and read
// regular files regardless of the host process umask (KF31), without touching symlinks.
fn normalize_extracted_permissions(root: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for entry in WalkDir::new(root).follow_links(false) {
            let entry = entry.map_err(|err| {
                let path = err.path().unwrap_or(root).display().to_string();
                match err.into_io_error() {
                    Some(source) => PkgError::Io { path, source },
                    None => PkgError::Extract(format!("failed walking extracted `{path}`")),
                }
            })?;
            let ft = entry.file_type();
            if ft.is_symlink() {
                continue;
            }
            let meta = entry.metadata().map_err(|err| {
                let path = entry.path().display().to_string();
                match err.into_io_error() {
                    Some(source) => PkgError::Io { path, source },
                    None => PkgError::Extract(format!("failed stating `{path}`")),
                }
            })?;
            let mode = meta.permissions().mode();
            let desired = if ft.is_dir() {
                mode | 0o755
            } else if ft.is_file() {
                let base = mode | 0o444;
                if (base & 0o100) != 0 {
                    base | 0o111
                } else {
                    base
                }
            } else {
                continue;
            };
            if desired != mode {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(desired)).map_err(
                    |source| PkgError::Io {
                        path: entry.path().display().to_string(),
                        source,
                    },
                )?;
            }
        }
    }
    Ok(())
}
