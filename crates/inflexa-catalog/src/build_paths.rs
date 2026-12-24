//! The check for a path of the build machine in the compiled R code of the built packages.
//!
//! `tools:::makeLazyLoadDB` of R writes `<name>.rdb`, compressed records one after the other, and
//! `<name>.rdx`, their index. A conda install corrects the build prefix in a text file and in a
//! binary file, but not in compressed data.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use bzip2::read::BzDecoder;
use flate2::read::{GzDecoder, ZlibDecoder};
use inflexa_pkg::bounded::Bounded;
use inflexa_pkg::error::sanitize_single_line;
use inflexa_pkg::materialize::conda::read_conda_info_file_bounded;
use inflexa_pkg::rendered::RENDERED_RECIPE;
use lzma_rust2::Lzma2Reader;
use serde::Deserialize;

use crate::dag_plan::MAX_RECIPE_BYTES;
use crate::manifest::parse_archive_entry;
use crate::{CatalogError, Result, read_file_bounded};

const LIBRARY: &str = "lib/R/library";
/// The start of the name that rattler-build gives to the folder of one build.
const BUILD_DIR_NAME: &str = "/rattler-build_";
/// The variable whose record `share/R/nspackloader.R` filters out when R loads a package.
const NAMESPACE: &str = ".__NAMESPACE__.";

/// The start of a reference to an environment: the type 247 (`PERSISTSXP`) and a vector of one string,
/// the name that `makeLazyLoadDB` gives to the environment.
const ENVIRONMENT_REFERENCE: &[u8] = b"\0\0\0\xf7\0\0\0\0\0\0\0\x01";

const MAX_SPECS_BYTES: usize = 64 * 1024 * 1024;
/// The largest index of the channel has 98629 bytes (2026-12-23). An item of 4 bytes becomes an
/// `Object` of 56 bytes.
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
/// A record that the check reads as an object, and not as a stream of bytes.
const MAX_OBJECT_BYTES: usize = 1024 * 1024;
const BLOCK_BYTES: usize = 1024 * 1024;
/// A path has at most 4096 bytes on Linux.
const OVERLAP_BYTES: usize = 4096;
/// `R_compress3` of R compresses with the LZMA2 preset 6, whose dictionary has 8 MiB.
const LZMA2_DICT_BYTES: u32 = 8 * 1024 * 1024;
/// Each thread holds one block and one LZMA2 dictionary.
const MAX_THREADS: usize = 4;
const MAX_DEPTH: usize = 64;

type Checked<T> = std::result::Result<T, String>;

/// What the check read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BuildPathsSummary {
    pub packages: usize,
    pub files: usize,
    pub records: usize,
}

impl fmt::Display for BuildPathsSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "check-build-paths: {} packages, {} files of R objects, {} records: no path of the build machine",
            self.packages, self.files, self.records
        )
    }
}

#[derive(Default)]
struct PackageResult {
    files: usize,
    records: usize,
    findings: Vec<String>,
    errors: Vec<String>,
}

/// Read each package of `specs` (the rows of `verify-manifest --write-specs`) from its folder in
/// `pkg_cache`, and fail with each object that holds a path of its build.
pub fn check_build_paths(pkg_cache: &Path, specs: &Path) -> Result<BuildPathsSummary> {
    let specs_text = read_file_bounded(specs, MAX_SPECS_BYTES)?;
    let packages: BTreeSet<String> = specs_text
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut columns = line.split('\t');
            let entry = [columns.next(), columns.next()].map(Option::unwrap_or_default);
            let entry = parse_archive_entry(&entry.join("/"), "--specs")?;
            Ok(format!("{}-{}-{}", entry.name, entry.version, entry.build))
        })
        .collect::<Result<_>>()?;
    let packages: Vec<String> = packages.into_iter().collect();
    let results: Vec<Mutex<PackageResult>> = packages.iter().map(|_| Mutex::default()).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(MAX_THREADS));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let (Some(package), Some(slot)) = (packages.get(index), results.get(index))
                    else {
                        return;
                    };
                    let result = check_package(&pkg_cache.join(package));
                    *slot.lock().unwrap_or_else(|err| err.into_inner()) = result;
                }
            });
        }
    });

    let mut summary = BuildPathsSummary {
        packages: packages.len(),
        ..BuildPathsSummary::default()
    };
    let mut errors = Vec::new();
    let mut has_finding = false;
    for (package, result) in packages.iter().zip(results) {
        let result = result.into_inner().unwrap_or_else(|err| err.into_inner());
        summary.files += result.files;
        summary.records += result.records;
        has_finding |= !result.findings.is_empty();
        let of_package = result.findings.into_iter().chain(result.errors);
        errors
            .extend(of_package.map(|error| format!("{package}: {}", sanitize_single_line(&error))));
    }
    if errors.is_empty() {
        return Ok(summary);
    }
    if has_finding {
        errors.push(ADVICE.to_string());
    }
    Err(CatalogError::Validation(errors))
}

const ADVICE: &str = "what to do: the package computes each of these objects while it installs, and the path does not exist at run time. Correct the package with one more patch in `override_for` of crates/inflexa-r-recipes/src/sysreqs.rs that makes the assignment of the object a `delayedAssign`. R then computes the object at its first use. This check has no list of exceptions";

fn check_package(dir: &Path) -> PackageResult {
    let mut result = PackageResult::default();
    let databases = match databases(dir) {
        Ok(databases) => databases,
        Err(err) => {
            result.errors.push(err);
            return result;
        }
    };
    if databases.is_empty() {
        return result;
    }
    let root = match build_root(dir) {
        Ok(root) => root,
        Err(err) => {
            result.errors.push(format!("{RENDERED_RECIPE}: {err}"));
            return result;
        }
    };
    for database in databases {
        result.files += 1;
        match check_database(dir, &database, root.as_bytes()) {
            Ok((records, findings)) => {
                result.records += records;
                result.findings.extend(findings);
            }
            Err(err) => result.errors.push(format!("{database}: {err}")),
        }
    }
    result
}

/// The sorted names in `dir`, and an empty list when `dir` is absent.
fn entries(dir: &Path, path: &str) -> Checked<Vec<String>> {
    let failed = |err: std::io::Error| format!("{path}: {err}");
    let is_dir = match fs::symlink_metadata(dir.join(path)) {
        Ok(metadata) => metadata.is_dir(),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(failed(err)),
    };
    if !is_dir {
        return Err(format!("{path}: not a folder"));
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir.join(path)).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        names.push(
            name.into_string()
                .map_err(|name| format!("{path}: the name {name:?} is not UTF-8"))?,
        );
    }
    names.sort_unstable();
    Ok(names)
}

/// The paths without extension of the R objects that an install computes: the code, `sysdata`, and
/// the data sets. `help/` holds the build path in each package, and nothing reads it as a path.
fn databases(dir: &Path) -> Checked<Vec<String>> {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir()) {
        return Err("the package has no folder in the package cache".to_string());
    }
    let mut found = Vec::new();
    for package in entries(dir, LIBRARY)? {
        let is_file = |of: fs::Metadata| of.is_file();
        if fs::symlink_metadata(dir.join(LIBRARY).join(&package)).is_ok_and(is_file) {
            continue;
        }
        for folder in ["R", "data"] {
            let folder = format!("{LIBRARY}/{package}/{folder}");
            let names: BTreeSet<String> = entries(dir, &folder)?
                .iter()
                .filter_map(|name| {
                    name.strip_suffix(".rdb")
                        .or_else(|| name.strip_suffix(".rdx"))
                })
                .map(|name| format!("{folder}/{name}"))
                .collect();
            found.extend(names);
        }
    }
    Ok(found)
}

#[derive(Deserialize)]
struct Rendered {
    build_configuration: BuildConfiguration,
}

#[derive(Deserialize)]
struct BuildConfiguration {
    directories: Directories,
}

#[derive(Deserialize)]
struct Directories {
    build_dir: String,
}

/// The start of the path of each build on the machine that built the package. An archive can also
/// hold the path of the build of a dependency.
fn build_root(dir: &Path) -> Checked<String> {
    let path = Path::new("recipe/rendered_recipe.yaml");
    let package = dir.file_name().unwrap_or_default().to_string_lossy();
    let text = read_conda_info_file_bounded(dir, path, MAX_RECIPE_BYTES, &package)
        .map_err(|err| err.to_string())?;
    let rendered: Rendered = yaml_serde::from_str(&text).map_err(|err| err.to_string())?;
    let build_dir = rendered.build_configuration.directories.build_dir;
    build_dir
        .rfind(BUILD_DIR_NAME)
        .filter(|_| build_dir.starts_with('/'))
        .map(|at| build_dir[..at + BUILD_DIR_NAME.len()].to_string())
        .ok_or_else(|| {
            format!(
                "build_dir is {build_dir:?}, and not an absolute path with `{BUILD_DIR_NAME}`: the check does not know the path of the build"
            )
        })
}

fn open_regular(path: &Path) -> Checked<File> {
    let metadata = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    if !metadata.is_file() {
        return Err("not a regular file".to_string());
    }
    File::open(path).map_err(|err| err.to_string())
}

/// The number of the records of one database, and its findings. A record that the check cannot read
/// makes the database an error: the package is damaged, thus somebody must build it again.
fn check_database(dir: &Path, database: &str, root: &[u8]) -> Checked<(usize, Vec<String>)> {
    let open = |extension: &str| {
        open_regular(&dir.join(format!("{database}.{extension}")))
            .map_err(|err| format!(".{extension}: {err}"))
    };
    let index = open("rdx")?;
    let mut data = open("rdb")?;
    let index = Index::read(index).map_err(|err| format!(".rdx: {err}"))?;

    let namespace = index.namespace(&mut data)?;
    let mut found: Vec<(&Record, String)> = Vec::new();
    for record in &index.records {
        let mut path = None;
        index.scan(&mut data, record, |window, end| {
            if path.is_none() {
                path = find(window, root)
                    .filter(|at| *at < end)
                    .map(|at| shown_path(&window[at..]));
            }
        })?;
        let Some(path) = path else { continue };
        if !index.is_left_out(&mut data, record, namespace.as_deref())? {
            found.push((record, path));
        }
    }
    let mut findings = Vec::new();
    if !found.is_empty() {
        let holders = index.holders(&mut data)?;
        findings.extend(found.iter().map(|(record, path)| {
            format!(
                "{database}.rdb: {} holds {path}",
                described(record, &holders)
            )
        }));
    }
    Ok((index.records.len(), findings))
}

fn find(window: &[u8], needle: &[u8]) -> Option<usize> {
    let mut from = 0;
    let first = *needle.first()?;
    while let Some(at) = window[from..].iter().position(|byte| *byte == first) {
        from += at;
        if window[from..].starts_with(needle) {
            return Some(from);
        }
        from += 1;
    }
    None
}

/// The path at the start of `bytes`. The host prefix of a build has a name of more than 200 bytes.
fn shown_path(bytes: &[u8]) -> String {
    const SHOWN: usize = 48;
    let end = bytes
        .iter()
        .position(|byte| !(b' '..=b'~').contains(byte))
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end])
        .split('/')
        .map(|part| match part.get(..SHOWN) {
            Some(start) if part.len() > SHOWN => format!("{start}..."),
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The variables of the package that lead to `record`: `env::83` tells nothing to a person.
fn described(record: &Record, holders: &BTreeMap<String, BTreeSet<Owner>>) -> String {
    let Owner::Environment(environment) = &record.owner else {
        return format!("the object `{}`", record.owner.name());
    };
    let mut variables = BTreeSet::new();
    let mut seen = BTreeSet::from([environment.as_str()]);
    let mut next = vec![environment.as_str()];
    while let Some(name) = next.pop() {
        for holder in holders.get(name).into_iter().flatten() {
            match holder {
                Owner::Variable(variable) if variable != NAMESPACE => {
                    variables.insert(format!("`{variable}`"));
                }
                Owner::Variable(_) => {}
                Owner::Environment(of) => {
                    if seen.insert(of) {
                        next.push(of);
                    }
                }
            }
        }
    }
    const NAMED: usize = 5;
    let others = variables.len().saturating_sub(NAMED);
    let named: Vec<String> = variables.into_iter().take(NAMED).collect();
    match (named.is_empty(), others) {
        (true, _) => format!("the environment {environment}"),
        (false, 0) => format!(
            "the environment {environment} of the object {}",
            named.join(", ")
        ),
        (false, _) => format!(
            "the environment {environment} of the object {} and {others} more",
            named.join(", ")
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Variable(String),
    Environment(String),
}

impl Owner {
    fn name(&self) -> &str {
        match self {
            Self::Variable(name) | Self::Environment(name) => name,
        }
    }
}

#[derive(Debug)]
struct Record {
    owner: Owner,
    position: u64,
    length: u64,
    /// A part of a divided record. `makeLazyLoadDB` divides the record of a source file, and no
    /// other one, into its bindings and its text.
    is_divided: bool,
}

impl Record {
    fn environment(&self) -> Option<&str> {
        match &self.owner {
            Owner::Environment(name) => Some(name),
            Owner::Variable(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Compression {
    None,
    Zlib,
    /// bzip2 or xz: the byte after the size of a record names its form.
    Named,
}

struct Index {
    compression: Compression,
    records: Vec<Record>,
}

impl Index {
    fn read(file: File) -> Checked<Self> {
        let mut bytes = Vec::new();
        Bounded::new(GzDecoder::new(file), MAX_INDEX_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|err| err.to_string())?;
        let index = parse(&bytes)?;
        let compression = match index.element("compressed").map(|of| &of.value) {
            Some(Value::Numbers(of)) if of[..] == [0.0] => Compression::None,
            Some(Value::Numbers(of)) if of[..] == [1.0] => Compression::Zlib,
            Some(Value::Numbers(of)) if of[..] == [2.0] || of[..] == [3.0] => Compression::Named,
            other => return Err(format!("unknown compression {other:?}")),
        };
        let mut records = Vec::new();
        for (section, owner) in [
            ("variables", Owner::Variable as fn(String) -> Owner),
            ("references", Owner::Environment),
        ] {
            let of = index
                .element(section)
                .ok_or_else(|| format!("no `{section}`"))?;
            for (name, key) in of.named_elements()? {
                let (parts, is_divided) = match (key.element("eagerKey"), key.element("lazyKeys")) {
                    (Some(eager), Some(lazy)) => {
                        let lazy = lazy.named_elements()?.into_iter().map(|(_, key)| key);
                        (std::iter::once(eager).chain(lazy).collect(), true)
                    }
                    _ => (vec![key], false),
                };
                for part in parts {
                    let (position, length) = position(part)
                        .ok_or_else(|| format!("the key of `{name}` is not a position"))?;
                    records.push(Record {
                        owner: owner(name.to_string()),
                        position,
                        length,
                        is_divided,
                    });
                }
            }
        }
        Ok(Self {
            compression,
            records,
        })
    }

    /// Give the bytes of `record` in windows. A match must start before the second argument, thus
    /// it is in one window only, and a match of up to `OVERLAP_BYTES` is complete in it.
    fn scan(
        &self,
        data: &mut File,
        record: &Record,
        mut visit: impl FnMut(&[u8], usize),
    ) -> Checked<()> {
        let failed = |err: String| format!(".rdb: the record of `{}`: {err}", record.owner.name());
        let bytes = data
            .metadata()
            .map_err(|err| failed(err.to_string()))?
            .len();
        if record.position.saturating_add(record.length) > bytes {
            return Err(failed("it is not complete in the file".to_string()));
        }
        data.seek(SeekFrom::Start(record.position))
            .map_err(|err| failed(err.to_string()))?;
        let (size, mut reader) = self
            .open(data.take(record.length), record.length)
            .map_err(failed)?;
        let mut window: Vec<u8> = Vec::new();
        let mut left = size;
        while left > 0 {
            let block = left.min(BLOCK_BYTES as u64);
            let got = reader
                .by_ref()
                .take(block)
                .read_to_end(&mut window)
                .map_err(|err| failed(err.to_string()))? as u64;
            if got < block {
                return Err(failed(format!("it has less than its {size} bytes")));
            }
            left -= got;
            let end = if left == 0 {
                window.len()
            } else {
                window.len().saturating_sub(OVERLAP_BYTES)
            };
            visit(&window, end);
            window.drain(..end);
        }
        let past = reader
            .read(&mut [0])
            .map_err(|err| failed(err.to_string()))?;
        if past > 0 {
            return Err(failed(format!("it has more than its {size} bytes")));
        }
        Ok(())
    }

    /// The size that a record claims, and the reader of its bytes.
    fn open<'a>(&self, mut raw: impl Read + 'a, length: u64) -> Checked<(u64, Box<dyn Read + 'a>)> {
        let mut size = [0; 4];
        let mut form = [0; 1];
        let compression = self.compression;
        if !matches!(compression, Compression::None) {
            raw.read_exact(&mut size).map_err(|err| err.to_string())?;
        }
        let size = u64::from(u32::from_be_bytes(size));
        Ok(match compression {
            Compression::None => (length, Box::new(raw)),
            Compression::Zlib => (size, Box::new(ZlibDecoder::new(raw))),
            Compression::Named => {
                raw.read_exact(&mut form).map_err(|err| err.to_string())?;
                match form {
                    [b'Z'] => (
                        size,
                        Box::new(Lzma2Reader::new(raw, LZMA2_DICT_BYTES, None)),
                    ),
                    [b'2'] => (size, Box::new(BzDecoder::new(raw))),
                    // R stores a record that does not get smaller as it is.
                    [b'0'] => (size, Box::new(raw)),
                    [other] => {
                        return Err(format!("unknown compression {:?}", char::from(other)));
                    }
                }
            }
        })
    }

    /// The object of `record`, and `None` when it is not a small object of the simple types.
    fn object(&self, data: &mut File, record: &Record) -> Checked<Option<Object>> {
        let mut bytes = Vec::new();
        self.scan(data, record, |window, end| {
            let room = (MAX_OBJECT_BYTES + 1).saturating_sub(bytes.len());
            bytes.extend_from_slice(&window[..end.min(room)]);
        })?;
        if bytes.len() > MAX_OBJECT_BYTES {
            return Ok(None);
        }
        Ok(parse(&bytes).ok())
    }

    /// The name of the environment behind `.__NAMESPACE__.`.
    fn namespace(&self, data: &mut File) -> Checked<Option<String>> {
        let Some(record) = self
            .records
            .iter()
            .find(|record| matches!(&record.owner, Owner::Variable(name) if name == NAMESPACE))
        else {
            return Ok(None);
        };
        match self.object(data, record)?.map(|object| object.value) {
            Some(Value::Environment(name)) => Ok(Some(name)),
            other => Err(format!(
                ".rdb: `{NAMESPACE}` is not an environment: {other:?}"
            )),
        }
    }

    /// Whether the check does not report a path of `record`: it is the namespace record, or the
    /// source file of a function. R shows the name of a source file, and its text has a `#line` with
    /// the path of each file. Nothing opens the path or runs the text.
    fn is_left_out(
        &self,
        data: &mut File,
        record: &Record,
        namespace: Option<&str>,
    ) -> Checked<bool> {
        let Some(environment) = record.environment() else {
            return Ok(false);
        };
        if record.is_divided || Some(environment) == namespace {
            return Ok(true);
        }
        let object = self.object(data, record)?;
        let class = object
            .as_ref()
            .and_then(|object| object.element("attributes"))
            .and_then(|attributes| attributes.element("class"));
        Ok(class.is_some_and(|class| {
            matches!(&class.value, Value::Strings(names) if names.iter().any(|name| name == "srcfile"))
        }))
    }

    /// The owners of the records that refer to each environment.
    fn holders(&self, data: &mut File) -> Checked<BTreeMap<String, BTreeSet<Owner>>> {
        let environments = self.records.iter().filter_map(Record::environment);
        let mut holders: BTreeMap<String, BTreeSet<Owner>> = environments
            .map(|name| (name.to_string(), BTreeSet::new()))
            .collect();
        for record in &self.records {
            self.scan(data, record, |window, end| {
                let mut from = 0;
                while let Some(at) = find(&window[from..], ENVIRONMENT_REFERENCE) {
                    from += at;
                    if from >= end {
                        return;
                    }
                    from += ENVIRONMENT_REFERENCE.len();
                    let name = Parser::new(&window[from..]).string();
                    if let Some(owners) = name.ok().and_then(|name| holders.get_mut(&name)) {
                        owners.insert(record.owner.clone());
                    }
                }
            })?;
        }
        Ok(holders)
    }
}

/// The position and the length of a record.
fn position(key: &Object) -> Option<(u64, u64)> {
    let Value::Numbers(numbers) = &key.value else {
        return None;
    };
    let [position, length] = numbers[..] else {
        return None;
    };
    Some((whole(position)?, whole(length)?))
}

fn whole(number: f64) -> Option<u64> {
    // Each whole number up to 2^53 is exact in an `f64`, and the text of one has no fraction.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if !(0.0..=EXACT).contains(&number) {
        return None;
    }
    number.to_string().parse().ok()
}

/// An object of R, of the types that an index and a source file record have.
#[derive(Debug, Default)]
struct Object {
    value: Value,
    attributes: Vec<(String, Object)>,
}

#[derive(Debug, Default)]
enum Value {
    #[default]
    Null,
    Strings(Vec<String>),
    /// The values of a logical, integer, or double vector.
    Numbers(Vec<f64>),
    List(Vec<Object>),
    /// The name that `makeLazyLoadDB` gives to an environment.
    Environment(String),
    /// A value that the check does not need: a symbol, a namespace, or a base environment.
    Other,
}

impl From<Value> for Object {
    fn from(value: Value) -> Self {
        Self {
            value,
            attributes: Vec::new(),
        }
    }
}

impl Object {
    fn attribute(&self, name: &str) -> Option<&Object> {
        let mut attributes = self.attributes.iter();
        attributes
            .find(|(of, _)| of == name)
            .map(|(_, value)| value)
    }

    fn named_elements(&self) -> Checked<Vec<(&str, &Object)>> {
        let elements = match &self.value {
            Value::Null => return Ok(Vec::new()),
            Value::List(elements) => elements,
            Value::Strings(_) | Value::Numbers(_) | Value::Environment(_) | Value::Other => {
                return Err("not a list".to_string());
            }
        };
        let names = match self.attribute("names").map(|names| &names.value) {
            Some(Value::Strings(names)) => &names[..],
            _ => &[],
        };
        if names.len() != elements.len() {
            return Err("a list without a name for each element".to_string());
        }
        Ok(names.iter().map(String::as_str).zip(elements).collect())
    }

    fn element(&self, name: &str) -> Option<&Object> {
        let elements = self.named_elements().ok()?;
        let mut elements = elements.into_iter();
        elements.find(|(of, _)| *of == name).map(|(_, value)| value)
    }
}

/// Read one object in the XDR form of `serialize()`, version 2 or 3 (R Internals, 1.8).
fn parse(bytes: &[u8]) -> Checked<Object> {
    let mut parser = Parser::new(bytes);
    if parser.take(2)? != b"X\n" {
        return Err("not an object of R in the XDR form".to_string());
    }
    let version = parser.integer()?;
    parser.take(8)?;
    match version {
        2 => {}
        3 => {
            let encoding = parser.length()?;
            parser.take(encoding)?;
        }
        _ => return Err(format!("unknown version {version} of the form")),
    }
    parser.object(0)
}

struct Parser<'a> {
    bytes: &'a [u8],
    /// The objects that a later item can name by their number.
    references: Vec<Reference>,
}

#[derive(Clone)]
enum Reference {
    Symbol(String),
    Environment(String),
    Other,
}

impl From<Reference> for Object {
    fn from(reference: Reference) -> Self {
        match reference {
            Reference::Environment(name) => Value::Environment(name).into(),
            Reference::Symbol(_) | Reference::Other => Value::Other.into(),
        }
    }
}

impl<'a> Parser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            references: Vec::new(),
        }
    }

    fn take(&mut self, count: usize) -> Checked<&'a [u8]> {
        let (taken, rest) = self
            .bytes
            .split_at_checked(count)
            .ok_or("the object ends too early")?;
        self.bytes = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Checked<[u8; N]> {
        let bytes = self.take(N)?;
        bytes.try_into().map_err(|_| "a wrong length".to_string())
    }

    fn integer(&mut self) -> Checked<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    /// The number of the elements of a vector. Each one has 4 bytes or more, and a character 1.
    fn length(&mut self) -> Checked<usize> {
        let length = usize::try_from(self.integer()?).map_err(|_| "a negative length")?;
        if length > self.bytes.len() {
            return Err("a vector that is longer than its object".to_string());
        }
        Ok(length)
    }

    fn string(&mut self) -> Checked<String> {
        match self.integer()? & 0xff {
            9 => {}
            other => return Err(format!("type {other} in place of a string")),
        }
        // The length of `NA_character_` is -1.
        if self.bytes.starts_with(&(-1_i32).to_be_bytes()) {
            self.take(4)?;
            return Ok(String::new());
        }
        let length = self.length()?;
        Ok(String::from_utf8_lossy(self.take(length)?).into_owned())
    }

    /// The names that a persistent reference, a package, or a namespace has.
    fn reference_names(&mut self) -> Checked<Vec<String>> {
        if self.integer()? != 0 {
            return Err("a reference with names".to_string());
        }
        (0..self.length()?).map(|_| self.string()).collect()
    }

    fn refer(&mut self, reference: Reference) -> Object {
        self.references.push(reference.clone());
        reference.into()
    }

    /// The symbol that names one value of a pairlist.
    fn tag(&mut self) -> Checked<String> {
        let flags = self.integer()?;
        match flags & 0xff {
            1 => {
                let name = self.string()?;
                self.references.push(Reference::Symbol(name.clone()));
                Ok(name)
            }
            255 => match self.referred(flags)? {
                Reference::Symbol(name) => Ok(name),
                Reference::Environment(_) | Reference::Other => {
                    Err("a name that is not a symbol".to_string())
                }
            },
            other => Err(format!("type {other} in place of a name")),
        }
    }

    fn referred(&mut self, flags: i32) -> Checked<Reference> {
        let number = match flags >> 8 {
            0 => self.integer()?,
            number => number,
        };
        usize::try_from(number)
            .ok()
            .and_then(|number| self.references.get(number.checked_sub(1)?))
            .cloned()
            .ok_or_else(|| format!("no reference {number}"))
    }

    fn attributes(&mut self, depth: usize) -> Checked<Vec<(String, Object)>> {
        let mut attributes = Vec::new();
        loop {
            match self.integer()? & 0xfff {
                0xfe => return Ok(attributes),
                // A pairlist with a name and with no attributes of its own.
                0x402 => attributes.push((self.tag()?, self.object(depth)?)),
                other => return Err(format!("the flags {other:#x} in the attributes")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Checked<Object> {
        if depth > MAX_DEPTH {
            return Err("an object that is too deep".to_string());
        }
        let flags = self.integer()?;
        let value = match flags & 0xff {
            254 => return Ok(Object::default()),
            // The empty, the base, and the global environment, and the base namespace.
            241 | 242 | 253 | 250 => return Ok(Value::Other.into()),
            255 => return Ok(self.referred(flags)?.into()),
            1 => {
                let name = self.string()?;
                return Ok(self.refer(Reference::Symbol(name)));
            }
            247 => {
                let mut names = self.reference_names()?;
                let name = names.pop().filter(|_| names.is_empty());
                let name = name.ok_or("a persistent reference without one name")?;
                return Ok(self.refer(Reference::Environment(name)));
            }
            248 | 249 => {
                self.reference_names()?;
                return Ok(self.refer(Reference::Other));
            }
            10 | 13 => Value::Numbers(
                (0..self.length()?)
                    .map(|_| self.integer().map(f64::from))
                    .collect::<Checked<_>>()?,
            ),
            14 => Value::Numbers(
                (0..self.length()?)
                    .map(|_| Ok(f64::from_be_bytes(self.array()?)))
                    .collect::<Checked<_>>()?,
            ),
            16 => Value::Strings(
                (0..self.length()?)
                    .map(|_| self.string())
                    .collect::<Checked<_>>()?,
            ),
            19 => Value::List(
                (0..self.length()?)
                    .map(|_| self.object(depth + 1))
                    .collect::<Checked<_>>()?,
            ),
            other => return Err(format!("the type {other} is not in an index")),
        };
        let attributes = if flags & 0x200 == 0 {
            Vec::new()
        } else {
            self.attributes(depth + 1)?
        };
        Ok(Object { value, attributes })
    }
}
