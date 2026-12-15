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

use crate::error::{PkgError, Result, sanitize_single_line};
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
        })
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ElfAuditSummary {
    pub prefixes: Vec<PrefixAuditReport>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PrefixAuditReport {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    pub elf_files_audited: usize,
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
                "elf-audit ok: {} ({} ELF files audited)\n",
                report.prefix.display(),
                report.elf_files_audited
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
    parsed_elfs: BTreeMap<PathBuf, ParsedElf>,
    dir_entries: HashMap<PathBuf, PathBuf>,
    escaping_entries: HashMap<PathBuf, PathBuf>,
    probed_cache_paths: HashSet<PathBuf>,
    failures: BTreeSet<AuditFailure>,
    visited_any: HashSet<LoadIdentity>,
    resolved_under_cache_program: HashSet<(PathBuf, String)>,
    unresolved: Vec<Unresolved>,
}

struct Unresolved {
    elf_path: PathBuf,
    real_path: PathBuf,
    needed: String,
    root_is_program: bool,
}

const MAYBE_ISSUE_33: &str =
    "may be the known #33 case (executable in cache; materialize copies executables after #33)";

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

    for prefix in &canonical_prefixes {
        let (audited, failures) = audit_single_prefix(Roots {
            prefix,
            pkg_cache: pkg_cache.as_deref(),
        })?;
        reports.push(PrefixAuditReport {
            prefix: prefix.clone(),
            elf_files_audited: audited,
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

fn canonical_dir(raw: &Path, flag: &str) -> Result<PathBuf> {
    let meta = fs::metadata(raw).map_err(|source| PkgError::Io {
        path: raw.display().to_string(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(PkgError::Usage(format!(
            "{flag} `{}` is not a directory",
            raw.display()
        )));
    }
    fs::canonicalize(raw).map_err(|source| PkgError::Io {
        path: raw.display().to_string(),
        source,
    })
}

pub(crate) fn display_rel(path: &Path, prefix: &Path) -> String {
    let rel = path.strip_prefix(prefix).unwrap_or(path);
    if rel.as_os_str().is_empty() {
        ".".to_string()
    } else {
        rel.display().to_string()
    }
}

fn audit_single_prefix(roots: Roots<'_>) -> Result<(usize, BTreeSet<AuditFailure>)> {
    let mut auditor = PrefixAuditor {
        roots,
        parsed_elfs: BTreeMap::new(),
        dir_entries: HashMap::new(),
        escaping_entries: HashMap::new(),
        probed_cache_paths: HashSet::new(),
        failures: BTreeSet::new(),
        visited_any: HashSet::new(),
        resolved_under_cache_program: HashSet::new(),
        unresolved: Vec::new(),
    };

    for entry in WalkDir::new(roots.prefix)
        .follow_links(false)
        .sort_by_file_name()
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
    auditor.record_unresolved();

    let audited = auditor
        .parsed_elfs
        .keys()
        .filter(|path| roots.in_prefix(path))
        .count();
    Ok((audited, auditor.failures))
}

impl PrefixAuditor<'_> {
    fn record_failure(&mut self, file: &Path, detail: String) {
        self.failures.insert(AuditFailure {
            prefix: self.roots.prefix.to_path_buf(),
            file: display_rel(file, self.roots.prefix),
            detail,
        });
    }

    // A symlink in the prefix and its target in a cache search directory can name one file. A visit
    // through one of them is a visit of the other when the two have one `LoadIdentity`.
    fn is_visited(&self, path: &Path) -> bool {
        self.parsed_elfs
            .get(path)
            .is_some_and(|elf| self.visited_any.contains(&elf.load_identity()))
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
                // The walk indexes the target itself.
                if meta.is_file() {
                    self.dir_entries
                        .insert(path.to_path_buf(), canonical_target);
                }
                return;
            }
            if !self.roots.contains(&canonical_target) {
                self.escaping_entries
                    .insert(path.to_path_buf(), canonical_target.clone());
                if meta.is_file() {
                    match parse_elf_dynamic_info(path, &canonical_target, self.roots) {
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
        match parse_elf_dynamic_info(path, real_path, self.roots) {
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

        let mut reachable_from_other: HashSet<LoadIdentity> = HashSet::new();
        for provider in &unvisited_providers {
            for reached in self.collect_transitive_reachable(provider) {
                if reached != *provider
                    && let Some(elf) = self.parsed_elfs.get(&reached)
                {
                    reachable_from_other.insert(elf.load_identity());
                }
            }
        }

        let standalone_roots: Vec<PathBuf> = self
            .parsed_elfs
            .iter()
            .filter(|(path, elf)| {
                self.roots.in_prefix(path)
                    && !self.is_visited(path)
                    && !reachable_from_other.contains(&elf.load_identity())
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

    fn collect_transitive_reachable(&mut self, root: &Path) -> HashSet<PathBuf> {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<(PathBuf, Vec<PathBuf>)> = VecDeque::new();
        queue.push_back((root.to_path_buf(), Vec::new()));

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

    // A cache library has one identity per load path (M8). Its prefix symlink is a standalone root
    // without the inherited `DT_RPATH` of a cache executable, thus a dependency that only that
    // `DT_RPATH` finds is a false finding. The note marks a finding that can be this case: a root
    // that is not a program, a load path that `materialize` made for the file, and a cache
    // program that resolves the same `DT_NEEDED` of the file. The finding can still be real.
    fn record_unresolved(&mut self) {
        for entry in std::mem::take(&mut self.unresolved) {
            let mut detail = format!(
                "unresolved DT_NEEDED `{}` (not found in prefix RPATH/RUNPATH or glibc floor)",
                entry.needed
            );
            if !entry.root_is_program
                && self.is_materialized_link(&entry.elf_path, &entry.real_path)
                && self
                    .resolved_under_cache_program
                    .contains(&(entry.real_path, entry.needed))
            {
                detail.push_str("; ");
                detail.push_str(MAYBE_ISSUE_33);
            }
            self.record_failure(&entry.elf_path, detail);
        }
    }

    // `materialize` links `<prefix>/<path>` to `<pkg-cache>/<package>/<path>`.
    fn is_materialized_link(&self, path: &Path, real_path: &Path) -> bool {
        let (Some(rel), Some(cache)) = (
            path.strip_prefix(self.roots.prefix).ok(),
            self.roots.pkg_cache,
        ) else {
            return false;
        };
        real_path
            .strip_prefix(cache)
            .is_ok_and(|cached| cached.components().skip(1).eq(rel.components()))
    }

    fn audit_from_root(&mut self, root: &Path) {
        // Iterative BFS matching glibc ld.so load-once-per-process semantics: each ELF is visited
        // at most once per root, preventing stack overflow and exponential state blowup on DAGs/cycles.
        let mut visited_in_root: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<(PathBuf, Vec<PathBuf>)> = VecDeque::new();

        queue.push_back((root.to_path_buf(), Vec::new()));
        let (root_is_program, root_is_cache_program) =
            self.parsed_elfs.get(root).map_or((false, false), |elf| {
                (
                    elf.is_executable,
                    elf.is_executable && !self.roots.in_prefix(&elf.real_path),
                )
            });

        while let Some((elf_path, inherited_rpaths)) = queue.pop_front() {
            if !visited_in_root.insert(elf_path.clone()) {
                continue;
            }
            let Some(elf) = self.parsed_elfs.get(&elf_path).cloned() else {
                continue;
            };
            self.visited_any.insert(elf.load_identity());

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
                        if root_is_cache_program {
                            self.resolved_under_cache_program
                                .insert((elf.real_path.clone(), needed.clone()));
                        }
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
                        self.unresolved.push(Unresolved {
                            elf_path: elf_path.clone(),
                            real_path: elf.real_path.clone(),
                            needed: needed.clone(),
                            root_is_program,
                        });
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

fn effective_search_dirs(
    elf: &ParsedElf,
    inherited_rpaths: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>, bool) {
    if elf.has_runpath {
        // Per ld.so(8), DT_RUNPATH supersedes both own and inherited DT_RPATH and is not inherited.
        (elf.own_runpaths.clone(), Vec::new(), false)
    } else {
        let (combined, exceeded) = merge_unique_paths(&elf.own_rpaths, inherited_rpaths);
        let inherited = combined.clone();
        (combined, inherited, exceeded)
    }
}

// `$ORIGIN` obeys `ld.so`: a program gets the directory of its canonical path (`/proc/self/exe`),
// and a library the directory of the path that loads it, with no symlink resolved. The open reads
// `real_path`, the canonical path, and resolves no symlink of the prefix again.
fn parse_elf_dynamic_info(
    path: &Path,
    real_path: &Path,
    roots: Roots<'_>,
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

    let hdr_buf =
        read_at_most(&mut file, 64).map_err(|err| format!("failed to read ELF header: {err}"))?;

    if hdr_buf.len() < 4 || &hdr_buf[..4] != header::ELFMAG {
        return Ok((None, Vec::new()));
    }
    if hdr_buf.len() < 52 {
        return Err("truncated ELF header".to_string());
    }

    let class = hdr_buf[header::EI_CLASS];
    let container = match class {
        header::ELFCLASS32 => Container::Little,
        header::ELFCLASS64 => {
            if hdr_buf.len() < 64 {
                return Err("truncated 64-bit ELF header".to_string());
            }
            Container::Big
        }
        other => return Err(format!("unsupported ELF class {other}")),
    };

    let data = hdr_buf[header::EI_DATA];
    let endian = match data {
        header::ELFDATA2LSB => Endian::Little,
        header::ELFDATA2MSB => Endian::Big,
        other => return Err(format!("unsupported ELF endianness {other}")),
    };

    let ctx = Ctx::new(container, endian);
    let hdr = Elf::parse_header(&hdr_buf).map_err(|err| format!("invalid ELF header: {err}"))?;

    if hdr.e_type != header::ET_EXEC && hdr.e_type != header::ET_DYN {
        return Ok((None, Vec::new()));
    }

    let abi = ElfAbi {
        class,
        data,
        machine: hdr.e_machine,
    };

    if hdr.e_phnum == 0 {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: hdr.e_type == header::ET_EXEC,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    }

    let expected_phentsize = ProgramHeader::size(ctx);
    if usize::from(hdr.e_phentsize) != expected_phentsize {
        return Err(format!(
            "invalid ELF program header entry size {} (expected {expected_phentsize})",
            hdr.e_phentsize
        ));
    }

    let phnum = usize::from(hdr.e_phnum);
    let phdr_total = phnum
        .checked_mul(expected_phentsize)
        .ok_or_else(|| "ELF program header table size overflow".to_string())?;
    if phdr_total > MAX_PHDRS_BYTES {
        return Err(format!(
            "ELF program header table ({phdr_total} bytes) exceeds limit of {MAX_PHDRS_BYTES} bytes"
        ));
    }

    let phdr_bytes = read_exact_at(&mut file, file_len, hdr.e_phoff, phdr_total)
        .map_err(|err| format!("failed to read ELF program headers: {err}"))?;
    let phdrs = ProgramHeader::parse(&phdr_bytes, 0, phnum, ctx)
        .map_err(|err| format!("invalid ELF program headers: {err}"))?;

    let has_interp = phdrs
        .iter()
        .any(|ph| ph.p_type == program_header::PT_INTERP);

    let Some((dyn_idx, dyn_phdr)) = phdrs
        .iter()
        .enumerate()
        .find(|(_, ph)| ph.p_type == program_header::PT_DYNAMIC)
    else {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable: hdr.e_type == header::ET_EXEC || has_interp,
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
                is_executable: hdr.e_type == header::ET_EXEC || has_interp,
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
                is_executable: hdr.e_type == header::ET_EXEC || has_interp,
                needed: Vec::new(),
                has_runpath: false,
                own_rpaths: Vec::new(),
                own_runpaths: Vec::new(),
            }),
            Vec::new(),
        ));
    };

    let is_pie = (dyn_section.info.flags_1 & dynamic::DF_1_PIE) != 0;
    let is_executable = hdr.e_type == header::ET_EXEC || has_interp || is_pie;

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

    if needed_offsets.is_empty() && rpath_offsets.is_empty() && runpath_offsets.is_empty() {
        return Ok((
            Some(ParsedElf {
                real_path: real_path.to_path_buf(),
                abi,
                is_executable,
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

    // An older linker writes no `DF_1_PIE`, thus `PT_INTERP` without `DT_SONAME` also marks a
    // program. A shared library with `PT_INTERP` (such as `libc.so.6`) has a `DT_SONAME`.
    let is_program = hdr.e_type == header::ET_EXEC || is_pie || (has_interp && !has_soname);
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

fn collect_search_dirs(
    raw_list: &str,
    tag_name: &str,
    origin_dir: &Path,
    roots: Roots<'_>,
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
                if !nearest_existing_ancestor_in_roots(&expanded, roots) {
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

fn read_at_most(file: &mut File, max_len: usize) -> std::io::Result<Vec<u8>> {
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
                parse_elf_dynamic_info(&link, &real, roots).expect("parse the fixture ELF");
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
}
