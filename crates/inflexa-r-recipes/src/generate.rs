use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use futures_util::stream::{self, StreamExt, TryStreamExt};
use inflexa_catalog::r_sources::{GitSource, GithubSource, RSources};
use serde_json::Value as Json;
use url::Url;

use crate::builder::{BuildContext, PackageFacts, build_recipe};
use crate::dcf::{Description, IndexEntry, Remote, parse_index};
use crate::error::RecipeError;
use crate::fetch::{
    BIOCONDUCTOR_URL, CRAN_URL, ChannelVersions, Fetch, FetchError, GITHUB_API, GitHubRef,
    MAX_API_BYTES, MAX_DOCUMENT_BYTES, MAX_INDEX_BYTES, MAX_TARBALL_BYTES, TarballFacts,
    channel_versions, gunzip_bounded, is_commit_sha, map_fetch_error, parse_github_ref,
    scan_tarball, url,
};
use crate::recipe::Recipe;
use crate::resolve::{
    BiocRepo, ExplicitPackage, Index, IndexSlot, Origin, Resolver, Root, Unresolved, bioc_path,
};
use inflexa_catalog::r_sources::is_valid_r_name;
use rattler_conda_types::Version;

pub const DEFAULT_BIOCONDUCTOR_VERSION: &str = "3.24";
/// Source archives that download at the same time.
const MAX_CONCURRENT_DOWNLOADS: usize = 4;

type Result<T> = std::result::Result<T, RecipeError>;

/// What the generator writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateRequest {
    /// `r-sources.toml`. `None` for ad hoc roots only.
    pub sources_path: Option<PathBuf>,
    pub cran_roots: Vec<String>,
    pub bioc_roots: Vec<String>,
    /// `owner/repo[/subdir][@ref]`.
    pub github_roots: Vec<String>,
    /// The channel whose packages are skipped, as a URL.
    pub channel: Option<String>,
    pub out_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub conda_name: String,
    pub version: String,
    pub noarch: bool,
    pub path: PathBuf,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GenerateReport {
    pub written: Vec<Written>,
    /// The conda names that the channel already has.
    pub skipped: Vec<String>,
    /// The R package and the rules that its `SystemRequirements` matched
    /// without a `conda-forge` counterpart.
    pub unmapped: BTreeMap<String, Vec<String>>,
    /// `owner/repo@ref -> commit` of each GitHub ref that resolved to a commit.
    pub resolved: Vec<String>,
    /// `name -> name_version.tar.gz` of each root that came from the CRAN archive.
    pub archives: Vec<String>,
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
        for (package, rules) in &self.unmapped {
            writeln!(
                f,
                "note {package}: SystemRequirements matched rules with no conda-forge counterpart: {}",
                rules.join(", ")
            )?;
        }
        Ok(())
    }
}

enum Outcome {
    /// A recipe that is ready to write. The run writes each recipe after all
    /// of them are built, so that a failure writes none.
    Built(Box<Built>),
    Skipped(String),
}

struct Built {
    conda_name: String,
    version: String,
    recipe: Recipe,
    /// The matched rules without a conda-forge counterpart, by R package.
    unmapped: BTreeMap<String, Vec<String>>,
}

/// An explicit source of the catalog or of the command line.
enum ExplicitSource {
    CatalogGithub(GithubSource),
    CatalogGit(GitSource),
    AdHocGithub(GitHubRef),
}

/// The facts of a package that came from the CRAN archive: the generator
/// downloaded and scanned its archive before the resolution.
#[derive(Debug, Clone)]
struct ArchiveFacts {
    sha256: String,
    has_src: bool,
}

/// The state of one run.
struct Run<'a> {
    fetch: &'a dyn Fetch,
    bioc_version: String,
    out_dir: PathBuf,
    download_dir: PathBuf,
    report: GenerateReport,
    explicit: BTreeMap<String, ExplicitPackage>,
    archive_facts: BTreeMap<String, ArchiveFacts>,
    /// Each name that a source gives, with that source, by lowercase name.
    seen: BTreeMap<String, String>,
    /// The `Remotes:` repositories that a round tried, so that the next round
    /// tries each one time.
    tried_remotes: BTreeSet<String>,
}

/// One rule for each name: a second source of a name fails the run and names
/// both sources.
fn refuse_duplicate(seen: &mut BTreeMap<String, String>, name: &str, label: String) -> Result<()> {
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
    sources: Option<RSources>,
    cran_roots: Vec<String>,
    bioc_roots: Vec<String>,
    github_roots: Vec<GitHubRef>,
    /// The channel, and the label that names it in an error.
    channel: Option<(Url, String)>,
    out_dir: PathBuf,
    /// The names of the catalog lists and of the index roots.
    seen: BTreeMap<String, String>,
}

/// Check each argument of the request and make the output directory. It
/// reads no network.
pub fn validate_request(request: &GenerateRequest) -> Result<ValidatedRequest> {
    let sources = match &request.sources_path {
        Some(path) => Some(
            inflexa_catalog::r_sources::validate_r_sources_file(path)
                .map_err(|err| RecipeError::Sources(err.to_string()))?,
        ),
        None => None,
    };
    let github_roots = request
        .github_roots
        .iter()
        .map(|spec| {
            parse_github_ref(spec).ok_or_else(|| {
                RecipeError::usage(format!(
                    "malformed --github {spec:?}: use owner/repo[/subdir] or owner/repo[/subdir]@ref"
                ))
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let catalog_has_roots = sources.as_ref().is_some_and(|sources| {
        !(sources.github.is_empty()
            && sources.git.is_empty()
            && sources.cran.is_empty()
            && sources.bioc.is_empty())
    });
    if !catalog_has_roots
        && github_roots.is_empty()
        && request.cran_roots.is_empty()
        && request.bioc_roots.is_empty()
    {
        return Err(RecipeError::usage(
            "no roots: pass --sources, --cran, --bioc, or --github",
        ));
    }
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
    let mut seen = sources.as_ref().map(catalog_names).unwrap_or_default();
    for (flag, names) in [
        ("--cran", &request.cran_roots),
        ("--bioc", &request.bioc_roots),
    ] {
        for name in names {
            refuse_duplicate(&mut seen, name, format!("{flag} root {name}"))?;
        }
    }
    std::fs::create_dir_all(&request.out_dir)
        .map_err(|err| RecipeError::io(request.out_dir.display(), err))?;
    Ok(ValidatedRequest {
        sources,
        cran_roots: request.cran_roots.clone(),
        bioc_roots: request.bioc_roots.clone(),
        github_roots,
        channel,
        out_dir: request.out_dir.clone(),
        seen,
    })
}

/// Generate the recipes of the closure of the roots.
pub async fn generate(request: &ValidatedRequest, fetch: &dyn Fetch) -> Result<GenerateReport> {
    let bioc_version = request
        .sources
        .as_ref()
        .map(|sources| sources.bioconductor.clone())
        .unwrap_or_else(|| DEFAULT_BIOCONDUCTOR_VERSION.to_string());
    let download_dir = tempfile::tempdir().map_err(|err| RecipeError::io("temp-dir", err))?;
    let mut run = Run {
        fetch,
        bioc_version,
        out_dir: request.out_dir.clone(),
        download_dir: download_dir.path().to_path_buf(),
        report: GenerateReport::default(),
        explicit: BTreeMap::new(),
        archive_facts: BTreeMap::new(),
        seen: request.seen.clone(),
        tried_remotes: BTreeSet::new(),
    };

    let mut explicit_sources = Vec::new();
    let mut roots = Vec::new();
    if let Some(sources) = &request.sources {
        for entry in &sources.github {
            explicit_sources.push(ExplicitSource::CatalogGithub(entry.clone()));
        }
        for entry in &sources.git {
            explicit_sources.push(ExplicitSource::CatalogGit(entry.clone()));
        }
        for name in &sources.cran {
            roots.push(Root::Cran(name.clone()));
        }
        for name in &sources.bioc {
            roots.push(Root::Bioc(name.clone()));
        }
    }
    for root in &request.github_roots {
        explicit_sources.push(ExplicitSource::AdHocGithub(root.clone()));
    }

    let (cran, bioc) = fetch_indexes(fetch, &run.bioc_version).await?;

    load_explicit(&mut run, &explicit_sources).await?;
    roots.extend(run.explicit.keys().cloned().map(Root::Explicit));
    for name in &request.cran_roots {
        if cran.contains_key(&name.to_ascii_lowercase()) {
            roots.push(Root::Cran(name.clone()));
        } else if archive_root(&mut run, name).await? {
            roots.push(Root::Explicit(name.to_ascii_lowercase()));
        } else {
            roots.push(Root::Cran(name.clone()));
        }
    }
    for name in &request.bioc_roots {
        roots.push(Root::Bioc(name.clone()));
    }

    let closure = resolve_with_remotes(&mut run, &cran, &bioc, &roots).await?;

    let conda_names: BTreeSet<String> = closure
        .iter()
        .map(|package| format!("r-{}", package.name.to_ascii_lowercase()))
        .collect();
    let channel = match &request.channel {
        Some((url, label)) => channel_versions(fetch, url, &conda_names)
            .await
            .map_err(|err| map_fetch_error(label, err))?,
        None => ChannelVersions::default(),
    };

    let context = BuildContext {
        bioc_version: run.bioc_version.clone(),
    };
    let packages: Vec<crate::resolve::Package> = closure.iter().cloned().collect();
    // The first error drops the futures in flight, so that no other archive
    // downloads after a failure.
    let outcomes: Vec<Outcome> = stream::iter(packages)
        .map(|package| generate_package(&run, &context, &channel, package))
        .buffer_unordered(MAX_CONCURRENT_DOWNLOADS)
        .try_collect()
        .await?;
    let mut built = Vec::new();
    for outcome in outcomes {
        match outcome {
            Outcome::Built(built_recipe) => built.push(built_recipe),
            Outcome::Skipped(conda_name) => run.report.skipped.push(conda_name),
        }
    }
    for built in built {
        let path = write_recipe(&run.out_dir, &built.conda_name, &built.recipe)?;
        run.report.unmapped.extend(built.unmapped);
        run.report.written.push(Written {
            conda_name: built.conda_name,
            version: built.version,
            noarch: built.recipe.build.noarch.is_some(),
            path,
        });
    }
    run.report
        .written
        .sort_by(|a, b| a.conda_name.cmp(&b.conda_name));
    run.report.skipped.sort();
    run.report.resolved.sort();
    run.report.archives.sort();
    Ok(run.report)
}

async fn generate_package(
    run: &Run<'_>,
    context: &BuildContext,
    channel: &ChannelVersions,
    package: crate::resolve::Package,
) -> Result<Outcome> {
    let conda_name = format!("r-{}", package.name.to_ascii_lowercase());
    let version = Version::from_str(&package.version).map_err(|err| {
        RecipeError::source(format!(
            "{}: {} is not a conda version: {err}",
            package.name, package.version
        ))
    })?;
    if channel.has(&conda_name, &version) {
        return Ok(Outcome::Skipped(conda_name));
    }
    let (sha256, has_src, description) = package_facts(run, &package).await?;
    let mapped = description
        .system_requirements
        .as_deref()
        .map(crate::sysreqs::map_system_requirements)
        .unwrap_or_default();
    let recipe = build_recipe(
        &PackageFacts {
            package: &package,
            sha256: sha256.as_deref(),
            has_src,
            needs_compilation: description.needs_compilation,
            mapped: &mapped,
            license: &description.license,
            title: &description.title,
            description: &description.description,
            url: description.url.as_deref(),
        },
        context,
    )?;
    let covered = crate::sysreqs::override_for(&package.name)
        .map(|override_| override_.covers)
        .unwrap_or(&[]);
    let unmapped: Vec<String> = mapped
        .unmapped
        .into_iter()
        .filter(|rule| !covered.contains(&rule.as_str()))
        .collect();
    let unmapped = if unmapped.is_empty() {
        BTreeMap::new()
    } else {
        BTreeMap::from([(package.name.clone(), unmapped)])
    };
    Ok(Outcome::Built(Box::new(Built {
        conda_name,
        version: package.version,
        recipe,
        unmapped,
    })))
}

/// The facts of one package: the sha256 of its archive, whether it has a
/// `src` entry, and its `DESCRIPTION`.
async fn package_facts(
    run: &Run<'_>,
    package: &crate::resolve::Package,
) -> Result<(Option<String>, bool, Description)> {
    let key = package.name.to_ascii_lowercase();
    match &package.origin {
        Origin::GitHub { .. } | Origin::Git { .. } => {
            let explicit = run.explicit.get(&key).ok_or_else(|| {
                RecipeError::source(format!("no DESCRIPTION for {}", package.name))
            })?;
            Ok((None, explicit.has_src, explicit.description.clone()))
        }
        Origin::CranArchive { .. } => {
            let explicit = run.explicit.get(&key).ok_or_else(|| {
                RecipeError::source(format!("no DESCRIPTION for {}", package.name))
            })?;
            let facts = run
                .archive_facts
                .get(&key)
                .ok_or_else(|| RecipeError::source(format!("no archive for {}", package.name)))?;
            Ok((
                Some(facts.sha256.clone()),
                facts.has_src,
                explicit.description.clone(),
            ))
        }
        Origin::Cran | Origin::Bioc(_) => {
            let repo = if let Origin::Bioc(repo) = &package.origin {
                Some(*repo)
            } else {
                None
            };
            let urls = archive_urls(&package.name, &package.r_version, repo, &run.bioc_version);
            let tarball = run.download_dir.join(format!("{key}.tar.gz"));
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
            let facts = scan_and_remove(&tarball, fetched.as_str(), &package.name)?;
            let file = format!("{fetched}/DESCRIPTION");
            let description =
                Description::parse(&text_to_string(&facts.description, &file)?, &file)?;
            verify_archive(package, &description, &facts)?;
            Ok((Some(facts.sha256), facts.has_src, description))
        }
    }
}

/// Scan a downloaded archive, then remove it. A file of the archive that the
/// scan cannot read is a parse error of that file, under `url`; each other
/// error of the scan is a source error of `label`.
fn scan_and_remove(tarball: &Path, url: &str, label: &str) -> Result<TarballFacts> {
    let scanned = scan_tarball(tarball);
    std::fs::remove_file(tarball).map_err(|err| RecipeError::io(tarball.display(), err))?;
    scanned.map_err(|err| {
        if let FetchError::Invalid { path, detail } = err {
            return RecipeError::Parse {
                file: format!("{url}/{path}"),
                detail,
            };
        }
        RecipeError::source(format!("{label}: {err}"))
    })
}

/// The archive of an index package must agree with its `PACKAGES` record on
/// the name, the version, and the `MD5sum`.
fn verify_archive(
    package: &crate::resolve::Package,
    description: &Description,
    facts: &TarballFacts,
) -> Result<()> {
    if !description.name.eq_ignore_ascii_case(&package.name)
        || description.version != package.version
    {
        return Err(RecipeError::source(format!(
            "the source archive of {} holds {} {}, the index says {} {}",
            package.name, description.name, description.r_version, package.name, package.r_version
        )));
    }
    if let Some(md5sum) = &package.md5sum
        && !md5sum.eq_ignore_ascii_case(&facts.md5)
    {
        return Err(RecipeError::source(format!(
            "the source archive of {} has md5 {}, the index says {md5sum}",
            package.name, facts.md5
        )));
    }
    Ok(())
}

/// The URLs of the source archive of an index package, in the order to try:
/// CRAN first serves the current `src/contrib`, then the `Archive/`.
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
        Some(repo) => vec![format!(
            "{BIOCONDUCTOR_URL}/{bioc_version}/{}/src/contrib/{file}",
            bioc_path(repo)
        )],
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
async fn fetch_indexes(fetch: &dyn Fetch, bioc_version: &str) -> Result<(Index, Index)> {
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
    if !crate::dcf::is_github_ref(branch) {
        return Err(FetchError::Api(format!(
            "default_branch {branch:?} is not a reference"
        )));
    }
    Ok(branch.to_string())
}

/// The names of the catalog lists, with the section that gives each one.
fn catalog_names(sources: &RSources) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for name in &sources.cran {
        names.insert(name.to_ascii_lowercase(), "cran".to_string());
    }
    for name in &sources.bioc {
        names.insert(name.to_ascii_lowercase(), "bioc".to_string());
    }
    for entry in &sources.git {
        names.insert(entry.name.to_ascii_lowercase(), "git".to_string());
    }
    names
}

/// Read each explicit source: resolve its commit, read its `DESCRIPTION`,
/// refuse a name that two sources give.
async fn load_explicit(run: &mut Run<'_>, sources: &[ExplicitSource]) -> Result<()> {
    for source in sources {
        let (origin, label, declared_name) = match source {
            ExplicitSource::CatalogGithub(entry) => {
                let label = format!("github entry {}", entry.repo);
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
                (
                    Origin::GitHub {
                        repo: entry.repo.clone(),
                        subdir: entry.subdir.clone(),
                        commit: entry.commit.clone(),
                    },
                    label,
                    None,
                )
            }
            ExplicitSource::CatalogGit(entry) => (
                Origin::Git {
                    url: entry.url.clone(),
                    subdir: entry.subdir.clone(),
                    commit: entry.commit.clone(),
                },
                format!("git entry {}", entry.name),
                Some(entry.name.clone()),
            ),
            ExplicitSource::AdHocGithub(GitHubRef {
                repo,
                subdir,
                reference,
            }) => {
                let reference = match reference {
                    Some(reference) => reference.clone(),
                    None => github_default_branch(run.fetch, repo)
                        .await
                        .map_err(|err| map_fetch_error(repo, err))?,
                };
                let commit = github_commit(run.fetch, repo, &reference)
                    .await
                    .map_err(|err| map_fetch_error(repo, err))?;
                if !is_commit_sha(&reference) {
                    run.report
                        .resolved
                        .push(format!("{repo}@{reference} -> {commit}"));
                }
                (
                    Origin::GitHub {
                        repo: repo.clone(),
                        subdir: subdir.clone(),
                        commit,
                    },
                    format!("github root {repo}"),
                    None,
                )
            }
        };
        let bytes = run
            .fetch
            .description(&origin)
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
        run.explicit.insert(
            key,
            ExplicitPackage {
                origin,
                has_src,
                description,
            },
        );
    }
    Ok(())
}

/// Resolve a root that the CRAN index lacks to the newest archive of
/// `https://cran.r-project.org/src/contrib/Archive/<name>/`. `false` when the
/// archive has no such package.
async fn archive_root(run: &mut Run<'_>, name: &str) -> Result<bool> {
    let base = format!("{CRAN_URL}/src/contrib/Archive/{name}/");
    let listing_url = url(base.clone());
    let listing = match run.fetch.get(&listing_url, MAX_DOCUMENT_BYTES).await {
        Ok(listing) => String::from_utf8_lossy(&listing).to_string(),
        Err(FetchError::NotFound) => return Ok(false),
        Err(err) => return Err(map_fetch_error(&base, err)),
    };
    let Some(file) = newest_archive(&listing, name) else {
        return Ok(false);
    };
    let url = url(format!("{base}{file}"));
    let tarball = run.download_dir.join(format!("archive-{file}"));
    run.fetch
        .download(&url, MAX_TARBALL_BYTES, &tarball)
        .await
        .map_err(|err| map_fetch_error(url.as_str(), err))?;
    let facts = scan_and_remove(&tarball, url.as_str(), &file)?;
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
    run.report.archives.push(format!("{name} -> {file}"));
    let key = description.name.to_ascii_lowercase();
    run.archive_facts.insert(
        key.clone(),
        ArchiveFacts {
            sha256: facts.sha256,
            has_src: facts.has_src,
        },
    );
    run.explicit.insert(
        key,
        ExplicitPackage {
            origin: Origin::CranArchive { file },
            has_src: facts.has_src,
            description,
        },
    );
    Ok(true)
}

/// The newest `name_<version>.tar.gz` of the HTML listing of a CRAN archive
/// directory.
pub fn newest_archive(listing: &str, name: &str) -> Option<String> {
    let prefix = format!("{name}_");
    let mut versions: Vec<(r_description::Version, String)> = Vec::new();
    for (start, _) in listing.match_indices(&format!("href=\"{prefix}")) {
        let rest = &listing[start + "href=\"".len()..];
        let end = rest.find('"')?;
        let file = &rest[..end];
        let Some(version) = file
            .strip_prefix(&prefix)
            .and_then(|file| file.strip_suffix(".tar.gz"))
        else {
            continue;
        };
        if let Ok(parsed) = version.parse::<r_description::Version>() {
            versions.push((parsed, file.to_string()));
        }
    }
    versions.sort_by(|(a, _), (b, _)| a.cmp(b));
    versions.pop().map(|(_, file)| file)
}

/// Resolve the closure. When a dependency is in no index and no source, the
/// `Remotes:` entries of the GitHub packages of the closure resolve it.
async fn resolve_with_remotes(
    run: &mut Run<'_>,
    cran: &Index,
    bioc: &Index,
    roots: &[Root],
) -> Result<crate::resolve::Closure> {
    loop {
        let resolver = Resolver {
            cran,
            bioc,
            explicit: &run.explicit,
        };
        let unresolved = match resolver.resolve(roots) {
            Ok(closure) => return Ok(closure),
            Err(unresolved) => unresolved,
        };
        if !resolve_remotes(run, &unresolved).await? {
            return Err(unresolved.into());
        }
    }
}

/// The `Remotes:` entries that a round tries at most. The 17 `[[github]]`
/// sources of the catalog hold 14 entries in all, and 5 at most in one
/// package (2026-12-14).
pub const MAX_REMOTES: usize = 1000;

/// Resolve the `Remotes:` entries that can give a missing dependency. Returns
/// whether a new source was added.
async fn resolve_remotes(run: &mut Run<'_>, unresolved: &Unresolved) -> Result<bool> {
    let missing: BTreeSet<String> = unresolved.names().map(str::to_ascii_lowercase).collect();
    let remotes: Vec<Remote> = run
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
        let given = run.explicit.values().any(|package| {
            matches!(&package.origin, Origin::GitHub { repo, .. } if *repo == remote.repo)
        });
        if given || !run.tried_remotes.insert(remote.repo.clone()) {
            continue;
        }
        // A repository that does not exist gives no package. Any other fetch
        // failure is a network error of the run.
        let reference = match &remote.reference {
            Some(reference) => reference.clone(),
            None => match github_default_branch(run.fetch, &remote.repo).await {
                Ok(branch) => branch,
                Err(FetchError::NotFound) => continue,
                Err(err) => return Err(map_fetch_error(&remote.repo, err)),
            },
        };
        let commit = match github_commit(run.fetch, &remote.repo, &reference).await {
            Ok(commit) => commit,
            Err(FetchError::NotFound) => continue,
            Err(err) => return Err(map_fetch_error(&remote.repo, err)),
        };
        let origin = Origin::GitHub {
            repo: remote.repo.clone(),
            subdir: None,
            commit: commit.clone(),
        };
        let bytes = match run.fetch.description(&origin).await {
            Ok(bytes) => bytes,
            Err(FetchError::NotFound) => continue,
            Err(err) => return Err(map_fetch_error(&remote.repo, err)),
        };
        let file = format!("{}/DESCRIPTION", remote.repo);
        // A `DESCRIPTION` that does not read or parse is no information: the
        // run ends with the names that stay unresolved.
        let parsed =
            text_to_string(&bytes, &file).and_then(|text| Description::parse(&text, &file));
        let Ok(description) = parsed else {
            continue;
        };
        let key = description.name.to_ascii_lowercase();
        if !missing.contains(&key) {
            continue;
        }
        refuse_duplicate(
            &mut run.seen,
            &description.name,
            format!("Remotes entry {}", remote.repo),
        )?;
        let has_src = run
            .fetch
            .has_src(&origin)
            .await
            .map_err(|err| map_fetch_error(&remote.repo, err))?;
        run.report
            .resolved
            .push(format!("{} -> {commit} (through Remotes)", remote.repo));
        run.explicit.insert(
            key,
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

fn write_recipe(out_dir: &Path, conda_name: &str, recipe: &Recipe) -> Result<PathBuf> {
    let dir = out_dir.join(conda_name);
    std::fs::create_dir_all(&dir).map_err(|err| RecipeError::io(dir.display(), err))?;
    let path = dir.join("recipe.yaml");
    let mut tmp =
        tempfile::NamedTempFile::new_in(&dir).map_err(|err| RecipeError::io(dir.display(), err))?;
    std::io::Write::write_all(tmp.as_file_mut(), recipe.to_string().as_bytes())
        .map_err(|err| RecipeError::io(path.display(), err))?;
    tmp.as_file()
        .sync_all()
        .map_err(|err| RecipeError::io(path.display(), err))?;
    tmp.persist(&path)
        .map_err(|err| RecipeError::io(path.display(), err.error))?;
    Ok(path)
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
