use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{CStr, OsString};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use goblin::container::{Container, Ctx, Endian};
use goblin::elf::{Dynamic, Elf, ProgramHeader, dynamic, header, program_header};
use walkdir::WalkDir;

use schemars::JsonSchema;
use serde::Serialize;

use crate::error::{PkgError, Result, canonical_dir, sanitize_single_line};
use crate::exceptions::{Check, Exception, PrefixExceptions, accepted_note};
use crate::load_check::{CheckCategory, PrefixReader};
use crate::output::{ErrorReport, Report, serialize_path, serialize_redacted};

const MAX_PHDRS_BYTES: usize = 4 * 1024 * 1024;
const MAX_DYNAMIC_BYTES: usize = 16 * 1024 * 1024;
const MAX_STRTAB_BYTES: usize = 64 * 1024 * 1024;
const MAX_DT_NEEDED_COUNT: usize = 4096;
const MAX_DT_NEEDED_STR_LEN: usize = 1024;
const MAX_RPATH_STR_LEN: usize = 16 * 1024;
const MAX_SEARCH_PATH_SEGMENTS: usize = 256;
const MAX_INHERITED_RPATH_DIRS: usize = 256;

// Runtime ABI floor shipped in barebone `debian:trixie-slim` / `debian:bookworm-slim` (`runtime`):
// 64-bit little-endian glibc (`libc6`), Linux dynamic linkers (matched by ELF `e_machine`), and
// Debian GCC runtime libs (`libgcc-s1`, `libstdc++6`) required by PEP 600 `manylinux` wheels (such
// as `numpy` and `polars`) that carry empty RPATH/RUNPATH. Conda-managed libs (`libz`, `libssl`,
// `libsqlite3`, etc.) are excluded so accidental host linkage fails the audit.
pub const GLIBC_FLOOR_SONAMES: &[&str] = &[
    "ld-linux-aarch64.so.1",
    "ld-linux-x86-64.so.2",
    "libBrokenLocale.so.1",
    "libanl.so.1",
    "libc.so.6",
    "libdl.so.2",
    "libgcc_s.so.1",
    "libm.so.6",
    "libmvec.so.1",
    "libnsl.so.1",
    "libpthread.so.0",
    "libresolv.so.2",
    "librt.so.1",
    "libstdc++.so.6",
    "libutil.so.1",
];

#[derive(Debug, Clone)]
pub struct ElfAuditRequest {
    pub prefixes: Vec<PathBuf>,
    pub pkg_cache: Option<PathBuf>,
    pub exceptions: Vec<Exception>,
}

impl ElfAuditRequest {
    pub fn new(prefixes: Vec<PathBuf>, pkg_cache: Option<PathBuf>) -> Result<Self> {
        if prefixes.is_empty() {
            return Err(PkgError::Usage(
                "at least one `--prefix` path is required".to_string(),
            ));
        }
        Ok(Self {
            prefixes,
            pkg_cache,
            exceptions: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ElfAuditSummary {
    pub prefixes: Vec<PrefixAuditReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ElfFileKind {
    Executable,
    Library,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct AuditedElfFile {
    #[serde(serialize_with = "serialize_redacted")]
    pub file: String,
    pub kind: ElfFileKind,
    pub dynamic: bool,
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub real_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PrefixAuditReport {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    pub elf_files_audited: usize,
    pub elf_files: Vec<AuditedElfFile>,
    /// The failures that a row of `--exceptions` accepts.
    pub accepted: Vec<AuditFailure>,
}

/// The failures of an `elf-audit` run, with the counts of each prefix.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ElfAuditFailure {
    pub prefixes: Vec<PrefixAuditReport>,
    pub failures: Vec<AuditFailure>,
}

impl std::fmt::Display for ElfAuditFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lines: Vec<String> = self
            .failures
            .iter()
            .map(|failure| {
                format!(
                    "  {} [{}]: {}",
                    sanitize_single_line(&failure.file),
                    sanitize_single_line(&failure.prefix.display().to_string()),
                    sanitize_single_line(&failure.detail)
                )
            })
            .collect();
        f.write_str(&lines.join("\n"))
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum ElfAuditResult {
    Passed(ElfAuditSummary),
    Failed(ElfAuditFailure),
    Error { error: ErrorReport },
}

impl ElfAuditResult {
    pub fn from_run(run: Result<ElfAuditSummary>) -> Self {
        match run {
            Ok(summary) => Self::Passed(summary),
            Err(PkgError::ElfAudit(failure)) => Self::Failed(failure),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

impl Report for ElfAuditSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for report in &self.prefixes {
            out.push_str(&format!(
                "elf-audit ok: {} ({} ELF files audited{})\n",
                report.prefix.display(),
                report.elf_files_audited,
                accepted_note(report.accepted.len())
            ));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ElfAbi {
    class: u8,
    data: u8,
    machine: u16,
}

#[derive(Debug, Clone)]
struct ParsedElf {
    real_path: PathBuf,
    abi: ElfAbi,
    is_executable: bool,
    is_program: bool,
    is_dynamic: bool,
    needed: Vec<String>,
    has_runpath: bool,
    own_rpaths: Vec<PathBuf>,
    own_runpaths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct AuditFailure {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    #[serde(serialize_with = "serialize_redacted")]
    pub file: String,
    #[serde(serialize_with = "serialize_redacted")]
    pub detail: String,
}

// The paths that a prefix may resolve into: the prefix, and the read-only package cache that
// `materialize` links the prefix to in symlink mode.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Roots<'a> {
    pub(crate) prefix: &'a Path,
    pub(crate) pkg_cache: Option<&'a Path>,
}

impl<'a> Roots<'a> {
    pub(crate) fn contains(self, canonical: &Path) -> bool {
        self.holding(canonical).is_some()
    }

    // A path of the prefix, as opposed to a path of the cache. Only prefix paths are roots of the
    // graph audit and count in the summary.
    fn in_prefix(self, path: &Path) -> bool {
        path.starts_with(self.prefix)
    }

    // The root that holds the path, and the path relative to that root.
    pub(crate) fn holding<'p>(self, path: &'p Path) -> Option<(&'a Path, &'p Path)> {
        std::iter::once(self.prefix)
            .chain(self.pkg_cache)
            .find_map(|root| Some((root, path.strip_prefix(root).ok()?)))
    }
}

struct PrefixAuditor<'a> {
    roots: Roots<'a>,
    other_prefixes: &'a [PathBuf],
    parsed_elfs: BTreeMap<PathBuf, ParsedElf>,
    dir_entries: HashMap<PathBuf, PathBuf>,
    escaping_entries: HashMap<PathBuf, PathBuf>,
    probed_cache_paths: HashSet<PathBuf>,
    failures: BTreeSet<AuditFailure>,
    visited_prefix: HashSet<(PathBuf, LoadIdentity)>,
    visited_cache: HashSet<LoadIdentity>,
}

// What decides the result of a visit, apart from the inherited `DT_RPATH`: the file, and its own
// search directories after the expansion of `$ORIGIN`. Two load paths of one file in one directory
// are one visit. In two directories with an `$ORIGIN` search path, they are two visits, as `ld.so`
// gives them two `$ORIGIN` values.
type LoadIdentity = (PathBuf, Vec<PathBuf>, Vec<PathBuf>);

impl ParsedElf {
    fn load_identity(&self) -> LoadIdentity {
        (
            self.real_path.clone(),
            self.own_rpaths.clone(),
            self.own_runpaths.clone(),
        )
    }
}

enum ResolveOutcome {
    Resolved(PathBuf),
    EscapingSymlink(PathBuf),
    InvalidElf(PathBuf),
    AbiMismatch(PathBuf),
    InvalidNeeded,
    NotFound,
}

pub fn audit_prefixes(request: &ElfAuditRequest) -> Result<ElfAuditSummary> {
    if request.prefixes.is_empty() {
        return Err(PkgError::Usage(
            "at least one `--prefix` path is required".to_string(),
        ));
    }

    let canonical_prefixes = resolve_prefix_dirs(&request.prefixes)?;
    let pkg_cache = resolve_pkg_cache(request.pkg_cache.as_deref(), &canonical_prefixes)?;
    let mut reports = Vec::with_capacity(canonical_prefixes.len());
    let mut all_failures = BTreeSet::new();

    for (idx, prefix) in canonical_prefixes.iter().enumerate() {
        let other_prefixes: Vec<PathBuf> = canonical_prefixes
            .iter()
            .enumerate()
            .filter(|(other_idx, _)| *other_idx != idx)
            .map(|(_, p)| p.clone())
            .collect();
        let roots = Roots {
            prefix,
            pkg_cache: pkg_cache.as_deref(),
        };
        let (elf_files_audited, elf_files, mut failures) =
            audit_single_prefix(roots, &other_prefixes)?;
        let audit_failure = |file: String, detail: String| AuditFailure {
            prefix: prefix.clone(),
            file,
            detail,
        };
        let reader = PrefixReader {
            roots,
            category: CheckCategory::Cli,
        };
        let accepted = PrefixExceptions::for_prefix(&request.exceptions, Check::ElfAudit, &reader)
            .accept(
                &mut failures,
                |row, failure| failure.file == row.file && failure.detail == row.failure,
                |_| false,
                |row, detail| audit_failure(row.file.clone(), detail),
                |failure| audit_failure(failure.target, failure.detail),
            );
        reports.push(PrefixAuditReport {
            prefix: prefix.clone(),
            elf_files_audited,
            elf_files,
            accepted,
        });
        all_failures.extend(failures);
    }

    if !all_failures.is_empty() {
        return Err(PkgError::ElfAudit(ElfAuditFailure {
            prefixes: reports,
            failures: all_failures.into_iter().collect(),
        }));
    }

    Ok(ElfAuditSummary { prefixes: reports })
}

pub(crate) fn resolve_prefix_dirs(prefixes: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut resolved = Vec::with_capacity(prefixes.len());
    for raw in prefixes {
        let canonical = canonical_dir(raw, "--prefix")?;
        if !resolved.contains(&canonical) {
            resolved.push(canonical);
        }
    }
    Ok(resolved)
}

// A cache root that holds a prefix permits each path below it, the host included. A cache root
// inside a prefix lets another prefix of the run resolve into that prefix.
pub(crate) fn resolve_pkg_cache(
    raw: Option<&Path>,
    canonical_prefixes: &[PathBuf],
) -> Result<Option<PathBuf>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let cache = canonical_dir(raw, "--pkg-cache")?;
    if let Some(prefix) = canonical_prefixes
        .iter()
        .find(|p| p.starts_with(&cache) || cache.starts_with(p))
    {
        return Err(PkgError::Usage(format!(
            "--pkg-cache `{}` overlaps --prefix `{}`",
            raw.display(),
            prefix.display()
        )));
    }
    Ok(Some(cache))
}

pub(crate) fn display_rel(path: &Path, prefix: &Path) -> String {
    let rel = path.strip_prefix(prefix).unwrap_or(path);
    if rel.as_os_str().is_empty() {
        ".".to_string()
    } else {
        rel.display().to_string()
    }
}

// The root directory of the target system of a conda compiler. Only its linker reads it, thus its
// programs never run, and a search path into it finds no library here.
fn is_compiler_sysroot(path: &Path, prefix: &Path) -> bool {
    const SYSROOTS: [&str; 2] = [
        "x86_64-conda-linux-gnu/sysroot",
        "aarch64-conda-linux-gnu/sysroot",
    ];
    path.strip_prefix(prefix)
        .is_ok_and(|rel| SYSROOTS.iter().any(|sysroot| rel == Path::new(sysroot)))
}

// Gives the audited ELF count (`parsed_elfs`), walked prefix ELF entries (including same-dir
// intra-prefix ELF symlink aliases for `compare-ldd.py`, KF54), and failures.
fn audit_single_prefix(
    roots: Roots<'_>,
    other_prefixes: &[PathBuf],
) -> Result<(usize, Vec<AuditedElfFile>, BTreeSet<AuditFailure>)> {
    let mut auditor = PrefixAuditor {
        roots,
        other_prefixes,
        parsed_elfs: BTreeMap::new(),
        dir_entries: HashMap::new(),
        escaping_entries: HashMap::new(),
        probed_cache_paths: HashSet::new(),
        failures: BTreeSet::new(),
        visited_prefix: HashSet::new(),
        visited_cache: HashSet::new(),
    };

    for entry in WalkDir::new(roots.prefix)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| !is_compiler_sysroot(entry.path(), roots.prefix))
    {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                let err_path = err
                    .path()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| roots.prefix.to_path_buf());
                auditor.record_failure(&err_path, format!("directory walk failed: {err}"));
                continue;
            }
        };
        if !entry.file_type().is_dir() {
            auditor.index_entry(entry.path(), entry.file_type());
        }
    }

    auditor.run_graph_audit();

    let mut elf_files: Vec<AuditedElfFile> = auditor
        .parsed_elfs
        .iter()
        .filter(|(path, _)| roots.in_prefix(path))
        .map(|(path, elf)| AuditedElfFile {
            file: display_rel(path, roots.prefix),
            kind: if elf.is_program {
                ElfFileKind::Executable
            } else {
                ElfFileKind::Library
            },
            dynamic: elf.is_dynamic,
            real_path: elf.real_path.clone(),
        })
        .collect();
    let elf_files_audited = elf_files.len();
    for (path, target) in &auditor.dir_entries {
        if path != target
            && roots.in_prefix(path)
            && !auditor.parsed_elfs.contains_key(path)
            && let Some(elf) = auditor.parsed_elfs.get(target)
        {
            elf_files.push(AuditedElfFile {
                file: display_rel(path, roots.prefix),
                kind: if elf.is_program {
                    ElfFileKind::Executable
                } else {
                    ElfFileKind::Library
                },
                dynamic: elf.is_dynamic,
                real_path: elf.real_path.clone(),
            });
        }
    }
    elf_files.sort_by(|a, b| a.file.cmp(&b.file));
    Ok((elf_files_audited, elf_files, auditor.failures))
}

impl PrefixAuditor<'_> {
    fn record_failure(&mut self, file: &Path, detail: String) {
        self.failures.insert(AuditFailure {
            prefix: self.roots.prefix.to_path_buf(),
            file: display_rel(file, self.roots.prefix),
            detail,
        });
    }

    // A cache visit covers prefix symlinks to that cache file with the same `LoadIdentity`.
    // Prefix-to-prefix visits stay scoped to the same parent directory so cross-directory
    // intra-prefix symlinks are audited and reported under their own path (`KF64`).
    fn is_visited(&self, path: &Path) -> bool {
        let Some(elf) = self.parsed_elfs.get(path) else {
            return false;
        };
        let id = elf.load_identity();
        if self.visited_cache.contains(&id) {
            return true;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
        self.visited_prefix.contains(&(parent, id))
    }

    // The one index of a path that is not a directory: each entry of the walk, and each cache path
    // that a lookup names.
    fn index_entry(&mut self, path: &Path, file_type: fs::FileType) {
        if file_type.is_symlink() {
            let meta = match fs::metadata(path) {
                Ok(m) => m,
                Err(err) if err.kind() == ErrorKind::NotFound => return,
                Err(err) => {
                    self.record_failure(path, format!("unreadable symlink: {err}"));
                    return;
                }
            };
            let canonical_target = match fs::canonicalize(path) {
                Ok(t) => t,
                Err(err) => {
                    self.record_failure(path, format!("failed to resolve symlink target: {err}"));
                    return;
                }
            };
            if self.roots.in_prefix(&canonical_target) {
                if meta.is_file() {
                    if path.parent() == canonical_target.parent() {
                        // Same-directory alias shares `$ORIGIN` with the target; the walk indexes
                        // the target itself and `audit_single_prefix` emits the alias in `elf_files`.
                        self.dir_entries
                            .insert(path.to_path_buf(), canonical_target);
                    } else {
                        // Cross-directory intra-prefix symlink has its own `$ORIGIN`, so audit it
                        // at `path` while keeping `real_path = canonical_target` (KF54).
                        self.index_file(path, &canonical_target);
                    }
                }
                return;
            }
            if !self.roots.contains(&canonical_target) {
                self.escaping_entries
                    .insert(path.to_path_buf(), canonical_target.clone());
                if meta.is_file() {
                    match parse_elf_dynamic_info(
                        path,
                        &canonical_target,
                        self.roots,
                        self.other_prefixes,
                    ) {
                        Ok((Some(_), _)) => {
                            self.record_failure(
                                path,
                                format!(
                                    "ELF file symlink escapes prefix to `{}`",
                                    canonical_target.display()
                                ),
                            );
                        }
                        Ok((None, _)) => {}
                        Err(msg) => self.record_failure(path, msg),
                    }
                }
                return;
            }
            if meta.is_file() {
                self.index_file(path, &canonical_target);
            }
            return;
        }
        if file_type.is_file() {
            self.index_file(path, path);
        }
    }

    // `path` is the path that `ld.so` opens, and `real_path` its canonical form.
    fn index_file(&mut self, path: &Path, real_path: &Path) {
        self.dir_entries
            .insert(path.to_path_buf(), path.to_path_buf());
        match parse_elf_dynamic_info(path, real_path, self.roots, self.other_prefixes) {
            Ok((Some(elf), rpath_warnings)) => {
                for warning in rpath_warnings {
                    self.record_failure(path, warning);
                }
                self.parsed_elfs.insert(path.to_path_buf(), elf);
            }
            Ok((None, _)) => {}
            Err(msg) => self.record_failure(path, msg),
        }
    }

    // The walk does not read the cache. A search directory in the cache is read one path at a time,
    // when a lookup names the path, and each path at most one time.
    fn index_cache_candidate(&mut self, candidate: &Path) {
        if self.roots.in_prefix(candidate)
            || !self.probed_cache_paths.insert(candidate.to_path_buf())
        {
            return;
        }
        match fs::symlink_metadata(candidate) {
            Ok(meta) if !meta.is_dir() => self.index_entry(candidate, meta.file_type()),
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => self.record_failure(candidate, format!("failed to read metadata: {err}")),
        }
    }

    fn run_graph_audit(&mut self) {
        // Pass 1: audit from executables first so libraries linked by them inherit DT_RPATH per ld.so(8).
        let executables: Vec<PathBuf> = self
            .parsed_elfs
            .iter()
            .filter(|(path, elf)| elf.is_executable && self.roots.in_prefix(path))
            .map(|(path, _)| path.clone())
            .collect();
        for exe in &executables {
            self.audit_from_root(exe);
        }

        // Pass 2: compute transitive DT_RPATH reachability across all remaining unvisited ELFs
        // before auditing any of them so root selection is completely independent of filename order.
        let unvisited_providers: Vec<PathBuf> = self
            .parsed_elfs
            .iter()
            .filter(|(path, elf)| {
                self.roots.in_prefix(path)
                    && !self.is_visited(path)
                    && !elf.has_runpath
                    && !elf.own_rpaths.is_empty()
            })
            .map(|(path, _)| path.clone())
            .collect();

        let mut reachable_prefix: HashSet<(PathBuf, LoadIdentity)> = HashSet::new();
        let mut reachable_cache: HashSet<LoadIdentity> = HashSet::new();
        for provider in &unvisited_providers {
            for reached in self.collect_transitive_reachable(provider) {
                if reached != *provider
                    && let Some(elf) = self.parsed_elfs.get(&reached)
                {
                    let id = elf.load_identity();
                    if self.roots.in_prefix(&reached) {
                        let parent = reached
                            .parent()
                            .unwrap_or_else(|| Path::new(""))
                            .to_path_buf();
                        reachable_prefix.insert((parent, id));
                    } else {
                        reachable_cache.insert(id);
                    }
                }
            }
        }

        let standalone_roots: Vec<PathBuf> = self
            .parsed_elfs
            .iter()
            .filter(|(path, elf)| {
                if !self.roots.in_prefix(path) || self.is_visited(path) {
                    return false;
                }
                let id = elf.load_identity();
                let parent = path.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
                !reachable_cache.contains(&id) && !reachable_prefix.contains(&(parent, id))
            })
            .map(|(path, _)| path.clone())
            .collect();
        for root in &standalone_roots {
            if !self.is_visited(root) {
                self.audit_from_root(root);
            }
        }

        // Pass 3: audit isolated mutual-dependency cycles; providers first avoids filename-order sensitivity.
        let mut remaining: Vec<PathBuf> = self
            .parsed_elfs
            .keys()
            .filter(|path| self.roots.in_prefix(path) && !self.is_visited(path))
            .cloned()
            .collect();
        remaining.sort_by_key(|path| {
            let is_rpath_provider = self
                .parsed_elfs
                .get(path)
                .is_some_and(|elf| !elf.has_runpath && !elf.own_rpaths.is_empty());
            (!is_rpath_provider, path.clone())
        });
        for node in &remaining {
            if !self.is_visited(node) {
                self.audit_from_root(node);
            }
        }
    }

    // `ld.so` searches the `DT_RPATH` of the main program last for each object without a
    // `DT_RUNPATH`. The main program of a library in `lib/pythonX.Y/site-packages` is
    // `bin/pythonX.Y`. The main program of each other library is not known. A program has only its
    // own `DT_RPATH`, also in `site-packages`.
    fn main_program_rpaths(&self, root: &Path) -> Vec<PathBuf> {
        if self.parsed_elfs.get(root).is_some_and(|elf| elf.is_program) {
            return Vec::new();
        }
        python_of_site_packages(root, self.roots.prefix)
            .and_then(|path| self.parsed_elfs.get(self.dir_entries.get(&path)?))
            .map(|elf| elf.own_rpaths.clone())
            .unwrap_or_default()
    }

    fn collect_transitive_reachable(&mut self, root: &Path) -> HashSet<PathBuf> {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<(PathBuf, Vec<PathBuf>)> = VecDeque::new();
        queue.push_back((root.to_path_buf(), self.main_program_rpaths(root)));

        while let Some((elf_path, inherited_rpaths)) = queue.pop_front() {
            if !seen.insert(elf_path.clone()) {
                continue;
            }
            let Some(elf) = self.parsed_elfs.get(&elf_path).cloned() else {
                continue;
            };
            let (search_dirs, child_inherited, _exceeded) =
                effective_search_dirs(&elf, &inherited_rpaths);
            for needed in &elf.needed {
                if let ResolveOutcome::Resolved(dep_key) =
                    self.resolve_needed(needed, elf.abi, &search_dirs)
                    && self.parsed_elfs.contains_key(&dep_key)
                    && !seen.contains(&dep_key)
                {
                    queue.push_back((dep_key, child_inherited.clone()));
                }
            }
        }
        seen
    }

    fn audit_from_root(&mut self, root: &Path) {
        // Iterative BFS matching glibc ld.so load-once-per-process semantics: each ELF is visited
        // at most once per root, preventing stack overflow and exponential state blowup on DAGs/cycles.
        let mut visited_in_root: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<(PathBuf, Vec<PathBuf>)> = VecDeque::new();

        queue.push_back((root.to_path_buf(), self.main_program_rpaths(root)));

        while let Some((elf_path, inherited_rpaths)) = queue.pop_front() {
            if !visited_in_root.insert(elf_path.clone()) {
                continue;
            }
            let Some(elf) = self.parsed_elfs.get(&elf_path).cloned() else {
                continue;
            };
            let id = elf.load_identity();
            if self.roots.in_prefix(&elf_path) {
                let parent = elf_path
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_path_buf();
                self.visited_prefix.insert((parent, id));
            } else {
                self.visited_cache.insert(id);
            }

            let (search_dirs, child_inherited, rpath_cap_exceeded) =
                effective_search_dirs(&elf, &inherited_rpaths);
            if rpath_cap_exceeded {
                self.record_failure(
                    &elf_path,
                    format!(
                        "effective DT_RPATH search list exceeds limit of {MAX_INHERITED_RPATH_DIRS} unique directories"
                    ),
                );
            }

            for needed in &elf.needed {
                match self.resolve_needed(needed, elf.abi, &search_dirs) {
                    ResolveOutcome::Resolved(dep_key) => {
                        if self.parsed_elfs.contains_key(&dep_key)
                            && !visited_in_root.contains(&dep_key)
                        {
                            queue.push_back((dep_key, child_inherited.clone()));
                        }
                    }
                    ResolveOutcome::EscapingSymlink(target) => {
                        self.record_failure(
                            &elf_path,
                            format!(
                                "DT_NEEDED `{needed}` resolves to symlink escaping prefix (`{}`)",
                                target.display()
                            ),
                        );
                    }
                    ResolveOutcome::InvalidElf(target) => {
                        self.record_failure(
                            &elf_path,
                            format!(
                                "DT_NEEDED `{needed}` matched non-ELF or corrupt file `{}` (ld.so stops with invalid ELF header)",
                                display_rel(&target, self.roots.prefix)
                            ),
                        );
                    }
                    ResolveOutcome::AbiMismatch(target) => {
                        if !needed.contains('/') && is_in_glibc_floor(needed, elf.abi) {
                            continue;
                        }
                        self.record_failure(
                            &elf_path,
                            format!(
                                "DT_NEEDED `{needed}` matched incompatible ELF ABI `{}` and no compatible library was found",
                                display_rel(&target, self.roots.prefix)
                            ),
                        );
                    }
                    ResolveOutcome::InvalidNeeded => {
                        self.record_failure(
                            &elf_path,
                            format!(
                                "invalid bare DT_NEEDED `{needed}` (must be a single filename)"
                            ),
                        );
                    }
                    ResolveOutcome::NotFound => {
                        if !needed.contains('/') && is_in_glibc_floor(needed, elf.abi) {
                            continue;
                        }
                        self.record_failure(
                            &elf_path,
                            format!(
                                "unresolved DT_NEEDED `{needed}` (not found in prefix RPATH/RUNPATH or glibc floor)"
                            ),
                        );
                    }
                }
            }
        }
    }

    fn resolve_needed(
        &mut self,
        needed: &str,
        expected_abi: ElfAbi,
        search_dirs: &[PathBuf],
    ) -> ResolveOutcome {
        if needed.contains('/') {
            if needed.ends_with('/') || needed.ends_with("/.") {
                return ResolveOutcome::NotFound;
            }
            let path = Path::new(needed);
            if !path.is_absolute() {
                return ResolveOutcome::NotFound;
            }
            let Some(Component::Normal(file_name)) = path.components().next_back() else {
                return ResolveOutcome::NotFound;
            };
            let Some(parent) = path.parent() else {
                return ResolveOutcome::NotFound;
            };
            let Ok(canon_parent) = fs::canonicalize(parent) else {
                return ResolveOutcome::NotFound;
            };
            if !self.roots.contains(&canon_parent) {
                return ResolveOutcome::NotFound;
            }
            let candidate = canon_parent.join(file_name);
            return self.lookup_candidate(&candidate, expected_abi);
        }

        let mut comps = Path::new(needed).components();
        if !matches!(
            (comps.next(), comps.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return ResolveOutcome::InvalidNeeded;
        }

        // Glibc ld.so (`open_verify`) skips wrong ELF class/machine candidates and continues
        // searching later RPATH dirs (multilib), but stops immediately with "invalid ELF header"
        // when a name match is a non-ELF or corrupt file.
        let mut first_abi_mismatch: Option<PathBuf> = None;
        for dir in search_dirs {
            let candidate = dir.join(needed);
            match self.lookup_candidate(&candidate, expected_abi) {
                ResolveOutcome::NotFound => continue,
                ResolveOutcome::AbiMismatch(target) => {
                    if first_abi_mismatch.is_none() {
                        first_abi_mismatch = Some(target);
                    }
                }
                outcome @ (ResolveOutcome::Resolved(_)
                | ResolveOutcome::EscapingSymlink(_)
                | ResolveOutcome::InvalidElf(_)
                | ResolveOutcome::InvalidNeeded) => {
                    return outcome;
                }
            }
        }

        match first_abi_mismatch {
            Some(target) => ResolveOutcome::AbiMismatch(target),
            None => ResolveOutcome::NotFound,
        }
    }

    fn lookup_candidate(&mut self, candidate: &Path, expected_abi: ElfAbi) -> ResolveOutcome {
        self.index_cache_candidate(candidate);
        if let Some(target) = self.dir_entries.get(candidate) {
            return match self.parsed_elfs.get(target) {
                Some(elf) if elf.abi == expected_abi => ResolveOutcome::Resolved(target.clone()),
                Some(_) => ResolveOutcome::AbiMismatch(target.clone()),
                None => ResolveOutcome::InvalidElf(target.clone()),
            };
        }
        if let Some(escaped) = self.escaping_entries.get(candidate) {
            return ResolveOutcome::EscapingSymlink(escaped.clone());
        }
        ResolveOutcome::NotFound
    }
}

fn python_of_site_packages(library: &Path, prefix: &Path) -> Option<PathBuf> {
    let mut components = library.strip_prefix(prefix).ok()?.components();
    let (lib, python, site_packages) = (
        components.next()?.as_os_str(),
        components.next()?.as_os_str(),
        components.next()?.as_os_str(),
    );
    (lib == "lib"
        && python.as_encoded_bytes().starts_with(b"python")
        && site_packages == "site-packages")
        .then(|| prefix.join("bin").join(python))
}

fn effective_search_dirs(
    elf: &ParsedElf,
    inherited_rpaths: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>, bool) {
    if elf.has_runpath {
        // `DT_RUNPATH` replaces each `DT_RPATH` for this object only. `ld.so` still searches the
        // `DT_RPATH` of its loaders for a dependency that has no `DT_RUNPATH`.
        (elf.own_runpaths.clone(), inherited_rpaths.to_vec(), false)
    } else {
        let (combined, exceeded) = merge_unique_paths(&elf.own_rpaths, inherited_rpaths);
        let inherited = combined.clone();
        (combined, inherited, exceeded)
    }
}

// The ELF header and the program headers of an `ET_EXEC` or `ET_DYN` file.
pub(crate) struct ElfHead {
    hdr: header::Header,
    class: u8,
    data: u8,
    ctx: Ctx,
    phdrs: Vec<ProgramHeader>,
}

impl ElfHead {
    fn has_interp(&self) -> bool {
        self.phdrs
            .iter()
            .any(|ph| ph.p_type == program_header::PT_INTERP)
    }

    // The kernel can run the file, thus it can be `/proc/self/exe` and take `$ORIGIN` from its
    // canonical path. A static PIE has neither mark and needs no `$ORIGIN`. This is not the M6 role
    // (`is_program` of `parse_elf_dynamic_info`): M6 gives `$ORIGIN` of a file that `ld.so` loads,
    // thus there a library with `PT_INTERP`, such as `libc.so.6`, is a library.
    pub(crate) fn can_be_proc_self_exe(&self) -> bool {
        self.hdr.e_type == header::ET_EXEC || self.has_interp()
    }
}

pub(crate) enum ElfHeadError {
    Io(&'static str, std::io::Error),
    Malformed(String),
}

impl std::fmt::Display for ElfHeadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(context, err) => write!(f, "{context}: {err}"),
            Self::Malformed(msg) => f.write_str(msg),
        }
    }
}

// Reads from the start of `file`. Gives `None` for a file that is not an `ET_EXEC` or `ET_DYN` ELF
// file. A program header table out of the file is malformed, not an I/O error.
pub(crate) fn read_elf_head(
    file: &mut File,
    file_len: u64,
) -> std::result::Result<Option<ElfHead>, ElfHeadError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|err| ElfHeadError::Io("failed to read ELF header", err))?;
    let hdr_buf =
        read_at_most(file, 64).map_err(|err| ElfHeadError::Io("failed to read ELF header", err))?;
    let malformed = |msg: String| Err(ElfHeadError::Malformed(msg));

    if hdr_buf.len() < 4 || &hdr_buf[..4] != header::ELFMAG {
        return Ok(None);
    }
    if hdr_buf.len() < 52 {
        return malformed("truncated ELF header".to_string());
    }

    let class = hdr_buf[header::EI_CLASS];
    let container = match class {
        header::ELFCLASS32 => Container::Little,
        header::ELFCLASS64 => {
            if hdr_buf.len() < 64 {
                return malformed("truncated 64-bit ELF header".to_string());
            }
            Container::Big
        }
        other => return malformed(format!("unsupported ELF class {other}")),
    };

    let data = hdr_buf[header::EI_DATA];
    let endian = match data {
        header::ELFDATA2LSB => Endian::Little,
        header::ELFDATA2MSB => Endian::Big,
        other => return malformed(format!("unsupported ELF endianness {other}")),
    };

    let ctx = Ctx::new(container, endian);
    let hdr = match Elf::parse_header(&hdr_buf) {
        Ok(hdr) => hdr,
        Err(err) => return malformed(format!("invalid ELF header: {err}")),
    };

    if hdr.e_type != header::ET_EXEC && hdr.e_type != header::ET_DYN {
        return Ok(None);
    }

    let mut head = ElfHead {
        hdr,
        class,
        data,
        ctx,
        phdrs: Vec::new(),
    };
    if hdr.e_phnum == 0 {
        return Ok(Some(head));
    }

    let expected_phentsize = ProgramHeader::size(ctx);
    if usize::from(hdr.e_phentsize) != expected_phentsize {
        return malformed(format!(
            "invalid ELF program header entry size {} (expected {expected_phentsize})",
            hdr.e_phentsize
        ));
    }

    let phnum = usize::from(hdr.e_phnum);
    let Some(phdr_total) = phnum.checked_mul(expected_phentsize) else {
        return malformed("ELF program header table size overflow".to_string());
    };
    if phdr_total > MAX_PHDRS_BYTES {
        return malformed(format!(
            "ELF program header table ({phdr_total} bytes) exceeds limit of {MAX_PHDRS_BYTES} bytes"
        ));
    }

    let phdr_bytes = match read_exact_at(file, file_len, hdr.e_phoff, phdr_total) {
        Ok(bytes) => bytes,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::InvalidData | ErrorKind::UnexpectedEof
            ) =>
        {
            return malformed(format!("failed to read ELF program headers: {err}"));
        }
        Err(err) => return Err(ElfHeadError::Io("failed to read ELF program headers", err)),
    };
    head.phdrs = match ProgramHeader::parse(&phdr_bytes, 0, phnum, ctx) {
        Ok(phdrs) => phdrs,
        Err(err) => return malformed(format!("invalid ELF program headers: {err}")),
    };
    Ok(Some(head))
}

// `$ORIGIN` obeys `ld.so`: a program gets the directory of its canonical path (`/proc/self/exe`),
// and a library the directory of the path that loads it, with no symlink resolved. The open reads
// `real_path`, the canonical path, and resolves no symlink of the prefix again.
fn parse_elf_dynamic_info(
    path: &Path,
    real_path: &Path,
    roots: Roots<'_>,
    other_prefixes: &[PathBuf],
) -> std::result::Result<(Option<ParsedElf>, Vec<String>), String> {
    let mut file =
        File::open(real_path).map_err(|err| format!("failed to open ELF file: {err}"))?;
    let file_meta = file
        .metadata()
        .map_err(|err| format!("failed to stat ELF file: {err}"))?;
    if !file_meta.is_file() {
        return Ok((None, Vec::new()));
    }
    let file_len = file_meta.len();

    let head = match read_elf_head(&mut file, file_len) {
        Ok(Some(head)) => head,
        Ok(None) => return Ok((None, Vec::new())),
        Err(err) => return Err(err.to_string()),
    };
    let has_interp = head.has_interp();
    let can_be_proc_self_exe = head.can_be_proc_self_exe();
    let ElfHead {
        hdr,
        class,
        data,
        ctx,
        phdrs,
    } = head;

    let abi = ElfAbi {
        class,
        data,
        machine: hdr.e_machine,
    };

    if phdrs.is_empty() {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: can_be_proc_self_exe,
                is_program: can_be_proc_self_exe,
                is_dynamic: false,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    }

    let Some((dyn_idx, dyn_phdr)) = phdrs
        .iter()
        .enumerate()
        .find(|(_, ph)| ph.p_type == program_header::PT_DYNAMIC)
    else {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: can_be_proc_self_exe,
                is_program: can_be_proc_self_exe,
                is_dynamic: false,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    };

    if dyn_phdr.p_filesz == 0 {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: can_be_proc_self_exe,
                is_program: can_be_proc_self_exe,
                is_dynamic: false,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    }

    let dyn_size = usize::try_from(dyn_phdr.p_filesz)
        .map_err(|_| "ELF PT_DYNAMIC segment size exceeds address space".to_string())?;
    if dyn_size > MAX_DYNAMIC_BYTES {
        return Err(format!(
            "ELF PT_DYNAMIC segment ({dyn_size} bytes) exceeds limit of {MAX_DYNAMIC_BYTES} bytes"
        ));
    }

    let dyn_bytes = read_exact_at(&mut file, file_len, dyn_phdr.p_offset, dyn_size)
        .map_err(|err| format!("failed to read ELF PT_DYNAMIC segment: {err}"))?;

    let mut adjusted_phdrs = phdrs.clone();
    adjusted_phdrs[dyn_idx].p_offset = 0;

    let Some(dyn_section) = Dynamic::parse(&dyn_bytes, &adjusted_phdrs, ctx)
        .map_err(|err| format!("invalid ELF PT_DYNAMIC section: {err}"))?
    else {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: can_be_proc_self_exe,
                is_program: can_be_proc_self_exe,
                is_dynamic: false,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    };

    let is_pie = (dyn_section.info.flags_1 & dynamic::DF_1_PIE) != 0;
    let is_executable = can_be_proc_self_exe || is_pie;

    let mut needed_offsets = Vec::new();
    let mut seen_needed_offsets = HashSet::new();
    let mut rpath_offsets = Vec::new();
    let mut seen_rpath_offsets = HashSet::new();
    let mut runpath_offsets = Vec::new();
    let mut seen_runpath_offsets = HashSet::new();
    let mut strtab_vaddr: Option<u64> = None;
    let mut strtab_size: Option<u64> = None;
    let mut has_soname = false;

    for entry in &dyn_section.dyns {
        match entry.d_tag {
            dynamic::DT_NEEDED => {
                if seen_needed_offsets.insert(entry.d_val) {
                    if needed_offsets.len() >= MAX_DT_NEEDED_COUNT {
                        return Err(format!(
                            "ELF exceeds maximum DT_NEEDED entry limit ({MAX_DT_NEEDED_COUNT})"
                        ));
                    }
                    needed_offsets.push(entry.d_val);
                }
            }
            dynamic::DT_RPATH => {
                if seen_rpath_offsets.insert(entry.d_val) {
                    if rpath_offsets.len() >= MAX_SEARCH_PATH_SEGMENTS {
                        return Err(format!(
                            "ELF exceeds maximum DT_RPATH entry limit ({MAX_SEARCH_PATH_SEGMENTS})"
                        ));
                    }
                    rpath_offsets.push(entry.d_val);
                }
            }
            dynamic::DT_RUNPATH => {
                if seen_runpath_offsets.insert(entry.d_val) {
                    if runpath_offsets.len() >= MAX_SEARCH_PATH_SEGMENTS {
                        return Err(format!(
                            "ELF exceeds maximum DT_RUNPATH entry limit ({MAX_SEARCH_PATH_SEGMENTS})"
                        ));
                    }
                    runpath_offsets.push(entry.d_val);
                }
            }
            dynamic::DT_STRTAB => strtab_vaddr = Some(entry.d_val),
            dynamic::DT_STRSZ => strtab_size = Some(entry.d_val),
            dynamic::DT_SONAME => has_soname = true,
            _ => {}
        }
    }

    // An older linker writes no `DF_1_PIE`, thus `PT_INTERP` without `DT_SONAME` also marks a
    // program. A shared library with `PT_INTERP` (such as `libc.so.6`) has a `DT_SONAME`.
    let is_program = hdr.e_type == header::ET_EXEC || is_pie || (has_interp && !has_soname);

    if needed_offsets.is_empty() && rpath_offsets.is_empty() && runpath_offsets.is_empty() {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable,
                is_program,
                is_dynamic: true,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    }

    let vaddr = strtab_vaddr.ok_or_else(|| "ELF PT_DYNAMIC missing DT_STRTAB".to_string())?;
    let strsz_u64 = strtab_size.ok_or_else(|| "ELF PT_DYNAMIC missing DT_STRSZ".to_string())?;
    let strsz =
        usize::try_from(strsz_u64).map_err(|_| "ELF DT_STRSZ exceeds address space".to_string())?;
    if strsz == 0 || strsz > MAX_STRTAB_BYTES {
        return Err(format!(
            "ELF DT_STRSZ ({strsz} bytes) is outside valid range 1..={MAX_STRTAB_BYTES}"
        ));
    }

    let strtab_file_offset = vm_to_file_offset(&phdrs, vaddr, strsz_u64)
        .ok_or_else(|| format!("ELF DT_STRTAB virtual address {vaddr:#x} is not file-backed"))?;
    let strtab_bytes = read_exact_at(&mut file, file_len, strtab_file_offset, strsz)
        .map_err(|err| format!("failed to read ELF DT_STRTAB: {err}"))?;

    let mut needed = Vec::with_capacity(needed_offsets.len());
    let mut seen_needed = HashSet::with_capacity(needed_offsets.len());
    for off in needed_offsets {
        let s = read_dynstr(&strtab_bytes, off, "DT_NEEDED", MAX_DT_NEEDED_STR_LEN)?;
        if s.is_empty() {
            return Err("ELF contains empty DT_NEEDED entry".to_string());
        }
        if seen_needed.insert(s) {
            needed.push(s.to_string());
        }
    }

    let origin_dir = if is_program { real_path } else { path }
        .parent()
        .ok_or_else(|| "ELF path has no parent directory".to_string())?;

    let has_runpath = !runpath_offsets.is_empty();
    let mut own_rpaths = Vec::new();
    let mut own_runpaths = Vec::new();
    let mut rpath_errors = Vec::new();

    if has_runpath {
        let mut total_segments = 0usize;
        for off in runpath_offsets {
            let raw = read_dynstr(&strtab_bytes, off, "DT_RUNPATH", MAX_RPATH_STR_LEN)?;
            collect_search_dirs(
                raw,
                "DT_RUNPATH",
                origin_dir,
                roots,
                other_prefixes,
                &mut total_segments,
                &mut own_runpaths,
                &mut rpath_errors,
            );
        }
    } else {
        let mut total_segments = 0usize;
        for off in rpath_offsets {
            let raw = read_dynstr(&strtab_bytes, off, "DT_RPATH", MAX_RPATH_STR_LEN)?;
            collect_search_dirs(
                raw,
                "DT_RPATH",
                origin_dir,
                roots,
                other_prefixes,
                &mut total_segments,
                &mut own_rpaths,
                &mut rpath_errors,
            );
        }
    }

    Ok((
        Some(ParsedElf {
            real_path: real_path.to_path_buf(),
            abi,
            is_executable,
            is_program,
            is_dynamic: true,
            needed,
            has_runpath,
            own_rpaths,
            own_runpaths,
        }),
        rpath_errors,
    ))
}

fn vm_to_file_offset(phdrs: &[ProgramHeader], vaddr: u64, size: u64) -> Option<u64> {
    for ph in phdrs {
        if ph.p_type == program_header::PT_LOAD && vaddr >= ph.p_vaddr {
            let delta = vaddr - ph.p_vaddr;
            if delta
                .checked_add(size)
                .is_some_and(|end| end <= ph.p_filesz)
            {
                return ph.p_offset.checked_add(delta);
            }
        }
    }
    None
}

fn read_dynstr<'a>(
    strtab: &'a [u8],
    offset: u64,
    tag_name: &str,
    max_len: usize,
) -> std::result::Result<&'a str, String> {
    let idx = usize::try_from(offset)
        .map_err(|_| format!("ELF {tag_name} string offset {offset} exceeds address space"))?;
    let tail = strtab.get(idx..).ok_or_else(|| {
        format!(
            "ELF {tag_name} string offset {idx} is out of bounds for DT_STRTAB ({} bytes)",
            strtab.len()
        )
    })?;
    let bounded = &tail[..tail.len().min(max_len.saturating_add(1))];
    let cstr = CStr::from_bytes_until_nul(bounded).map_err(|_| {
        format!("ELF {tag_name} string at offset {idx} is unterminated or exceeds {max_len} bytes")
    })?;
    cstr.to_str()
        .map_err(|err| format!("ELF {tag_name} string at offset {idx} is not valid UTF-8: {err}"))
}

#[allow(
    clippy::too_many_arguments,
    reason = "parses one RPATH/RUNPATH string against roots, managed prefixes, and output accumulators"
)]
fn collect_search_dirs(
    raw_list: &str,
    tag_name: &str,
    origin_dir: &Path,
    roots: Roots<'_>,
    other_prefixes: &[PathBuf],
    total_segments: &mut usize,
    out: &mut Vec<PathBuf>,
    errors: &mut Vec<String>,
) {
    if raw_list.is_empty() {
        return;
    }
    for segment in raw_list.split(':') {
        *total_segments += 1;
        if *total_segments > MAX_SEARCH_PATH_SEGMENTS {
            errors.push(format!(
                "{tag_name} exceeds maximum search path segment limit ({MAX_SEARCH_PATH_SEGMENTS})"
            ));
            return;
        }
        if segment.is_empty() {
            errors.push(format!(
                "unsafe empty token in {tag_name} `{raw_list}` (ld.so searches CWD)"
            ));
            continue;
        }
        let expanded = expand_origin(segment, origin_dir);
        if !expanded.is_absolute() {
            errors.push(format!("unsafe CWD-relative {tag_name} entry `{segment}`"));
            continue;
        }
        match fs::canonicalize(&expanded) {
            Ok(canonical) => {
                if !roots.contains(&canonical) {
                    errors.push(format!(
                        "unsafe {tag_name} entry `{segment}` resolves outside prefix to `{}`",
                        canonical.display()
                    ));
                    continue;
                }
                if canonical.is_dir() && !out.contains(&canonical) {
                    out.push(canonical);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if !nearest_existing_ancestor_in_roots(&expanded, roots)
                    && !is_inert_absent_rpath(segment, origin_dir, other_prefixes)
                {
                    errors.push(format!(
                        "unsafe {tag_name} entry `{segment}` points outside prefix"
                    ));
                }
            }
            Err(err) => {
                errors.push(format!(
                    "failed to resolve {tag_name} entry `{segment}`: {err}"
                ));
            }
        }
    }
}

// Invariant: a search path outside the roots that does not exist is inert when only root can make
// it. The answer is a fact of the place of the prefix: `$ORIGIN/../../src` is `/opt/src` for
// `/opt/env`, and a directory that the owner of the environment can make for a project environment.
//
// The path is absolute, or it starts with `$ORIGIN` and the `..` components that leave the prefix.
// It holds no other `$` token (`$LIB`, `$PLATFORM`) and no other `..`. Each directory that the
// lookup of a name reads is outside the managed prefixes, and it and each of its ancestors belong
// to root without a group or world write bit.
fn is_inert_absent_rpath(raw_segment: &str, origin_dir: &Path, other_prefixes: &[PathBuf]) -> bool {
    #[cfg(unix)]
    {
        is_inert_absent_rpath_with_dir_policy(
            raw_segment,
            origin_dir,
            other_prefixes,
            is_root_owned_non_writable_dir,
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (raw_segment, origin_dir, other_prefixes);
        false
    }
}

#[cfg(unix)]
fn is_inert_absent_rpath_with_dir_policy<F>(
    raw_segment: &str,
    origin_dir: &Path,
    other_prefixes: &[PathBuf],
    is_safe_dir: F,
) -> bool
where
    F: Fn(&Path) -> bool,
{
    let from_origin = ["$ORIGIN/", "${ORIGIN}/"]
        .iter()
        .find_map(|token| raw_segment.strip_prefix(token));
    let (start, rest) = match (from_origin, raw_segment.strip_prefix('/')) {
        (Some(rest), _) => (origin_dir, rest),
        (None, Some(rest)) => (Path::new("/"), rest),
        (None, None) => return false,
    };
    let Ok(mut dir) = fs::canonicalize(start) else {
        return false;
    };
    if rest.contains('$')
        || (from_origin.is_none()
            && is_under_managed_prefix(Path::new(raw_segment), other_prefixes))
    {
        return false;
    }

    let mut names = Vec::new();
    for component in Path::new(rest).components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir if from_origin.is_some() && names.is_empty() => {
                dir.pop();
            }
            Component::Normal(name) => names.push(name),
            Component::ParentDir | Component::Prefix(_) => return false,
        }
    }

    for (idx, name) in names.iter().enumerate() {
        if !is_safe_ancestor_chain(&dir, other_prefixes, &is_safe_dir) {
            return false;
        }
        let next = dir.join(name);
        match fs::symlink_metadata(&next) {
            Ok(_) => match fs::canonicalize(&next) {
                Ok(resolved) if resolved.is_dir() => dir = resolved,
                _ => return false,
            },
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let target: PathBuf = std::iter::once(dir.as_os_str())
                    .chain(names[idx..].iter().copied())
                    .collect();
                return !is_under_managed_prefix(&target, other_prefixes);
            }
            Err(_) => return false,
        }
    }
    false
}

#[cfg(unix)]
fn is_root_owned_non_writable_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    meta.is_dir() && meta.uid() == 0 && (meta.mode() & 0o022) == 0
}

#[cfg(unix)]
fn is_safe_ancestor_chain<F>(dir: &Path, other_prefixes: &[PathBuf], is_safe_dir: &F) -> bool
where
    F: Fn(&Path) -> bool,
{
    for ancestor in dir.ancestors() {
        if is_under_managed_prefix(ancestor, other_prefixes) {
            return false;
        }
        if !is_safe_dir(ancestor) {
            return false;
        }
    }
    true
}

fn is_under_managed_prefix(path: &Path, other_prefixes: &[PathBuf]) -> bool {
    const MANAGED_PREFIXES: &[&str] = &[
        crate::materialize::DEFAULT_ENV_PREFIX,
        crate::materialize::TOOLS_ENV_PREFIX,
        "/opt/build",
    ];
    MANAGED_PREFIXES
        .iter()
        .any(|managed| path.starts_with(Path::new(managed)))
        || other_prefixes.iter().any(|other| path.starts_with(other))
}

fn nearest_existing_ancestor_in_roots(path: &Path, roots: Roots<'_>) -> bool {
    let mut cur = path;
    while let Some(last) = cur.components().next_back() {
        if matches!(last, Component::ParentDir) {
            return false;
        }
        let Some(ancestor) = cur.parent() else {
            return false;
        };
        match fs::canonicalize(ancestor) {
            Ok(canon) => return roots.contains(&canon),
            Err(err) if err.kind() == ErrorKind::NotFound => {
                cur = ancestor;
            }
            Err(_) => return false,
        }
    }
    false
}

fn expand_origin(segment: &str, origin_dir: &Path) -> PathBuf {
    let mut out = OsString::with_capacity(segment.len() + origin_dir.as_os_str().len());
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &segment[i..];
        if rest.starts_with("${ORIGIN}") {
            out.push(origin_dir.as_os_str());
            i += "${ORIGIN}".len();
        } else if rest.starts_with("$ORIGIN") {
            let next = bytes.get(i + "$ORIGIN".len());
            if next.is_none() || next == Some(&b'/') {
                out.push(origin_dir.as_os_str());
                i += "$ORIGIN".len();
            } else {
                out.push("$");
                i += 1;
            }
        } else if let Some(ch) = rest.chars().next() {
            let mut buf = [0u8; 4];
            out.push(ch.encode_utf8(&mut buf));
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    PathBuf::from(out)
}

fn merge_unique_paths(own: &[PathBuf], inherited: &[PathBuf]) -> (Vec<PathBuf>, bool) {
    let mut merged = Vec::with_capacity(
        own.len()
            .saturating_add(inherited.len())
            .min(MAX_INHERITED_RPATH_DIRS),
    );
    let mut exceeded = false;
    for p in own.iter().chain(inherited.iter()) {
        if !merged.contains(p) {
            if merged.len() >= MAX_INHERITED_RPATH_DIRS {
                exceeded = true;
                break;
            }
            merged.push(p.clone());
        }
    }
    (merged, exceeded)
}

fn is_in_glibc_floor(soname: &str, abi: ElfAbi) -> bool {
    is_in_glibc_floor_abi(soname, abi.class, abi.data, abi.machine)
}

fn is_in_glibc_floor_abi(soname: &str, class: u8, data: u8, e_machine: u16) -> bool {
    if class != header::ELFCLASS64
        || data != header::ELFDATA2LSB
        || !matches!(e_machine, header::EM_X86_64 | header::EM_AARCH64)
    {
        return false;
    }
    if soname == "ld-linux-x86-64.so.2" {
        return e_machine == header::EM_X86_64;
    }
    if soname == "ld-linux-aarch64.so.1" {
        return e_machine == header::EM_AARCH64;
    }
    // glibc 2.36 of `debian:bookworm-slim` builds `libmvec.so.1` for x86_64 only. glibc 2.41 of
    // `debian:trixie-slim` builds it for aarch64 too, but the floor is what both images ship.
    if soname == "libmvec.so.1" {
        return e_machine == header::EM_X86_64;
    }
    GLIBC_FLOOR_SONAMES.binary_search(&soname).is_ok()
}

pub(crate) fn read_at_most(file: &mut File, max_len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(max_len);
    let limit = u64::try_from(max_len).unwrap_or(u64::MAX);
    file.take(limit).read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_exact_at(
    file: &mut File,
    file_len: u64,
    offset: u64,
    len: usize,
) -> std::io::Result<Vec<u8>> {
    let len_u64 = u64::try_from(len).map_err(|_| {
        std::io::Error::new(ErrorKind::InvalidData, "requested read length exceeds u64")
    })?;
    let end = offset.checked_add(len_u64).ok_or_else(|| {
        std::io::Error::new(ErrorKind::InvalidData, "ELF segment offset + size overflow")
    })?;
    if end > file_len {
        return Err(std::io::Error::new(
            ErrorKind::UnexpectedEof,
            format!("ELF segment range {offset}..{end} exceeds file size {file_len}"),
        ));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
#[path = "../tests/elf_fixture/mod.rs"]
#[allow(
    dead_code,
    reason = "the unit tests use one builder of the fixture that the integration tests share"
)]
mod elf_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elf_audit::elf_fixture::{Elf64Spec, build_elf64_le_dyn};

    #[test]
    fn glibc_floor_list_is_sorted_and_enforces_abi_and_exclusions() {
        assert!(
            GLIBC_FLOOR_SONAMES.windows(2).all(|w| w[0] < w[1]),
            "GLIBC_FLOOR_SONAMES must stay sorted for binary_search"
        );
        let x64 = (header::ELFCLASS64, header::ELFDATA2LSB, header::EM_X86_64);
        let arm64 = (header::ELFCLASS64, header::ELFDATA2LSB, header::EM_AARCH64);

        assert!(is_in_glibc_floor_abi("libc.so.6", x64.0, x64.1, x64.2));
        assert!(is_in_glibc_floor_abi(
            "libm.so.6",
            arm64.0,
            arm64.1,
            arm64.2
        ));
        assert!(is_in_glibc_floor_abi("libgcc_s.so.1", x64.0, x64.1, x64.2));
        assert!(is_in_glibc_floor_abi(
            "libstdc++.so.6",
            arm64.0,
            arm64.1,
            arm64.2
        ));
        assert!(is_in_glibc_floor_abi(
            "ld-linux-x86-64.so.2",
            x64.0,
            x64.1,
            x64.2
        ));
        assert!(!is_in_glibc_floor_abi(
            "ld-linux-x86-64.so.2",
            arm64.0,
            arm64.1,
            arm64.2
        ));
        assert!(is_in_glibc_floor_abi(
            "ld-linux-aarch64.so.1",
            arm64.0,
            arm64.1,
            arm64.2
        ));
        assert!(!is_in_glibc_floor_abi(
            "ld-linux-aarch64.so.1",
            x64.0,
            x64.1,
            x64.2
        ));
        // 32-bit, big-endian, or unsupported architectures are rejected.
        assert!(!is_in_glibc_floor_abi(
            "libc.so.6",
            header::ELFCLASS32,
            header::ELFDATA2LSB,
            header::EM_386
        ));
        assert!(!is_in_glibc_floor_abi(
            "libc.so.6",
            header::ELFCLASS64,
            header::ELFDATA2MSB,
            header::EM_X86_64
        ));
        assert!(!is_in_glibc_floor_abi("libz.so.1", x64.0, x64.1, x64.2));
        assert!(!is_in_glibc_floor_abi("libssl.so.3", x64.0, x64.1, x64.2));
        assert!(!is_in_glibc_floor_abi(
            "libsqlite3.so.0",
            x64.0,
            x64.1,
            x64.2
        ));
    }

    #[test]
    fn origin_expansion_matches_ld_so_tokens() {
        let origin = Path::new("/opt/env/bin");
        assert_eq!(
            expand_origin("$ORIGIN", origin),
            PathBuf::from("/opt/env/bin")
        );
        assert_eq!(
            expand_origin("$ORIGIN/../lib", origin),
            PathBuf::from("/opt/env/bin/../lib")
        );
        assert_eq!(
            expand_origin("${ORIGIN}/../lib", origin),
            PathBuf::from("/opt/env/bin/../lib")
        );
        assert_eq!(
            expand_origin("${ORIGIN}extra", origin),
            PathBuf::from("/opt/env/binextra")
        );
        assert_eq!(
            expand_origin("$ORIGIN_EXTRA/lib", origin),
            PathBuf::from("$ORIGIN_EXTRA/lib")
        );
    }

    // `$ORIGIN` of a file that a cache symlink reaches shows the role that the audit gives it: the
    // canonical directory for a program, the directory of the symlink for a library (M6). Returns
    // the search directories, the directory of the symlink, and the canonical directory.
    #[cfg(unix)]
    fn origin_through_a_cache_symlink(soname: Option<&str>) -> (Vec<PathBuf>, PathBuf, PathBuf) {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let real = tmp.path().join("pkg-cache/a-1.0-0/bin/file");
        let link = tmp.path().join("env/bin/file");
        fs::create_dir_all(real.parent().expect("parent")).expect("create cache dir");
        fs::create_dir_all(link.parent().expect("parent")).expect("create prefix dir");
        let elf = build_elf64_le_dyn(
            &Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libc.so.6"],
                rpaths: &["$ORIGIN"],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            },
            soname,
            0,
        );
        fs::write(&real, elf).expect("write ELF");
        std::os::unix::fs::symlink(&real, &link).expect("symlink into the cache");

        let prefix = fs::canonicalize(tmp.path().join("env")).expect("canonical prefix");
        let cache = fs::canonicalize(tmp.path().join("pkg-cache")).expect("canonical cache");
        let link = prefix.join("bin/file");
        let real = cache.join("a-1.0-0/bin/file");
        let roots = Roots {
            prefix: &prefix,
            pkg_cache: Some(&cache),
        };
        let parse = || {
            let (elf, warnings) =
                parse_elf_dynamic_info(&link, &real, roots, &[]).expect("parse the fixture ELF");
            assert!(warnings.is_empty(), "{warnings:?}");
            elf.expect("an ELF file").own_rpaths
        };
        let first = parse();
        assert_eq!(first, parse(), "the role must be deterministic");
        (first, prefix.join("bin"), cache.join("a-1.0-0/bin"))
    }

    #[cfg(unix)]
    #[test]
    fn an_old_linker_pie_with_a_soname_is_audited_as_a_library() {
        let (own_rpaths, symlink_dir, _) = origin_through_a_cache_symlink(Some("libpie.so.1"));
        assert_eq!(own_rpaths, [symlink_dir]);
    }

    #[cfg(unix)]
    #[test]
    fn a_library_with_pt_interp_and_no_soname_is_audited_as_a_program() {
        let (own_rpaths, _, canonical_dir) = origin_through_a_cache_symlink(None);
        assert_eq!(own_rpaths, [canonical_dir]);
    }

    #[cfg(unix)]
    #[test]
    fn inert_rpath_predicate_rejects_root_owned_other_prefix_dynamic_tokens_and_files() {
        // `/usr` is root-owned (`uid 0`) and non-group/world-writable on Linux and macOS.
        let root_absent = "/usr/inflexa-nonexistent-inert-test/lib";
        let origin = Path::new("/usr/lib");
        assert!(
            is_inert_absent_rpath(root_absent, origin, &[]),
            "absent path under root-owned /usr must be inert when /usr is not in other_prefixes"
        );
        assert!(
            !is_inert_absent_rpath(root_absent, origin, &[PathBuf::from("/usr")]),
            "absent path under a root-owned directory listed in other_prefixes must NOT be inert"
        );

        // Any dynamic string token (`$LIB`, `${LIB}`, `$PLATFORM`, `${PLATFORM}`, `$ORIGIN`)
        // must be rejected before checking filesystem existence (CF06).
        for dst in [
            "/usr/$LIB/inflexa-nonexistent",
            "/usr/${LIB}/inflexa-nonexistent",
            "/usr/$PLATFORM/inflexa-nonexistent",
            "/usr/${PLATFORM}/inflexa-nonexistent",
            "/usr/$ORIGIN/inflexa-nonexistent",
        ] {
            assert!(
                !is_inert_absent_rpath(dst, origin, &[]),
                "dynamic string token `{dst}` must NOT be treated as an inert literal path"
            );
        }

        // An absent path below an existing regular file under a root-owned dir is not a dir chain.
        let under_file = "/bin/sh/inflexa-nonexistent";
        assert!(
            !is_inert_absent_rpath(under_file, origin, &[]),
            "path whose existing component is a regular file must NOT be inert"
        );
    }

    #[cfg(unix)]
    #[test]
    fn inert_rpath_predicate_rejects_dangling_symlink_and_symlinked_managed_prefix() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical tempdir");
        let accept_existing_dir = |p: &Path| p.is_dir();

        // Positive control under the injected directory policy: a plain absent subpath passes.
        let plain_absent = root.join("absent-dir/lib");
        let plain_str = plain_absent.to_str().expect("utf8");
        assert!(
            is_inert_absent_rpath_with_dir_policy(plain_str, &root, &[], accept_existing_dir),
            "positive control under accepted directory must be inert"
        );

        // KF24: A real dangling symlink under an accepted directory MUST be rejected.
        let dangling = root.join("dangling-link");
        symlink(root.join("missing-target"), &dangling).expect("create dangling symlink");
        let through_dangling = dangling.join("lib");
        let through_dangling_str = through_dangling.to_str().expect("utf8");
        assert!(
            !is_inert_absent_rpath_with_dir_policy(
                through_dangling_str,
                &root,
                &[],
                accept_existing_dir,
            ),
            "dangling symlink component under an accepted directory must NOT be inert (KF24)"
        );

        // KF30: A symlink resolving to a directory whose absent child is a managed/audited prefix
        // must be rejected on `canonical_ancestor` joined with remaining absent components.
        let target_parent = root.join("real-opt");
        fs::create_dir(&target_parent).expect("create target_parent");
        let managed_child = target_parent.join("audited-env");
        let alias_parent = root.join("alias-opt");
        symlink(&target_parent, &alias_parent).expect("create symlink to target_parent");
        let via_alias = alias_parent.join("audited-env/lib");
        let via_alias_str = via_alias.to_str().expect("utf8");
        assert!(
            is_inert_absent_rpath_with_dir_policy(via_alias_str, &root, &[], accept_existing_dir),
            "same symlinked absent path must pass when target child is NOT in other_prefixes"
        );
        assert!(
            !is_inert_absent_rpath_with_dir_policy(
                via_alias_str,
                &root,
                &[managed_child],
                accept_existing_dir,
            ),
            "symlinked absent path resolving into an audited prefix must NOT be inert (KF30)"
        );
        assert!(
            !is_inert_absent_rpath_with_dir_policy(
                via_alias_str,
                &root,
                std::slice::from_ref(&via_alias),
                accept_existing_dir,
            ),
            "the text of the entry names an audited prefix, thus it must NOT be inert"
        );
    }

    #[cfg(unix)]
    #[test]
    fn inert_rpath_predicate_follows_origin_to_the_directory_that_holds_the_absent_path() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let opt = fs::canonicalize(tmp.path())
            .expect("canonical tempdir")
            .join("opt");
        let origin = opt.join("env/lib");
        fs::create_dir_all(&origin).expect("create the prefix");
        fs::create_dir_all(opt.join("other/sub")).expect("create a second prefix");
        let inert = |rpath: &str, writable: &Path| {
            is_inert_absent_rpath_with_dir_policy(
                rpath,
                &origin,
                &[opt.join("other")],
                |dir: &Path| dir != writable,
            )
        };
        let nowhere = Path::new("/nowhere");

        assert!(inert("$ORIGIN/../../src", nowhere));
        assert!(inert("${ORIGIN}/../../src/lib", nowhere));
        // The owner of the prefix can change the prefix in each case, thus only the directory that
        // gets `src` counts.
        assert!(inert("$ORIGIN/../../src", &opt.join("env")));
        assert!(!inert("$ORIGIN/../../src", &opt));
        assert!(!inert("$ORIGIN/../../src", Path::new("/")));

        for rpath in [
            "$ORIGIN/../../other/absent",
            "$ORIGIN/../../other/sub/../../src",
            "$ORIGIN/../../src/../lib",
            "$ORIGIN/../../$LIB",
            "$ORIGIN/../..",
            "$ORIGIN_DIR/../../src",
            "$ORIGIN",
            "src",
        ] {
            assert!(!inert(rpath, nowhere), "{rpath}");
        }
    }
}
