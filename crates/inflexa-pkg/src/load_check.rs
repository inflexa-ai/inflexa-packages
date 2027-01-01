use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use rattler_conda_types::prefix_record::PathType;
use rattler_conda_types::{PrefixRecord, RepoDataRecord};
use rattler_digest::Sha256Hash;
use rattler_lock::PypiPackageData;
use schemars::JsonSchema;
use serde::Serialize;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uv_install_wheel::read_record;

use crate::elf_audit::{Roots, display_rel, resolve_pkg_cache, resolve_prefix_dirs};
use crate::error::{PkgError, Result, canonical_dir, read_file_bounded, sanitize_single_line};
use crate::exceptions::{
    Check, Exception, LoadTarget, PrefixExceptions, accepted_note, failure_text, load_target,
};
use crate::lockfile::normalize_lexical_path;
use crate::materialize::conda::MAX_CONDA_PATHS_BYTES;
use crate::materialize::pypi::MAX_WHEEL_RECORD_BYTES;
use crate::materialize::wheel_identity::is_same_release;
use crate::output::{ErrorReport, Report, serialize_path, serialize_redacted, variant_name};

pub const DEFAULT_R_BATCH_SIZE: usize = 48;
const MAX_JOBS: usize = 1024;
// An import starts with an empty Numba cache, and Numba compiles `umap` and `pynndescent` again:
// `cell2location` needed 38 s alone and more than 60 s beside other checks, on 4 CPUs of linux-64.
const DEFAULT_MODULE_TIMEOUT: Duration = Duration::from_secs(180);
const DEFAULT_R_BATCH_TIMEOUT: Duration = Duration::from_secs(600);
const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(30);

const HEAD_CAPTURE_BYTES: usize = 64 * 1024;
const TAIL_CAPTURE_BYTES: usize = 64 * 1024;
const STREAM_WINDOW_OVERLAP: usize = 128;
const MAX_LOADER_ERROR_BYTES: usize = 4096;
const MAX_TOP_LEVEL_BYTES: usize = 1024 * 1024;
// `materialize` writes the record from the `paths.json` of the package, and the record is larger: it
// names each path two times, with an indent. `google-cloud-sdk` 582.0.0 has 430 bytes for each file.
const MAX_PREFIX_RECORD_BYTES: usize = 4 * MAX_CONDA_PATHS_BYTES;
const MAX_NAMESPACE_DEPTH: usize = 2;
const R_FAIL_PREFIX: &str = "LOAD_CHECK_R_FAIL\t";
const R_DONE_PREFIX: &str = "LOAD_CHECK_R_DONE\t";

// CPython gives this message only after `dlopen` opened the file and the file has no `PyInit_`
// symbol. `name` is the module whose file it opened, thus a broken extension in a package fails.
// The ABI tag in the name of a file, such as `x.abi3.so`, says that the file is an extension.
// An `ImportError` of Python 2.7 has no `name` and no `path`.
const PYTHON_DRIVER_SCRIPT: &str = r#"import importlib, sys
name = sys.argv[1]
try:
    if name:
        importlib.import_module(name)
except ImportError as err:
    last = name.rpartition(".")[2]
    no_export = "dynamic module does not define module export function (PyInit_%s)"
    is_library = (getattr(err, "path", None) or "").rpartition("/")[2] == last + ".so"
    if getattr(err, "name", None) != name or str(err) != no_export % last or not is_library:
        raise
"#;

const R_DRIVER_SCRIPT: &str = r#"con <- file("stdin", open = "r")
pkgs <- readLines(con, warn = FALSE)
close(con)
pkgs <- trimws(pkgs)
pkgs <- pkgs[nzchar(pkgs)]
failed <- FALSE
processed <- 0L
for (p in pkgs) {
  err <- tryCatch(
    {
      loadNamespace(p)
      NULL
    },
    error = conditionMessage
  )
  processed <- processed + 1L
  if (!is.null(err)) {
    failed <- TRUE
    cat(sprintf("\nLOAD_CHECK_R_FAIL\t%s\t%s\n", p, gsub("[\r\n]+", " ", err)), file = stderr())
  }
}
cat(sprintf("\nLOAD_CHECK_R_DONE\t%d\n", processed), file = stderr())
if (failed) {
  quit(status = 1L, save = "no")
}
"#;

// CLI load checks prove only that a binary starts and the dynamic loader resolves it.
// Non-zero usage exits pass unless the loader itself reports a missing library or symbol.
const CLI_LOADER_ERROR_PATTERNS: &[&str] = &[
    "error while loading shared libraries",
    "symbol lookup error",
];

#[derive(Debug, Clone)]
pub struct LoadCheckRequest {
    pub prefixes: Vec<PathBuf>,
    pub pkg_cache: Option<PathBuf>,
    pub exceptions: Vec<Exception>,
    /// What an install loads, after one start of each interpreter that it needs. `None` for each
    /// target of the prefixes.
    pub(crate) targets: Option<Targets>,
    /// The prefix of `default`, for a check of `tools`: its programs get the `PATH` of a session, and a
    /// program that does not find its interpreter or its modules is a failure.
    pub(crate) default_prefix: Option<PathBuf>,
    pub r_batch_size: usize,
    pub jobs: usize,
    pub module_timeout: Duration,
    pub r_batch_timeout: Duration,
    pub cli_timeout: Duration,
}

impl LoadCheckRequest {
    pub fn new(
        prefixes: Vec<PathBuf>,
        pkg_cache: Option<PathBuf>,
        r_batch_size: usize,
        jobs: Option<usize>,
    ) -> Result<Self> {
        if prefixes.is_empty() {
            return Err(PkgError::Usage(
                "at least one `--prefix` path is required".to_string(),
            ));
        }
        if r_batch_size == 0 {
            return Err(PkgError::Usage(
                "`--r-batch-size` must be at least 1".to_string(),
            ));
        }
        let resolved_jobs = match jobs {
            Some(0) => {
                return Err(PkgError::Usage("`--jobs` must be at least 1".to_string()));
            }
            Some(n) if n > MAX_JOBS => {
                return Err(PkgError::Usage(format!(
                    "`--jobs` must be at most {MAX_JOBS}"
                )));
            }
            Some(n) => n,
            None => std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(4)
                .min(MAX_JOBS),
        };
        Ok(Self {
            prefixes,
            pkg_cache,
            exceptions: Vec::new(),
            targets: None,
            default_prefix: None,
            r_batch_size,
            jobs: resolved_jobs,
            module_timeout: DEFAULT_MODULE_TIMEOUT,
            r_batch_timeout: DEFAULT_R_BATCH_TIMEOUT,
            cli_timeout: DEFAULT_CLI_TIMEOUT,
        })
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LoadCheckSummary {
    pub prefixes: Vec<PrefixLoadReport>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PrefixLoadReport {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    pub python_modules_checked: usize,
    pub r_namespaces_checked: usize,
    pub r_batches_run: usize,
    pub cli_binaries_checked: usize,
    /// The failures that a row of `--exceptions` accepts.
    pub accepted: Vec<CheckFailure>,
    #[serde(skip)]
    pub(crate) r_batches: RBatches,
    #[serde(skip)]
    pub(crate) starts: Starts,
}

/// The R namespaces of each batch, by the target of a failure of the batch.
pub(crate) type RBatches = BTreeMap<String, Vec<String>>;

impl Report for LoadCheckSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for report in &self.prefixes {
            out.push_str(&format!(
                "load-check ok: {} (python: {}, r: {} in {} batches, cli: {}{})\n",
                report.prefix.display(),
                report.python_modules_checked,
                report.r_namespaces_checked,
                report.r_batches_run,
                report.cli_binaries_checked,
                accepted_note(report.accepted.len())
            ));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckCategory {
    Cli,
    Python,
    R,
}

impl std::fmt::Display for CheckCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&variant_name(self))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct CheckFailure {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    pub category: CheckCategory,
    #[serde(serialize_with = "serialize_redacted")]
    pub target: String,
    #[serde(serialize_with = "serialize_redacted")]
    pub detail: String,
    /// The check itself failed, and no package.
    #[serde(skip)]
    pub(crate) is_of_check: bool,
}

/// The failures of a `load-check` run, with the counts of each prefix.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LoadCheckFailure {
    pub prefixes: Vec<PrefixLoadReport>,
    pub failures: Vec<CheckFailure>,
}

impl std::fmt::Display for LoadCheckFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lines: Vec<String> = self
            .failures
            .iter()
            .map(|failure| {
                format!(
                    "  [{}] {} ({}): {}",
                    failure.category,
                    sanitize_single_line(&failure.target),
                    sanitize_single_line(&failure.prefix.display().to_string()),
                    render_detail(&failure.detail)
                )
            })
            .collect();
        f.write_str(&lines.join("\n"))
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum LoadCheckResult {
    Passed(LoadCheckSummary),
    Failed(LoadCheckFailure),
    Error { error: ErrorReport },
}

impl LoadCheckResult {
    pub fn from_run(run: Result<LoadCheckSummary>) -> Self {
        match run {
            Ok(summary) => Self::Passed(summary),
            Err(PkgError::LoadCheck(failure)) => Self::Failed(failure),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

#[derive(Debug, Default)]
struct CapturedStream {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    truncated: bool,
    /// The first loader error, from its pattern to the end of its line.
    loader_error: Option<String>,
    r_fail_lines: Vec<String>,
    r_fail_lines_overflowed: bool,
    r_done_count: Option<usize>,
}

impl CapturedStream {
    // The indent of the first line stays: without it, an indented traceback looks like one whose
    // exception is a line of a frame.
    fn render(&self) -> String {
        let text = |bytes: &[u8]| {
            String::from_utf8_lossy(bytes)
                .trim_start_matches(['\r', '\n'])
                .trim_end()
                .to_string()
        };
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if !self.truncated {
            return text(&[self.head.as_slice(), &tail].concat());
        }
        let gap = "...(truncated)...".to_string();
        let mut parts = vec![text(&self.head), gap.clone()];
        if let Some(line) = &self.loader_error {
            parts.extend([line.clone(), gap]);
        }
        parts.push(text(&tail));
        parts.retain(|part| !part.is_empty());
        parts.join("\n")
    }
}

struct CommandResult {
    status: ExitStatus,
    stdout: CapturedStream,
    stderr: CapturedStream,
}

pub(crate) struct WorkerScratch {
    root: TempDir,
    pub(crate) cwd: PathBuf,
    pub(crate) home: PathBuf,
    tmp: PathBuf,
    mpl: PathBuf,
    numba: PathBuf,
    xdg: PathBuf,
}

impl WorkerScratch {
    fn new() -> std::result::Result<Self, String> {
        Self::new_in(&std::env::temp_dir())
    }

    pub(crate) fn new_in(folder: &Path) -> std::result::Result<Self, String> {
        let root = TempDir::new_in(folder)
            .map_err(|err| format!("failed to create scratch dir: {err}"))?;
        let cwd = root.path().join("cwd");
        let home = root.path().join("home");
        let tmp = root.path().join("tmp");
        let mpl = root.path().join("mpl");
        let numba = root.path().join("numba");
        let xdg = root.path().join("xdg");
        for dir in [&cwd, &home, &tmp, &mpl, &numba, &xdg] {
            fs::create_dir_all(dir)
                .map_err(|err| format!("failed to create scratch subdir: {err}"))?;
        }
        Ok(Self {
            root,
            cwd,
            home,
            tmp,
            mpl,
            numba,
            xdg,
        })
    }
}

pub async fn run_load_check(request: LoadCheckRequest) -> Result<LoadCheckSummary> {
    if request.prefixes.is_empty() {
        return Err(PkgError::Usage(
            "at least one `--prefix` path is required".to_string(),
        ));
    }
    if request.r_batch_size == 0 {
        return Err(PkgError::Usage(
            "`--r-batch-size` must be at least 1".to_string(),
        ));
    }
    if request.jobs == 0 || request.jobs > MAX_JOBS {
        return Err(PkgError::Usage(format!(
            "`--jobs` must be between 1 and {MAX_JOBS}"
        )));
    }

    let canonical_prefixes = resolve_prefix_dirs(&request.prefixes)?;
    let pkg_cache = resolve_pkg_cache(request.pkg_cache.as_deref(), &canonical_prefixes)?;
    // The working directory of a program is another one.
    let default_prefix = request.default_prefix.as_deref();
    let default_prefix = default_prefix
        .map(|prefix| canonical_dir(prefix, "--env-prefix"))
        .transpose()?;
    let of_path: Vec<_> = default_prefix.iter().chain(&canonical_prefixes).collect();
    let path_env = production_path(&of_path)?;

    let semaphore = Arc::new(Semaphore::new(request.jobs));
    let mut reports = Vec::with_capacity(canonical_prefixes.len());
    let mut all_failures = BTreeSet::new();

    for prefix in &canonical_prefixes {
        let (mut report, mut failures) = check_single_prefix(
            Roots {
                prefix,
                pkg_cache: pkg_cache.as_deref(),
            },
            &request,
            &path_env,
            Arc::clone(&semaphore),
        )
        .await?;
        let reader = PrefixReader {
            roots: Roots {
                prefix,
                pkg_cache: pkg_cache.as_deref(),
            },
            category: CheckCategory::Cli,
        };
        report.accepted =
            PrefixExceptions::for_prefix(&request.exceptions, Check::LoadCheck, &reader).accept(
                &mut failures,
                |row, failure| {
                    (failure.category, failure.target.clone()) == row_target(row)
                        && failure_text(&failure.detail) == row.failure
                },
                // The time of a program depends on the machine.
                |row| {
                    let limit = match row_target(row).0 {
                        CheckCategory::Cli => request.cli_timeout,
                        CheckCategory::Python | CheckCategory::R => request.module_timeout,
                    };
                    row.failure == time_limit_detail(limit)
                },
                |row, detail| {
                    let (category, target) = row_target(row);
                    CheckFailure {
                        prefix: prefix.clone(),
                        category,
                        target,
                        detail,
                        is_of_check: false,
                    }
                },
                |failure| failure,
            );
        reports.push(report);
        all_failures.extend(failures);
    }

    if !all_failures.is_empty() {
        return Err(PkgError::LoadCheck(LoadCheckFailure {
            prefixes: reports,
            failures: all_failures.into_iter().collect(),
        }));
    }

    Ok(LoadCheckSummary { prefixes: reports })
}

pub(crate) fn row_target(row: &Exception) -> (CheckCategory, String) {
    match load_target(&row.file) {
        Some(LoadTarget::PythonModule(module)) => (CheckCategory::Python, module),
        // `read_exceptions` refuses a `load-check` row without a target.
        Some(LoadTarget::Program) | None => (
            CheckCategory::Cli,
            cli_target(Path::new(&row.file), &row.package),
        ),
    }
}

fn cli_target(rel_path: &Path, package: &str) -> String {
    format!("{} (package `{package}`)", rel_path.display())
}

/// The path of the program in a `cli_target`. A target that is a path stays as it is.
pub(crate) fn program_of_target(target: &str) -> &str {
    target
        .split_once(" (package `")
        .map_or(target, |(path, _)| path)
}

const SEMAPHORE_CLOSED: &str = "worker semaphore closed unexpectedly";
const R_BATCH_NOT_FINISHED: &str = "R batch did not finish all";

fn r_batch_label(index: usize, batch: &[String]) -> String {
    format!(
        "batch-{} ({}..{})",
        index + 1,
        batch.first().map(String::as_str).unwrap_or(""),
        batch.last().map(String::as_str).unwrap_or(""),
    )
}

/// A failure of the check itself, which belongs to no package.
fn worker_failure(prefix: &Path, category: CheckCategory, detail: String) -> CheckFailure {
    CheckFailure {
        prefix: prefix.to_path_buf(),
        category,
        target: "<worker>".to_string(),
        detail,
        is_of_check: true,
    }
}

/// What the check loads in one prefix. A program has the name of its package.
#[derive(Debug, Clone)]
pub(crate) struct Targets {
    pub(crate) modules: Vec<String>,
    pub(crate) namespaces: Vec<String>,
    pub(crate) programs: BTreeMap<PathBuf, String>,
}

/// The targets of a prefix with the conda packages `conda`.
pub(crate) fn discover_targets(
    roots: Roots<'_>,
    conda: &[PrefixRecord],
) -> (Targets, Vec<CheckFailure>) {
    let (modules, mut failures) = discover_python_modules(roots);
    let (namespaces, of_r) = discover_r_namespaces(roots);
    failures.extend(of_r);
    let targets = Targets {
        modules,
        namespaces,
        programs: cli_binaries(conda),
    };
    (targets, failures)
}

/// The normalized name of the wheel of a `.dist-info` folder.
pub(crate) fn wheel_name(dist_info: &Path) -> Option<String> {
    let name = dist_info.file_name()?.to_str()?.split('-').next()?;
    let name = uv_normalize::PackageName::from_str(name).ok()?;
    Some(name.to_string())
}

/// A path of `RECORD`, which starts in `site-packages`, relative to the prefix. A file in `bin/`
/// has `..` in its path.
pub(crate) fn installed_wheel_file(prefix: &Path, dist_info: &Path, path: &str) -> Option<PathBuf> {
    let file = normalize_lexical_path(&dist_info.join("..").join(path));
    file.strip_prefix(prefix).ok().map(Path::to_path_buf)
}

async fn check_single_prefix(
    roots: Roots<'_>,
    request: &LoadCheckRequest,
    path_env: &OsStr,
    semaphore: Arc<Semaphore>,
) -> Result<(PrefixLoadReport, BTreeSet<CheckFailure>)> {
    let prefix = roots.prefix;
    let (targets, failures) = match &request.targets {
        Some(targets) => (targets.clone(), Vec::new()),
        None => {
            let reader = PrefixReader {
                roots,
                category: CheckCategory::Cli,
            };
            let mut of_conda = Vec::new();
            let conda = reader.conda_records(&mut of_conda);
            let (targets, mut failures) = discover_targets(roots, &conda);
            failures.extend(of_conda);
            (targets, failures)
        }
    };
    let mut failures = BTreeSet::from_iter(failures);
    check_python_modules(
        roots,
        &targets.modules,
        request,
        path_env,
        Arc::clone(&semaphore),
        &mut failures,
    )
    .await;

    let r_phase = check_r_namespaces(
        roots,
        &targets.namespaces,
        request,
        path_env,
        Arc::clone(&semaphore),
        &mut failures,
    )
    .await;
    let r_batches_run = match r_phase {
        Err(err) if !failures.is_empty() => {
            // The code of a module can cause this error, and its own failure must stay in the result.
            failures.insert(CheckFailure {
                prefix: prefix.to_path_buf(),
                category: CheckCategory::R,
                target: "bin/Rscript".to_string(),
                detail: err.to_string(),
                is_of_check: true,
            });
            0
        }
        r_phase => r_phase?,
    };

    let (cli_checked, starts) = check_cli_binaries(
        roots,
        &targets.programs,
        path_env,
        request.cli_timeout,
        request.default_prefix.is_some(),
        semaphore,
        &mut failures,
    )
    .await;

    Ok((
        PrefixLoadReport {
            prefix: prefix.to_path_buf(),
            python_modules_checked: targets.modules.len(),
            r_namespaces_checked: targets.namespaces.len(),
            r_batches_run,
            cli_binaries_checked: cli_checked,
            accepted: Vec::new(),
            r_batches: targets
                .namespaces
                .chunks(request.r_batch_size)
                .enumerate()
                .map(|(index, batch)| (r_batch_label(index, batch), batch.to_vec()))
                .collect(),
            starts,
        },
        failures,
    ))
}

pub(crate) type PrefixRead<T> = std::result::Result<T, CheckFailure>;

// The one reader of the paths of a prefix for one category. A path can resolve into the prefix or
// into the package cache root. A failed read is one finding: the target holds the path that the
// category reads, also when the defect is on a parent directory, and the detail holds the action
// and the error. A failed listing gives no entries. An absent path with no dangling symlink on it
// is not a failure, and the caller decides what the absence means.
pub(crate) struct PrefixReader<'a> {
    pub(crate) roots: Roots<'a>,
    pub(crate) category: CheckCategory,
}

impl PrefixReader<'_> {
    fn finding(&self, path: &Path, detail: impl Into<String>) -> CheckFailure {
        CheckFailure {
            prefix: self.roots.prefix.to_path_buf(),
            category: self.category,
            target: display_rel(path, self.roots.prefix),
            detail: detail.into(),
            is_of_check: false,
        }
    }

    fn failure(&self, path: &Path, action: &str, err: impl std::fmt::Display) -> CheckFailure {
        self.finding(path, format!("{action}: {err}"))
    }

    // A symlink on the path whose target is absent fails, because the module or file that the path
    // names fails at load time.
    fn metadata(&self, path: &Path) -> PrefixRead<Option<fs::Metadata>> {
        match fs::metadata(path) {
            Ok(meta) => Ok(Some(meta)),
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if self.has_dangling_symlink(path) {
                    Err(self.failure(path, "read metadata", "dangling symlink on the path"))
                } else {
                    Ok(None)
                }
            }
            Err(err) => Err(self.failure(path, "read metadata", err)),
        }
    }

    fn has_dangling_symlink(&self, path: &Path) -> bool {
        let Some((root, rel)) = self.roots.holding(path) else {
            return false;
        };
        let mut current = root.to_path_buf();
        rel.components().any(|component| {
            current.push(component);
            fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink())
                && fs::metadata(&current).is_err()
        })
    }

    // `None` when the path is absent or is not a directory.
    fn dir(&self, dir: &Path) -> PrefixRead<Option<PathBuf>> {
        match self.metadata(dir)? {
            Some(meta) if meta.is_dir() => self.resolve(dir).map(Some),
            _ => Ok(None),
        }
    }

    fn list(&self, dir: &Path) -> PrefixRead<Vec<(PathBuf, OsString)>> {
        let fail = |err| self.failure(dir, "list directory", err);
        fs::read_dir(dir)
            .map_err(fail)?
            .map(|entry| {
                entry
                    .map(|entry| (entry.path(), entry.file_name()))
                    .map_err(fail)
            })
            .collect()
    }

    fn resolve(&self, path: &Path) -> PrefixRead<PathBuf> {
        let canonical =
            fs::canonicalize(path).map_err(|err| self.failure(path, "resolve path", err))?;
        if !self.roots.contains(&canonical) {
            return Err(self.failure(
                path,
                "resolve path",
                format_args!("symlink escapes prefix to `{}`", canonical.display()),
            ));
        }
        Ok(canonical)
    }

    fn read_to_string(&self, path: &Path, max_bytes: usize) -> PrefixRead<String> {
        let canonical = self.resolve(path)?;
        // The messages of `read_file_bounded` hold the path, which the target of the finding
        // already holds.
        read_file_bounded(&canonical, max_bytes).map_err(|err| {
            if let PkgError::Io { source, .. } = &err {
                self.failure(path, "read file", source)
            } else if matches!(err, PkgError::Usage(_)) {
                self.failure(
                    path,
                    "read file",
                    format_args!("larger than {max_bytes} bytes"),
                )
            } else {
                self.failure(path, "read file", err)
            }
        })
    }

    pub(crate) fn conda_records(&self, failures: &mut Vec<CheckFailure>) -> Vec<PrefixRecord> {
        let Ok(Some(conda_meta)) = self
            .dir(&self.roots.prefix.join("conda-meta"))
            .map_err(|f| failures.push(f))
        else {
            return Vec::new();
        };
        let mut json_files = Vec::new();
        for (path, file_name) in self
            .list(&conda_meta)
            .map_err(|f| failures.push(f))
            .unwrap_or_default()
        {
            if !file_name.to_str().is_some_and(|n| n.ends_with(".json")) {
                continue;
            }
            match self.metadata(&path) {
                Ok(Some(meta)) if meta.is_file() => json_files.push(path),
                Ok(_) => failures.push(self.failure(&path, "read file", "not a file")),
                Err(failure) => failures.push(failure),
            }
        }
        json_files.sort();

        let mut records = Vec::new();
        for json_path in json_files {
            let Ok(raw) = self
                .read_to_string(&json_path, MAX_PREFIX_RECORD_BYTES)
                .map_err(|f| failures.push(f))
            else {
                continue;
            };
            match PrefixRecord::from_str(&raw) {
                Ok(record) => records.push(record),
                Err(err) => {
                    failures.push(self.failure(&json_path, "parse conda PrefixRecord", err));
                }
            }
        }
        records
    }

    fn site_packages(&self, failures: &mut Vec<CheckFailure>) -> Vec<PathBuf> {
        let Ok(Some(lib_dir)) = self
            .dir(&self.roots.prefix.join("lib"))
            .map_err(|f| failures.push(f))
        else {
            return Vec::new();
        };
        let mut dirs = Vec::new();
        for (path, name) in self
            .list(&lib_dir)
            .map_err(|f| failures.push(f))
            .unwrap_or_default()
        {
            if !name.to_str().is_some_and(|name| name.starts_with("python")) {
                continue;
            }
            if let Ok(Some(canon)) = self
                .dir(&path.join("site-packages"))
                .map_err(|f| failures.push(f))
            {
                dirs.push(canon);
            }
        }
        dirs.sort();
        dirs.dedup();
        dirs
    }

    pub(crate) fn dist_infos(&self, failures: &mut Vec<CheckFailure>) -> Vec<PathBuf> {
        let mut dist_infos = Vec::new();
        for dir in self.site_packages(failures) {
            let entries = self.list(&dir).map_err(|f| failures.push(f));
            dist_infos.extend(
                entries
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(path, name)| {
                        name.to_str()?.ends_with(".dist-info").then_some(path)
                    }),
            );
        }
        dist_infos.sort();
        dist_infos
    }

    /// The files of a wheel, relative to `site-packages`.
    pub(crate) fn wheel_files(&self, dist_info: &Path) -> PrefixRead<Vec<String>> {
        let record = dist_info.join("RECORD");
        let text = self.read_to_string(&record, MAX_WHEEL_RECORD_BYTES)?;
        let entries = read_record(text.as_bytes())
            .map_err(|err| self.failure(&record, "parse wheel RECORD", err))?;
        Ok(entries.into_iter().map(|entry| entry.path).collect())
    }

    /// Each other file that Python can import as the module of `file`.
    pub(crate) fn other_module_files(&self, file: &Path, module: &str) -> Vec<String> {
        let last = module.rsplit('.').next().unwrap_or(module);
        let path = self.roots.prefix.join(file);
        let is_init = file
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(is_init_module_file);
        let Some(parent) = path.ancestors().nth(if is_init { 2 } else { 1 }) else {
            return Vec::new();
        };
        let named = |dir: &Path, is_module: &dyn Fn(&str) -> bool| -> Vec<PathBuf> {
            self.list(dir)
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, name)| name.to_str().is_some_and(is_module))
                .map(|(path, _)| path)
                .collect()
        };
        let mut files = named(parent, &|name| python_module_stem(name) == Some(last));
        files.extend(named(&parent.join(last), &is_init_module_file));
        files.retain(|other| *other != path);
        files
            .iter()
            .map(|other| display_rel(other, self.roots.prefix))
            .collect()
    }
}

/// The packages that have a record in a prefix.
pub(crate) struct InstalledPackages {
    pub(crate) conda: Vec<PrefixRecord>,
    /// The `.dist-info` folder of each wheel, without the ones of a conda package.
    pub(crate) wheels: Vec<PathBuf>,
}

impl InstalledPackages {
    /// The packages of a prefix with the conda packages `conda`.
    pub(crate) fn read(
        reader: &PrefixReader<'_>,
        conda: Vec<PrefixRecord>,
        failures: &mut Vec<CheckFailure>,
    ) -> Self {
        let of_conda: HashSet<PathBuf> = conda
            .iter()
            .flat_map(|record| conda_dist_infos(reader.roots.prefix, record))
            .collect();
        let mut wheels = reader.dist_infos(failures);
        wheels.retain(|dist_info| !of_conda.contains(dist_info));
        Self { conda, wheels }
    }

    /// The first package that only the prefix or only the lockfile has.
    pub(crate) fn difference(
        &self,
        locked_conda: &[RepoDataRecord],
        locked_pypi: &[PypiPackageData],
    ) -> Option<String> {
        let mut conda: BTreeMap<Option<Sha256Hash>, &str> = BTreeMap::new();
        for record in &self.conda {
            let package = &record.repodata_record.package_record;
            let name = package.name.as_normalized();
            if conda.insert(package.sha256, name).is_some() {
                return Some(format!("`{name}` has two records"));
            }
        }
        for record in locked_conda {
            let package = &record.package_record;
            if package.sha256.is_none() || conda.remove(&package.sha256).is_none() {
                let name = package.name.as_normalized();
                return Some(format!("the archive of `{name}` is not there"));
            }
        }
        let mut wheels: BTreeMap<uv_normalize::PackageName, uv_pep440::Version> = BTreeMap::new();
        for dist_info in &self.wheels {
            let name = dist_info.file_name().unwrap_or_default().to_string_lossy();
            let is_new = wheel_name_and_version(&name)
                .is_some_and(|(name, version)| wheels.insert(name, version).is_none());
            if !is_new {
                return Some(format!("`{name}` is no wheel of the lockfile"));
            }
        }
        for package in locked_pypi {
            let name = package.name().to_string();
            let version = package.version_string();
            let found = uv_normalize::PackageName::from_str(&name)
                .ok()
                .and_then(|name| wheels.remove(&name));
            let locked = uv_pep440::Version::from_str(&version).ok();
            let is_same = found
                .zip(locked)
                .is_some_and(|(found, locked)| is_same_release(&found, &locked));
            if !is_same {
                return Some(format!("the wheel `{name} {version}` is not there"));
            }
        }
        let more = conda.into_values().map(ToString::to_string);
        let more = more.chain(wheels.into_keys().map(|name| name.to_string()));
        more.map(|name| format!("`{name}` is no package of the lockfile"))
            .next()
    }
}

fn wheel_name_and_version(
    dist_info: &str,
) -> Option<(uv_normalize::PackageName, uv_pep440::Version)> {
    let (name, version) = dist_info.strip_suffix(".dist-info")?.split_once('-')?;
    Some((name.parse().ok()?, version.parse().ok()?))
}

/// The files of a conda package, relative to the prefix, without its directories.
pub(crate) fn conda_files(record: &PrefixRecord) -> impl Iterator<Item = &Path> {
    let paths = &record.paths_data.paths;
    paths
        .iter()
        .filter(|entry| entry.path_type != PathType::Directory)
        .map(|entry| entry.relative_path.as_path())
        .chain(
            record
                .files
                .iter()
                .filter(|_| paths.is_empty())
                .map(PathBuf::as_path),
        )
}

/// The `.dist-info` folders of a conda package, which need no `RECORD`.
pub(crate) fn conda_dist_infos(prefix: &Path, record: &PrefixRecord) -> HashSet<PathBuf> {
    conda_files(record)
        .filter_map(Path::parent)
        .filter(|dir| dir.extension() == Some(OsStr::new("dist-info")))
        .map(|dir| prefix.join(dir))
        .collect()
}

pub(crate) fn python_module_stem(file_name: &str) -> Option<&str> {
    if let Some(stem) = file_name.strip_suffix(".py") {
        Some(stem)
    } else if file_name.ends_with(".so") {
        file_name.split_once('.').map(|(stem, _)| stem)
    } else {
        None
    }
}

fn is_importable_name(name: &str) -> bool {
    is_valid_python_ident(name) && !is_skipped_python_module(name)
}

fn discover_python_modules(roots: Roots<'_>) -> (Vec<String>, Vec<CheckFailure>) {
    let reader = PrefixReader {
        roots,
        category: CheckCategory::Python,
    };
    let mut failures = Vec::new();
    let mut modules = BTreeSet::new();
    for sp_dir in reader.site_packages(&mut failures) {
        let entries = reader
            .list(&sp_dir)
            .map_err(|f| failures.push(f))
            .unwrap_or_default();
        let first_name = |path: &str| path.split(['/', '.']).next().map(str::to_string);
        let installed: HashSet<String> = entries
            .iter()
            .filter_map(|(_, name)| first_name(name.to_str()?))
            .collect();
        for (path, file_name) in entries {
            let Ok(Some(meta)) = reader.metadata(&path).map_err(|f| failures.push(f)) else {
                continue;
            };
            let Some(name) = file_name.to_str() else {
                continue;
            };

            if meta.is_dir() && name.ends_with(".dist-info") {
                let top_level = path.join("top_level.txt");
                if let Ok(Some(meta)) = reader.metadata(&top_level).map_err(|f| failures.push(f))
                    && meta.is_file()
                    && let Ok(content) = reader
                        .read_to_string(&top_level, MAX_TOP_LEVEL_BYTES)
                        .map_err(|f| failures.push(f))
                {
                    let (present, mut absent): (Vec<String>, Vec<String>) = content
                        .lines()
                        .map(|line| line.trim().replace('/', "."))
                        .filter(|module| {
                            is_valid_python_module_name(module) && !is_skipped_python_module(module)
                        })
                        .partition(|module| {
                            module
                                .split('.')
                                .next()
                                .is_some_and(|top| installed.contains(top))
                        });
                    // `setuptools` also lists directories of the source tree that the wheel does
                    // not have. A name in `RECORD` is a module that is gone, and a distribution
                    // with no file for each of its names is broken.
                    if !present.is_empty() && !absent.is_empty() {
                        let recorded: HashSet<String> = reader
                            .wheel_files(&path)
                            .map_err(|f| failures.push(f))
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|file| first_name(file))
                            .collect();
                        absent.retain(|module| {
                            first_name(module).is_some_and(|top| recorded.contains(&top))
                        });
                    }
                    modules.extend(present.into_iter().chain(absent));
                }
            } else if meta.is_dir() && is_importable_name(name) {
                if let Ok(canon_dir) = reader.resolve(&path).map_err(|f| failures.push(f)) {
                    collect_python_dir_modules(
                        &reader,
                        &canon_dir,
                        name,
                        0,
                        &mut modules,
                        &mut failures,
                    );
                }
            } else if meta.is_file()
                && let Some(stem) = python_module_stem(name)
                && is_importable_name(stem)
                && reader.resolve(&path).map_err(|f| failures.push(f)).is_ok()
            {
                modules.insert(stem.to_string());
            }
        }
    }

    (modules.into_iter().collect(), failures)
}

fn collect_python_dir_modules(
    reader: &PrefixReader<'_>,
    dir: &Path,
    qualified_name: &str,
    depth: usize,
    modules: &mut BTreeSet<String>,
    failures: &mut Vec<CheckFailure>,
) {
    let mut direct_files: Vec<(PathBuf, String)> = Vec::new();
    let mut child_dirs: Vec<(PathBuf, String)> = Vec::new();
    let mut has_init = false;

    for (child_path, file_name) in reader
        .list(dir)
        .map_err(|f| failures.push(f))
        .unwrap_or_default()
    {
        let Ok(Some(meta)) = reader.metadata(&child_path).map_err(|f| failures.push(f)) else {
            continue;
        };
        let Some(name) = file_name.to_str().map(str::to_string) else {
            continue;
        };

        if meta.is_file() {
            if is_init_module_file(&name) {
                has_init |= reader
                    .resolve(&child_path)
                    .map_err(|f| failures.push(f))
                    .is_ok();
            } else {
                direct_files.push((child_path, name));
            }
        } else if meta.is_dir() && is_importable_name(&name) {
            child_dirs.push((child_path, name));
        }
    }

    if has_init {
        modules.insert(qualified_name.to_string());
        return;
    }

    // PEP 420 namespace package (no `__init__.*`): import direct `.py`/`.so` modules as
    // `{qualified_name}.{stem}` and descend boundedly into valid-identifier subpackages.
    for (file_path, file_name) in direct_files {
        if let Some(stem) = python_module_stem(&file_name)
            && is_importable_name(stem)
            && reader
                .resolve(&file_path)
                .map_err(|f| failures.push(f))
                .is_ok()
        {
            modules.insert(format!("{qualified_name}.{stem}"));
        }
    }

    if depth >= MAX_NAMESPACE_DEPTH {
        return;
    }

    for (child_path, child_name) in child_dirs {
        if let Ok(canon_child) = reader.resolve(&child_path).map_err(|f| failures.push(f)) {
            collect_python_dir_modules(
                reader,
                &canon_child,
                &format!("{qualified_name}.{child_name}"),
                depth + 1,
                modules,
                failures,
            );
        }
    }
}

pub(crate) fn is_init_module_file(name: &str) -> bool {
    name == "__init__.py"
        || name == "__init__.pyc"
        || (name.starts_with("__init__.") && name.ends_with(".so"))
}

fn is_valid_python_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_valid_python_module_name(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(is_valid_python_ident)
}

fn is_skipped_python_module(name: &str) -> bool {
    matches!(
        name,
        "__pycache__" | "sitecustomize" | "usercustomize" | "conftest"
    )
}

fn is_valid_r_package_name(name: &str) -> bool {
    if name.len() < 2 || name.ends_with('.') {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic() && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '.')
}

// The first of `bin/python` and `bin/python3` that is a regular file inside the prefix or the
// package cache root. A failed read of a name is a finding, and the search continues with the next
// name.
fn find_python_interpreter(reader: &PrefixReader<'_>) -> (Option<PathBuf>, Vec<CheckFailure>) {
    let mut failures = Vec::new();
    for candidate in ["bin/python", "bin/python3"] {
        let path = reader.roots.prefix.join(candidate);
        let found = match reader.metadata(&path) {
            Ok(Some(meta)) if meta.is_file() => reader.resolve(&path).map(|_| true),
            Ok(_) => Ok(false),
            Err(failure) => Err(failure),
        };
        match found {
            Ok(true) => return (Some(path), failures),
            Ok(false) => {}
            Err(failure) => failures.push(failure),
        }
    }
    (None, failures)
}

async fn check_python_modules(
    roots: Roots<'_>,
    modules: &[String],
    request: &LoadCheckRequest,
    path_env: &OsStr,
    semaphore: Arc<Semaphore>,
    failures: &mut BTreeSet<CheckFailure>,
) {
    if modules.is_empty() {
        return;
    }

    let prefix = roots.prefix;
    let reader = PrefixReader {
        roots,
        category: CheckCategory::Python,
    };
    let (python_bin, read_failures) = find_python_interpreter(&reader);
    let Some(python_bin) = python_bin else {
        if read_failures.is_empty() {
            failures.insert(CheckFailure {
                prefix: prefix.to_path_buf(),
                category: CheckCategory::Python,
                target: "<interpreter>".to_string(),
                detail: format!(
                    "discovered {} Python module(s) in site-packages, but no `bin/python` or `bin/python3` is a regular file inside the prefix",
                    modules.len()
                ),
                is_of_check: true,
            });
        }
        failures.extend(read_failures);
        return;
    };
    failures.extend(read_failures);

    let timeout = request.module_timeout;
    let load = |module_owned: String| {
        let permit = Arc::clone(&semaphore);
        let python_bin = python_bin.clone();
        let prefix_owned = prefix.to_path_buf();
        let path_env = path_env.to_os_string();

        async move {
            let of_worker = |detail| worker_failure(&prefix_owned, CheckCategory::Python, detail);
            let Ok(_guard) = permit.acquire_owned().await else {
                return Some(of_worker(SEMAPHORE_CLOSED.to_string()));
            };

            let scratch = match WorkerScratch::new() {
                Ok(s) => s,
                Err(detail) => return Some(of_worker(detail)),
            };

            let mut cmd = Command::new(&python_bin);
            // No `-I`, because Python 2.7 does not know it. The environment is clear, and `HOME` and the
            // working directory are empty folders, thus nothing from outside of the prefix loads.
            cmd.arg("-c")
                .arg(PYTHON_DRIVER_SCRIPT)
                .arg(&module_owned)
                .current_dir(&scratch.cwd)
                .env_clear()
                .env("PATH", &path_env)
                .env("HOME", &scratch.home)
                .env("TMPDIR", &scratch.tmp)
                .env("LC_ALL", "C")
                .env("MPLBACKEND", "Agg")
                .env("MPLCONFIGDIR", &scratch.mpl)
                .env("NUMBA_CACHE_DIR", &scratch.numba)
                .env("XDG_CACHE_HOME", &scratch.xdg)
                .env("RGL_USE_NULL", "TRUE");
            #[cfg(target_arch = "aarch64")]
            cmd.env("NUMBA_CPU_NAME", "generic");

            match run_command_bounded(cmd, None, timeout, false).await {
                Ok(res) if res.status.success() => None,
                Ok(res) => Some(CheckFailure {
                    prefix: prefix_owned,
                    category: CheckCategory::Python,
                    target: module_owned,
                    detail: format_process_failure(&res),
                    is_of_check: false,
                }),
                Err(err) => Some(CheckFailure {
                    prefix: prefix_owned,
                    category: CheckCategory::Python,
                    target: module_owned,
                    is_of_check: !matches!(err, CommandError::TimedOut(_)),
                    detail: err.into_detail(),
                }),
            }
        }
    };

    if request.targets.is_some()
        && let Some(failure) = load(String::new()).await
    {
        failures.insert(CheckFailure {
            target: "<interpreter>".to_string(),
            is_of_check: true,
            ..failure
        });
        return;
    }
    let mut join_set: JoinSet<_> = modules.iter().cloned().map(load).collect();

    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(Some(failure)) => {
                failures.insert(failure);
            }
            Ok(None) => {}
            Err(err) => {
                let detail = format!("Python load-check task panicked or cancelled: {err}");
                failures.insert(worker_failure(prefix, CheckCategory::Python, detail));
            }
        }
    }
}

fn discover_r_namespaces(roots: Roots<'_>) -> (Vec<String>, Vec<CheckFailure>) {
    let prefix = roots.prefix;
    let reader = PrefixReader {
        roots,
        category: CheckCategory::R,
    };
    let mut failures = Vec::new();
    let Ok(Some(r_lib_dir)) = reader
        .dir(&prefix.join("lib/R/library"))
        .map_err(|f| failures.push(f))
    else {
        return (Vec::new(), failures);
    };

    let mut packages = BTreeSet::new();
    for (path, file_name) in reader
        .list(&r_lib_dir)
        .map_err(|f| failures.push(f))
        .unwrap_or_default()
    {
        let Ok(Some(entry_meta)) = reader.metadata(&path).map_err(|f| failures.push(f)) else {
            continue;
        };
        if !entry_meta.is_dir() {
            continue;
        }
        let Some(name) = file_name.to_str().map(str::to_string) else {
            failures.push(reader.finding(&path, "non-UTF-8 R package directory name"));
            continue;
        };
        if name.starts_with('.') || name.starts_with("00LOCK") {
            continue;
        }
        // R 4.6.2 ships `translations/` with `DESCRIPTION` but no `NAMESPACE`; `loadNamespace`
        // rejects it. Every loadable R package has `NAMESPACE` except built-in `base`.
        let mut is_file = |file: &str| {
            matches!(
                reader.metadata(&path.join(file)).map_err(|f| failures.push(f)),
                Ok(Some(meta)) if meta.is_file()
            )
        };
        let has_description = is_file("DESCRIPTION");
        let has_namespace = name == "base" || is_file("NAMESPACE");
        if has_description && has_namespace {
            if !is_valid_r_package_name(&name) {
                failures.push(reader.finding(&path, "invalid R package directory name"));
                continue;
            }
            match reader.resolve(&path) {
                Ok(_) => {
                    packages.insert(name);
                }
                Err(failure) => failures.push(failure),
            }
        }
    }

    (packages.into_iter().collect(), failures)
}

/// Start a script with R of `prefix`, and with nothing from the environment of this process.
fn r_command(prefix: &Path, path_env: &OsStr, script: &Path, scratch: &WorkerScratch) -> Command {
    let mut cmd = Command::new(prefix.join("bin/Rscript"));
    cmd.arg("--vanilla")
        .arg(script)
        .current_dir(&scratch.cwd)
        .env_clear()
        .env("PATH", path_env)
        .env("HOME", &scratch.home)
        .env("TMPDIR", &scratch.tmp)
        .env("LC_ALL", "C")
        .env("R_MAX_NUM_DLLS", "1000")
        .env("R_LIBS_SITE", prefix.join("lib/R/library"))
        // A path that does not exist, so `${R_HOME}/etc/Renviron` never falls back to a host user
        // library (`~/R/...`).
        .env("R_LIBS_USER", scratch.home.join("no-user-r-lib"))
        .env("RGL_USE_NULL", "TRUE");
    #[cfg(target_arch = "aarch64")]
    cmd.env("NUMBA_CPU_NAME", "generic");
    cmd
}

/// Run a script with R of `prefix`. The error has the output of a script that fails.
pub(crate) async fn run_r(
    prefix: &Path,
    script: &str,
    scratch: &WorkerScratch,
    timeout: Duration,
) -> std::result::Result<(), String> {
    let path_env = production_path(&[&prefix.to_path_buf()]).map_err(|err| err.to_string())?;
    let file = scratch.root.path().join("script.R");
    fs::write(&file, script).map_err(|err| format!("failed to write the script: {err}"))?;
    let cmd = r_command(prefix, &path_env, &file, scratch);
    match run_command_bounded(cmd, None, timeout, false).await {
        Ok(res) if res.status.success() => Ok(()),
        Ok(res) => Err(format_process_failure(&res)),
        Err(err) => Err(err.into_detail()),
    }
}

async fn check_r_namespaces(
    roots: Roots<'_>,
    namespaces: &[String],
    request: &LoadCheckRequest,
    path_env: &OsStr,
    semaphore: Arc<Semaphore>,
    failures: &mut BTreeSet<CheckFailure>,
) -> Result<usize> {
    let batch_size = request.r_batch_size;
    let timeout = request.r_batch_timeout;
    if namespaces.is_empty() {
        return Ok(0);
    }

    let prefix = roots.prefix;
    let reader = PrefixReader {
        roots,
        category: CheckCategory::R,
    };
    let rscript_bin = prefix.join("bin/Rscript");
    let interpreter = match reader.metadata(&rscript_bin) {
        Ok(Some(meta)) if meta.is_file() => reader.resolve(&rscript_bin).map(|_| ()),
        Ok(Some(_)) => Err(reader.finding(&rscript_bin, "the interpreter is not a regular file")),
        Ok(None) => Err(reader.finding(
            &rscript_bin,
            format!(
                "discovered {} R namespace(s) in `lib/R/library`, but the interpreter does not exist",
                namespaces.len()
            ),
        )),
        Err(failure) => Err(failure),
    };
    let no_interpreter = |failure| CheckFailure {
        target: "bin/Rscript".to_string(),
        is_of_check: true,
        ..failure
    };
    if let Err(failure) = interpreter {
        failures.insert(no_interpreter(failure));
        return Ok(0);
    }

    // Isolate the R driver script in its own read-only TempDir created solely for this R phase so
    // Python or CLI workers never see or modify it.
    let script_dir = TempDir::new().map_err(|source| PkgError::Io {
        path: "<load-check-r-script>".to_string(),
        source,
    })?;
    let r_script_path = script_dir.path().join("load_check_r.R");
    fs::write(&r_script_path, R_DRIVER_SCRIPT).map_err(|source| PkgError::Io {
        path: r_script_path.display().to_string(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&r_script_path, fs::Permissions::from_mode(0o400)).map_err(
            |source| PkgError::Io {
                path: r_script_path.display().to_string(),
                source,
            },
        )?;
        fs::set_permissions(script_dir.path(), fs::Permissions::from_mode(0o500)).map_err(
            |source| PkgError::Io {
                path: script_dir.path().display().to_string(),
                source,
            },
        )?;
    }

    let load = |batch_idx: usize, batch_pkgs: Vec<String>| {
        let permit = Arc::clone(&semaphore);
        let r_script_path = r_script_path.clone();
        let prefix_owned = prefix.to_path_buf();
        let path_env = path_env.to_os_string();

        async move {
            let mut batch_failures = Vec::new();
            let batch_label = r_batch_label(batch_idx, &batch_pkgs);
            let of_worker = |detail| worker_failure(&prefix_owned, CheckCategory::R, detail);
            let Ok(_guard) = permit.acquire_owned().await else {
                return vec![of_worker(SEMAPHORE_CLOSED.to_string())];
            };

            let scratch = match WorkerScratch::new() {
                Ok(s) => s,
                Err(detail) => return vec![of_worker(detail)],
            };

            let mut stdin_payload = String::new();
            for pkg in &batch_pkgs {
                stdin_payload.push_str(pkg);
                stdin_payload.push('\n');
            }

            let cmd = r_command(&prefix_owned, &path_env, &r_script_path, &scratch);
            match run_command_bounded(cmd, Some(stdin_payload.into_bytes()), timeout, true).await {
                Ok(res) => {
                    let mut parsed_any = false;
                    for line in &res.stderr.r_fail_lines {
                        if let Some((pkg, msg)) = parse_r_fail_line(line) {
                            parsed_any = true;
                            batch_failures.push(CheckFailure {
                                prefix: prefix_owned.clone(),
                                category: CheckCategory::R,
                                target: pkg,
                                detail: msg,
                                is_of_check: false,
                            });
                        }
                    }
                    if res.stderr.r_fail_lines_overflowed {
                        batch_failures.push(CheckFailure {
                            prefix: prefix_owned.clone(),
                            category: CheckCategory::R,
                            target: batch_label.clone(),
                            detail: "R batch emitted more failure lines than the capture cap"
                                .to_string(),
                            is_of_check: false,
                        });
                    }
                    let expected_count = batch_pkgs.len();
                    let completed_all = res.stderr.r_done_count == Some(expected_count);
                    let abnormal_exit =
                        exit_signal(&res.status).is_some() || res.status.code() != Some(1);
                    if !completed_all {
                        batch_failures.push(CheckFailure {
                            prefix: prefix_owned,
                            category: CheckCategory::R,
                            target: batch_label,
                            detail: format!(
                                "{R_BATCH_NOT_FINISHED} {expected_count} namespaces (completed: {:?}): {}",
                                res.stderr.r_done_count,
                                format_process_failure(&res)
                            ),
                            is_of_check: false,
                        });
                    } else if !res.status.success() && (!parsed_any || abnormal_exit) {
                        batch_failures.push(CheckFailure {
                            prefix: prefix_owned,
                            category: CheckCategory::R,
                            target: batch_label,
                            detail: format_process_failure(&res),
                            is_of_check: false,
                        });
                    }
                }
                Err(err) => {
                    batch_failures.push(CheckFailure {
                        prefix: prefix_owned,
                        category: CheckCategory::R,
                        target: batch_label,
                        is_of_check: !matches!(err, CommandError::TimedOut(_)),
                        detail: err.into_detail(),
                    });
                }
            }
            batch_failures
        }
    };

    if request.targets.is_some() {
        let not_started = load(0, Vec::new()).await;
        if !not_started.is_empty() {
            failures.extend(not_started.into_iter().map(no_interpreter));
            return Ok(0);
        }
    }
    let mut join_set = JoinSet::new();
    for (index, batch) in namespaces.chunks(batch_size).enumerate() {
        join_set.spawn(load(index, batch.to_vec()));
    }
    let batches_run = join_set.len();

    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(batch_failures) => {
                failures.extend(batch_failures);
            }
            Err(err) => {
                let detail = format!("R batch load-check task panicked or cancelled: {err}");
                failures.insert(worker_failure(prefix, CheckCategory::R, detail));
            }
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(script_dir.path(), fs::Permissions::from_mode(0o700)).ok();
        fs::set_permissions(&r_script_path, fs::Permissions::from_mode(0o600)).ok();
    }

    Ok(batches_run)
}

fn parse_r_fail_line(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix(R_FAIL_PREFIX)?;
    let (pkg, msg) = rest.split_once('\t')?;
    let pkg = pkg.trim();
    if pkg.is_empty() {
        return None;
    }
    Some((pkg.to_string(), msg.trim().to_string()))
}

fn cli_binaries(conda: &[PrefixRecord]) -> BTreeMap<PathBuf, String> {
    let mut binaries: BTreeMap<PathBuf, String> = BTreeMap::new();
    for record in conda {
        for rel in conda_files(record).filter(|rel| is_direct_bin_path(rel)) {
            binaries
                .entry(rel.to_path_buf())
                .or_insert_with(|| record.name().as_normalized().to_string());
        }
    }
    binaries
}

// The kernel starts an ELF file and a file with an interpreter line. conda also gives the execute
// bit to text files, such as the configuration file of a compiler.
pub(crate) fn is_program_file(path: &Path) -> std::io::Result<bool> {
    let mut start = Vec::with_capacity(4);
    fs::File::open(path)?.take(4).read_to_end(&mut start)?;
    Ok(start.starts_with(b"\x7fELF") || start.starts_with(b"#!"))
}

/// Whether the check passes over the file of `bin/`, because nothing starts it, or over a link to a
/// folder. An empty file is no such file: the check refuses it.
pub(crate) fn is_no_program(path: &Path, meta: &fs::Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    if !meta.is_file() {
        return Ok(meta.is_dir() && path.is_symlink());
    }
    let is_executable = meta.permissions().mode() & 0o111 != 0;
    Ok(!is_executable || (meta.len() > 0 && !is_program_file(path)?))
}

fn is_direct_bin_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(
        (comps.next(), comps.next(), comps.next()),
        (
            Some(Component::Normal(first)),
            Some(Component::Normal(second)),
            None
        ) if first == "bin"
            && second
                .to_str()
                .is_some_and(|name| !name.is_empty() && !is_conda_lifecycle_hook(name))
    )
}

fn is_conda_lifecycle_hook(name: &str) -> bool {
    name.starts_with('.')
        && (name.ends_with("-pre-link.sh")
            || name.ends_with("-post-link.sh")
            || name.ends_with("-pre-unlink.sh")
            || name.ends_with("-post-unlink.sh"))
}

/// For each target of a program that did not crash, whether the program started.
pub(crate) type Starts = BTreeMap<String, bool>;

enum CliCheckOutcome {
    Ended(String, Option<CheckFailure>),
    Crashed(CheckFailure),
    /// The system cannot start the file, or the file is a link with no target.
    NotStarted(String, CheckFailure),
    PreflightFailed(CheckFailure),
    Skipped,
}

async fn check_cli_binaries(
    roots: Roots<'_>,
    binaries: &BTreeMap<PathBuf, String>,
    path_env: &OsStr,
    timeout: Duration,
    must_start: bool,
    semaphore: Arc<Semaphore>,
    failures: &mut BTreeSet<CheckFailure>,
) -> (usize, Starts) {
    let mut starts = Starts::new();
    if binaries.is_empty() {
        return (0, starts);
    }

    let mut join_set = JoinSet::new();

    for (rel_path, pkg_name) in binaries {
        let permit = Arc::clone(&semaphore);
        let prefix_owned = roots.prefix.to_path_buf();
        let cache_owned = roots.pkg_cache.map(Path::to_path_buf);
        let rel_owned = rel_path.clone();
        let pkg_owned = pkg_name.clone();
        let path_env = path_env.to_os_string();

        join_set.spawn(async move {
            let target = cli_target(&rel_owned, &pkg_owned);
            let of_worker = |detail| {
                let failure = worker_failure(&prefix_owned, CheckCategory::Cli, detail);
                CliCheckOutcome::PreflightFailed(failure)
            };
            let Ok(_guard) = permit.acquire_owned().await else {
                return of_worker(SEMAPHORE_CLOSED.to_string());
            };

            let full_path = prefix_owned.join(&rel_owned);
            let reader = PrefixReader {
                roots: Roots {
                    prefix: &prefix_owned,
                    pkg_cache: cache_owned.as_deref(),
                },
                category: CheckCategory::Cli,
            };
            let installed = match reader.metadata(&full_path) {
                Ok(Some(meta))
                    if !meta.is_file() && !is_no_program(&full_path, &meta).unwrap_or(false) =>
                {
                    Err(reader.finding(&full_path, "installed `bin/*` entry is not a regular file"))
                }
                Ok(Some(meta)) => reader.resolve(&full_path).map(|_| meta),
                Ok(None) => Err(reader.finding(&full_path, "installed executable does not exist")),
                Err(failure) => Err(failure),
            };
            let meta = match installed {
                Ok(meta) => meta,
                Err(failure) if reader.has_dangling_symlink(&full_path) => {
                    let failure = CheckFailure {
                        target: target.clone(),
                        ..failure
                    };
                    return CliCheckOutcome::NotStarted(target, failure);
                }
                Err(failure) => {
                    return CliCheckOutcome::PreflightFailed(CheckFailure { target, ..failure });
                }
            };

            match is_no_program(&full_path, &meta) {
                Ok(true) => return CliCheckOutcome::Skipped,
                Ok(false) => {}
                Err(err) => {
                    return CliCheckOutcome::PreflightFailed(CheckFailure {
                        target,
                        ..reader.failure(&full_path, "read file", err)
                    });
                }
            }
            // `execvp` of glibc starts an empty file with `/bin/sh`, which exits with 0.
            if meta.len() == 0 {
                return CliCheckOutcome::PreflightFailed(CheckFailure {
                    target,
                    ..reader.finding(&full_path, "installed executable is empty")
                });
            }

            let scratch = match WorkerScratch::new() {
                Ok(s) => s,
                Err(detail) => return of_worker(detail),
            };

            let mut cmd = Command::new(&full_path);
            cmd.arg("--help")
                .current_dir(&scratch.cwd)
                .env_clear()
                .env("PATH", &path_env)
                .env("HOME", &scratch.home)
                .env("TMPDIR", &scratch.tmp)
                .env("LC_ALL", "C")
                .env("MPLBACKEND", "Agg")
                .env("MPLCONFIGDIR", &scratch.mpl)
                .env("NUMBA_CACHE_DIR", &scratch.numba)
                .env("XDG_CACHE_HOME", &scratch.xdg)
                .env("RGL_USE_NULL", "TRUE");
            #[cfg(target_arch = "aarch64")]
            cmd.env("NUMBA_CPU_NAME", "generic");

            match run_command_bounded(cmd, None, timeout, false).await {
                Ok(res) => {
                    let failure = |detail| CheckFailure {
                        prefix: prefix_owned,
                        category: CheckCategory::Cli,
                        target: target.clone(),
                        detail,
                        is_of_check: false,
                    };
                    match evaluate_cli_result(&res, false) {
                        Err(detail) => CliCheckOutcome::Crashed(failure(detail)),
                        Ok(()) => {
                            let failure = evaluate_cli_result(&res, must_start).err().map(failure);
                            CliCheckOutcome::Ended(target, failure)
                        }
                    }
                }
                Err(err) => {
                    let failure = |detail, is_of_check| CheckFailure {
                        prefix: prefix_owned,
                        category: CheckCategory::Cli,
                        target: target.clone(),
                        is_of_check,
                        detail,
                    };
                    match err {
                        CommandError::NotStarted(detail) => {
                            let failure = failure(detail, false);
                            CliCheckOutcome::NotStarted(target, failure)
                        }
                        CommandError::TimedOut(detail) => {
                            CliCheckOutcome::Crashed(failure(detail, false))
                        }
                        CommandError::OfCheck(detail) => {
                            CliCheckOutcome::PreflightFailed(failure(detail, true))
                        }
                    }
                }
            }
        });
    }

    let mut executed = 0usize;
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(CliCheckOutcome::Crashed(failure)) => {
                executed += 1;
                failures.insert(failure);
            }
            Ok(CliCheckOutcome::Ended(target, failure)) => {
                executed += 1;
                starts.insert(target, failure.is_none());
                failures.extend(failure);
            }
            Ok(CliCheckOutcome::NotStarted(target, failure)) => {
                if must_start {
                    starts.insert(target, false);
                }
                failures.insert(failure);
            }
            Ok(CliCheckOutcome::PreflightFailed(failure)) => {
                failures.insert(failure);
            }
            Ok(CliCheckOutcome::Skipped) => {}
            Err(err) => {
                let detail = format!("CLI load-check task panicked or cancelled: {err}");
                failures.insert(worker_failure(roots.prefix, CheckCategory::Cli, detail));
            }
        }
    }
    (executed, starts)
}

fn evaluate_cli_result(res: &CommandResult, must_start: bool) -> std::result::Result<(), String> {
    if exit_signal(&res.status).is_some()
        || res.status.code().is_none()
        || res.stderr.loader_error.is_some()
        || res.stdout.loader_error.is_some()
        || must_start && !is_started(res)
    {
        return Err(format_process_failure(res));
    }
    Ok(())
}

/// Each other error is one of a program that reads its arguments.
fn is_started(res: &CommandResult) -> bool {
    match res.status.code() {
        Some(0) => true,
        // A shell and `env` do not find the program, or cannot start it.
        Some(126 | 127) => false,
        _ => [&res.stderr, &res.stdout].into_iter().all(|stream| {
            let text = stream.render();
            start_error(&text.lines().collect::<Vec<_>>()).is_none()
        }),
    }
}

/// The message of an interpreter that does not find the script, or a module that the script loads.
fn start_error(lines: &[&str]) -> Option<String> {
    const OF_PYTHON: [&str; 4] = [
        "ModuleNotFoundError",
        "ImportError",
        "DistributionNotFound",
        "PackageNotFoundError",
    ];
    const TEXTS: [&[&str]; 9] = [
        &["python", ": can't open file '"],
        &["python", ": No module named "],
        &["Can't locate ", " in @INC"],
        &["Can't open perl script "],
        &["there is no package called "],
        &["Fatal error: cannot open file '"],
        &["Could not find or load main class "],
        &["Unable to access jarfile "],
        &["cannot load such file -- "],
    ];
    let is_absent = |error: &String| {
        let class = error.split(':').next().unwrap_or_default();
        OF_PYTHON.iter().any(|of| class.ends_with(of))
    };
    python_error(lines).filter(is_absent).or_else(|| {
        let is_text = |line: &&&str| {
            let mut texts = TEXTS.iter();
            texts.any(|parts| parts.iter().all(|part| line.contains(part)))
        };
        lines.iter().find(is_text).map(ToString::to_string)
    })
}

enum CommandError {
    /// The system refuses the file of the program.
    NotStarted(String),
    TimedOut(String),
    /// The check cannot start a process or read its output.
    OfCheck(String),
}

impl CommandError {
    fn into_detail(self) -> String {
        match self {
            Self::NotStarted(s) | Self::TimedOut(s) | Self::OfCheck(s) => s,
        }
    }

    fn of_spawn(err: &std::io::Error) -> Self {
        // `ErrorKind` has no stable name for `ENOEXEC`.
        const ENOEXEC: i32 = 8;
        let is_of_file = matches!(
            err.kind(),
            ErrorKind::NotFound | ErrorKind::PermissionDenied
        ) || err.raw_os_error() == Some(ENOEXEC);
        let detail = format!("failed to spawn process: {err}");
        if is_of_file {
            Self::NotStarted(detail)
        } else {
            Self::OfCheck(detail)
        }
    }
}

async fn run_command_bounded(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    collect_r_markers: bool,
) -> std::result::Result<CommandResult, CommandError> {
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|err| CommandError::of_spawn(&err))?;

    let child_stdin = child.stdin.take();
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| CommandError::OfCheck("child stdout pipe unavailable".to_string()))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| CommandError::OfCheck("child stderr pipe unavailable".to_string()))?;

    let mut stdout = CapturedStream::default();
    let mut stderr = CapturedStream::default();
    let run_future = async {
        let write_stdin = async move {
            if let (Some(mut pipe), Some(bytes)) = (child_stdin, stdin_bytes) {
                if let Err(err) = pipe.write_all(&bytes).await
                    && err.kind() != ErrorKind::BrokenPipe
                {
                    return Err(format!("failed writing stdin: {err}"));
                }
                if let Err(err) = pipe.shutdown().await
                    && err.kind() != ErrorKind::BrokenPipe
                {
                    return Err(format!("failed closing stdin: {err}"));
                }
            }
            Ok::<(), String>(())
        };
        let read_stdout = read_stream_bounded(child_stdout, false, &mut stdout);
        let read_stderr = read_stream_bounded(child_stderr, collect_r_markers, &mut stderr);

        let (stdin_res, stdout_res, stderr_res) =
            tokio::join!(write_stdin, read_stdout, read_stderr);
        let status = child
            .wait()
            .await
            .map_err(|err| format!("failed waiting for process: {err}"))?;
        stdout_res.map_err(|err| format!("failed reading stdout: {err}"))?;
        stderr_res.map_err(|err| format!("failed reading stderr: {err}"))?;
        stdin_res?;
        Ok::<ExitStatus, String>(status)
    };

    let (mut detail, kind): (_, fn(String) -> CommandError) =
        match tokio::time::timeout(timeout, run_future).await {
            Ok(Ok(status)) => {
                return Ok(CommandResult {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(Err(detail)) => (detail, CommandError::OfCheck),
            Err(_) => {
                // Best-effort cleanup on timeout; kill fails only if the child already exited.
                child.kill().await.ok();
                child.wait().await.ok();
                (time_limit_detail(timeout), CommandError::TimedOut)
            }
        };
    // This detail has no other output of the process.
    let loader_errors: Vec<String> = [stderr.loader_error, stdout.loader_error]
        .into_iter()
        .flatten()
        .collect();
    if !loader_errors.is_empty() {
        detail = format!(
            "{detail}: {}",
            indent_child_output(&loader_errors.join("\n"))
        );
    }
    Err(kind(detail))
}

fn time_limit_detail(timeout: Duration) -> String {
    format!("process timed out after {timeout:?}")
}

async fn read_stream_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    collect_r_markers: bool,
    out: &mut CapturedStream,
) -> std::io::Result<()> {
    let mut buf = [0u8; 8192];
    let mut scan_buf: Vec<u8> = Vec::with_capacity(STREAM_WINDOW_OVERLAP + buf.len());
    let mut line_buf: Vec<u8> = Vec::new();
    let mut loader_error_ended = false;

    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];

        if collect_r_markers {
            collect_r_markers_from_chunk(chunk, &mut line_buf, out);
        }

        let head_remaining = HEAD_CAPTURE_BYTES.saturating_sub(out.head.len());
        let take = head_remaining.min(chunk.len());
        if take > 0 {
            out.head.extend_from_slice(&chunk[..take]);
        }
        if take < chunk.len() && push_tail_ring(&mut out.tail, &chunk[take..]) {
            out.truncated = true;
        }

        if !loader_error_ended {
            scan_buf.extend_from_slice(chunk);
            if let Some(pos) = find_loader_error_pos(&scan_buf) {
                scan_buf.drain(..pos);
                let end = scan_buf.iter().position(|&byte| byte == b'\n');
                let len = end.unwrap_or(scan_buf.len()).min(MAX_LOADER_ERROR_BYTES);
                loader_error_ended = end.is_some() || len == MAX_LOADER_ERROR_BYTES;
                let line = String::from_utf8_lossy(&scan_buf[..len]);
                out.loader_error = Some(line.trim_end().to_string());
            } else if scan_buf.len() > STREAM_WINDOW_OVERLAP {
                let drop_n = scan_buf.len() - STREAM_WINDOW_OVERLAP;
                scan_buf.drain(..drop_n);
            }
        }
    }

    if collect_r_markers && !line_buf.is_empty() {
        flush_r_marker_line(&mut line_buf, out);
    }

    Ok(())
}

fn push_tail_ring(tail: &mut VecDeque<u8>, chunk: &[u8]) -> bool {
    if chunk.len() >= TAIL_CAPTURE_BYTES {
        let dropped = !tail.is_empty() || chunk.len() > TAIL_CAPTURE_BYTES;
        tail.clear();
        tail.extend(&chunk[chunk.len() - TAIL_CAPTURE_BYTES..]);
        return dropped;
    }
    let overflow = tail
        .len()
        .saturating_add(chunk.len())
        .saturating_sub(TAIL_CAPTURE_BYTES);
    if overflow > 0 {
        tail.drain(..overflow);
    }
    tail.extend(chunk);
    overflow > 0
}

fn collect_r_markers_from_chunk(chunk: &[u8], line_buf: &mut Vec<u8>, out: &mut CapturedStream) {
    const MAX_R_LINE_BYTES: usize = 4096;
    for &byte in chunk {
        if byte == b'\n' {
            flush_r_marker_line(line_buf, out);
        } else if line_buf.len() < MAX_R_LINE_BYTES {
            line_buf.push(byte);
        }
    }
}

fn flush_r_marker_line(line_buf: &mut Vec<u8>, out: &mut CapturedStream) {
    const MAX_R_FAIL_LINES: usize = 1024;
    if line_buf.starts_with(R_FAIL_PREFIX.as_bytes()) {
        if out.r_fail_lines.len() < MAX_R_FAIL_LINES {
            let line = String::from_utf8_lossy(line_buf)
                .trim_end_matches('\r')
                .to_string();
            out.r_fail_lines.push(line);
        } else {
            out.r_fail_lines_overflowed = true;
        }
    } else if line_buf.starts_with(R_DONE_PREFIX.as_bytes()) {
        let line = String::from_utf8_lossy(line_buf);
        if let Some(raw_count) = line.trim_end_matches('\r').strip_prefix(R_DONE_PREFIX)
            && let Ok(parsed) = raw_count.trim().parse::<usize>()
        {
            out.r_done_count = Some(parsed);
        }
    }
    line_buf.clear();
}

fn find_loader_error_pos(haystack: &[u8]) -> Option<usize> {
    CLI_LOADER_ERROR_PATTERNS
        .iter()
        .filter_map(|pat| find_subslice(haystack, pat.as_bytes()))
        .min()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn format_process_failure(res: &CommandResult) -> String {
    let status_desc = if let Some(sig) = exit_signal(&res.status) {
        format!("terminated by signal {sig}")
    } else if let Some(code) = res.status.code() {
        format!("exited with status {code}")
    } else {
        "terminated abnormally".to_string()
    };

    let stderr = indent_child_output(&res.stderr.render());
    let stdout = indent_child_output(&res.stdout.render());

    if !stderr.is_empty() && !stdout.is_empty() {
        format!("{status_desc}: {stderr}\n{CHILD_OUTPUT_INDENT}{stdout}")
    } else if !stderr.is_empty() {
        format!("{status_desc}: {stderr}")
    } else if !stdout.is_empty() {
        format!("{status_desc}: {stdout}")
    } else {
        status_desc
    }
}

pub(crate) const CHILD_OUTPUT_INDENT: &str = "      | ";

// Only `indent_child_output` may start a continuation line of a finding. Any other newline in a
// `detail` comes from a path, a record value, or a child message, and must stay on one line.
fn render_detail(detail: &str) -> String {
    let mut segments = detail.split('\n');
    let mut out = sanitize_single_line(segments.next().unwrap_or_default());
    for segment in segments {
        if segment.starts_with(CHILD_OUTPUT_INDENT) {
            out.push('\n');
            out.push_str(&sanitize_single_line(segment));
        } else {
            out.push_str("\\n");
            out.push_str(&sanitize_single_line(segment));
        }
    }
    out
}

const MAX_CAUSE_CHARS: usize = 300;
const TRACEBACK: &str = "Traceback (most recent call last):";

/// The cause of a failure in one line, without a traceback.
pub(crate) fn one_line_cause(detail: &str) -> String {
    let mut lines: Vec<&str> = detail
        .lines()
        .map(|line| line.strip_prefix(CHILD_OUTPUT_INDENT).unwrap_or(line))
        .collect();
    let first = lines.first().copied().unwrap_or_default();
    let of_batch = first.starts_with(R_BATCH_NOT_FINISHED);
    let first = match first.split_once("): ").filter(|_| of_batch) {
        Some((_, of_process)) => of_process,
        None => first,
    };
    let (status, output) = first.split_once(": ").unwrap_or((first, ""));
    let mut cause = first.to_string();
    if first.contains(TRACEBACK) {
        cause = status.to_string();
    }
    // The output explains an exit code. It does not explain a signal or a time limit.
    if status.starts_with("exited with status") {
        lines[0] = output;
        let is_loader_error =
            |line: &&&str| CLI_LOADER_ERROR_PATTERNS.iter().any(|of| line.contains(of));
        if let Some(error) = lines.iter().find(is_loader_error) {
            cause = error.to_string();
        } else if let Some(error) = python_error(&lines) {
            cause = error;
        } else if let Some(error) = start_error(&lines) {
            cause = error;
        }
    }
    let cause = sanitize_single_line(cause.trim());
    cause.chars().take(MAX_CAUSE_CHARS).collect()
}

/// The error after the last traceback that ended the process. An `ExceptionGroup` has an indent in
/// each line, thus it has no such error.
fn python_error(lines: &[&str]) -> Option<String> {
    let is_header = |at: usize| {
        let ignored = ["Exception ignored", "Exception in thread"];
        let before = at.checked_sub(1).map_or("", |before| lines[before]);
        lines[at] == TRACEBACK && !ignored.iter().any(|text| before.contains(text))
    };
    let header = (0..lines.len()).rfind(|at| is_header(*at))?;
    // Python puts an indent before each line of a frame.
    let mut after = lines[header + 1..].iter();
    let error = after.find(|line| !line.is_empty() && !line.starts_with(' '))?;
    // The message can start on a later line.
    let message = after.find(|line| !line.trim().is_empty());
    match message.filter(|_| error.trim_end().ends_with(':')) {
        Some(message) => Some(format!("{} {}", error.trim_end(), message.trim())),
        None => Some(error.to_string()),
    }
}

fn indent_child_output(text: &str) -> String {
    text.replace('\n', &format!("\n{CHILD_OUTPUT_INDENT}"))
}

#[cfg(unix)]
fn exit_signal(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn exit_signal(_status: &ExitStatus) -> Option<i32> {
    None
}

// The `PATH` of `runtime` in ARCHITECTURE.md, with the prefixes of the run: the first prefix in the
// place of `/opt/env`, and each later prefix in the place of `/opt/tools`, last.
fn production_path(prefixes: &[&PathBuf]) -> Result<OsString> {
    let system = [
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
    ]
    .map(PathBuf::from);
    let bin = |prefix: &&PathBuf| prefix.join("bin");
    let dirs = prefixes
        .first()
        .map(bin)
        .into_iter()
        .chain(system)
        .chain(prefixes.iter().skip(1).map(bin));
    std::env::join_paths(dirs).map_err(|_| {
        PkgError::Usage("a `--prefix` path cannot hold `:`, the separator of `PATH`".to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cause_is_the_line_that_explains_the_failure() {
        let frames = "Traceback (most recent call last):\n  File \"a.py\", line 1, in <module>\n    import b\n";
        let absent = "ModuleNotFoundError: No module named 'aiohttp'";
        let git = "ImportError: Failed to initialize: Bad git executable.";
        let loader = "x: error while loading shared libraries: libopenblas.so.0: cannot open shared object file";
        let group = "  + Exception Group Traceback (most recent call last):\n  |   File \"a.py\", line 1\n  | ExceptionGroup: all (1 sub-exception)\n  +-+---------------- 1 ----------------\n    | Traceback (most recent call last):\n    | ValueError: 1\n    +------------------------------------";
        let failed = "exited with status 1: ";
        let long = "x".repeat(MAX_CAUSE_CHARS + 1);
        for (detail, cause) in [
            (format!("{failed}{frames}{absent}"), absent),
            (
                format!(
                    "{failed}{frames}ImportError: Bad git executable.\nmore\n\nThe above exception was the direct cause of the following exception:\n\n{frames}{git}\nThe git executable must be specified:\n    - in $PATH\n\nExample:\n    export GIT_PYTHON_REFRESH=quiet"
                ),
                git,
            ),
            (
                format!(
                    "{failed}{frames}{absent}\nException ignored in: <function Client.__del__ at 0x1>\n{frames}AttributeError: no session"
                ),
                absent,
            ),
            (
                format!(
                    "{failed}Exception in thread Thread-1 (run):\n{frames}OSError: 1\n{frames}{absent}"
                ),
                absent,
            ),
            (
                format!("{failed}{frames}ImportError: \n\nIMPORTANT: PLEASE READ THIS\n\nmore"),
                "ImportError: IMPORTANT: PLEASE READ THIS",
            ),
            (
                format!("{failed}a line before\n{frames}{absent}\r\n").replace(":\n", ":\r\n"),
                absent,
            ),
            (format!("{failed}{group}"), "exited with status 1"),
            (
                format!("exited with status 127: WARNING: ignoring R_HOME\n{loader}"),
                loader,
            ),
            (
                format!(
                    "R batch did not finish all 2 namespaces (completed: None): exited with status 127: WARNING: ignoring R_HOME\n{loader}"
                ),
                loader,
            ),
            (
                format!("{failed}no such option\nusage: x"),
                "exited with status 1: no such option",
            ),
            (
                format!("terminated by signal 11: {frames}{absent}"),
                "terminated by signal 11",
            ),
            (
                "process timed out after 30s".to_string(),
                "process timed out after 30s",
            ),
            (
                "read file: larger than 9 bytes".to_string(),
                "read file: larger than 9 bytes",
            ),
            (
                "a\u{1b}[31m b\u{202e}c\u{61c}\u{ad}\u{e0041}".to_string(),
                "a\\u{1b}[31m b\\u{202e}c\\u{61c}\\u{ad}\\u{e0041}",
            ),
            (long[1..].to_string(), &long[1..]),
            (long.clone(), &long[1..]),
        ] {
            let detail = indent_child_output(&detail);
            assert_eq!(one_line_cause(&detail), cause, "{detail}");
        }
    }

    #[tokio::test]
    async fn a_program_that_does_not_find_its_parts_is_not_started() {
        let absent = "Traceback (most recent call last):\n  File \"a\", line 1, in <module>\nModuleNotFoundError: No module named 'rich'";
        let of_setuptools = "Traceback (most recent call last):\n  File \"a\", line 1, in <module>\npkg_resources.DistributionNotFound: The 'rich' distribution was not found";
        for (code, text, cause) in [
            (1, absent, "ModuleNotFoundError: No module named 'rich'"),
            (
                1,
                of_setuptools,
                "pkg_resources.DistributionNotFound: The 'rich' distribution was not found",
            ),
            (
                2,
                "/opt/env/bin/python3: can't open file '/opt/tools/bin/a.py': [Errno 2] No such file or directory",
                "/opt/env/bin/python3: can't open file '/opt/tools/bin/a.py': [Errno 2] No such file or directory",
            ),
            (
                1,
                "a line\n/opt/env/bin/python3: No module named rich",
                "/opt/env/bin/python3: No module named rich",
            ),
            (
                2,
                "Can't locate AGAT/Omniscient.pm in @INC (you may need to install the AGAT::Omniscient module)",
                "Can't locate AGAT/Omniscient.pm in @INC (you may need to install the AGAT::Omniscient module)",
            ),
            (
                1,
                "Loading\nError in library(optparse) : there is no package called 'optparse'",
                "Error in library(optparse) : there is no package called 'optparse'",
            ),
            (
                2,
                "Fatal error: cannot open file '/a.R': No such file or directory",
                "Fatal error: cannot open file '/a.R': No such file or directory",
            ),
            (
                1,
                "Error: Could not find or load main class a.Main\nCaused by: java.lang.ClassNotFoundException: a.Main",
                "Error: Could not find or load main class a.Main",
            ),
            (
                1,
                "Error: Unable to access jarfile /a.jar",
                "Error: Unable to access jarfile /a.jar",
            ),
            (
                1,
                "a.rb:1:in `require': cannot load such file -- bio (LoadError)",
                "a.rb:1:in `require': cannot load such file -- bio (LoadError)",
            ),
            (
                127,
                "env: 'python3': No such file or directory",
                "exited with status 127: env: 'python3': No such file or directory",
            ),
            (126, "", "exited with status 126"),
            (0, absent, ""),
            (1, "usage: a [-h]", ""),
            (255, "a: unrecognized option '--help'", ""),
            (
                1,
                "Traceback (most recent call last):\n  File \"a\", line 1, in <module>\nFileNotFoundError: --help",
                "",
            ),
        ] {
            for stream in ["", " >&2"] {
                let mut cmd = Command::new("/bin/sh");
                let script = format!("printf '%s\\n' \"$1\"{stream}; exit {code}");
                cmd.args(["-c", &script, "sh", text]);
                let run = run_command_bounded(cmd, None, Duration::from_secs(60), false).await;
                let Ok(run) = run else {
                    panic!("the shell does not run");
                };
                let found = evaluate_cli_result(&run, true).err();
                let found = found.as_deref().map(one_line_cause).unwrap_or_default();
                assert_eq!(found, cause, "{code}: {text}");
                assert!(evaluate_cli_result(&run, false).is_ok(), "{code}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn a_process_that_reaches_the_time_limit_is_a_failure_of_its_package() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 60"]);
        let result = run_command_bounded(cmd, None, Duration::from_millis(50), false).await;
        assert!(matches!(result, Err(CommandError::TimedOut(_))));
    }

    #[test]
    fn a_lack_of_resources_is_no_failure_of_a_program() {
        let is_of_check = |code| {
            let err = std::io::Error::from_raw_os_error(code);
            matches!(CommandError::of_spawn(&err), CommandError::OfCheck(_))
        };
        // ENOENT, ENOEXEC, and EACCES.
        for code in [2, 8, 13] {
            assert!(!is_of_check(code), "{code}");
        }
        // ENOMEM, ENFILE, EMFILE, and EAGAIN of Linux and of macOS.
        for code in [12, 23, 24, 11, 35] {
            assert!(is_of_check(code), "{code}");
        }
    }

    #[test]
    fn python_and_r_name_validation() {
        assert!(is_valid_python_ident("numpy"));
        assert!(is_valid_python_ident("_polars_runtime_32"));
        assert!(!is_valid_python_ident("numpy.libs"));
        assert!(!is_valid_python_ident("numpy-2.5.5.dist-info"));
        assert!(!is_valid_python_ident("123bad"));
        assert!(is_valid_python_module_name("google.protobuf"));
        assert!(!is_valid_python_module_name("..escape"));
        assert!(is_skipped_python_module("__pycache__"));
        assert!(is_skipped_python_module("sitecustomize"));

        assert!(is_valid_r_package_name("base"));
        assert!(is_valid_r_package_name("data.table"));
        assert!(is_valid_r_package_name("Matrix"));
        assert!(!is_valid_r_package_name("bad\tname"));
        assert!(!is_valid_r_package_name("bad\nname"));
        assert!(!is_valid_r_package_name("bad name"));
        assert!(!is_valid_r_package_name("trailing."));
        assert!(!is_valid_r_package_name("9numeric"));
    }

    #[test]
    fn direct_bin_path_filter_skips_only_conda_lifecycle_hooks() {
        assert!(is_direct_bin_path(Path::new("bin/eagle")));
        assert!(is_direct_bin_path(Path::new("bin/samtools")));
        assert!(is_direct_bin_path(Path::new("bin/.hidden-tool")));
        assert!(!is_direct_bin_path(Path::new("bin")));
        assert!(!is_direct_bin_path(Path::new("bin/.pkg-pre-link.sh")));
        assert!(!is_direct_bin_path(Path::new(
            "bin/.gdk-pixbuf-post-link.sh"
        )));
        assert!(!is_direct_bin_path(Path::new(
            "bin/.fontconfig-pre-unlink.sh"
        )));
        assert!(!is_direct_bin_path(Path::new("bin/.pkg-post-unlink.sh")));
        assert!(!is_direct_bin_path(Path::new("bin/sub/helper")));
        assert!(!is_direct_bin_path(Path::new("lib/libhts.so.3")));
        assert!(!is_direct_bin_path(Path::new("../bin/eagle")));
    }

    #[test]
    fn process_failure_indents_multiline_output() {
        #[cfg(unix)]
        {
            let res = CommandResult {
                status: std::process::Command::new("/bin/sh")
                    .args(["-c", "exit 1"])
                    .status()
                    .expect("exit 1 status"),
                stdout: CapturedStream::default(),
                stderr: CapturedStream {
                    head: b"line1\nload-check ok: forged\n  [cli] fake".to_vec(),
                    ..CapturedStream::default()
                },
            };
            let rendered = format_process_failure(&res);
            for continuation in rendered.lines().skip(1) {
                assert!(
                    continuation.starts_with("      | "),
                    "continuation line must be indented: {continuation:?}"
                );
            }
        }
    }

    #[test]
    fn detail_render_keeps_only_indented_child_output_lines() {
        assert_eq!(render_detail("plain"), "plain");
        assert_eq!(render_detail(""), "");
        assert_eq!(
            render_detail("exited with status 1: line1\n      | load-check ok: x\n      | tail"),
            "exited with status 1: line1\n      | load-check ok: x\n      | tail"
        );
        assert_eq!(
            render_detail("x\n      | a\tb\rc\x1b[31md\n  [cli] forged"),
            "x\n      | a\\tb\\rc\\u{1b}[31md\\n  [cli] forged"
        );
        assert_eq!(
            render_detail("failed to access `/p/conda-meta/evil\n  [cli] forged.json`: denied"),
            "failed to access `/p/conda-meta/evil\\n  [cli] forged.json`: denied"
        );
        // A path can at most produce an indented child-output line, never a finding line.
        assert_eq!(
            render_detail("symlink escapes prefix to `/outside\n      | indented`"),
            "symlink escapes prefix to `/outside\n      | indented`"
        );
        assert_eq!(render_detail("a\tb"), "a\\tb");
    }

    #[tokio::test]
    async fn streaming_reader_avoids_duplication_under_128kib_and_preserves_late_soname() {
        let mut mid = vec![b'A'; HEAD_CAPTURE_BYTES];
        mid.extend_from_slice(b"TAIL_MARKER");
        let mut mid_stream = CapturedStream::default();
        read_stream_bounded(&mid[..], false, &mut mid_stream)
            .await
            .expect("read 65 KiB stream");
        assert!(!mid_stream.truncated);
        let mid_rendered = mid_stream.render();
        assert_eq!(mid_rendered.len(), HEAD_CAPTURE_BYTES + "TAIL_MARKER".len());
        assert!(!mid_rendered.contains("...(truncated)..."));
        assert!(mid_rendered.ends_with("TAIL_MARKER"));

        let exact = vec![b'B'; HEAD_CAPTURE_BYTES + TAIL_CAPTURE_BYTES];
        let mut exact_stream = CapturedStream::default();
        read_stream_bounded(&exact[..], false, &mut exact_stream)
            .await
            .expect("read exact 128 KiB stream");
        assert!(!exact_stream.truncated);
        assert_eq!(
            exact_stream.render().len(),
            HEAD_CAPTURE_BYTES + TAIL_CAPTURE_BYTES
        );

        let over = vec![b'C'; HEAD_CAPTURE_BYTES + TAIL_CAPTURE_BYTES + 1];
        let mut over_stream = CapturedStream::default();
        read_stream_bounded(&over[..], false, &mut over_stream)
            .await
            .expect("read 128 KiB + 1 stream");
        assert!(over_stream.truncated);
        assert!(over_stream.render().contains("...(truncated)..."));

        let mut payload = b"Traceback (most recent call last):\n".to_vec();
        payload.extend(std::iter::repeat_n(
            b'x',
            HEAD_CAPTURE_BYTES + TAIL_CAPTURE_BYTES,
        ));
        payload.extend_from_slice(
            b"\ntool: error while loading shared libraries: liblate.so.7: cannot open shared object file: No such file or directory\n",
        );
        let mut stream = CapturedStream::default();
        read_stream_bounded(&payload[..], false, &mut stream)
            .await
            .expect("read bounded stream");
        assert!(stream.truncated);
        assert_eq!(
            stream.loader_error.as_deref(),
            Some(
                "error while loading shared libraries: liblate.so.7: cannot open shared object file: No such file or directory"
            )
        );
        // A read can end inside the line of the loader error.
        let start = b"tool: symbol lookup error: /x/libla";
        let mut split = CapturedStream::default();
        read_stream_bounded(
            AsyncReadExt::chain(&start[..], &b"te.so: undefined symbol: f\nmore"[..]),
            false,
            &mut split,
        )
        .await
        .expect("read a split line");
        assert_eq!(
            split.loader_error.as_deref(),
            Some("symbol lookup error: /x/liblate.so: undefined symbol: f")
        );
        let mut long = b"symbol lookup error".to_vec();
        long.resize(MAX_LOADER_ERROR_BYTES * 3, b'x');
        let mut bounded = CapturedStream::default();
        read_stream_bounded(&long[..], false, &mut bounded)
            .await
            .expect("read a line without an end");
        let kept = bounded.loader_error.map(|line| line.len());
        assert_eq!(kept, Some(MAX_LOADER_ERROR_BYTES));

        let rendered = stream.render();
        assert!(
            rendered.contains("Traceback (most recent call last):"),
            "rendered output missing traceback header: {rendered}"
        );
        assert!(
            rendered.contains("liblate.so.7"),
            "rendered output missing final SONAME: {rendered}"
        );
    }
}
