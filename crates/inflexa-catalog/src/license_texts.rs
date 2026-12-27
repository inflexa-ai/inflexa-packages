//! The license texts and the notices of each part of one program that we ship.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use flate2::read::{GzDecoder, ZlibDecoder};
use futures_util::{StreamExt, TryStreamExt, stream};
use goblin::elf::Elf;
use regex::Regex;
use serde::Deserialize;
use walkdir::WalkDir;

use crate::cache_prep::{FETCH_ATTEMPTS, FETCH_PAUSE, fetch_verified_archive};
use crate::dag_common::build_http_client;
use crate::sources::io_error;
use crate::{CatalogError, Result, read_bytes_bounded, read_file_bounded};

const WORKERS: usize = 16;
const TIMEOUT_SECS: u64 = 300;
/// `COPYRIGHT-library.html` of Rust has 1.5 MB.
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// `rattler-build` has 70 MB.
const MAX_BINARY_BYTES: usize = 1024 * 1024 * 1024;
/// The unpacked size of one crate.
const MAX_CRATE_BYTES: u64 = 1024 * 1024 * 1024;
/// A shorter license file only points to another file, for example `../LICENSE`.
const MIN_LICENSE_BYTES: usize = 200;
const AUDIT_SECTION: &str = ".dep-v0";
const MPL: &str = "MPL-2.0";

#[derive(Clone, Copy)]
pub struct CrateRegistry<'a> {
    pub index_url: &'a str,
    pub archives_url: &'a str,
}

pub const CRATES_IO: CrateRegistry<'static> = CrateRegistry {
    index_url: "https://index.crates.io",
    archives_url: "https://static.crates.io/crates",
};

pub enum Program {
    /// A package of the source tree, for each target that we build it for.
    Package { name: String, targets: Vec<String> },
    /// An ELF binary that `cargo auditable` built.
    Binary(PathBuf),
}

pub struct RustToolchain {
    pub version: String,
    /// `share/doc/rust` of the toolchain.
    pub docs: PathBuf,
}

pub struct LicenseTextsInput<'a> {
    pub program: &'a Program,
    /// The source tree of the program.
    pub source: &'a Path,
    /// The directory of `index.toml`, with the texts that the archive of a crate does not have.
    pub texts: &'a Path,
    pub rust: &'a RustToolchain,
    pub registry: CrateRegistry<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CrateId {
    name: String,
    version: String,
}

struct ProgramCrates {
    root: CrateId,
    registry: BTreeSet<CrateId>,
    local: BTreeSet<String>,
}

struct NamedText {
    file: String,
    text: String,
}

struct CrateTexts {
    id: CrateId,
    license: Option<String>,
    repository: Option<String>,
    texts: Vec<NamedText>,
}

#[derive(Deserialize)]
struct AuditList {
    packages: Vec<AuditPackage>,
}

#[derive(Deserialize)]
struct AuditPackage {
    name: String,
    version: String,
    source: String,
    #[serde(default)]
    root: bool,
}

#[derive(Deserialize)]
struct IndexLine {
    vers: String,
    cksum: String,
}

#[derive(Deserialize)]
struct Manifest {
    package: Option<ManifestPackage>,
}

#[derive(Deserialize)]
struct ManifestPackage {
    name: String,
    // A member of a workspace has a table here.
    license: Option<toml::Value>,
    repository: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextIndex {
    repository: Vec<RepositoryTexts>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoryTexts {
    url: String,
    license: String,
    texts: Vec<String>,
    #[serde(default)]
    notices: Vec<String>,
    source: String,
}

fn invalid(what: impl std::fmt::Display) -> CatalogError {
    CatalogError::Dag(what.to_string())
}

/// `rustc` of the current directory.
pub fn installed_rust() -> Result<RustToolchain> {
    let run = |flag: &[&str]| -> Result<String> {
        let output = Command::new("rustc")
            .args(flag)
            .output()
            .map_err(|err| invalid(format!("cannot start rustc: {err}")))?;
        if !output.status.success() {
            return Err(invalid(format!(
                "rustc {}: {}",
                flag.join(" "),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    Ok(RustToolchain {
        version: run(&["--version"])?,
        docs: Path::new(&run(&["--print", "sysroot"])?).join("share/doc/rust"),
    })
}

fn package_crates(source: &Path, name: &str, targets: &[String]) -> Result<ProgramCrates> {
    let mut registry = BTreeSet::new();
    let mut local = BTreeSet::new();
    let mut root = None;
    for target in targets {
        let output = Command::new("cargo")
            .args(["tree", "--color", "never", "--locked", "--edges", "normal"])
            .args(["--prefix", "none"])
            .args(["--format", "{p}", "--package", name, "--target", target])
            .current_dir(source)
            .output()
            .map_err(|err| invalid(format!("cannot start cargo: {err}")))?;
        if !output.status.success() {
            return Err(invalid(format!(
                "cargo tree for {target}: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let refuse = || invalid(format!("the crate {line:?} is not from crates.io"));
            let line = line.strip_suffix(" (*)").unwrap_or(line);
            let mut words = line.splitn(3, ' ');
            let (Some(crate_name), Some(version)) = (words.next(), words.next()) else {
                return Err(refuse());
            };
            let id = CrateId {
                name: crate_name.to_string(),
                version: version.strip_prefix('v').ok_or_else(refuse)?.to_string(),
            };
            let origin = words.next().unwrap_or_default();
            let origin = origin.strip_prefix("(proc-macro)").unwrap_or(origin).trim();
            if origin.is_empty() {
                registry.insert(id);
            } else if origin.starts_with("(/") {
                if id.name == name {
                    root = Some(id.clone());
                }
                local.insert(id.name);
            } else {
                return Err(refuse());
            }
        }
    }
    Ok(ProgramCrates {
        root: root.ok_or_else(|| invalid(format!("no target, or no package {name}")))?,
        registry,
        local,
    })
}

fn binary_crates(path: &Path) -> Result<ProgramCrates> {
    let refuse = |why: String| invalid(format!("{}: {why}", path.display()));
    let bytes = read_bytes_bounded(path, MAX_BINARY_BYTES)?;
    let elf = Elf::parse(&bytes).map_err(|err| refuse(err.to_string()))?;
    let section = elf
        .section_headers
        .iter()
        .find(|section| elf.shdr_strtab.get_at(section.sh_name) == Some(AUDIT_SECTION))
        .and_then(goblin::elf::SectionHeader::file_range)
        .and_then(|range| bytes.get(range))
        .ok_or_else(|| refuse(format!("no section {AUDIT_SECTION}")))?;
    let list = read_bounded(ZlibDecoder::new(section), &path.display().to_string())?;
    let list: AuditList = serde_json::from_slice(&list).map_err(|err| refuse(err.to_string()))?;
    let mut registry = BTreeSet::new();
    let mut local = BTreeSet::new();
    let mut root = None;
    for package in list.packages {
        let id = CrateId {
            name: package.name,
            version: package.version,
        };
        if package.root {
            root = Some(id.clone());
        }
        match package.source.as_str() {
            "crates.io" => {
                registry.insert(id);
            }
            "local" => {
                local.insert(id.name);
            }
            other => {
                return Err(refuse(format!(
                    "the crate {} {} is from {other}, not from crates.io",
                    id.name, id.version
                )));
            }
        }
    }
    Ok(ProgramCrates {
        root: root.ok_or_else(|| refuse("the list names no root".to_string()))?,
        registry,
        local,
    })
}

fn read_bounded(reader: impl Read, name: &str) -> Result<Vec<u8>> {
    let limit = u64::try_from(MAX_TEXT_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| invalid(format!("{name}: {err}")))?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(invalid(format!("{name}: more than {MAX_TEXT_BYTES} bytes")));
    }
    Ok(bytes)
}

/// An old license file can be Latin-1.
fn text_of(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|err| err.into_bytes().into_iter().map(char::from).collect())
        .replace("\r\n", "\n")
        .trim_matches('\n')
        .trim_end()
        .to_string()
}

/// The text of a file that the command does not get from a crate. An empty file is a lost text.
fn read_text(path: &Path) -> Result<String> {
    let text = text_of(read_bytes_bounded(path, MAX_TEXT_BYTES)?);
    if text.is_empty() {
        return Err(invalid(format!("{} is empty", path.display())));
    }
    Ok(text)
}

static LICENSE_NAME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"licen[cs]e|copying|copyright|notice|third.?party"));
static NOTICE_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"copyright|notice|third.?party"));
static CODE_NAME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\.(rs|py|pm|pl|sh|c|h|cc|js|ts|go|json|toml|ya?ml|snap)$"));
static TEST_FOLDER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(tests?|test[-_]?data|benches|examples|fixtures)$"));

fn pattern(text: &str) -> Regex {
    #[expect(
        clippy::unwrap_used,
        reason = "each pattern is a literal of this file, and each test uses it"
    )]
    Regex::new(text).unwrap()
}

/// Whether a program can contain code under the license or the notice in the file `path` of a crate.
fn is_license_file(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let folders: Vec<&str> = path.split('/').collect();
    let Some((name, folders)) = folders.split_last() else {
        return false;
    };
    !CODE_NAME.is_match(name)
        && !folders.iter().any(|folder| TEST_FOLDER.is_match(folder))
        && (LICENSE_NAME.is_match(name) || is_license_folder(folders))
}

/// `LICENSES` of the REUSE specification, or `.licenses`, at the root.
fn is_license_folder(folders: &[&str]) -> bool {
    folders
        .first()
        .is_some_and(|first| first.trim_start_matches('.') == "licenses")
}

/// Whether the file `path` has the license of the crate itself. A file in another folder is only for
/// the code of somebody else in this folder. `.licenses` can have only the texts of earlier owners.
fn is_own_license(path: &str, text: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let folders: Vec<&str> = path.split('/').collect();
    folders.split_last().is_some_and(|(name, folders)| {
        (folders.is_empty() || folders[0] == "licenses")
            && !NOTICE_NAME.is_match(name)
            && text.len() > MIN_LICENSE_BYTES
    })
}

fn has_license(texts: &[NamedText]) -> bool {
    texts
        .iter()
        .any(|text| is_own_license(&text.file, &text.text))
}

/// The folders with a crate below `source`, by the name of the crate. A `Cargo.toml` that is only a
/// template has no name.
fn local_crates(source: &Path) -> Result<HashMap<String, Vec<PathBuf>>> {
    let mut found: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for path in files_below(source, |file| Path::new(file).ends_with("Cargo.toml"))? {
        let text = read_file_bounded(&path, MAX_TEXT_BYTES)?;
        let package = toml::from_str::<Manifest>(&text)
            .ok()
            .and_then(|manifest| manifest.package);
        if let (Some(package), Some(folder)) = (package, path.parent()) {
            let folders = found.entry(package.name).or_default();
            folders.push(folder.to_path_buf());
        }
    }
    Ok(found)
}

fn files_below(folder: &Path, wanted: impl Fn(&str) -> bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let entries = WalkDir::new(folder)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            entry.depth() == 0
                || !entry.file_type().is_dir()
                || !(name == "target" || name == ".git" || TEST_FOLDER.is_match(&name))
        });
    for entry in entries {
        let entry = entry.map_err(|err| invalid(format!("{}: {err}", folder.display())))?;
        if entry.file_type().is_file()
            && let Ok(path) = entry.path().strip_prefix(folder)
            && wanted(&path.to_string_lossy())
        {
            files.push(entry.into_path());
        }
    }
    Ok(files)
}

/// The license files of the root of `source` and of the folder of each crate in `names`.
fn source_texts(source: &Path, names: &BTreeSet<String>) -> Result<Vec<NamedText>> {
    let crates = local_crates(source)?;
    let mut paths = BTreeSet::new();
    for entry in fs::read_dir(source).map_err(io_error(source))? {
        let path = entry.map_err(io_error(source))?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_file() && is_license_file(&name) {
            paths.insert(path);
        }
    }
    for name in names {
        let folders = crates
            .get(name)
            .ok_or_else(|| invalid(format!("{} has no crate {name}", source.display())))?;
        for folder in folders {
            paths.extend(files_below(folder, is_license_file)?);
        }
    }
    let mut texts = Vec::new();
    for path in paths {
        texts.push(NamedText {
            file: path
                .strip_prefix(source)
                .unwrap_or(&path)
                .display()
                .to_string(),
            text: read_text(&path)?,
        });
    }
    if !has_license(&texts) {
        return Err(invalid(format!("{} has no license", source.display())));
    }
    Ok(texts)
}

fn index_path(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match name.len() {
        1 | 2 => format!("{}/{name}", name.len()),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    }
}

/// One attempt. `Err` is a fault of the network.
async fn get_index_once(
    client: &reqwest::Client,
    url: &str,
) -> std::result::Result<Vec<u8>, reqwest::Error> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while bytes.len() <= MAX_TEXT_BYTES
        && let Some(chunk) = response.chunk().await?
    {
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn get_index(client: &reqwest::Client, url: &str) -> Result<String> {
    let mut attempt = 1;
    let bytes = loop {
        match get_index_once(client, url).await {
            Ok(bytes) => break bytes,
            Err(err) if attempt == FETCH_ATTEMPTS => return Err(invalid(err)),
            Err(_) => tokio::time::sleep(FETCH_PAUSE * attempt).await,
        }
        attempt += 1;
    };
    Ok(text_of(read_bounded(bytes.as_slice(), url)?))
}

fn archive_url(registry: CrateRegistry<'_>, id: &CrateId) -> String {
    let CrateId { name, version } = id;
    format!("{}/{name}/{name}-{version}.crate", registry.archives_url)
}

fn read_crate(id: CrateId, archive: &Path) -> Result<CrateTexts> {
    let refuse = |why: String| invalid(format!("{} {}: {why}", id.name, id.version));
    let file = File::open(archive).map_err(io_error(archive))?;
    let mut tar = tar::Archive::new(GzDecoder::new(file).take(MAX_CRATE_BYTES));
    let mut manifest = None;
    let mut texts = Vec::new();
    for entry in tar.entries().map_err(|err| refuse(err.to_string()))? {
        let entry = entry.map_err(|err| refuse(err.to_string()))?;
        let path = entry.path().map_err(|err| refuse(err.to_string()))?;
        // Each path starts with the folder `<name>-<version>`.
        let path: PathBuf = path.components().skip(1).collect();
        let path = path.to_string_lossy().into_owned();
        if !entry.header().entry_type().is_file() {
            continue;
        }
        if path == "Cargo.toml" {
            manifest = Some(text_of(read_bounded(entry, &path)?));
        } else if is_license_file(&path) {
            let text = text_of(read_bounded(entry, &path)?);
            texts.push(NamedText { file: path, text });
        }
    }
    texts.sort_by(|a, b| a.file.cmp(&b.file));
    let manifest = manifest.ok_or_else(|| refuse("no Cargo.toml".to_string()))?;
    let manifest: Manifest = toml::from_str(&manifest).map_err(|err| refuse(err.to_string()))?;
    let package = manifest
        .package
        .ok_or_else(|| refuse("Cargo.toml has no package".to_string()))?;
    let string = |value: Option<toml::Value>| Some(value?.as_str()?.to_string());
    Ok(CrateTexts {
        license: string(package.license),
        repository: string(package.repository),
        texts,
        id,
    })
}

async fn fetch_crate(
    client: &reqwest::Client,
    registry: CrateRegistry<'_>,
    id: CrateId,
    work: &Path,
) -> Result<CrateTexts> {
    let CrateId { name, version } = &id;
    let safe = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
    };
    if !safe(name) || !safe(version) {
        return Err(invalid(format!("not a crate: {name:?} {version:?}")));
    }
    let index_url = format!("{}/{}", registry.index_url, index_path(name));
    let checksum = get_index(client, &index_url)
        .await?
        .lines()
        .filter_map(|line| serde_json::from_str::<IndexLine>(line).ok())
        .find(|line| line.vers == *version)
        .ok_or_else(|| invalid(format!("{index_url} has no version {version}")))?
        .cksum;
    let urls = [archive_url(registry, &id)];
    let archive =
        fetch_verified_archive(client, &urls, &checksum, work, ".crate", work, &[]).await?;
    let texts = read_crate(id, &archive)?;
    fs::remove_file(&archive).map_err(io_error(&archive))?;
    Ok(texts)
}

/// The form of a repository URL without its suffixes, because the crates of one repository write it
/// in different ways.
fn repository_key(url: &str) -> &str {
    let url = url.split("/tree/").next().unwrap_or(url);
    let url = url.trim_end_matches('/');
    url.strip_suffix(".git").unwrap_or(url)
}

/// Add the texts of `index.toml` to each crate that has none.
fn add_missing_texts(crates: &mut [CrateTexts], folder: &Path) -> Result<()> {
    let path = folder.join("index.toml");
    let index: TextIndex = toml::from_str(&read_file_bounded(&path, MAX_TEXT_BYTES)?)
        .map_err(|err| invalid(format!("{}: {err}", path.display())))?;
    let entries: HashMap<(&str, &str), &RepositoryTexts> = index
        .repository
        .iter()
        .map(|entry| ((entry.url.as_str(), entry.license.as_str()), entry))
        .collect();
    let mut missing = Vec::new();
    for found in crates.iter_mut().filter(|found| !has_license(&found.texts)) {
        let license = found.license.as_deref().unwrap_or_default();
        let repository = repository_key(found.repository.as_deref().unwrap_or_default());
        let Some(entry) = entries.get(&(repository, license)) else {
            missing.push(format!(
                "{} {} has no license text (license {license:?}, repository {repository:?}): {} needs an entry",
                found.id.name,
                found.id.version,
                path.display()
            ));
            continue;
        };
        let mut has_license = false;
        for name in &entry.texts {
            let text = read_text(&folder.join(name))?;
            has_license |= is_own_license(name, &text);
            let file = format!("from {}", entry.source);
            found.texts.push(NamedText { file, text });
        }
        for name in &entry.notices {
            let text = read_text(&folder.join(name))?;
            let file = format!("notice from {}", entry.source);
            found.texts.push(NamedText { file, text });
        }
        if !has_license {
            missing.push(format!(
                "{} {} has no license text: the entry {} of {} gives none",
                found.id.name,
                found.id.version,
                entry.url,
                path.display()
            ));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(CatalogError::Validation(missing))
    }
}

fn plain_text(html: &str) -> String {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<head>.*?</head>|<[^>]*>"));
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| pattern(r"&(#x?[0-9A-Fa-f]+|[a-z]+);"));
    static BLANK: LazyLock<Regex> = LazyLock::new(|| pattern(r"\n\s*\n"));
    let text = HIDDEN.replace_all(html, "");
    let text = ESCAPE.replace_all(&text, |found: &regex::Captures<'_>| {
        let code = match &found[1] {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "nbsp" => Some(' '),
            name => name
                .strip_prefix("#x")
                .map(|hex| u32::from_str_radix(hex, 16))
                .or_else(|| Some(name.strip_prefix('#')?.parse()))
                .and_then(std::result::Result::ok)
                .and_then(char::from_u32),
        };
        code.map_or_else(|| found[0].to_string(), String::from)
    });
    BLANK.replace_all(&text, "\n\n").trim().to_string()
}

/// The notices of the standard library, and each license text that they name.
fn rust_texts(rust: &RustToolchain) -> Result<Vec<NamedText>> {
    let file = "COPYRIGHT-library.html";
    let notices = plain_text(&read_file_bounded(&rust.docs.join(file), MAX_TEXT_BYTES)?);
    let folder = rust.docs.join("licenses");
    let mut licenses = BTreeMap::new();
    for entry in fs::read_dir(&folder).map_err(io_error(&folder))? {
        let path = entry.map_err(io_error(&folder))?.path();
        let license = path.file_stem().unwrap_or_default().to_string_lossy();
        if notices.contains(&*license) {
            let text = read_text(&path)?;
            licenses.insert(format!("{license}.txt"), text);
        }
    }
    if licenses.is_empty() {
        return Err(invalid(format!("{} names no license", folder.display())));
    }
    Ok(std::iter::once((file.to_string(), notices))
        .chain(licenses)
        .map(|(file, text)| NamedText { file, text })
        .collect())
}

/// A crate must not add a line to the lists of the file.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// The different texts, each with the number that the lists of the file name.
#[derive(Default)]
struct Texts {
    numbers: HashMap<String, usize>,
    ordered: Vec<String>,
}

impl Texts {
    fn list(&mut self, texts: Vec<NamedText>) -> String {
        let mut lines = String::new();
        for NamedText { file, text } in texts {
            let number = *self.numbers.entry(text).or_insert_with_key(|text| {
                self.ordered.push(text.clone());
                self.ordered.len()
            });
            lines += &format!("    [{number}] {}\n", one_line(&file));
        }
        lines
    }
}

/// The complete file with the license texts of a program. The error of a crate without a text names
/// each such crate.
pub async fn license_texts(input: &LicenseTextsInput<'_>) -> Result<String> {
    let (program, has_musl) = match input.program {
        Program::Package { name, targets } => (
            package_crates(input.source, name, targets)?,
            targets.iter().any(|target| target.contains("musl")),
        ),
        Program::Binary(path) => (binary_crates(path)?, false),
    };
    let client = build_http_client(TIMEOUT_SECS)?;
    let work = tempfile::tempdir().map_err(io_error(Path::new("a temporary directory")))?;
    let mut crates: Vec<CrateTexts> = stream::iter(program.registry)
        .map(|id| fetch_crate(&client, input.registry, id, work.path()))
        .buffer_unordered(WORKERS)
        .try_collect()
        .await?;
    crates.sort_by(|a, b| a.id.cmp(&b.id));
    add_missing_texts(&mut crates, input.texts)?;

    let mut texts = Texts::default();
    let CrateId { name, version } = &program.root;
    let mut own = format!("{name} and the data in it\n");
    own += &texts.list(source_texts(input.source, &program.local)?);
    own += &format!(
        "\nThe Rust standard library (texts of {})\n",
        input.rust.version
    );
    own += &texts.list(rust_texts(input.rust)?);
    if has_musl {
        let text = read_text(&input.texts.join("musl.txt"))?;
        own += "\nmusl, in the programs for Linux\n";
        own += &texts.list(vec![NamedText {
            file: "COPYRIGHT".to_string(),
            text,
        }]);
    }
    let mut list = String::new();
    let mut mpl = String::new();
    for found in crates {
        let CrateId { name, version } = &found.id;
        let license = one_line(found.license.as_deref().unwrap_or("see its text"));
        let url = archive_url(input.registry, &found.id);
        if license.contains(MPL) {
            mpl += &format!("{name} {version}\n    {url}\n");
        }
        list += &format!("{name} {version}, {license}\n    {url}\n");
        list += &texts.list(found.texts);
    }

    let rule = "=".repeat(78);
    let mut out = format!(
        "License texts of {name} {version}\n\n\
         {name} contains the parts below. A number in brackets is the number of a text\n\
         at the end of this file. A license with OR gives a choice, and one license of\n\
         the choice is sufficient.\n\n\
         {rule}\nParts\n{rule}\n\n{own}\n"
    );
    if !mpl.is_empty() {
        out += &format!(
            "{rule}\nSource code under the Mozilla Public License 2.0\n{rule}\n\n\
             The source code of these crates is available under the terms of the Mozilla\n\
             Public License 2.0, at no charge, at these URLs. We did not change it.\n\n{mpl}\n"
        );
    }
    out += &format!("{rule}\nCrates\n{rule}\n\n{list}\n{rule}\nTexts\n{rule}\n");
    for (number, text) in (1..).zip(&texts.ordered) {
        write!(out, "\n[{number}] {}\n\n{text}\n", "-".repeat(70))
            .map_err(|err| invalid(err.to_string()))?;
    }
    Ok(out)
}
