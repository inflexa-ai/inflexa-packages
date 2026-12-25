//! The source archive of each package that the channel publishes: `<stem>.source.tar.gz` next to
//! `<stem>.conda`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::{StreamExt, TryStreamExt, stream};
use inflexa_pkg::fetch::MAX_ARCHIVE_BYTES;
use serde::Deserialize;
use serde::de::IgnoredAny;
use tar::{EntryType, Header};

use crate::cache_prep::fetch_verified_archive;
use crate::dag_common::{
    GIT_LOW_SPEED, ParsedRecipeHeader, build_http_client_for, parse_conda_archive_filename,
    parse_recipe_header, set_mode_0644, sha256_file,
};
use crate::dag_plan::MAX_RECIPE_BYTES;
use crate::manifest::{parse_archive_entry, read_verified_manifest};
use crate::r_lock::bioconductor_archive_url;
use crate::r_sources::{is_commit_sha, is_valid_sha256};
use crate::{CatalogError, Result, read_file_bounded};

pub const SOURCE_SUFFIX: &str = ".source.tar.gz";
pub(crate) const SOURCE_WORKERS: usize = 8;
/// The largest archive has 731 MB, and the timeout covers the complete download.
pub(crate) const DOWNLOAD_TIMEOUT_SECS: u64 = 900;
/// The size of the field in the header of a tar entry.
const MAX_LINK_TARGET_BYTES: u64 = 100;
/// One record of `git ls-tree`. Linux has a limit of 4096 bytes for a path.
const MAX_TREE_RECORD_BYTES: u64 = 8 * 1024;
const TAR_HEADER_BYTES: u64 = 512;

pub struct FetchSourcesOpts {
    /// The schemes that the URL of a source can have.
    pub schemes: &'static [&'static str],
    /// The limit for the files of one commit, with the header of each file.
    pub max_commit_bytes: u64,
}

pub const DEFAULT_FETCH_SOURCES_OPTS: FetchSourcesOpts = FetchSourcesOpts {
    schemes: &["https"],
    max_commit_bytes: MAX_ARCHIVE_BYTES,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct PackageSource {
    version: String,
    origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    Archive { urls: Vec<String>, sha256: String },
    Git { url: String, rev: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeSource {
    url: Option<Vec<String>>,
    sha256: Option<String>,
    git: Option<String>,
    rev: Option<String>,
    #[serde(rename = "patches")]
    _patches: Option<IgnoredAny>,
    #[serde(rename = "target_directory")]
    _target_directory: Option<IgnoredAny>,
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> CatalogError {
    let path = path.display().to_string();
    move |source| CatalogError::Io { path, source }
}

fn read_recipe_source(recipe_path: &Path, schemes: &[&str]) -> Result<(String, PackageSource)> {
    let refuse = |why: &str| CatalogError::Dag(format!("{}: {why}", recipe_path.display()));
    let text = read_file_bounded(recipe_path, MAX_RECIPE_BYTES)?;
    let invalid = |err| refuse(&format!("invalid recipe: {err}"));
    let mut recipe: yaml_serde::Mapping = yaml_serde::from_str(&text).map_err(invalid)?;
    let ParsedRecipeHeader { name, version, .. } =
        parse_recipe_header(&recipe, "header").map_err(|err| refuse(&err.to_string()))?;
    let sources: Vec<RecipeSource> = match recipe.remove("source") {
        Some(sources) => yaml_serde::from_value(sources).map_err(invalid)?,
        None => Vec::new(),
    };
    let [source] = <[RecipeSource; 1]>::try_from(sources).map_err(|sources| {
        refuse(&format!(
            "{name} has {} sources, and the channel publishes one source for each package",
            sources.len()
        ))
    })?;
    let origin = match source {
        RecipeSource {
            url: Some(urls),
            sha256: Some(sha256),
            git: None,
            rev: None,
            ..
        } if is_valid_sha256(&sha256) => {
            if let Some(url) = urls.iter().find(|url| !url.ends_with(".tar.gz")) {
                return Err(refuse(&format!(
                    "the source {url} of {name} is not a .tar.gz archive"
                )));
            }
            Origin::Archive { urls, sha256 }
        }
        RecipeSource {
            url: None,
            sha256: None,
            git: Some(url),
            rev: Some(rev),
            ..
        } if is_commit_sha(&rev) => Origin::Git { url, rev },
        RecipeSource { .. } => {
            return Err(refuse(&format!(
                "the source of {name} is neither a URL with a sha256 nor a git URL with a commit"
            )));
        }
    };
    let urls = match &origin {
        Origin::Archive { urls, .. } => urls.as_slice(),
        Origin::Git { url, .. } => std::slice::from_ref(url),
    };
    let has_scheme = |url: &&String| {
        url.split_once("://")
            .is_some_and(|(scheme, _)| schemes.contains(&scheme))
    };
    if let Some(url) = urls.iter().find(|url| !has_scheme(url)) {
        return Err(refuse(&format!(
            "the source {url} of {name} does not start with {}://",
            schemes.join(":// or ")
        )));
    }
    Ok((name, PackageSource { version, origin }))
}

/// Write `<name>-<version>.source.tar.gz` for each recipe of `recipes_dirs` into the new directory
/// `out_dir`, and their sha256 into `manifest_out`. A compiled package has the same recipe in the
/// directory of each platform.
pub async fn fetch_sources(
    recipes_dirs: &[PathBuf],
    out_dir: &Path,
    manifest_out: &Path,
    opts: &FetchSourcesOpts,
) -> Result<usize> {
    let mut sources: BTreeMap<String, PackageSource> = BTreeMap::new();
    for recipes_dir in recipes_dirs {
        for entry in fs::read_dir(recipes_dir).map_err(io_error(recipes_dir))? {
            let recipe_dir = entry.map_err(io_error(recipes_dir))?.path();
            if !recipe_dir.is_dir() {
                continue;
            }
            let recipe = recipe_dir.join("recipe.yaml");
            let (name, source) = read_recipe_source(&recipe, opts.schemes)?;
            match sources.get(&name) {
                Some(other) if *other != source => {
                    return Err(CatalogError::Dag(format!(
                        "{name} has another source in {}",
                        recipe.display()
                    )));
                }
                Some(_) => {}
                None => {
                    sources.insert(name, source);
                }
            }
        }
    }

    fs::create_dir(out_dir).map_err(io_error(out_dir))?;
    let client = build_http_client_for(DOWNLOAD_TIMEOUT_SECS, opts.schemes)?;
    let mut manifest: Vec<String> = stream::iter(sources)
        .map(|(name, PackageSource { version, origin })| {
            let client = client.clone();
            async move {
                let file = format!("{name}-{version}{SOURCE_SUFFIX}");
                let dest = out_dir.join(&file);
                let sha256 = match origin {
                    Origin::Archive { urls, sha256 } => {
                        let moved: Vec<String> = urls
                            .iter()
                            .filter_map(|url| bioconductor_archive_url(url))
                            .collect();
                        let archive = fetch_verified_archive(
                            &client,
                            &[urls, moved].concat(),
                            &sha256,
                            out_dir,
                            ".tar.gz",
                            Path::new("."),
                            &[],
                        )
                        .await
                        .map_err(|err| CatalogError::Dag(format!("{name}: {err}")))?;
                        fs::rename(&archive, &dest).map_err(io_error(&dest))?;
                        sha256
                    }
                    Origin::Git { url, rev } => {
                        let work_dir = out_dir.to_path_buf();
                        let protocols = opts.schemes.join(":");
                        let max_bytes = opts.max_commit_bytes;
                        tokio::task::spawn_blocking(move || {
                            write_commit_archive(
                                &name, &url, &rev, &protocols, max_bytes, &work_dir, &dest,
                            )
                            .map_err(|err| CatalogError::Dag(format!("{name}: {err}")))?;
                            sha256_file(&dest)
                        })
                        .await
                        .map_err(|err| CatalogError::Dag(format!("a worker stopped: {err}")))??
                    }
                };
                Ok::<_, CatalogError>(format!("{sha256}  {file}\n"))
            }
        })
        .buffer_unordered(SOURCE_WORKERS)
        .try_collect()
        .await?;
    manifest.sort_by(|a, b| a[64..].cmp(&b[64..]));
    fs::write(manifest_out, manifest.concat()).map_err(io_error(manifest_out))?;
    set_mode_0644(manifest_out)?;
    Ok(manifest.len())
}

/// `git` on the bare repository `repo`, without the configuration of the machine or the environment.
fn git(repo: &Path) -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .arg("--git-dir")
        .arg(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run_git(command: &mut Command) -> Result<()> {
    let output = command.output().map_err(io_error(Path::new("git")))?;
    if !output.status.success() {
        return Err(CatalogError::Dag(format!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Write each file of the commit `rev` into the archive `dest`.
///
/// `git archive` is not used: its bytes change with the version of git, and it leaves out each path
/// that the repository marks with `export-ignore`.
fn write_commit_archive(
    name: &str,
    url: &str,
    rev: &str,
    protocols: &str,
    max_bytes: u64,
    work_dir: &Path,
    dest: &Path,
) -> Result<()> {
    let repo = tempfile::Builder::new()
        .prefix(".git-")
        .tempdir_in(work_dir)
        .map_err(io_error(work_dir))?;
    let repo = repo.path();
    run_git(git(repo).args(["init", "--quiet", "--bare"]))?;
    run_git(
        git(repo)
            .env("GIT_ALLOW_PROTOCOL", protocols)
            .args(GIT_LOW_SPEED)
            // A person extracts the archive. With this check, `git` refuses a commit with `..` or
            // `.git` in a path, or with a link and a folder of one name.
            .args(["-c", "fetch.fsckObjects=true"])
            .args(["-c", "fetch.fsck.hasDotdot=error"])
            .args(["-c", "fetch.fsck.hasDotgit=error"])
            .args(["-c", "fetch.fsck.duplicateEntries=error"])
            .args(["fetch", "--quiet", "--depth", "1", "--no-tags", "--"])
            .args([url, rev]),
    )?;
    let mut tree = git(repo)
        .args(["ls-tree", "-r", "-z", rev])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io_error(Path::new("git")))?;
    let Some(records) = tree.stdout.take() else {
        return Err(CatalogError::Dag("git ls-tree has no pipe".to_string()));
    };
    let mut records = BufReader::new(records);

    let mut reader = git(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io_error(Path::new("git")))?;
    let (Some(mut requests), Some(blobs)) = (reader.stdin.take(), reader.stdout.take()) else {
        return Err(CatalogError::Dag("git cat-file has no pipes".to_string()));
    };
    let mut blobs = BufReader::new(blobs);

    let tar = tempfile::tempfile_in(work_dir).map_err(io_error(work_dir))?;
    let mut archive = tar::Builder::new(BufWriter::new(tar));
    let folder = PathBuf::from(format!("{name}-{rev}"));
    let mut commit_bytes = 0u64;
    let mut entry = Vec::new();
    loop {
        entry.clear();
        let read = records
            .by_ref()
            .take(MAX_TREE_RECORD_BYTES)
            .read_until(0, &mut entry)
            .map_err(io_error(Path::new("git ls-tree")))?;
        if read == 0 {
            break;
        }
        if entry.pop() != Some(0) {
            return Err(CatalogError::Dag(format!(
                "a path of the commit is not complete, or its record has more than {MAX_TREE_RECORD_BYTES} bytes"
            )));
        }
        let invalid = || {
            let entry = String::from_utf8_lossy(&entry);
            CatalogError::Dag(format!("unexpected tree entry {entry:?}"))
        };
        let tab = entry.iter().position(|byte| *byte == b'\t');
        let (attributes, path) = entry.split_at(tab.ok_or_else(invalid)?);
        let path = Path::new(OsStr::from_bytes(&path[1..]));
        let attributes = str::from_utf8(attributes).map_err(|_| invalid())?;
        let [mode, _, oid] = attributes.split(' ').collect::<Vec<_>>()[..] else {
            return Err(invalid());
        };
        let mode = match mode {
            "100644" => Some(0o644),
            "100755" => Some(0o755),
            "120000" => None,
            "160000" => {
                return Err(CatalogError::Dag(format!(
                    "{} is a submodule, and the commit does not hold its files",
                    path.display()
                )));
            }
            _ => return Err(invalid()),
        };

        writeln!(requests, "{oid}")
            .and_then(|()| requests.flush())
            .map_err(io_error(Path::new("git cat-file")))?;
        let mut answer = String::new();
        blobs
            .read_line(&mut answer)
            .map_err(io_error(Path::new("git cat-file")))?;
        let size: u64 = answer
            .trim_end()
            .strip_prefix(&format!("{oid} blob "))
            .and_then(|size| size.parse().ok())
            .ok_or_else(|| {
                CatalogError::Dag(format!("unexpected answer of git cat-file: {answer:?}"))
            })?;

        commit_bytes = commit_bytes
            .saturating_add(TAR_HEADER_BYTES)
            .saturating_add(size);
        if commit_bytes > max_bytes {
            return Err(CatalogError::Dag(format!(
                "the files of the commit have more than {max_bytes} bytes"
            )));
        }

        let mut blob = blobs.by_ref().take(size);
        let mut header = Header::new_gnu();
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_mode(mode.unwrap_or(0o777));
        if mode.is_some() {
            header.set_size(size);
            archive
                .append_data(&mut header, folder.join(path), &mut blob)
                .map_err(io_error(dest))?;
        } else {
            if size > MAX_LINK_TARGET_BYTES {
                return Err(CatalogError::Dag(format!(
                    "the target of the link {} has more than {MAX_LINK_TARGET_BYTES} bytes",
                    path.display()
                )));
            }
            let mut target = Vec::new();
            blob.read_to_end(&mut target).map_err(io_error(path))?;
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            // `append_link` changes a target such as `./a//b` to `a/b`.
            header
                .set_link_name_literal(&target)
                .and_then(|()| {
                    archive.append_data(&mut header, folder.join(path), std::io::empty())
                })
                .map_err(io_error(dest))?;
        }
        if blob.limit() != 0 {
            return Err(CatalogError::Dag(format!(
                "git gave a part of {} only",
                path.display()
            )));
        }
        let mut end = [0u8];
        blobs
            .read_exact(&mut end)
            .map_err(io_error(Path::new("git cat-file")))?;
    }
    drop(requests);
    for (name, child) in [("git ls-tree", &mut tree), ("git cat-file", &mut reader)] {
        let status = child.wait().map_err(io_error(Path::new(name)))?;
        if !status.success() {
            return Err(CatalogError::Dag(format!("{name} failed: {status}")));
        }
    }
    archive
        .into_inner()
        .and_then(|tar| {
            tar.into_inner()
                .map_err(std::io::IntoInnerError::into_error)
        })
        .and_then(|tar| compress(tar, dest))
        .map_err(io_error(dest))?;
    set_mode_0644(dest)
}

/// Write `tar` to `dest` as gzip. The bytes of `zlib-rs` change with the size of the parts that it
/// gets, thus each part has a fixed size.
fn compress(mut tar: fs::File, dest: &Path) -> std::io::Result<()> {
    const PART_BYTES: u64 = 64 * 1024;
    tar.rewind()?;
    let mut gzip = GzEncoder::new(fs::File::create(dest)?, Compression::default());
    let mut part = Vec::new();
    while (&tar).take(PART_BYTES).read_to_end(&mut part)? > 0 {
        gzip.write_all(&part)?;
        part.clear();
    }
    gzip.finish()?;
    Ok(())
}

/// True when an archive `<package>-<build>.conda` can exist.
fn is_name_and_version(package: &str) -> bool {
    parse_conda_archive_filename(&format!("{package}-0.conda"), false, "the sources").is_ok()
}

/// One object to upload before the packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceUpload {
    pub sha256: String,
    pub path: PathBuf,
    /// The key below the root of the channel.
    pub key: String,
}

/// Compare each file of `sources_dir` with the manifest `<sha256>:<path>`, and give the source of
/// each archive of `archives` (`<subdir>/<file name>.conda`).
pub fn pair_sources<'a>(
    sources_dir: &Path,
    manifest_spec: &str,
    archives: impl IntoIterator<Item = &'a String>,
) -> Result<Vec<SourceUpload>> {
    let (manifest_name, manifest) = read_verified_manifest(manifest_spec, "--sources-manifest")?;
    let mut sources: BTreeMap<&str, &str> = BTreeMap::new();
    for line in manifest.lines() {
        let entry = line.split_once("  ").and_then(|(sha256, file)| {
            let package = file.strip_suffix(SOURCE_SUFFIX)?;
            (is_valid_sha256(sha256) && is_name_and_version(package)).then_some((package, sha256))
        });
        let Some((package, sha256)) = entry else {
            return Err(CatalogError::Dag(format!(
                "invalid entry in {manifest_name}: {line:?}"
            )));
        };
        if sources.insert(package, sha256).is_some() {
            return Err(CatalogError::Dag(format!(
                "{manifest_name} names the source of {package} two times"
            )));
        }
    }

    let sources_dir = fs::canonicalize(sources_dir).map_err(io_error(sources_dir))?;
    let mut present = BTreeSet::new();
    for entry in fs::read_dir(&sources_dir).map_err(io_error(&sources_dir))? {
        let entry = entry.map_err(io_error(&sources_dir))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry
            .file_type()
            .map_err(io_error(&entry.path()))?
            .is_file();
        let expected = file
            .strip_suffix(SOURCE_SUFFIX)
            .and_then(|package| sources.get_key_value(package));
        let Some((package, sha256)) = expected.filter(|_| is_file) else {
            return Err(CatalogError::Dag(format!(
                "{file:?} is in the directory of the sources and not in {manifest_name}"
            )));
        };
        let found = sha256_file(&entry.path())?;
        if found != **sha256 {
            return Err(CatalogError::Dag(format!(
                "source sha256 mismatch for {file} (expected {sha256}, got {found})"
            )));
        }
        present.insert(*package);
    }

    archives
        .into_iter()
        .map(|archive| {
            let entry = parse_archive_entry(archive, "the verified manifests")?;
            let package = format!("{}-{}", entry.name, entry.version);
            let sha256 = sources
                .get(package.as_str())
                .filter(|_| present.contains(package.as_str()))
                .ok_or_else(|| {
                    CatalogError::Dag(format!(
                        "{archive} has no source: {package}{SOURCE_SUFFIX} is absent"
                    ))
                })?;
            let stem = archive.strip_suffix(".conda").unwrap_or(archive);
            Ok(SourceUpload {
                sha256: (*sha256).to_string(),
                path: sources_dir.join(format!("{package}{SOURCE_SUFFIX}")),
                key: format!("{stem}{SOURCE_SUFFIX}"),
            })
        })
        .collect()
}
