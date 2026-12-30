use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use futures_util::stream::{self, StreamExt, TryStreamExt};
use inflexa_catalog::corrections::Corrections;
use inflexa_catalog::r_lock::{
    LockedPackage, PublishedPin, RLock, bioconductor_archive_url, conda_name, conda_version,
};
use inflexa_catalog::r_sources::{GitSource, GithubSource, validate_r_sources_file};
use serde::Serialize;
use serde_json::Value as Json;
use url::Url;

use crate::builder::{
    BuildContext, PackageFacts, R_LICENSE_DIR, build_recipe, is_compiled, is_plain_file_name,
    parse_archive_name,
};
use crate::dcf::{Dependency, Description, IndexEntry, is_base_package, parse_index};
use crate::error::{RecipeError, Sanitized};
use crate::fetch::{
    BIOCONDUCTOR_URL, CRAN_URL, ChannelVersions, Fetch, FetchError, GITHUB_API, GitHubRef,
    MAX_API_BYTES, MAX_DOCUMENT_BYTES, MAX_INDEX_BYTES, MAX_TARBALL_BYTES, TarballFacts,
    channel_versions, files_of_tarball, github_place, gunzip_bounded, is_commit_sha, is_github_ref,
    map_fetch_error, parse_github_ref, scan_tarball, url,
};
use crate::namespace::Namespace;
use crate::published::patch::SourceTree;
use crate::published::{self, Copied, Published, Taken};
use crate::recipe::{Recipe, Script, SolverRequirements, address};
use crate::resolve::{
    BiocRepo, ExplicitPackage, Index, IndexSlot, Origin, Resolver, Root, Unresolved, bioc_path,
};
use crate::sysreqs::{
    Mapped, Patch, libraries_in, library_names, map_system_requirements, reason_unmapped,
};
use inflexa_catalog::r_sources::is_valid_r_name;
use inflexa_pkg::licenses::{LicenseFile, RLicense, Stated, files_in_field};
use inflexa_pkg::lost_names::LostNames;
use inflexa_pkg::repair::{Change, Repair};
use rattler_conda_types::Version;
use rattler_digest::{Sha256, compute_file_digest};
use reqwest::StatusCode;
use tempfile::TempPath;

pub const DEFAULT_BIOCONDUCTOR_VERSION: &str = "3.24";
/// The names of a stranger that one note has at most.
const MAX_NAMES_OF_A_NOTE: usize = 5;
/// A run keeps the name of each one. Of 740 R tools on GitHub, no package has more than 17
/// (2026-12-30).
const MAX_UNDECLARED_IMPORTS: usize = 100;
/// A run keeps the text of each one. No package of CRAN and Bioconductor names more than one
/// (2026-12-30).
const MAX_LICENSE_FILES: usize = 10;
/// The archives that a run reads to find an older version of one dependency.
const MAX_OLDER_VERSIONS: usize = 10;
/// The dependencies for which a run looks for an older version. Of 2485 packages of Bioconductor, none
/// has more than one that lost a name (2026-12-30).
const MAX_LOST: usize = 10;
/// Source archives that download at the same time.
const MAX_CONCURRENT_DOWNLOADS: usize = 4;

type Result<T> = std::result::Result<T, RecipeError>;

/// What the generator writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateRequest {
    /// `r-sources.toml`, for a run of the catalog. It goes with `lock_path`
    /// and with no ad hoc root.
    pub sources_path: Option<PathBuf>,
    /// `r-lock.json`. An ad hoc run keeps its versions.
    pub lock_path: Option<PathBuf>,
    pub cran_roots: Vec<String>,
    pub bioc_roots: Vec<String>,
    /// `owner/repo[/subdir][@ref]`.
    pub github_roots: Vec<String>,
    /// They go with ad hoc roots only.
    pub repairs: Vec<Repair>,
    /// The channel whose packages are skipped, as a URL.
    pub channel: Option<String>,
    /// `corrections.toml`. Without it, a recipe has the build number 0, and
    /// each build number of a version in the channel is sufficient for a skip.
    pub corrections_path: Option<PathBuf>,
    pub out_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub conda_name: String,
    pub version: String,
    pub noarch: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RootFlag {
    Cran,
    Bioc,
    Github,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageKind {
    Noarch,
    Arch,
    /// It keeps its row of the lock and has no recipe.
    Locked,
    /// The channel has it, and it has no recipe.
    Skipped,
}

/// One package of the closure of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosurePackage {
    pub name: String,
    pub version: String,
    pub kind: PackageKind,
    /// The flag of the command line that names the package.
    pub root: Option<RootFlag>,
    /// The text of the argument of that flag.
    pub request: Option<String>,
    #[serde(flatten)]
    pub recipe: Option<RecipeFacts>,
}

/// What a caller must know about a recipe before it builds the recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecipeFacts {
    pub requirements: SolverRequirements,
    /// The rules that its `SystemRequirements` matched without a
    /// `conda-forge` counterpart.
    pub unmapped: Vec<String>,
    /// The ones of the request that changed the recipe, and the packages that its `NAMESPACE` gives.
    pub repairs: Vec<Repair>,
    /// The patches of the published recipe, and the files of it that its
    /// script uses.
    pub from_published: Vec<String>,
    /// The rules of `library_names` whose packages the recipe has in `host`.
    pub libraries: Vec<&'static str>,
    pub license: RLicense,
    /// The address of the source, with the commit of a git tree.
    pub source: String,
    /// The bytes of the unpacked source archive. `None` for a git tree.
    pub unpacked: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GenerateReport {
    /// Each package of the closure, by name.
    pub packages: Vec<ClosurePackage>,
    pub written: Vec<Written>,
    /// The conda names that the channel already has.
    pub skipped: Vec<String>,
    /// The packages of an ad hoc closure that keep their locked version.
    pub locked: Vec<String>,
    /// The locked packages that an ad hoc run takes from another source, and
    /// why.
    pub moved: Vec<String>,
    /// The R package and the rules that its `SystemRequirements` matched
    /// without a `conda-forge` counterpart.
    pub unmapped: BTreeMap<String, Vec<String>>,
    /// The R package and the parts of its published recipe that do not apply.
    pub published: BTreeMap<String, Vec<String>>,
    /// `owner/repo@ref -> commit` of each GitHub ref that resolved to a commit.
    pub resolved: Vec<String>,
    /// `name -> name_version.tar.gz` of each package that came from the CRAN archive.
    pub archives: Vec<String>,
    /// The repairs of the request with no effect.
    pub without_effect: Vec<Repair>,
    /// The conda name of each package that a repair can add: the ones of the indexes and of `--lock`.
    pub known: BTreeSet<String>,
    pub lost_names: Vec<LostNames>,
}

impl GenerateReport {
    /// The document of `--json`.
    pub fn to_json(&self) -> String {
        // `repairs` of the packages says which repairs have an effect. An install gives each repair of
        // its project, also the ones of packages that this run does not have. It also knows better which
        // version it takes of a dependency that lost a name.
        let text = Self {
            without_effect: Vec::new(),
            lost_names: Vec::new(),
            ..self.clone()
        }
        .to_string();
        let lines: Vec<&str> = text.lines().collect();
        let unmapped = self.unmapped.values().flatten();
        let reasons: BTreeMap<&String, &str> =
            unmapped.map(|rule| (rule, reason_unmapped(rule))).collect();
        let document = serde_json::json!({
            "schema": 1,
            "packages": self.packages,
            "reasons": reasons,
            "libraries": library_names(),
            "known": self.known,
            "lost_names": self.lost_names,
            "report": lines,
        });
        format!("{document}\n")
    }
}

impl fmt::Display for GenerateReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in &self.resolved {
            writeln!(f, "resolved {line}")?;
        }
        for line in &self.archives {
            writeln!(f, "archive {line}")?;
        }
        for written in &self.written {
            let kind = if written.noarch { "noarch" } else { "arch" };
            writeln!(
                f,
                "recipe {} {} ({kind}): {}",
                written.conda_name,
                written.version,
                written.path.display()
            )?;
        }
        for skipped in &self.skipped {
            writeln!(f, "skipped {skipped}: the channel has this version")?;
        }
        for locked in &self.locked {
            writeln!(f, "locked {locked}: the lock has it")?;
        }
        for moved in &self.moved {
            writeln!(f, "moved {}", Sanitized(moved))?;
        }
        for (package, rules) in &self.unmapped {
            let rules: Vec<String> = rules
                .iter()
                .map(|rule| format!("{rule} ({})", reason_unmapped(rule)))
                .collect();
            writeln!(
                f,
                "note {package}: SystemRequirements matched rules with no conda-forge counterpart: {}",
                rules.join(", ")
            )?;
        }
        for repair in &self.without_effect {
            writeln!(f, "note {repair}: this repair has no effect")?;
        }
        for lost in &self.lost_names {
            writeln!(f, "note {lost}")?;
        }
        for (package, notes) in &self.published {
            for note in notes {
                writeln!(f, "note {package}: {}", Sanitized(note))?;
            }
        }
        Ok(())
    }
}

pub(crate) enum Outcome {
    /// A recipe that is ready to write. The run writes each recipe after all
    /// of them are built, so that a failure writes none.
    Built(Box<Built>),
    Skipped {
        conda_name: String,
        version: String,
    },
}

pub(crate) struct Built {
    conda_name: String,
    version: String,
    pub(crate) package: crate::resolve::Package,
    /// The sha256 of the source archive, when the source is an archive.
    pub(crate) sha256: Option<String>,
    pub(crate) pin: Option<PublishedPin>,
    recipe: Recipe,
    /// The matched rules without a conda-forge counterpart.
    unmapped: Vec<String>,
    /// The files of the published recipe that the script needs, the patch, and the license texts of a
    /// package in a subfolder.
    files: BTreeMap<String, Vec<u8>>,
    /// What the report tells about the published recipe.
    pub(crate) notes: Vec<String>,
    repairs: Vec<Repair>,
    from_published: Vec<String>,
    license: RLicense,
    unpacked: Option<u64>,
    namespace: Namespace,
}

/// What a run knows about a package before it reads the source.
#[derive(Clone, Copy)]
pub(crate) enum Known<'a> {
    /// The row of the lock decides the bytes of the source and the published
    /// recipe.
    Row(&'a LockedPackage),
    /// The package gets a new row, with the newest published archive by
    /// lowercase R name.
    NewRow(&'a BTreeMap<String, PublishedPin>),
    /// An ad hoc package, with the same archives. A user cannot correct a
    /// published recipe, thus one that is not usable is only a note.
    AdHoc(&'a BTreeMap<String, PublishedPin>),
}

/// An explicit source of the catalog or of the command line.
pub(crate) enum ExplicitSource {
    CatalogGithub(GithubSource),
    CatalogGit(GitSource),
    AdHocGithub(GitHubRef),
}

/// The facts of a package that came from the CRAN archive: the generator
/// downloaded and scanned its archive before the resolution.
#[derive(Debug)]
struct ArchiveFacts {
    sha256: String,
    has_src: bool,
    libraries: BTreeSet<&'static str>,
    unpacked: u64,
    archive: Arc<TempPath>,
    namespace: Namespace,
}

/// The facts of one package from its source.
struct SourceFacts {
    sha256: Option<String>,
    has_src: bool,
    /// Empty for a git tree, which the generator does not read.
    libraries: BTreeSet<&'static str>,
    description: Description,
    unpacked: Option<u64>,
    /// The R source archive, which goes with its last user. `None` for a git
    /// tree.
    archive: Option<Arc<TempPath>>,
    namespace: Namespace,
}

/// What the published recipe of one compiled package gives.
#[derive(Default)]
struct FromPublished {
    taken: Option<Taken>,
    /// What the report tells about the package.
    notes: Vec<String>,
    pin: Option<PublishedPin>,
}

/// The state of one run.
pub(crate) struct Run<'a> {
    pub(crate) fetch: &'a dyn Fetch,
    bioc_version: String,
    download_dir: tempfile::TempDir,
    pub(crate) report: GenerateReport,
    pub(crate) explicit: BTreeMap<String, ExplicitPackage>,
    archive_facts: BTreeMap<String, ArchiveFacts>,
    /// Each name that a source gives, with that source, by lowercase name.
    pub(crate) seen: BTreeMap<String, String>,
    /// The commit and the `DESCRIPTION` of each `Remotes:` entry that gave no
    /// package yet, by the entry with its repository in lowercase, so that a
    /// run reads each one time. `None` is no package.
    remotes: BTreeMap<GitHubRef, Option<(String, Description)>>,
    /// The size of each `DESCRIPTION` that the run read through `Remotes:`.
    remotes_bytes: usize,
    /// The packages that keep their row, by lowercase name. `None` for an ad
    /// hoc run without a lock, which compares no constraint.
    pub(crate) locked: Option<BTreeMap<String, crate::resolve::Package>>,
    /// The locked packages that left `locked`, and why.
    pub(crate) moved: BTreeMap<String, Moved>,
    corrections: Option<&'a Corrections>,
    repairs: BTreeSet<Repair>,
    /// The packages that the `NAMESPACE` of each GitHub package imports and that its `Depends` and
    /// `Imports` do not name, by lowercase name of the package.
    imported: BTreeMap<String, BTreeSet<String>>,
    /// The `NAMESPACE` of each GitHub package, by lowercase name.
    namespaces: BTreeMap<String, Namespace>,
    /// By lowercase name of the dependency.
    lost: BTreeMap<String, Lost>,
}

/// A dependency whose newest version does not have a name that a package of the run imports.
#[derive(Clone)]
struct Lost {
    name: String,
    /// The newest version.
    version: String,
    /// The one of the newest version.
    namespace: Namespace,
    /// It takes the place of the newest version.
    older: Option<CranArchive>,
    /// The absent names, by the name of the package that imports them.
    names: BTreeMap<String, BTreeSet<String>>,
}

/// A file of the CRAN archive of one package.
#[derive(Clone)]
struct CranArchive {
    file: String,
    version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moved {
    pub(crate) from: crate::resolve::Package,
    pub(crate) reason: String,
}

impl<'a> Run<'a> {
    pub(crate) fn new(fetch: &'a dyn Fetch, bioc_version: &str) -> Result<Self> {
        Ok(Self {
            fetch,
            bioc_version: bioc_version.to_string(),
            download_dir: tempfile::tempdir().map_err(|err| RecipeError::io("temp-dir", err))?,
            report: GenerateReport::default(),
            explicit: BTreeMap::new(),
            archive_facts: BTreeMap::new(),
            seen: BTreeMap::new(),
            remotes: BTreeMap::new(),
            remotes_bytes: 0,
            locked: None,
            moved: BTreeMap::new(),
            corrections: None,
            repairs: BTreeSet::new(),
            imported: BTreeMap::new(),
            namespaces: BTreeMap::new(),
            lost: BTreeMap::new(),
        })
    }

    pub(crate) fn is_locked(&self, key: &str) -> bool {
        self.locked
            .as_ref()
            .is_some_and(|locked| locked.contains_key(key))
    }

    /// Take the row of `key` out of the run, so that another source gives the
    /// package.
    pub(crate) fn unlock(&mut self, key: &str, reason: String) {
        if let Some(package) = self.locked.as_mut().and_then(|locked| locked.remove(key)) {
            self.moved.insert(
                key.to_string(),
                Moved {
                    from: package,
                    reason,
                },
            );
        }
    }

    fn lost_names(&self) -> Vec<LostNames> {
        let of_dependency = |lost: &Lost| {
            let of_package = |(package, names): (&String, &BTreeSet<String>)| LostNames {
                package: conda_name(package),
                dependency: conda_name(&lost.name),
                newest: lost.version.clone(),
                older: lost.older.as_ref().map(|older| older.version.clone()),
                names: first_names(names),
            };
            lost.names.iter().map(of_package).collect::<Vec<_>>()
        };
        self.lost.values().flat_map(of_dependency).collect()
    }

    /// Undo `unlock`.
    fn relock(&mut self, key: &str) {
        if let Some(moved) = self.moved.remove(key)
            && let Some(locked) = &mut self.locked
        {
            locked.insert(key.to_string(), moved.from);
        }
    }
}

/// One rule for each name: a second source of a name fails the run and names
/// both sources.
pub(crate) fn refuse_duplicate(
    seen: &mut BTreeMap<String, String>,
    name: &str,
    label: String,
) -> Result<()> {
    let key = name.to_ascii_lowercase();
    if let Some(first) = seen.get(&key) {
        return Err(RecipeError::DuplicateName {
            name: name.to_string(),
            first: first.clone(),
            second: label,
        });
    }
    seen.insert(key, label);
    Ok(())
}

/// A request whose arguments passed their checks and whose output directory
/// exists. Only `validate_request` makes one, so `generate` cannot reach an
/// effect with an argument that skipped its check.
#[derive(Debug)]
pub struct ValidatedRequest {
    repairs: BTreeSet<Repair>,
    packages: Packages,
    /// The channel, and the label that names it in an error.
    channel: Option<(Url, String)>,
    corrections: Option<Corrections>,
    out_dir: PathBuf,
}

/// What selects the packages of a run.
#[derive(Debug)]
enum Packages {
    /// Each row of a lock that agrees with `r-sources.toml`.
    Catalog(RLock),
    /// The closure of the roots.
    AdHoc {
        cran_roots: Vec<String>,
        bioc_roots: Vec<String>,
        /// Each root with its text.
        github_roots: Vec<(String, GitHubRef)>,
        lock: Option<RLock>,
        /// The names of the index roots.
        seen: BTreeMap<String, String>,
    },
}

pub(crate) fn sources_error(err: inflexa_catalog::CatalogError) -> RecipeError {
    RecipeError::Sources(err.to_string())
}

/// Check each argument of the request and make the output directory. It
/// reads no network.
pub fn validate_request(request: &GenerateRequest) -> Result<ValidatedRequest> {
    let github_roots = request
        .github_roots
        .iter()
        .map(|spec| {
            let root = parse_github_ref(spec).ok_or_else(|| {
                RecipeError::usage(format!(
                    "malformed --github {spec:?}: use owner/repo[/subdir] or owner/repo[/subdir]@ref"
                ))
            })?;
            Ok((spec.clone(), root))
        })
        .collect::<Result<Vec<_>>>()?;
    let ad_hoc = [
        ("--cran", !request.cran_roots.is_empty()),
        ("--bioc", !request.bioc_roots.is_empty()),
        ("--github", !request.github_roots.is_empty()),
    ];
    let first_root = ad_hoc.iter().find(|(_, given)| *given);
    let sources = match (&request.sources_path, &request.lock_path, first_root) {
        (None, _, None) => {
            return Err(RecipeError::usage(
                "no roots: pass --sources with --lock, or --cran, --bioc, or --github",
            ));
        }
        (Some(_), _, Some((flag, _))) => {
            return Err(RecipeError::usage(format!(
                "--sources does not go with {flag}: a run of the catalog takes each package from --lock"
            )));
        }
        (Some(path), _, None) => Some(validate_r_sources_file(path).map_err(sources_error)?),
        (None, _, Some(_)) => None,
    };
    if sources.is_some() && request.lock_path.is_none() {
        return Err(RecipeError::usage("--sources needs --lock"));
    }
    let lock = match &request.lock_path {
        Some(path) => Some(RLock::read(path).map_err(sources_error)?),
        None => None,
    };
    for name in request.cran_roots.iter().chain(&request.bioc_roots) {
        if !is_valid_r_name(name) {
            return Err(RecipeError::usage(format!(
                "invalid root {name:?}: not an R package name"
            )));
        }
    }
    let channel = match &request.channel {
        Some(channel) => {
            let url = parse_channel(channel)?;
            let label = channel_label(&url);
            Some((url, label))
        }
        None => None,
    };
    let corrections = match &request.corrections_path {
        Some(path) => Some(Corrections::read(path).map_err(sources_error)?),
        None => None,
    };
    let mut seen = BTreeMap::new();
    for (flag, names) in [
        ("--cran", &request.cran_roots),
        ("--bioc", &request.bioc_roots),
    ] {
        for name in names {
            refuse_duplicate(&mut seen, name, format!("{flag} root {name}"))?;
        }
    }
    let packages = match (sources, lock) {
        (Some(sources), Some(lock)) => {
            lock.check(&sources).map_err(sources_error)?;
            Packages::Catalog(lock)
        }
        (_, lock) => Packages::AdHoc {
            cran_roots: request.cran_roots.clone(),
            bioc_roots: request.bioc_roots.clone(),
            github_roots,
            lock,
            seen,
        },
    };
    std::fs::create_dir_all(&request.out_dir)
        .map_err(|err| RecipeError::io(request.out_dir.display(), err))?;
    Ok(ValidatedRequest {
        packages,
        repairs: request.repairs.iter().cloned().collect(),
        channel,
        corrections,
        out_dir: request.out_dir.clone(),
    })
}

/// Generate the recipes of the packages that the request selects.
pub async fn generate(request: &ValidatedRequest, fetch: &dyn Fetch) -> Result<GenerateReport> {
    let mut lost: BTreeMap<String, Lost> = BTreeMap::new();
    // It ends: a round that gives no report adds a dependency to `lost`, takes an `older` away for ever,
    // or adds the bound of an `older` to one more package, which changes no version.
    loop {
        match generate_round(request, fetch, &mut lost).await {
            Ok(Some(report)) => return Ok(report),
            Ok(None) => {}
            Err(err @ (RecipeError::Network { .. } | RecipeError::Io { .. })) => return Err(err),
            // An older version can need what the run cannot have. The run must not fail because of it.
            Err(_) if lost.values().any(|lost| lost.older.is_some()) => {
                lost.values_mut().for_each(|lost| lost.older = None);
            }
            Err(err) => return Err(err),
        }
    }
}

/// `None` when the next round must take other versions, which it takes from `lost`.
async fn generate_round(
    request: &ValidatedRequest,
    fetch: &dyn Fetch,
    lost: &mut BTreeMap<String, Lost>,
) -> Result<Option<GenerateReport>> {
    let mut roots = BTreeMap::new();
    let newest;
    let (mut run, packages) = match &request.packages {
        Packages::Catalog(lock) => {
            let mut run = Run::new(fetch, &lock.bioconductor)?;
            let rows = lock.packages.iter();
            run.report.known = rows.clone().map(|row| conda_name(&row.name)).collect();
            (run, rows.map(|row| (row.into(), Known::Row(row))).collect())
        }
        Packages::AdHoc {
            cran_roots,
            bioc_roots,
            github_roots,
            lock,
            seen,
        } => {
            let bioc_version = lock
                .as_ref()
                .map_or(DEFAULT_BIOCONDUCTOR_VERSION, |lock| &lock.bioconductor);
            let mut run = Run::new(fetch, bioc_version)?;
            run.seen = seen.clone();
            run.repairs = request.repairs.clone();
            run.locked = lock.as_ref().map(|lock| {
                lock.packages
                    .iter()
                    .map(|row| (row.key(), row.into()))
                    .collect()
            });
            run.lost.clone_from(lost);
            let closure;
            (closure, roots) =
                ad_hoc_closure(&mut run, cran_roots, bioc_roots, github_roots).await?;
            let mut live = Vec::new();
            for (key, package) in closure.packages {
                if run.is_locked(&key) {
                    let (root, request) = roots.get(&key).cloned().unzip();
                    run.report.locked.push(conda_name(&key));
                    run.report.packages.push(ClosurePackage {
                        name: conda_name(&package.name),
                        version: package.version,
                        kind: PackageKind::Locked,
                        root,
                        request,
                        recipe: None,
                    });
                    continue;
                }
                if let Some(Moved { from, reason }) = run.moved.get(&key) {
                    run.report.moved.push(format!(
                        "r-{key} {} -> {}: {reason}",
                        from.r_version, package.r_version
                    ));
                }
                live.push(package);
            }
            newest = if live.is_empty() {
                BTreeMap::new()
            } else {
                let names = live.iter().map(|p| p.name.to_ascii_lowercase()).collect();
                published::newest(fetch, &names).await?
            };
            let packages: Vec<(crate::resolve::Package, Known<'_>)> = live
                .into_iter()
                .map(|package| (package, Known::AdHoc(&newest)))
                .collect();
            (run, packages)
        }
    };

    run.corrections = request.corrections.as_ref();
    let channel = match &request.channel {
        Some((url, label)) => {
            let names = packages
                .iter()
                .map(|(package, _)| conda_name(&package.name))
                .collect();
            channel_versions(fetch, url, &names)
                .await
                .map_err(|err| map_fetch_error(label, err))?
        }
        None => ChannelVersions::default(),
    };
    let root_of = |conda_name: &str| {
        let key = conda_name.strip_prefix("r-")?;
        roots.get(key).cloned()
    };
    let mut without_effect = run.repairs.clone();
    let outcomes = generate_packages(&run, &channel, packages).await?;
    if matches!(request.packages, Packages::AdHoc { .. }) {
        let is_final = hold_back(&mut run, &roots, &outcomes).await?;
        lost.clone_from(&run.lost);
        if !is_final {
            return Ok(None);
        }
        run.report.lost_names = run.lost_names();
    }
    for outcome in outcomes {
        let built = match outcome {
            Outcome::Built(built) => built,
            Outcome::Skipped {
                conda_name,
                version,
            } => {
                let (root, request) = root_of(&conda_name).unzip();
                run.report.packages.push(ClosurePackage {
                    root,
                    request,
                    name: conda_name.clone(),
                    version,
                    kind: PackageKind::Skipped,
                    recipe: None,
                });
                run.report.skipped.push(conda_name);
                continue;
            }
        };
        let noarch = built.recipe.build.noarch.is_some();
        let (root, text) = root_of(&built.conda_name).unzip();
        run.report.packages.push(ClosurePackage {
            name: built.conda_name.clone(),
            version: built.version.clone(),
            kind: if noarch {
                PackageKind::Noarch
            } else {
                PackageKind::Arch
            },
            root,
            request: text,
            recipe: Some(RecipeFacts {
                requirements: built.recipe.requirements.for_solver(),
                unmapped: built.unmapped.clone(),
                libraries: libraries_in(&built.recipe.requirements.host),
                repairs: built.repairs.clone(),
                from_published: built.from_published.clone(),
                license: built.license.clone(),
                source: address(&built.recipe.source),
                unpacked: built.unpacked,
            }),
        });
        for repair in &built.repairs {
            without_effect.remove(repair);
        }
        let path = write_recipe(&request.out_dir, &built)?;
        if !built.unmapped.is_empty() {
            run.report
                .unmapped
                .insert(built.package.name.clone(), built.unmapped);
        }
        if !built.notes.is_empty() {
            run.report.published.insert(built.package.name, built.notes);
        }
        run.report.written.push(Written {
            conda_name: built.conda_name,
            version: built.version,
            noarch,
            path,
        });
    }
    run.report.without_effect = without_effect.into_iter().collect();
    run.report
        .written
        .sort_by(|a, b| a.conda_name.cmp(&b.conda_name));
    run.report.packages.sort_by(|a, b| a.name.cmp(&b.name));
    run.report.skipped.sort();
    run.report.resolved.sort();
    run.report.archives.sort();
    Ok(Some(run.report))
}

/// The closure of the ad hoc roots, and the flag and the text of each root by lowercase
/// name. A root that has a row keeps it.
async fn ad_hoc_closure(
    run: &mut Run<'_>,
    cran_roots: &[String],
    bioc_roots: &[String],
    github_roots: &[(String, GitHubRef)],
) -> Result<(
    crate::resolve::Closure,
    BTreeMap<String, (RootFlag, String)>,
)> {
    let (cran, bioc) = fetch_indexes(run.fetch, &run.bioc_version).await?;
    run.report.known = cran
        .keys()
        .chain(bioc.keys())
        .chain(run.locked.iter().flat_map(|locked| locked.keys()))
        .map(|key| conda_name(key))
        .collect();
    let sources: Vec<ExplicitSource> = github_roots
        .iter()
        .map(|(_, root)| ExplicitSource::AdHocGithub(root.clone()))
        .collect();
    let keys = load_explicit(run, &sources).await?;
    let mut requests = BTreeMap::new();
    for (key, (text, _)) in keys.into_iter().zip(github_roots) {
        requests.insert(key, (RootFlag::Github, text.clone()));
    }
    let mut roots: Vec<Root> = run.explicit.keys().cloned().map(Root::Explicit).collect();
    for name in cran_roots {
        requests.insert(name.to_ascii_lowercase(), (RootFlag::Cran, name.clone()));
        roots.push(Root::Cran(name.clone()));
    }
    for name in bioc_roots {
        requests.insert(name.to_ascii_lowercase(), (RootFlag::Bioc, name.clone()));
        roots.push(Root::Bioc(name.clone()));
    }
    let closure = resolve_locked(run, &cran, &bioc, &roots, Constraints::OfLocked).await?;
    for package in closure.iter() {
        if let Origin::CranArchive { file } = &package.origin {
            let line = format!("{} -> {file}", package.name);
            run.report.archives.push(line);
        }
    }
    Ok((closure, requests))
}

/// The names of a stranger in one text.
fn first_names<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let mut names: Vec<String> = names.into_iter().cloned().collect();
    if let more @ 1.. = names.len().saturating_sub(MAX_NAMES_OF_A_NOTE) {
        names.truncate(MAX_NAMES_OF_A_NOTE);
        names.push(format!("and {more} more"));
    }
    names.join(", ")
}

/// The dependencies that the repairs of the run and each `NAMESPACE` give, by lowercase name of the
/// package. A package that no source has is not one.
fn undeclared(run: &Run<'_>, cran: &Index, bioc: &Index) -> BTreeMap<String, Vec<Dependency>> {
    let key_of = |name: &str| name.strip_prefix("r-").unwrap_or(name).to_string();
    let mut needs = BTreeSet::new();
    for repair in &run.repairs {
        if let Change::Package(needed) = &repair.change {
            needs.insert((key_of(&repair.package), key_of(needed)));
        }
    }
    for (package, names) in &run.imported {
        let names = names.iter().map(|name| name.to_ascii_lowercase());
        needs.extend(names.map(|name| (package.clone(), name)));
    }
    let of_index = |index: &Index, key: &str| index.get(key).map(|slot| slot.entry.name.clone());
    let mut undeclared: BTreeMap<String, Vec<Dependency>> = BTreeMap::new();
    for (package, needed) in needs {
        let of_lock = run.locked.as_ref().and_then(|locked| locked.get(&needed));
        // A row that left the lock still shows that the package exists. Without it, an import that only
        // the lock has leaves the closure in silence.
        let of_lock = of_lock.or_else(|| run.moved.get(&needed).map(|moved| &moved.from));
        let of_source = run.explicit.get(&needed);
        let name = of_lock.map(|of| of.name.clone());
        let name = name.or_else(|| of_source.map(|of| of.description.name.clone()));
        let name = name.or_else(|| of_index(cran, &needed));
        let name = name.or_else(|| of_index(bioc, &needed));
        if let Some(name) = name.filter(|_| package != needed) {
            undeclared.entry(package).or_default().push(Dependency {
                name,
                constraint: None,
            });
        }
    }
    for lost in run.lost.values() {
        let Some(older) = &lost.older else {
            continue;
        };
        for package in lost.names.keys() {
            let of_package = undeclared.entry(package.to_ascii_lowercase()).or_default();
            of_package.push(Dependency {
                name: lost.name.clone(),
                constraint: Some(format!("<={}", older.version)),
            });
        }
    }
    undeclared
}

/// Compare the names that the packages of `outcomes` import with the exports of the newest version of
/// each dependency of CRAN, and select the older version of each one that lost a name. Returns whether
/// the run has these versions already.
async fn hold_back(
    run: &mut Run<'_>,
    roots: &BTreeMap<String, (RootFlag, String)>,
    outcomes: &[Outcome],
) -> Result<bool> {
    let built = outcomes.iter().filter_map(|outcome| match outcome {
        Outcome::Built(built) => Some((built.package.name.to_ascii_lowercase(), &**built)),
        Outcome::Skipped { .. } => None,
    });
    let built: BTreeMap<String, &Built> = built.collect();
    let mut is_final = true;
    for (key, needed) in &built {
        let package = &needed.package;
        let known = run.lost.get(key);
        if known.is_none() && package.origin != Origin::Cran {
            continue;
        }
        let newest = known.map_or(&needed.namespace, |lost| &lost.namespace);
        let mut imported = BTreeSet::new();
        let mut names = BTreeMap::new();
        for importer in built.values() {
            let Some(of_importer) = importer.namespace.imports.get(&package.name) else {
                continue;
            };
            imported.extend(of_importer);
            let lost = of_importer.iter().filter(|name| newest.lacks(name));
            let lost: BTreeSet<String> = lost.cloned().collect();
            if !lost.is_empty() {
                names.insert(importer.package.name.clone(), lost);
            }
        }
        if names.is_empty() && known.is_none() {
            continue;
        }
        let version = known.map_or(&package.version, |lost| &lost.version);
        let is_older = Dependency {
            name: package.name.clone(),
            constraint: Some(format!("<{version}")),
        };
        let all = built.values().map(|built| &built.package);
        let needs = all.flat_map(crate::resolve::Package::dependencies);
        let needs = needs.filter(|of| of.name.eq_ignore_ascii_case(&package.name));
        let needs: Vec<&Dependency> = needs.chain([&is_older]).collect();
        let is_permitted = |version: &str| {
            needs
                .iter()
                .all(|of| of.is_satisfied_by(version) == Ok(true))
        };
        let has_names = |namespace: &Namespace| {
            namespace.exports_all(names.values().flatten())
                && !imported.iter().any(|name| namespace.lacks(name))
        };
        if let Some(lost) = run.lost.get_mut(key) {
            // The versions of this round can bring other packages, which import other names.
            if lost.older.is_some() {
                let mut own = package.dependencies();
                let has_own = own.all(|of| {
                    let of_run = built.get(&of.name.to_ascii_lowercase());
                    of_run
                        .is_none_or(|built| of.is_satisfied_by(&built.package.version) == Ok(true))
                });
                if names.is_empty()
                    || !has_own
                    || !is_permitted(&package.version)
                    || !has_names(&needed.namespace)
                {
                    lost.older = None;
                    is_final = false;
                }
                is_final &= lost.names.keys().eq(names.keys());
            }
            lost.names = names;
            continue;
        }
        // A request of the person wins.
        let older = if roots.contains_key(key) || run.lost.len() >= MAX_LOST {
            None
        } else {
            older_version(run, &package.name, is_permitted, has_names).await?
        };
        is_final &= older.is_none();
        let lost = Lost {
            name: package.name.clone(),
            version: package.version.clone(),
            namespace: needed.namespace.clone(),
            older,
            names,
        };
        run.lost.insert(key.clone(), lost);
    }
    // The closure of this round does not have these dependencies. They stay, because a run looks one time
    // for an older version.
    let lost = run.lost.iter_mut();
    let absent = lost.filter(|(key, _)| !built.contains_key(*key));
    absent.for_each(|(_, lost)| lost.names.clear());
    Ok(is_final)
}

/// The newest version in the CRAN archive that is permitted and has the names.
async fn older_version(
    run: &Run<'_>,
    name: &str,
    is_permitted: impl Fn(&str) -> bool,
    has_names: impl Fn(&Namespace) -> bool,
) -> Result<Option<CranArchive>> {
    let archives = archives_of(run, name).await?.into_iter();
    let archives = archives.filter(|archive| is_permitted(&archive.version));
    for archive in archives.take(MAX_OLDER_VERSIONS) {
        match read_archive(run, name, &archive.file).await {
            Ok((package, facts))
                if package.description.version == archive.version
                    && has_names(&facts.namespace) =>
            {
                return Ok(Some(archive));
            }
            // An archive that is too large, or that is no package any more, gives no name.
            Ok(_) | Err(RecipeError::Source(_) | RecipeError::Parse { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(None)
}

/// Read the `NAMESPACE` of each GitHub package that the run did not read before. CRAN and
/// Bioconductor refuse a package that imports from one that its `DESCRIPTION` does not name, and
/// GitHub does not.
async fn read_imports(run: &mut Run<'_>) -> Result<()> {
    for (key, package) in &run.explicit {
        let Origin::GitHub { repo, subdir, .. } = &package.origin else {
            continue;
        };
        if run.imported.contains_key(key) {
            continue;
        }
        let file = format!("{}/NAMESPACE", github_place(repo, subdir.as_deref()));
        let bytes = match run.fetch.source_file(&package.origin, "NAMESPACE").await {
            Ok(bytes) => bytes,
            Err(FetchError::NotFound) => Vec::new(),
            Err(err) => return Err(map_fetch_error(&file, err)),
        };
        let of = &package.description;
        let declared = of.depends.iter().chain(&of.imports);
        let mut declared: BTreeSet<String> =
            declared.map(|of| of.name.to_ascii_lowercase()).collect();
        declared.insert(key.clone());
        let namespace = Namespace::of(&bytes);
        let mut names: BTreeSet<&String> = namespace.imports.keys().collect();
        names.retain(|name| {
            !is_base_package(name) && !declared.contains(&name.to_ascii_lowercase())
        });
        if names.len() > MAX_UNDECLARED_IMPORTS {
            return Err(RecipeError::source(format!(
                "{file}: it imports from more than {MAX_UNDECLARED_IMPORTS} packages that DESCRIPTION does not declare"
            )));
        }
        let names = names.into_iter().cloned().collect();
        run.imported.insert(key.clone(), names);
        run.namespaces.insert(key.clone(), namespace);
    }
    Ok(())
}

/// Read from the CRAN archive the older version of each dependency that lost a name, and each CRAN
/// root that the index lacks and that is not locked. A root that the archive also lacks stays
/// unresolved.
async fn load_archived(run: &mut Run<'_>, cran: &Index, roots: &[Root]) -> Result<()> {
    let older = run.lost.values();
    let older = older.filter_map(|lost| Some((lost.name.clone(), Some(lost.older.clone()?.file))));
    let mut wanted: Vec<(String, Option<String>)> = older.collect();
    wanted.extend(roots.iter().filter_map(|root| match root {
        Root::Cran(name) if !cran.contains_key(&name.to_ascii_lowercase()) => {
            Some((name.clone(), None))
        }
        Root::Cran(_) | Root::Bioc(_) | Root::Explicit(_) => None,
    }));
    for (name, mut file) in wanted {
        let key = name.to_ascii_lowercase();
        if run.explicit.contains_key(&key) || run.is_locked(&key) {
            continue;
        }
        if file.is_none() {
            let newest = archives_of(run, &name).await?.into_iter().next();
            file = newest.map(|archive| archive.file);
        }
        if let Some(file) = file {
            take_archive(run, &name, &file).await?;
        }
    }
    Ok(())
}

/// The constraints that a closure must satisfy. Only a user install
/// (`OfLocked`) reads a root that CRAN archived: the lock takes no such source.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Constraints {
    /// Each one, for the lock of the catalog. A git package never moves,
    /// because `r-sources.toml` decides its commit.
    All,
    /// Those with a locked package on one side, for a user install. A run
    /// without the lock compares no constraint of two live packages.
    OfLocked,
}

/// Resolve the closure of `roots`. A locked package keeps its version, unless
/// a constraint of the closure needs another one.
///
/// A user install that resolves without the lock also resolves with it, unless
/// an import or a repair needs a package that only the lock has: when the
/// locked packages make the resolution fail, all of them leave the locked
/// ones, and then each one that the closure needs or accepts comes back.
pub(crate) async fn resolve_locked(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
    constraints: Constraints,
) -> Result<crate::resolve::Closure> {
    if run.locked.is_none() {
        return resolve_with_remotes(run, cran, bioc, roots, constraints).await;
    }
    let requested: BTreeSet<String> = run.moved.keys().cloned().collect();
    let mut closure = match unlock_violated(run, cran, bioc, roots, constraints).await {
        Err(RecipeError::Source(_) | RecipeError::Unresolved { .. })
            if constraints == Constraints::OfLocked =>
        {
            resolve_with_needed_rows(run, cran, bioc, roots, &requested).await?
        }
        result => result?,
    };
    // The package that moved a row can leave the closure in a later round. Thus
    // each row that moved must fail again with its locked version. Each turn of
    // the loop has fewer moved rows than the turn before it.
    loop {
        let (inside, outside): (Vec<String>, Vec<String>) = run
            .moved
            .keys()
            .filter(|key| !requested.contains(*key))
            .cloned()
            .partition(|key| closure.get(key).is_some());
        for key in outside {
            run.relock(&key);
        }
        let mut restored = false;
        for key in inside {
            let (locked, moved) = (run.locked.clone(), run.moved.clone());
            run.relock(&key);
            match unlock_known(run, cran, bioc, roots, constraints) {
                Ok(next) if run.moved.len() <= moved.len() => {
                    restored |= run.moved.len() < moved.len();
                    closure = next;
                }
                Ok(_) | Err(_) => (run.locked, run.moved) = (locked, moved),
            }
        }
        if !restored {
            return Ok(closure);
        }
    }
}

/// Resolve a user install with only the rows that it cannot be without: the ones of the packages that
/// have no other version that works, and each one that agrees only with a row that came back.
async fn resolve_with_needed_rows(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
    requested: &BTreeSet<String>,
) -> Result<crate::resolve::Closure> {
    let locked = run.locked.iter().flat_map(BTreeMap::keys);
    for key in locked.cloned().collect::<Vec<_>>() {
        let reason = "the closure does not resolve with the locked version";
        run.unlock(&key, reason.to_string());
    }
    // Why each row came back.
    let mut because = BTreeMap::new();
    loop {
        let result = resolve_with_remotes(run, cran, bioc, roots, Constraints::OfLocked).await;
        let needed = match &result {
            Ok(closure) => rows_that_agree(run, closure, requested, &because)?,
            Err(RecipeError::Unresolved { .. }) => {
                let unresolved = resolve_known(run, cran, bioc, roots).err();
                rows_with_another_version(run, unresolved.unwrap_or_default(), requested)
            }
            Err(_) => BTreeMap::new(),
        };
        if needed.is_empty() {
            return result;
        }
        for (key, reason) in needed {
            run.relock(&key);
            because.insert(key, reason);
        }
    }
}

/// The rows that must come back because of a package that no source has, and why: its own row, else the
/// one of each package whose newest version needs it.
fn rows_with_another_version(
    run: &Run<'_>,
    unresolved: Unresolved,
    requested: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut rows = BTreeMap::new();
    for (missing, needed_by) in unresolved.missing {
        if let Some(Moved { from, .. }) = run.moved.get(&missing) {
            let reason = format!("only the lock has {} {}", from.name, from.r_version);
            rows.insert(missing, reason);
            continue;
        }
        for key in needed_by.difference(requested) {
            if let Some(Moved { from, .. }) = run.moved.get(key) {
                let reason = format!(
                    "the newest version of {} needs {missing}, which no source has",
                    from.name
                );
                rows.insert(key.clone(), reason);
            }
        }
    }
    rows
}

/// The rows that must come back because the version of `closure` disagrees with a row that came back,
/// and why. A package that has no row, or whose row the user replaced, has no other version, thus the
/// run fails.
fn rows_that_agree(
    run: &Run<'_>,
    closure: &crate::resolve::Closure,
    requested: &BTreeSet<String>,
    because: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut rows = BTreeMap::new();
    for (package, dependency, needed) in closure.violations()? {
        let is_locked = |of: &crate::resolve::Package| run.is_locked(&of.name.to_ascii_lowercase());
        let (locked, other) = match (is_locked(package), is_locked(needed)) {
            (false, false) => continue,
            (true, _) => (package, needed),
            (false, true) => (needed, package),
        };
        let mut reason = format!("{} {} needs {dependency}", package.name, package.r_version);
        let key = other.name.to_ascii_lowercase();
        let has_row = run.moved.contains_key(&key) && !requested.contains(&key);
        if !has_row && locked == package {
            let only = format!(
                ", and the run can have only {} {}",
                needed.name, needed.r_version
            );
            reason.push_str(&only);
        }
        if let Some(why) = because.get(&locked.name.to_ascii_lowercase()) {
            reason.push_str(&format!(", and {why}"));
        }
        if !has_row {
            return Err(RecipeError::source(reason));
        }
        rows.insert(key, reason);
    }
    Ok(rows)
}

/// Take each locked package that violates a constraint out of the locked ones,
/// and resolve again, until the closure satisfies the constraints.
async fn unlock_violated(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
    constraints: Constraints,
) -> Result<crate::resolve::Closure> {
    loop {
        let closure = resolve_with_remotes(run, cran, bioc, roots, constraints).await?;
        if !unlock_round(run, &closure, constraints)? {
            return Ok(closure);
        }
    }
}

/// `unlock_violated` with the sources that the run has already. It reads no
/// network.
fn unlock_known(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
    constraints: Constraints,
) -> Result<crate::resolve::Closure> {
    loop {
        let closure = resolve_known(run, cran, bioc, roots)?;
        if !unlock_round(run, &closure, constraints)? {
            return Ok(closure);
        }
    }
}

/// Unlock each package of `closure` that violates a constraint. Returns whether
/// a package left the locked ones.
fn unlock_round(
    run: &mut Run<'_>,
    closure: &crate::resolve::Closure,
    constraints: Constraints,
) -> Result<bool> {
    let mut unlocked = BTreeSet::new();
    for (package, dependency, needed) in closure.violations()? {
        let key = needed.name.to_ascii_lowercase();
        if unlocked.contains(&key) {
            continue;
        }
        let is_git = matches!(needed.origin, Origin::GitHub { .. } | Origin::Git { .. });
        let is_pinned = is_git && constraints == Constraints::All;
        let reason = format!("{} needs {dependency}", package.name);
        if run.is_locked(&key) && !is_pinned {
            run.unlock(&key, reason);
            unlocked.insert(key);
        } else if constraints == Constraints::All
            || run.is_locked(&package.name.to_ascii_lowercase())
        {
            let source = if is_git {
                "the pinned commit has"
            } else {
                "the newest version is"
            };
            return Err(RecipeError::source(format!(
                "{reason}, and {source} {} {}",
                needed.name, needed.r_version
            )));
        }
    }
    Ok(!unlocked.is_empty())
}

/// The recipe of each package, at most `MAX_CONCURRENT_DOWNLOADS` at the same
/// time. The first error drops the futures in flight, so that no other archive
/// downloads after a failure.
pub(crate) async fn generate_packages(
    run: &Run<'_>,
    channel: &ChannelVersions,
    packages: Vec<(crate::resolve::Package, Known<'_>)>,
) -> Result<Vec<Outcome>> {
    stream::iter(packages)
        .map(|(package, known)| generate_package(run, channel, known, package))
        .buffer_unordered(MAX_CONCURRENT_DOWNLOADS)
        .try_collect()
        .await
}

async fn generate_package(
    run: &Run<'_>,
    channel: &ChannelVersions,
    known: Known<'_>,
    package: crate::resolve::Package,
) -> Result<Outcome> {
    let conda_name = conda_name(&package.name);
    let version = Version::from_str(&package.version).map_err(|err| {
        RecipeError::source(format!(
            "{}: {} is not a conda version: {err}",
            package.name, package.version
        ))
    })?;
    let build_number = match run.corrections {
        None => 0,
        Some(corrections) => {
            let number = corrections.build_number(&conda_name, &version);
            if let Some(highest) = channel.highest_build_number(&conda_name, &version)
                && highest > number
            {
                return Err(RecipeError::source(format!(
                    "the build number of {conda_name} {} goes down: corrections.toml gives {number}, and the channel has {highest}",
                    package.version
                )));
            }
            number
        }
    };
    if channel.build_number(&conda_name, &version) >= Some(build_number) {
        return Ok(Outcome::Skipped {
            conda_name,
            version: package.version,
        });
    }
    let SourceFacts {
        sha256,
        has_src,
        libraries,
        description,
        unpacked,
        archive,
        namespace,
    } = package_facts(run, known, &package).await?;
    if files_in_field(&description.license).len() > MAX_LICENSE_FILES {
        return Err(RecipeError::source(format!(
            "{}: its License field names more than {MAX_LICENSE_FILES} files",
            package.name
        )));
    }
    let override_ = crate::sysreqs::override_for(&package.name);
    let compiled = is_compiled(&package, description.needs_compilation, has_src);
    let requirements = description.system_requirements.as_deref();
    let mapped = requirements.map_or_else(Mapped::default, |text| {
        map_system_requirements(text, compiled)
    });
    // A published recipe can be older than the Rust code of the package (`eulerr`), or its script
    // can depend on a patch that does not apply to our version (`b64`).
    let takes_published = compiled
        && !mapped.needs_rust()
        && !override_
            .as_ref()
            .is_some_and(|override_| override_.replaces_published);
    let FromPublished {
        taken,
        mut notes,
        pin,
    } = if takes_published {
        take_published(run, known, &conda_name, &package, archive.as_deref()).await?
    } else {
        FromPublished::default()
    };
    let changes: BTreeSet<&Change> = run
        .repairs
        .iter()
        .filter(|repair| repair.package == conda_name)
        .map(|repair| &repair.change)
        .collect();
    let mut taken = taken;
    let mut repairs = Vec::new();
    let mut from_published = taken
        .as_ref()
        .and_then(|taken| taken.copied.as_ref())
        .map_or_else(Vec::new, Copied::changes);
    if changes.contains(&Change::Script)
        && !from_published.is_empty()
        && let Some(taken) = &mut taken
    {
        taken.copied = None;
        from_published.clear();
        repairs.push(Change::Script);
    } else if !from_published.is_empty() {
        notes.push(format!(
            "the published recipe changes its source or its build: {}",
            from_published.join(", ")
        ));
    }
    let mut patches = taken
        .as_ref()
        .and_then(|taken| taken.copied.as_ref())
        .map_or_else(Vec::new, |copied| copied.patches.clone());
    let patch = match override_.as_ref().and_then(|override_| override_.patch) {
        Some(patch) => {
            let copied = taken.as_ref().and_then(|taken| taken.copied.as_ref());
            match patch_refusal(
                &package,
                archive.as_deref().map(|path| &**path),
                copied,
                patch,
                known,
            )? {
                None => {
                    patches.push(patch.file.to_string());
                    Some(patch)
                }
                Some(note) => {
                    notes.push(note);
                    None
                }
            }
        }
        None => None,
    };
    let is_ad_hoc = matches!(known, Known::AdHoc(_));
    let license = RLicense {
        // A run for the catalog refuses a license that is not known.
        files: if is_ad_hoc {
            license_files(run, &package, &description.license, archive.as_deref()).await?
        } else {
            Vec::new()
        },
        stated: description.license.clone(),
    };
    drop(archive);
    let mut rules = match (&taken, requirements) {
        (Some(_), _) | (None, None) => Mapped::default(),
        (None, Some(text)) => {
            if mapped == Mapped::default() {
                notes.push(format!("no rule knows its SystemRequirements: {text}"));
            }
            mapped
        }
    };
    // The catalog builds and loads each of its packages, thus an include adds nothing that one needs.
    if taken.is_none() && is_ad_hoc {
        let undeclared = rules.add_libraries(&libraries);
        if !undeclared.is_empty() {
            notes.push(format!(
                "its source includes headers of libraries that its SystemRequirements do not name, thus its build gets them: {}",
                undeclared.join(", ")
            ));
        }
    }
    let recipe_of = |rules: &Mapped, taken: Option<&Taken>| {
        build_recipe(
            &PackageFacts {
                package: &package,
                sha256: sha256.as_deref(),
                has_src,
                needs_compilation: description.needs_compilation,
                mapped: rules,
                published: taken,
                patches: patches.clone(),
                license: &description.license,
                title: &description.title,
                description: &description.description,
                url: description.url.as_deref(),
            },
            &BuildContext {
                bioc_version: run.bioc_version.clone(),
                takes_unknown_license: is_ad_hoc,
            },
        )
    };
    let mut recipe = recipe_of(&rules, taken.as_ref())?;
    let is_declared = |name: &str| {
        let mut declared = package.depends.iter().chain(&package.imports);
        declared.any(|of| of.name.eq_ignore_ascii_case(name))
    };
    let undeclared = package.undeclared.iter();
    // One with a constraint is the bound of a dependency that lost a name.
    let undeclared = undeclared.filter(|of| of.constraint.is_none());
    let undeclared = undeclared.map(|of| of.name.as_str());
    let undeclared = undeclared.filter(|name| !is_declared(name));
    repairs.extend(undeclared.map(|name| Change::Package(self::conda_name(name))));
    let has_source = |name: &&String| {
        let mut with_source = package.undeclared.iter();
        with_source.any(|of| of.name.eq_ignore_ascii_case(name))
    };
    let imported = run.imported.get(&package.name.to_ascii_lowercase());
    let unknown = imported.into_iter().flatten().filter(|of| !has_source(of));
    let unknown: Vec<&String> = unknown.collect();
    if !unknown.is_empty() {
        notes.push(format!(
            "its NAMESPACE imports from packages that no source has: {}",
            first_names(unknown)
        ));
    }
    // A library that the recipe has already changes nothing, thus it is no repair.
    let has = libraries_in(&recipe.requirements.host);
    for change in changes {
        let is_change = match change {
            Change::Library(rule) if compiled && !has.contains(&rule.as_str()) => {
                let system = taken.as_mut().map_or(&mut rules, |taken| &mut taken.system);
                system.add_library(rule)
            }
            Change::Data(_) => true,
            Change::Library(_) | Change::Package(_) | Change::Script => false,
        };
        if is_change {
            repairs.push(change.clone());
        }
    }
    if repairs.iter().any(|of| matches!(of, Change::Library(_))) {
        recipe = recipe_of(&rules, taken.as_ref())?;
    }
    recipe.build.number = build_number;
    let covered = override_.map_or(&[][..], |override_| override_.covers);
    let unmapped: Vec<String> = rules
        .unmapped
        .into_iter()
        .filter(|rule| !covered.contains(&rule.as_str()))
        .collect();
    let mut files = taken
        .and_then(|taken| taken.copied)
        .map(|Copied { files, .. }| files)
        .unwrap_or_default();
    if let Some(patch) = patch {
        files.insert(patch.file.to_string(), patch.text.as_bytes().to_vec());
    }
    get_data(&mut recipe.build.script, &mut files, &repairs);
    if matches!(&package.origin, Origin::GitHub { subdir, .. } if subdir.is_some()) {
        // `rattler-build` looks for a license file at the root of the repository, and it copies a
        // link as a link. Thus the recipe directory has the text.
        let named = recipe.about.license_file.iter_mut();
        for name in named.filter(|name| !name.starts_with(R_LICENSE_DIR)) {
            let found = license_on_github(run.fetch, &package.origin, name, true).await;
            if let Some(text) = found.map_err(|err| map_fetch_error(&package.name, err))? {
                // The suffix keeps a `recipe.yaml` of a stranger away from `rattler-build`, which
                // reads each one in the directory.
                *name = format!("license/{name}.txt");
                files.insert(name.clone(), text);
            }
        }
    }
    let repairs = repairs.into_iter().map(|change| Repair {
        package: conda_name.clone(),
        change,
    });
    Ok(Outcome::Built(Box::new(Built {
        repairs: repairs.collect(),
        from_published,
        license,
        namespace,
        conda_name,
        version: package.version.clone(),
        package,
        sha256,
        pin,
        recipe,
        unmapped,
        files,
        notes,
        unpacked,
    })))
}

/// Run the code of each `data:` repair at the end of the build. The code is a file, because
/// `rattler-build` and the shell change a text in `script`.
fn get_data(script: &mut Script, files: &mut BTreeMap<String, Vec<u8>>, repairs: &[Change]) {
    const COMMAND: &str = "bash \"$RECIPE_DIR/inflexa-data/get.sh\"";
    let codes = repairs.iter().filter_map(|change| match change {
        Change::Data(code) => Some(code),
        Change::Library(_) | Change::Package(_) | Change::Script => None,
    });
    let codes: Vec<_> = codes
        .enumerate()
        .map(|(index, code)| {
            (
                format!("inflexa-data/{index:04}.R"),
                code.as_bytes().to_vec(),
            )
        })
        .collect();
    if codes.is_empty() {
        return;
    }
    files.extend(codes);
    files.insert(
        "inflexa-data/get.sh".to_string(),
        include_bytes!("data/get.sh").to_vec(),
    );
    match script {
        Script::Commands(commands) => commands.push(COMMAND.to_string()),
        Script::File { file, .. } => {
            let text = files.entry(file.clone()).or_default();
            text.extend(format!("\n{COMMAND}\n").into_bytes());
        }
    }
}

/// The license files that decide when `field` alone is not clear: the ones that it names, else the ones
/// with a usual name.
async fn license_files(
    run: &Run<'_>,
    package: &crate::resolve::Package,
    field: &str,
    archive: Option<&TempPath>,
) -> Result<Vec<LicenseFile>> {
    if Stated::of_field(&package.name, Some(field)).is_open() {
        return Ok(Vec::new());
    }
    let mut names = files_in_field(field);
    let is_named = !names.is_empty();
    if !is_named {
        names = vec!["LICENSE", "LICENSE.md", "LICENSE.txt", "COPYING"];
    }
    names.retain(|name| is_plain_file_name(name));
    let failed = |err| map_fetch_error(&package.name, err);
    let mut files = match archive {
        Some(archive) => files_of_tarball(archive, &names).map_err(failed)?,
        None => BTreeMap::new(),
    };
    if archive.is_none() {
        for name in names {
            let found = license_on_github(run.fetch, &package.origin, name, is_named).await;
            if let Some(text) = found.map_err(failed)? {
                files.insert(name.to_string(), text);
            }
        }
    }
    let files = files.into_iter().map(|(name, bytes)| LicenseFile {
        name,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    });
    Ok(files.collect())
}

/// A license file of a GitHub package. A package in a subfolder can name a file (`is_named`) that
/// only the root of the repository has. A file at the root with a usual name can be for another
/// package, thus it does not decide.
async fn license_on_github(
    fetch: &dyn Fetch,
    origin: &Origin,
    name: &str,
    is_named: bool,
) -> std::result::Result<Option<Vec<u8>>, FetchError> {
    let mut root = origin.clone();
    if let Origin::GitHub { subdir, .. } = &mut root {
        *subdir = None;
    }
    let root = Some(&root).filter(|root| is_named && *root != origin);
    for place in std::iter::once(origin).chain(root) {
        match fetch.document(place, name).await {
            Err(FetchError::NotFound) => {}
            read => return read.map(Some),
        }
    }
    Ok(None)
}

/// Why the patch of an override stays out of the recipe of an ad hoc package, and `None` when it
/// goes in. A user cannot correct a patch, thus the package installs without it. For a package of
/// the catalog, a patch that does not apply is an error. The generator does not read the tree of a
/// git source: there, `rattler-build` stops at the commit of the catalog when the patch does not
/// apply.
fn patch_refusal(
    package: &crate::resolve::Package,
    archive: Option<&Path>,
    copied: Option<&Copied>,
    patch: Patch,
    known: Known<'_>,
) -> Result<Option<String>> {
    let is_ad_hoc = matches!(known, Known::AdHoc(_));
    let refusal = match archive {
        None if is_ad_hoc => {
            "it is for the commit of the catalog, and this is a commit of the user".to_string()
        }
        None => return Ok(None),
        Some(archive) => match applies(package, archive, copied, patch) {
            Ok(()) => return Ok(None),
            Err(detail) => format!("it does not apply to {}: {detail}", package.r_version),
        },
    };
    if !is_ad_hoc {
        return Err(RecipeError::source(format!(
            "{}: {} of the generator: {refusal}",
            package.name, patch.file
        )));
    }
    Ok(Some(format!(
        "the package installs without the patch {} of the catalog: {refusal}. {}",
        patch.file, patch.without
    )))
}

/// Whether `patch` applies after the patches of the published recipe.
fn applies(
    package: &crate::resolve::Package,
    archive: &Path,
    copied: Option<&Copied>,
    patch: Patch,
) -> std::result::Result<(), String> {
    let mut tree = SourceTree::unpack(archive, &package.name)?;
    if let Some(Copied { patches, files }) = copied {
        if files.contains_key(patch.file) {
            return Err("the published recipe has a file with this name".to_string());
        }
        for file in patches {
            let published = files.get(file);
            tree.apply(published.ok_or_else(|| format!("there is no patch file {file}"))?)?;
        }
    }
    tree.apply(patch.text.as_bytes())
}

async fn take_published(
    run: &Run<'_>,
    known: Known<'_>,
    conda_name: &str,
    package: &crate::resolve::Package,
    archive: Option<&TempPath>,
) -> Result<FromPublished> {
    let pin = match known {
        Known::Row(row) => row.published.as_ref(),
        Known::NewRow(newest) | Known::AdHoc(newest) => {
            newest.get(&package.name.to_ascii_lowercase())
        }
    };
    let Some(pin) = pin else {
        return Ok(FromPublished::default());
    };
    let reason = match read_published(run, known, pin, conda_name, package, archive).await {
        Ok(Ok(mut taken)) => {
            return Ok(FromPublished {
                notes: std::mem::take(&mut taken.notes),
                taken: Some(taken),
                pin: Some(pin.clone()),
            });
        }
        Ok(Err(reason)) => reason,
        Err(err) => return Err(err),
    };
    match known {
        Known::Row(_) => Err(RecipeError::source(format!(
            "{conda_name}: the pinned archive has no usable recipe: {reason}"
        ))),
        Known::NewRow(_) | Known::AdHoc(_) => Ok(FromPublished {
            notes: vec![format!("no published recipe is pinned: {reason}")],
            ..FromPublished::default()
        }),
    }
}

/// The parts of the published recipe that apply, or why it has no recipe.
async fn read_published(
    run: &Run<'_>,
    known: Known<'_>,
    pin: &PublishedPin,
    conda_name: &str,
    package: &crate::resolve::Package,
    archive: Option<&TempPath>,
) -> Result<std::result::Result<Taken, String>> {
    let path = temp_path(run, &format!("{conda_name}.conda"))?;
    let refused = match published::fetch_recipe(run.fetch, pin, conda_name, &path).await? {
        Published::Usable(recipe) => match recipe.take(package, archive.map(|path| &**path)) {
            Ok(taken) => return Ok(Ok(taken)),
            Err(err) => err,
        },
        Published::Unusable(reason) => return Ok(Err(reason)),
        Published::Refused(err) => err,
    };
    match (known, refused) {
        (Known::AdHoc(_), RecipeError::Source(reason)) => Ok(Err(reason)),
        (_, err) => Err(err),
    }
}

/// A file of the download directory that goes with the returned value.
fn temp_path(run: &Run<'_>, file: &str) -> Result<TempPath> {
    let path = run.download_dir.path().join(file);
    TempPath::try_from_path(&path).map_err(|err| RecipeError::io(path.display(), err))
}

async fn package_facts(
    run: &Run<'_>,
    known: Known<'_>,
    package: &crate::resolve::Package,
) -> Result<SourceFacts> {
    let key = package.name.to_ascii_lowercase();
    match &package.origin {
        Origin::GitHub { .. } | Origin::Git { .. } => {
            let explicit = match run.explicit.get(&key) {
                Some(explicit) => explicit.clone(),
                None => read_explicit(run.fetch, package.origin.clone(), &package.name).await?,
            };
            verify_description(package, &explicit.description, known)?;
            Ok(SourceFacts {
                sha256: None,
                has_src: explicit.has_src,
                libraries: BTreeSet::new(),
                description: explicit.description,
                unpacked: None,
                archive: None,
                namespace: run.namespaces.get(&key).cloned().unwrap_or_default(),
            })
        }
        Origin::CranArchive { .. } => {
            let explicit = run.explicit.get(&key).ok_or_else(|| {
                RecipeError::source(format!("no DESCRIPTION for {}", package.name))
            })?;
            let facts = run
                .archive_facts
                .get(&key)
                .ok_or_else(|| RecipeError::source(format!("no archive for {}", package.name)))?;
            Ok(SourceFacts {
                sha256: Some(facts.sha256.clone()),
                has_src: facts.has_src,
                libraries: facts.libraries.clone(),
                description: explicit.description.clone(),
                unpacked: Some(facts.unpacked),
                archive: Some(Arc::clone(&facts.archive)),
                namespace: facts.namespace.clone(),
            })
        }
        Origin::Cran | Origin::Bioc(_) => {
            let repo = if let Origin::Bioc(repo) = &package.origin {
                Some(*repo)
            } else {
                None
            };
            let urls = archive_urls(&package.name, &package.r_version, repo, &run.bioc_version);
            let tarball = temp_path(run, &format!("{key}.tar.gz"))?;
            let mut fetched = None;
            for url in &urls {
                match run.fetch.download(url, MAX_TARBALL_BYTES, &tarball).await {
                    Ok(()) => {
                        fetched = Some(url);
                        break;
                    }
                    Err(FetchError::NotFound) => {}
                    Err(err) => return Err(map_fetch_error(url.as_str(), err)),
                }
            }
            let Some(fetched) = fetched else {
                return Err(RecipeError::source(format!(
                    "no source archive for {} at {}",
                    package.name,
                    urls.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" or ")
                )));
            };
            if let Known::Row(row) = known
                && let Some(expected) = row.source.sha256()
            {
                let sha256 = compute_file_digest::<Sha256>(&tarball)
                    .map(hex::encode)
                    .map_err(|err| RecipeError::io(tarball.display(), err))?;
                if sha256 != expected {
                    return Err(RecipeError::source(format!(
                        "{}: {fetched} has the sha256 {sha256}, and r-lock.json says {expected}",
                        package.name
                    )));
                }
            }
            let facts = scan(&tarball, fetched.as_str(), &package.name)?;
            let file = format!("{fetched}/DESCRIPTION");
            let description =
                Description::parse(&text_to_string(&facts.description, &file)?, &file)?;
            verify_description(package, &description, known)?;
            if let Some(md5sum) = &package.md5sum
                && !md5sum.eq_ignore_ascii_case(&facts.md5)
            {
                return Err(RecipeError::source(format!(
                    "the source archive of {} has md5 {}, the index says {md5sum}",
                    package.name, facts.md5
                )));
            }
            Ok(SourceFacts {
                sha256: Some(facts.sha256),
                has_src: facts.has_src,
                libraries: facts.libraries,
                description,
                unpacked: Some(facts.unpacked),
                archive: Some(Arc::new(tarball)),
                namespace: facts.namespace,
            })
        }
    }
}

/// Scan a downloaded archive. A file of the archive that the scan cannot read
/// is a parse error of that file, under `url`; each other error of the scan is
/// a source error of `label`.
fn scan(tarball: &Path, url: &str, label: &str) -> Result<TarballFacts> {
    scan_tarball(tarball).map_err(|err| {
        if let FetchError::Invalid { path, detail } = err {
            return RecipeError::Parse {
                file: format!("{url}/{path}"),
                detail,
            };
        }
        RecipeError::source(format!("{label}: {err}"))
    })
}

/// The source of a package must agree with the record that the closure used, a
/// row of the lock or a record of `PACKAGES`, on the name, the version, and
/// the dependencies.
fn verify_description(
    package: &crate::resolve::Package,
    description: &Description,
    known: Known<'_>,
) -> Result<()> {
    let record = match known {
        Known::Row(_) => "r-lock.json",
        Known::NewRow(_) | Known::AdHoc(_) => "the index",
    };
    if !description.name.eq_ignore_ascii_case(&package.name)
        || description.version != package.version
    {
        return Err(RecipeError::source(format!(
            "the source archive of {} holds {} {}, {record} says {} {}",
            package.name, description.name, description.r_version, package.name, package.r_version
        )));
    }
    for (field, recorded, archive) in [
        ("Depends", &package.depends, &description.depends),
        ("Imports", &package.imports, &description.imports),
        ("LinkingTo", &package.linking_to, &description.linking_to),
    ] {
        let set = |dependencies: &[Dependency]| -> BTreeSet<String> {
            dependencies.iter().map(Dependency::conda_spec).collect()
        };
        let (recorded, archive) = (set(recorded), set(archive));
        if recorded != archive {
            return Err(RecipeError::source(format!(
                "the source archive of {} has {field} {archive:?}, {record} says {recorded:?}",
                package.name
            )));
        }
    }
    Ok(())
}

/// The URLs of the source archive of an index package, in the order to try:
/// the current `src/contrib`, then the `Archive/`.
fn archive_urls(
    name: &str,
    r_version: &str,
    repo: Option<BiocRepo>,
    bioc_version: &str,
) -> Vec<Url> {
    let file = format!("{name}_{r_version}.tar.gz");
    let urls = match repo {
        None => vec![
            format!("{CRAN_URL}/src/contrib/{file}"),
            format!("{CRAN_URL}/src/contrib/Archive/{name}/{file}"),
        ],
        Some(repo) => {
            let first = format!(
                "{BIOCONDUCTOR_URL}/{bioc_version}/{}/src/contrib/{file}",
                bioc_path(repo)
            );
            let archive = bioconductor_archive_url(&first);
            std::iter::once(first).chain(archive).collect()
        }
    };
    urls.into_iter().map(url).collect()
}

fn text_to_string(bytes: &[u8], file: &str) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|err| RecipeError::Parse {
        file: file.to_string(),
        detail: format!("not UTF-8: {err}"),
    })
}

/// The indexes of CRAN and of the three Bioconductor repositories, by
/// lowercase name.
pub(crate) async fn fetch_indexes(fetch: &dyn Fetch, bioc_version: &str) -> Result<(Index, Index)> {
    let mut cran: Index = BTreeMap::new();
    let mut bioc: Index = BTreeMap::new();
    let entries = fetch_gzipped_index(
        fetch,
        format!("{CRAN_URL}/src/contrib/PACKAGES.gz"),
        "CRAN PACKAGES",
    )
    .await?;
    for entry in entries {
        insert_index(&mut cran, entry, Origin::Cran)?;
    }
    for (repo, path) in [
        (BiocRepo::Software, "bioc"),
        (BiocRepo::Annotation, "data/annotation"),
        (BiocRepo::Experiment, "data/experiment"),
    ] {
        let entries = fetch_gzipped_index(
            fetch,
            format!("{BIOCONDUCTOR_URL}/{bioc_version}/{path}/src/contrib/PACKAGES.gz"),
            &format!("Bioconductor {path} PACKAGES"),
        )
        .await?;
        for entry in entries {
            insert_index(&mut bioc, entry, Origin::Bioc(repo))?;
        }
    }
    Ok((cran, bioc))
}

async fn fetch_gzipped_index(
    fetch: &dyn Fetch,
    text: String,
    label: &str,
) -> Result<Vec<IndexEntry>> {
    let url = url(text);
    let bytes = fetch
        .get(&url, MAX_INDEX_BYTES)
        .await
        .map_err(|err| map_fetch_error(label, err))?;
    let text =
        gunzip_bounded(&bytes, MAX_INDEX_BYTES).map_err(|err| map_fetch_error(label, err))?;
    let text = text_to_string(&text, label)?;
    parse_index(&text, label)
}

/// Add a record to an index. CRAN lists each recommended package twice: the
/// record without `Path` is the one for the current R release, and the record
/// with `Path: <version>/Recommended` is for the next R series. The record
/// without `Path` wins.
fn insert_index(index: &mut Index, entry: IndexEntry, origin: Origin) -> Result<()> {
    let key = entry.name.to_ascii_lowercase();
    match index.get(&key) {
        Some(existing) if existing.entry.path.is_none() && entry.path.is_some() => Ok(()),
        Some(existing) if existing.entry.path.is_some() && entry.path.is_none() => {
            index.insert(key, IndexSlot { origin, entry });
            Ok(())
        }
        Some(_) => Err(RecipeError::source(format!(
            "two indexes give R package {:?}",
            entry.name
        ))),
        None => {
            index.insert(key, IndexSlot { origin, entry });
            Ok(())
        }
    }
}

async fn github_json(fetch: &dyn Fetch, text: String) -> std::result::Result<Json, FetchError> {
    let url = url(text);
    let bytes = fetch.get(&url, MAX_API_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|err| FetchError::Api(err.to_string()))
}

/// The commit that a GitHub ref names: a commit SHA, or the commit that a
/// tag or a branch resolves to.
async fn github_commit(
    fetch: &dyn Fetch,
    repo: &str,
    reference: &str,
) -> std::result::Result<String, FetchError> {
    if is_commit_sha(reference) {
        return Ok(reference.to_string());
    }
    let json = github_json(fetch, format!("{GITHUB_API}/{repo}/commits/{reference}")).await?;
    let sha = json
        .get("sha")
        .and_then(Json::as_str)
        .ok_or_else(|| FetchError::Api(format!("{repo}@{reference}: no sha in the response")))?;
    if !is_commit_sha(sha) {
        return Err(FetchError::Api(format!(
            "{repo}@{reference}: {sha:?} is not a commit SHA"
        )));
    }
    Ok(sha.to_string())
}

async fn github_default_branch(
    fetch: &dyn Fetch,
    repo: &str,
) -> std::result::Result<String, FetchError> {
    let json = github_json(fetch, format!("{GITHUB_API}/{repo}")).await?;
    let branch = json
        .get("default_branch")
        .and_then(Json::as_str)
        .ok_or_else(|| FetchError::Api(format!("{repo}: no default_branch in the response")))?;
    if !is_github_ref(branch) {
        return Err(FetchError::Api(format!(
            "default_branch {branch:?} is not a reference"
        )));
    }
    Ok(branch.to_string())
}

pub(crate) fn github_entry(entry: &GithubSource) -> String {
    let place = github_place(&entry.repo, entry.subdir.as_deref());
    format!("github entry {place}")
}

/// Read each explicit source: resolve its commit, read its `DESCRIPTION`,
/// refuse a name that two sources give. The result is the lowercase name of the package of each
/// source, in the order of `sources`.
pub(crate) async fn load_explicit(
    run: &mut Run<'_>,
    sources: &[ExplicitSource],
) -> Result<Vec<String>> {
    let mut keys = Vec::with_capacity(sources.len());
    for source in sources {
        let (origin, label, declared_name) = match source {
            ExplicitSource::CatalogGithub(entry) => {
                let label = github_entry(entry);
                if let Some(tag) = &entry.tag {
                    let resolved = github_commit(run.fetch, &entry.repo, tag)
                        .await
                        .map_err(|err| map_fetch_error(&label, err))?;
                    if resolved != entry.commit {
                        return Err(RecipeError::source(format!(
                            "{label}: refs/tags/{tag} resolves to {resolved}, not {}",
                            entry.commit
                        )));
                    }
                }
                (Origin::from(entry), label, None)
            }
            ExplicitSource::CatalogGit(entry) => (
                Origin::from(entry),
                format!("git entry {}", entry.name),
                Some(entry.name.clone()),
            ),
            ExplicitSource::AdHocGithub(root) => {
                let GitHubRef {
                    repo, reference, ..
                } = root;
                let place = root.place();
                let failed = |err| map_fetch_error(&place, err);
                let reference = match reference {
                    Some(reference) => reference.clone(),
                    None => github_default_branch(run.fetch, repo)
                        .await
                        .map_err(failed)?,
                };
                let commit = github_commit(run.fetch, repo, &reference)
                    .await
                    .map_err(failed)?;
                if !is_commit_sha(&reference) {
                    run.report
                        .resolved
                        .push(format!("{place}@{reference} -> {commit}"));
                }
                (root.at(&commit), format!("github root {place}"), None)
            }
        };
        let bytes = run
            .fetch
            .document(&origin, "DESCRIPTION")
            .await
            .map_err(|err| map_fetch_error(&label, err))?;
        let file = format!("{label}/DESCRIPTION");
        let description = Description::parse(&text_to_string(&bytes, &file)?, &file)?;
        if let Some(declared) = &declared_name
            && !declared.eq_ignore_ascii_case(&description.name)
        {
            return Err(RecipeError::source(format!(
                "{label}: DESCRIPTION names package {:?}, not {declared:?}",
                description.name
            )));
        }
        let key = description.name.to_ascii_lowercase();
        // The name of a `[[git]]` entry is declared in `r-sources.toml`, where
        // `check-r-sources` already compared it with `cran` and `bioc`. A
        // GitHub name is known only now, so it is compared here.
        if !matches!(source, ExplicitSource::CatalogGit(_)) {
            refuse_duplicate(&mut run.seen, &description.name, label.clone())?;
        }
        let has_src = run
            .fetch
            .has_src(&origin)
            .await
            .map_err(|err| map_fetch_error(&label, err))?;
        run.unlock(&key, format!("the {label} gives it"));
        keys.push(key.clone());
        run.explicit.insert(
            key,
            ExplicitPackage {
                origin,
                has_src,
                description,
            },
        );
    }
    Ok(keys)
}

/// The `DESCRIPTION` and the `src` entry of a git source at its commit.
async fn read_explicit(fetch: &dyn Fetch, origin: Origin, label: &str) -> Result<ExplicitPackage> {
    let failed = |err| map_fetch_error(label, err);
    let bytes = fetch
        .document(&origin, "DESCRIPTION")
        .await
        .map_err(failed)?;
    let file = format!("{label}/DESCRIPTION");
    let description = Description::parse(&text_to_string(&bytes, &file)?, &file)?;
    let has_src = fetch.has_src(&origin).await.map_err(failed)?;
    Ok(ExplicitPackage {
        origin,
        has_src,
        description,
    })
}

/// The files `name_<version>.tar.gz` of `https://cran.r-project.org/src/contrib/Archive/<name>/`, the
/// newest one first.
async fn archives_of(run: &Run<'_>, name: &str) -> Result<Vec<CranArchive>> {
    let base = archive_folder(name);
    match run.fetch.get(&url(base.clone()), MAX_DOCUMENT_BYTES).await {
        Ok(listing) => Ok(archives_in(&String::from_utf8_lossy(&listing), name)),
        Err(FetchError::NotFound) => Ok(Vec::new()),
        Err(err) => Err(map_fetch_error(&base, err)),
    }
}

fn archive_folder(name: &str) -> String {
    format!("{CRAN_URL}/src/contrib/Archive/{name}/")
}

/// Download and scan one file of `archives_of`.
async fn read_archive(
    run: &Run<'_>,
    name: &str,
    file: &str,
) -> Result<(ExplicitPackage, ArchiveFacts)> {
    let url = url(format!("{}{file}", archive_folder(name)));
    let tarball = temp_path(run, &format!("archive-{file}"))?;
    run.fetch
        .download(&url, MAX_TARBALL_BYTES, &tarball)
        .await
        .map_err(|err| map_fetch_error(url.as_str(), err))?;
    let facts = scan(&tarball, url.as_str(), file)?;
    let file_label = format!("Archive/{name}/{file}/DESCRIPTION");
    let description = Description::parse(
        &text_to_string(&facts.description, &file_label)?,
        &file_label,
    )?;
    if !description.name.eq_ignore_ascii_case(name) {
        return Err(RecipeError::source(format!(
            "{file_label}: names package {:?}",
            description.name
        )));
    }
    let package = ExplicitPackage {
        origin: Origin::CranArchive {
            file: file.to_string(),
        },
        has_src: facts.has_src,
        description,
    };
    let facts = ArchiveFacts {
        sha256: facts.sha256,
        has_src: facts.has_src,
        libraries: facts.libraries,
        unpacked: facts.unpacked,
        archive: Arc::new(tarball),
        namespace: facts.namespace,
    };
    Ok((package, facts))
}

/// Make one archive of CRAN the source of its package.
async fn take_archive(run: &mut Run<'_>, name: &str, file: &str) -> Result<()> {
    let (package, facts) = read_archive(run, name, file).await?;
    let key = package.description.name.to_ascii_lowercase();
    run.archive_facts.insert(key.clone(), facts);
    run.explicit.insert(key, package);
    Ok(())
}

/// The archives in the HTML listing of a CRAN archive directory, the newest one first.
fn archives_in(listing: &str, name: &str) -> Vec<CranArchive> {
    let mut archives: Vec<(r_description::Version, CranArchive)> = Vec::new();
    for (start, _) in listing.match_indices(&format!("href=\"{name}_")) {
        let rest = &listing[start + "href=\"".len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let file = &rest[..end];
        let text = file[name.len() + 1..].trim_end_matches(".tar.gz");
        if let Some((_, version)) = parse_archive_name(file) {
            let archive = CranArchive {
                file: file.to_string(),
                version: conda_version(text),
            };
            archives.push((version, archive));
        }
    }
    archives.sort_by(|(a, _), (b, _)| b.cmp(a));
    archives.into_iter().map(|(_, archive)| archive).collect()
}

/// Resolve the closure. When a dependency is in no index and no source, the
/// `Remotes:` entries of the GitHub packages of the closure resolve it.
async fn resolve_with_remotes(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
    constraints: Constraints,
) -> Result<crate::resolve::Closure> {
    if constraints == Constraints::OfLocked {
        load_archived(run, cran, roots).await?;
    }
    loop {
        if constraints == Constraints::OfLocked {
            read_imports(run).await?;
        }
        let unresolved = match resolve_known(run, cran, bioc, roots) {
            Ok(closure) => return Ok(closure),
            Err(unresolved) => unresolved,
        };
        if !resolve_remotes(run, &unresolved).await? {
            return Err(unresolved.into());
        }
    }
}

fn resolve_known(
    run: &Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
) -> std::result::Result<crate::resolve::Closure, Unresolved> {
    let nothing = BTreeMap::new();
    let resolver = Resolver {
        locked: run.locked.as_ref().unwrap_or(&nothing),
        cran,
        bioc,
        explicit: &run.explicit,
        undeclared: &undeclared(run, cran, bioc),
    };
    resolver.resolve(roots)
}

/// The `Remotes:` entries that a round tries at most. The 17 `[[github]]`
/// sources of the catalog hold 14 entries in all, and 5 at most in one
/// package (2026-12-14).
pub const MAX_REMOTES: usize = 1000;
/// The `DESCRIPTION` files that a run keeps from its `Remotes:` entries: 16 KiB for each of
/// `MAX_REMOTES`. The largest recorded one is 2.9 KiB (`azimuth`, 2026-12-14).
pub const MAX_REMOTES_BYTES: usize = 16 * 1024 * 1024;

/// Resolve the `Remotes:` entries that can give a missing dependency. Returns
/// whether a new source was added.
async fn resolve_remotes(run: &mut Run<'_>, unresolved: &Unresolved) -> Result<bool> {
    let missing: BTreeSet<String> = unresolved.names().map(str::to_ascii_lowercase).collect();
    let remotes: Vec<GitHubRef> = run
        .explicit
        .values()
        .filter(|package| matches!(package.origin, Origin::GitHub { .. }))
        .flat_map(|package| package.description.remotes.iter().cloned())
        .collect();
    if remotes.len() > MAX_REMOTES {
        return Err(RecipeError::source(format!(
            "{} Remotes: entries, more than the {MAX_REMOTES} of a run",
            remotes.len()
        )));
    }
    let mut progress = false;
    for remote in remotes {
        let place = remote.place();
        let given = run.explicit.values().any(|package| {
            matches!(&package.origin, Origin::GitHub { repo, subdir, .. }
                if repo.eq_ignore_ascii_case(&remote.repo) && *subdir == remote.subdir)
        });
        if given {
            continue;
        }
        let entry = GitHubRef {
            repo: remote.repo.to_ascii_lowercase(),
            ..remote.clone()
        };
        let read = match run.remotes.remove(&entry) {
            Some(read) => read,
            None => read_remote(run, &remote).await?,
        };
        let is_missing = |of: &Description| missing.contains(&of.name.to_ascii_lowercase());
        let (commit, description) = match read {
            Some((commit, description)) if is_missing(&description) => (commit, description),
            read => {
                run.remotes.insert(entry, read);
                continue;
            }
        };
        refuse_duplicate(
            &mut run.seen,
            &description.name,
            format!("Remotes entry {place}"),
        )?;
        let origin = remote.at(&commit);
        let has_src = run
            .fetch
            .has_src(&origin)
            .await
            .map_err(|err| map_fetch_error(&format!("{place}@{commit}"), err))?;
        run.report
            .resolved
            .push(format!("{place} -> {commit} (through Remotes)"));
        run.explicit.insert(
            description.name.to_ascii_lowercase(),
            ExplicitPackage {
                origin,
                has_src,
                description,
            },
        );
        progress = true;
    }
    Ok(progress)
}

/// The commit and the `DESCRIPTION` of a `Remotes:` entry. A repository or a
/// ref that does not exist, and a `DESCRIPTION` that does not read or parse,
/// give no package: the run ends with the names that stay unresolved. Any other
/// fetch failure is a network error of the run.
async fn read_remote(
    run: &mut Run<'_>,
    remote: &GitHubRef,
) -> Result<Option<(String, Description)>> {
    let fetch = run.fetch;
    let mut label = remote.place();
    let found = async {
        let reference = match &remote.reference {
            Some(reference) => reference.clone(),
            None => github_default_branch(fetch, &remote.repo).await?,
        };
        let commit = match github_commit(fetch, &remote.repo, &reference).await {
            // GitHub answers 422 for a ref that does not exist, and 409 for an empty repository.
            Err(FetchError::Status(StatusCode::UNPROCESSABLE_ENTITY | StatusCode::CONFLICT)) => {
                Err(FetchError::NotFound)
            }
            read => read,
        }?;
        label = format!("{label}@{commit}");
        let bytes = fetch.document(&remote.at(&commit), "DESCRIPTION").await?;
        Ok((commit, bytes))
    }
    .await;
    let (commit, bytes) = match found {
        Ok(found) => found,
        Err(FetchError::NotFound) => return Ok(None),
        Err(err) => return Err(map_fetch_error(&label, err)),
    };
    run.remotes_bytes += bytes.len();
    if run.remotes_bytes > MAX_REMOTES_BYTES {
        return Err(RecipeError::source(format!(
            "{label}: the DESCRIPTION files of the Remotes: entries have more than the {MAX_REMOTES_BYTES} bytes of a run"
        )));
    }
    let file = format!("{label}/DESCRIPTION");
    let parsed = text_to_string(&bytes, &file).and_then(|text| Description::parse(&text, &file));
    Ok(parsed.ok().map(|description| (commit, description)))
}

/// The name of a channel in an error: its origin, or `file channel`. The path
/// and the query stay out, because a conda channel can hold a token there
/// (`/t/<token>/`).
fn channel_label(url: &Url) -> String {
    match url.scheme() {
        "file" => "file channel".to_string(),
        _ => url.origin().ascii_serialization(),
    }
}

fn parse_channel(channel: &str) -> Result<Url> {
    // The error texts do not echo the URL, so that a credential stays out of
    // the log.
    let url = Url::parse(channel.trim())
        .map_err(|_| RecipeError::usage("invalid --channel: not a URL"))?;
    if !matches!(url.scheme(), "https" | "http" | "file") {
        return Err(RecipeError::usage(format!(
            "invalid --channel: the scheme {:?} is not https, http, or file",
            url.scheme()
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RecipeError::usage(
            "invalid --channel: a user name or a password in the URL is not supported",
        ));
    }
    Ok(url)
}

/// Write the recipe directory anew: `rattler-build` packs each file of it, and
/// `build.sh` can read each file of it.
fn write_recipe(out_dir: &Path, built: &Built) -> Result<PathBuf> {
    let dir = out_dir.join(&built.conda_name);
    match std::fs::remove_dir_all(&dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            return Err(RecipeError::io(dir.display(), err));
        }
        Ok(()) | Err(_) => {}
    }
    for (file, contents) in &built.files {
        write_file(&dir.join(file), contents)?;
    }
    let path = dir.join("recipe.yaml");
    write_file(&path, built.recipe.to_string().as_bytes())?;
    Ok(path)
}

/// Write a file, so that a reader sees the old contents or the new ones.
pub(crate) fn write_file(path: &Path, contents: &[u8]) -> Result<()> {
    let failed = |err| RecipeError::io(path.display(), err);
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        Some(_) | None => Path::new("."),
    };
    std::fs::create_dir_all(dir).map_err(failed)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    std::io::Write::write_all(tmp.as_file_mut(), contents).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    tmp.persist(path).map_err(|err| failed(err.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dcf::parse_index;

    fn insert(index: &mut Index, record: &str, origin: Origin) -> Result<()> {
        let entry = parse_index(record, "PACKAGES")
            .expect("record parses")
            .remove(0);
        insert_index(index, entry, origin)
    }

    const CODA: &str =
        "Package: codetools\nVersion: 0.2-20\nLicense: GPL\nNeedsCompilation: no\n\n";
    const CODA_NEXT: &str = "Package: codetools\nVersion: 0.2-20\nLicense: GPL\nNeedsCompilation: no\nPath: 4.7.0/Recommended\n\n";

    /// CRAN lists each recommended package twice: the record without `Path`
    /// is the one for the current R release.
    #[test]
    fn the_record_without_path_wins_over_the_record_with_path() {
        for (first, second) in [(CODA, CODA_NEXT), (CODA_NEXT, CODA)] {
            let mut index = BTreeMap::new();
            insert(&mut index, first, Origin::Cran).expect("first");
            insert(&mut index, second, Origin::Cran).expect("second");
            let entry = &index["codetools"].entry;
            assert_eq!(entry.path, None, "{first:?} then {second:?}");
        }
        let mut index = BTreeMap::new();
        insert(&mut index, CODA, Origin::Cran).expect("first");
        let err = insert(&mut index, CODA, Origin::Cran).expect_err("a duplicate");
        assert!(
            err.to_string()
                .contains("two indexes give R package \"codetools\""),
            "{err}"
        );
    }
}
