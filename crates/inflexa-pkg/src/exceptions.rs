//! The reader of `check-exceptions.toml`: the failures of `elf-audit` and `load-check` that a person
//! examined and accepted. One row is one failure of one file of one package on one platform.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use rattler_conda_types::Subdir;
use serde::Deserialize;
use uv_normalize::PackageName;

use crate::config::{DEFAULT_BIOCONDA_CHANNEL, DEFAULT_CONDA_FORGE_CHANNEL, is_supported_platform};
use crate::error::{PkgError, Result, read_file_bounded};
use crate::load_check::{
    CHILD_OUTPUT_INDENT, CheckFailure, PrefixReader, conda_files, is_init_module_file,
    python_module_stem,
};
use crate::lockfile::normalize_lexical_path;

const MAX_EXCEPTIONS_BYTES: usize = 4 * 1024 * 1024;
const TRACEBACK_HEADER: &str = "Traceback (most recent call last):";
const FRAME_FILE: &str = "  File \"";
const REPEATED_FRAMES: &str = "  [Previous line repeated ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Check {
    ElfAudit,
    LoadCheck,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub check: Check,
    pub platform: Subdir,
    pub prefix: PathBuf,
    pub package: String,
    pub file: String,
    pub failure: String,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExceptionsFile {
    #[serde(default)]
    exception: Vec<Exception>,
}

pub fn read_exceptions(path: &Path) -> Result<Vec<Exception>> {
    let text = read_file_bounded(path, MAX_EXCEPTIONS_BYTES)?;
    let mut file: ExceptionsFile = toml::from_str(&text).map_err(|err| {
        PkgError::Usage(format!(
            "invalid exceptions file `{}`: {err}",
            path.display()
        ))
    })?;
    for row in &mut file.exception {
        if row.check == Check::LoadCheck {
            row.failure = failure_text(&row.failure);
        }
    }
    let mut seen = HashSet::new();
    for row in &file.exception {
        let problem = if !is_supported_platform(row.platform) {
            Some("the platform is not supported")
        } else if !row.prefix.is_absolute() {
            Some("the prefix is not an absolute path")
        } else if row.file.is_empty()
            || !Path::new(&row.file)
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            Some("the file is not a path in the prefix")
        } else if row.check == Check::LoadCheck && load_target(&row.file).is_none() {
            Some("`load-check` rows are for a program in `bin/` or a Python module")
        } else if row.failure.trim().is_empty() || row.reason.trim().is_empty() {
            Some("the failure or the reason is empty")
        } else if !seen.insert((
            row.check,
            row.platform,
            &row.prefix,
            &row.file,
            &row.failure,
        )) {
            Some("the same failure has two rows")
        } else {
            None
        };
        if let Some(problem) = problem {
            return Err(PkgError::Usage(format!(
                "invalid exceptions file `{}`: {problem} (package `{}`, file `{}`)",
                path.display(),
                row.package,
                row.file
            )));
        }
    }
    Ok(file.exception)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoadTarget {
    Program,
    PythonModule(String),
}

/// What `load-check` runs for a file: the program, or the module that Python imports from it.
pub(crate) fn load_target(file: &str) -> Option<LoadTarget> {
    let parts: Vec<&str> = file.split('/').collect();
    match parts.as_slice() {
        ["bin", _] => Some(LoadTarget::Program),
        ["lib", python, "site-packages", packages @ .., name] if python.starts_with("python") => {
            let mut module = packages.to_vec();
            if !is_init_module_file(name) {
                module.push(python_module_stem(name)?);
            }
            (!module.is_empty()).then(|| LoadTarget::PythonModule(module.join(".")))
        }
        _ => None,
    }
}

/// The text of a failure that a row compares: the detail without the indent of the output of a
/// child process, and without the frames of a Python traceback, whose line numbers change with each
/// version of a dependency. The file of the last frame stays, because CPython names the file of a
/// `SyntaxError` only there. Each other line counts. A failure that is this text already gives the
/// same text, thus a row can hold a copy of the detail.
pub(crate) fn failure_text(detail: &str) -> String {
    let mut text: Vec<String> = Vec::new();
    let mut last_file = None;
    let mut in_frames = false;
    for line in detail.lines() {
        let line = line.strip_prefix(CHILD_OUTPUT_INDENT).unwrap_or(line);
        if in_frames {
            let file = line
                .strip_prefix(FRAME_FILE)
                .and_then(|l| l.split_once('"'));
            if let Some((file, _)) = file {
                last_file = Some(format!("{FRAME_FILE}{file}\""));
                continue;
            }
            if line.starts_with("    ") || line.starts_with(REPEATED_FRAMES) {
                continue;
            }
            text.extend(last_file.take());
        }
        in_frames = line
            .strip_suffix(TRACEBACK_HEADER)
            .is_some_and(|before| before.is_empty() || before.ends_with(": "));
        let line = line.trim_end();
        if !line.is_empty() {
            text.push(line.to_string());
        }
    }
    text.extend(last_file);
    text.join("\n")
}

pub(crate) fn accepted_note(count: usize) -> String {
    if count == 0 {
        String::new()
    } else {
        format!(", accepted failures: {count}")
    }
}

/// The rows of one check that apply to one prefix.
pub(crate) struct PrefixExceptions {
    rows: Vec<Exception>,
    refused: Vec<(Exception, String)>,
    unread: Vec<CheckFailure>,
}

impl PrefixExceptions {
    /// A row applies when its package is in the prefix, because a prefix can have a part of the
    /// catalog. The tests of `inflexa-catalog` refuse a row whose package is not in `pixi.lock`.
    pub(crate) fn for_prefix(all: &[Exception], check: Check, reader: &PrefixReader<'_>) -> Self {
        let mut rows: Vec<Exception> = all
            .iter()
            .filter(|row| row.check == check && row.prefix == reader.roots.prefix)
            .cloned()
            .collect();
        let mut refused = Vec::new();
        let mut unread = Vec::new();
        if !rows.is_empty() {
            let installed = Installed::read(reader, &rows, &mut unread);
            rows.retain(|row| {
                installed.packages.contains(&row.package)
                    && installed.platform.is_none_or(|own| own == row.platform)
            });
            rows = rows
                .into_iter()
                .filter_map(|row| match installed.refusal(&row, reader) {
                    None => Some(row),
                    Some(why) => {
                        refused.push((row, why));
                        None
                    }
                })
                .collect();
        }
        Self {
            rows,
            refused,
            unread,
        }
    }

    /// Takes the failures that have a row out of `failures`. Puts a failure there for each row that
    /// has none, except a row that `can_pass`, and for each record of a package that the check cannot
    /// read.
    pub(crate) fn accept<F: Ord + Clone>(
        self,
        failures: &mut BTreeSet<F>,
        is_failure_of: impl Fn(&Exception, &F) -> bool,
        can_pass: impl Fn(&Exception) -> bool,
        unmet: impl Fn(&Exception, String) -> F,
        unread: impl Fn(CheckFailure) -> F,
    ) -> Vec<F> {
        let mut accepted = Vec::new();
        let mut added: Vec<F> = self
            .refused
            .iter()
            .map(|(row, why)| {
                unmet(
                    row,
                    format!("the exception for `{}` is refused: {why}", row.package),
                )
            })
            .collect();
        for row in &self.rows {
            let found = failures.iter().find(|failure| is_failure_of(row, failure));
            if let Some(failure) = found.cloned() {
                failures.remove(&failure);
                accepted.push(failure);
            } else if !can_pass(row) {
                added.push(unmet(
                    row,
                    format!(
                        "the exception for `{}` has no failure `{}`: correct or delete the row",
                        row.package, row.failure
                    ),
                ));
            }
        }
        failures.extend(added);
        failures.extend(self.unread.into_iter().map(unread));
        accepted
    }
}

/// The packages of a prefix, and the owners of the files that the rows name.
struct Installed {
    platform: Option<Subdir>,
    packages: HashSet<String>,
    conda_owners: HashMap<PathBuf, Vec<(String, String)>>,
    wheel_owners: HashMap<PathBuf, Vec<String>>,
}

impl Installed {
    fn read(reader: &PrefixReader<'_>, rows: &[Exception], unread: &mut Vec<CheckFailure>) -> Self {
        let files: HashSet<&Path> = rows.iter().map(|row| Path::new(&row.file)).collect();
        let named: HashSet<&str> = rows.iter().map(|row| row.package.as_str()).collect();
        let mut installed = Self {
            platform: None,
            packages: HashSet::new(),
            conda_owners: HashMap::new(),
            wheel_owners: HashMap::new(),
        };
        for record in reader.conda_records(unread) {
            let name = record.name().as_normalized().to_string();
            let subdir = Subdir::from_str(&record.repodata_record.package_record.subdir).ok();
            installed.platform = installed
                .platform
                .or(subdir.filter(|subdir| is_supported_platform(*subdir)));
            for file in conda_files(&record).filter(|file| files.contains(file)) {
                let url = record.repodata_record.url.to_string();
                let owners = installed.conda_owners.entry(file.to_path_buf());
                owners.or_default().push((name.clone(), url));
            }
            installed.packages.insert(name);
        }
        for dist_info in reader.dist_infos(unread) {
            let name = dist_info
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split('-').next())
                .and_then(|name| PackageName::from_str(name).ok());
            let Some(name) = name.filter(|name| named.contains(name.as_ref())) else {
                continue;
            };
            installed.packages.insert(name.to_string());
            match reader.wheel_files(&dist_info) {
                Ok(paths) => {
                    for path in paths {
                        // `RECORD` names a file from `site-packages`, also one in `bin/`.
                        let file = normalize_lexical_path(&dist_info.join("..").join(path));
                        if let Ok(file) = file.strip_prefix(reader.roots.prefix)
                            && files.contains(file)
                        {
                            let owners = installed.wheel_owners.entry(file.to_path_buf());
                            owners.or_default().push(name.to_string());
                        }
                    }
                }
                Err(failure) => unread.push(failure),
            }
        }
        installed
    }

    fn refusal(&self, row: &Exception, reader: &PrefixReader<'_>) -> Option<String> {
        if self.platform.is_none() {
            return Some("no conda record names the platform of the prefix".to_string());
        }
        let file = Path::new(&row.file);
        let is_owner = if let Some(owners) = self.conda_owners.get(file) {
            if let Some((_, url)) = owners.iter().find(|(_, url)| !is_upstream(url)) {
                return Some(format!(
                    "we build the package of this file (`{url}`), thus its failure needs a fix"
                ));
            }
            owners.iter().any(|(name, _)| *name == row.package)
        } else {
            let owners = self.wheel_owners.get(file);
            owners.is_some_and(|owners| owners.contains(&row.package))
        };
        if !is_owner {
            return Some("the package does not have this file".to_string());
        }
        if row.check == Check::LoadCheck
            && let Some(LoadTarget::PythonModule(module)) = load_target(&row.file)
        {
            let others = reader.other_module_files(file, &module);
            if !others.is_empty() {
                return Some(format!(
                    "`{module}` is also the module of `{}`",
                    others.join("`, `")
                ));
            }
        }
        None
    }
}

fn is_upstream(url: &str) -> bool {
    [DEFAULT_CONDA_FORGE_CHANNEL, DEFAULT_BIOCONDA_CHANNEL]
        .iter()
        .any(|channel| {
            url.strip_prefix(channel)
                .is_some_and(|rest| rest.starts_with('/'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_target_names_the_program_or_the_module_of_a_file() {
        let module = |name: &str| Some(LoadTarget::PythonModule(name.to_string()));
        assert_eq!(load_target("bin/instmodsh"), Some(LoadTarget::Program));
        let site_packages = "lib/python3.12/site-packages";
        for (file, expected) in [
            ("book/exons.py", module("book.exons")),
            ("matplotlib_inline/__init__.py", module("matplotlib_inline")),
            ("single.py", module("single")),
            (
                "nvidia/lib/libx.cpython-312-x86_64-linux-gnu.so",
                module("nvidia.lib.libx"),
            ),
            ("__init__.py", None),
            ("docs/conf.rst", None),
        ] {
            assert_eq!(
                load_target(&format!("{site_packages}/{file}")),
                expected,
                "{file}"
            );
        }
        for file in [
            "bin/sub/tool",
            "lib/libz.so.1",
            "lib/R/library/x/DESCRIPTION",
        ] {
            assert_eq!(load_target(file), None, "{file}");
        }
    }

    #[test]
    fn failure_text_is_the_detail_without_the_frames_of_a_traceback() {
        let frames = "\n      |   File \"a\", line 1, in <module>\n      |     import y\n      |     ^^^^^^^^\n      |   File \"x\", line 2, in f\n      |     f()\n      |   [Previous line repeated 9 more times]";
        let cases = [
            (
                "process timed out after 30s".to_string(),
                "process timed out after 30s",
            ),
            (
                "terminated by signal 6: error while loading shared libraries: liba.so.1\n      |   what():  no zone\n      | ".to_string(),
                "terminated by signal 6: error while loading shared libraries: liba.so.1\n  what():  no zone",
            ),
            (
                format!("exited with status 1: {TRACEBACK_HEADER}{frames}\n      | AttributeError: no `int`.\n      | See:\n      |     https://example.org"),
                "exited with status 1: Traceback (most recent call last):\n  File \"x\"\nAttributeError: no `int`.\nSee:\n    https://example.org",
            ),
            (
                format!("exited with status 1: a warning\n      | {TRACEBACK_HEADER}{frames}\n      | ImportError: liba.so.1\n      | \n      | During handling:\n      | \n      | {TRACEBACK_HEADER}{frames}\n      | ValueError: b"),
                "exited with status 1: a warning\nTraceback (most recent call last):\n  File \"x\"\nImportError: liba.so.1\nDuring handling:\nTraceback (most recent call last):\n  File \"x\"\nValueError: b",
            ),
            (
                format!("exited with status 1:   + Exception Group {TRACEBACK_HEADER}\n      |   | ExceptionGroup: a (1 sub-exception)"),
                "exited with status 1:   + Exception Group Traceback (most recent call last):\n  | ExceptionGroup: a (1 sub-exception)",
            ),
        ];
        // The program has indented its traceback, thus no line is known to be a frame.
        let indented = "exited with status 1:   Traceback (most recent call last):\n    File \"a\", line 1\n  ImportError: liba.so.1";
        let cases = cases.into_iter().chain([(indented.to_string(), indented)]);
        for (detail, expected) in cases {
            assert_eq!(failure_text(&detail), expected);
            assert_eq!(failure_text(expected), expected);
        }
    }
}
