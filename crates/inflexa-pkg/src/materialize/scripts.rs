use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rattler_conda_types::PrefixRecord;
use rattler_digest::{Sha256, compute_file_digest};

use crate::elf_audit::Roots;
use crate::error::{PkgError, Result};
use crate::load_check::{CheckCategory, PrefixReader, conda_files};
use crate::materialize::conda::{atomic_replace_path, write_record};
use crate::solve::required_names;

/// Linux reads 256 bytes of a program, and the end of the line must be in them.
const MAX_FIRST_LINE: usize = 255;
/// A shell script can have an archive of any size behind its text.
const MAX_SHELL_TEXT: u64 = 1024 * 1024;

/// The packages of an environment, for the question which interpreter a package brings.
struct Packages {
    requires: HashMap<String, Vec<String>>,
    /// The package of each program, by the name of the program.
    programs: HashMap<String, String>,
}

impl Packages {
    fn of(records: &[PrefixRecord]) -> Self {
        let mut requires = HashMap::new();
        let mut programs = HashMap::new();
        for record in records {
            let package = record.name().as_normalized().to_string();
            for name in programs_of(record).filter_map(Path::file_name) {
                programs.insert(name.to_string_lossy().into_owned(), package.clone());
            }
            let names = required_names(&record.repodata_record.package_record);
            requires.insert(package, names.collect());
        }
        Self { requires, programs }
    }

    /// Whether `package` has the program, or requires the package of it, also through others.
    fn brings<'a>(&'a self, package: &'a str, program: &str) -> bool {
        let Some(owner) = self.programs.get(program) else {
            return false;
        };
        let mut seen = HashSet::new();
        let mut next = vec![package];
        while let Some(name) = next.pop() {
            if name == owner {
                return true;
            }
            if seen.insert(name) {
                next.extend(
                    self.requires
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(String::as_str),
                );
            }
        }
        false
    }
}

fn programs_of(record: &PrefixRecord) -> impl Iterator<Item = &Path> {
    conda_files(record).filter(|file| file.parent() == Some(Path::new("bin")))
}

/// Give each script of `bin/` the interpreter that its own package brings. `bin/` of `tools` is the last
/// folder of the `PATH` of a session, thus `#!/usr/bin/env python3` finds the Python of `default`, which
/// does not have the modules of the tool. A package that names no such interpreter wants the one of the
/// person: `bcftools` has plot scripts for a Python with matplotlib, and requires only Perl.
///
/// A shell script that names `CONDA_PREFIX` means the folder of its tool, and a session does not set this
/// variable. Such a script gets it, and the `PATH` of the tool: a helper of `orthofinder` is
/// `python $CONDA_PREFIX/bin/tools/<name>.py`.
pub(super) fn set_interpreters(prefix: &Path, ready: Option<&Path>) -> Result<()> {
    let io_error = |path: &Path| {
        let path = path.display().to_string();
        move |source| PkgError::Io { path, source }
    };
    let real_prefix = prefix.canonicalize().map_err(io_error(prefix))?;
    let mut new = records_of(&real_prefix)?;
    let mut all = new.clone();
    if let Some(ready) = ready {
        // The layer hides a package of the ready environment that the project has in another archive.
        let of_layer: HashSet<_> = new.iter().map(PrefixRecord::name).collect();
        let of_ready = records_of(ready)?.into_iter();
        all.extend(of_ready.filter(|record| !of_layer.contains(record.name())));
    }
    let packages = Packages::of(&all);
    let mut changed = HashSet::new();
    for record in &new {
        let package = record.name().as_normalized();
        for file in programs_of(record) {
            // A link of a layer can name a file of the ready environment below it.
            let Ok(program) = prefix.join(file).canonicalize() else {
                continue;
            };
            if program.starts_with(&real_prefix) {
                let brings = |program: &str| packages.brings(package, program);
                if set_interpreter(&program, prefix, brings).map_err(io_error(&program))? {
                    changed.insert(program);
                }
            }
        }
    }
    record_changes(&mut new, &real_prefix, &changed)
}

/// Write the digest and the size of each changed script into the record of its package, as for a file
/// with a prefix placeholder. Without them, the record says that the file is the one of `pkg-cache/`.
fn record_changes(
    records: &mut [PrefixRecord],
    prefix: &Path,
    changed: &HashSet<PathBuf>,
) -> Result<()> {
    for record in records {
        let mut has_change = false;
        for entry in &mut record.paths_data.paths {
            let path = prefix.join(&entry.relative_path);
            if !changed.contains(&path) {
                continue;
            }
            let io_error = |source| PkgError::Io {
                path: path.display().to_string(),
                source,
            };
            entry.sha256_in_prefix = Some(compute_file_digest::<Sha256>(&path).map_err(io_error)?);
            entry.size_in_bytes = Some(fs::metadata(&path).map_err(io_error)?.len());
            has_change = true;
        }
        if has_change {
            write_record(prefix, record)?;
        }
    }
    Ok(())
}

fn records_of(prefix: &Path) -> Result<Vec<PrefixRecord>> {
    let reader = PrefixReader {
        roots: Roots {
            prefix,
            pkg_cache: None,
        },
        category: CheckCategory::Cli,
    };
    let mut unread = Vec::new();
    let records = reader.conda_records(&mut unread);
    match unread.first() {
        None => Ok(records),
        Some(failure) => Err(PkgError::Materialize(format!(
            "`{}`: {}",
            failure.target, failure.detail
        ))),
    }
}

/// Whether the script has a new first line.
fn set_interpreter(
    program: &Path,
    prefix: &Path,
    brings: impl Fn(&str) -> bool,
) -> std::io::Result<bool> {
    let meta = fs::metadata(program)?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Ok(false);
    }
    let mut from = fs::File::open(program)?;
    let mut head = Vec::new();
    from.by_ref()
        .take(MAX_FIRST_LINE as u64 + 1)
        .read_to_end(&mut head)?;
    let Some(end) = head.iter().position(|byte| *byte == b'\n') else {
        return Ok(false);
    };
    let Ok(line) = std::str::from_utf8(&head[..end]) else {
        return Ok(false);
    };
    let line = if is_of_shell(line) && names_conda_prefix(&mut from)? {
        line_with_environment(line, prefix)
    } else {
        line_with_interpreter(line, prefix, brings)
    };
    let Some(line) = line else {
        return Ok(false);
    };
    // A new file, because this one can be a hard link into the package cache.
    atomic_replace_path(program, |new| {
        let mut to = fs::File::create_new(new)?;
        (&from).seek(SeekFrom::Start(end as u64))?;
        std::io::copy(&mut line.as_bytes().chain(&from), &mut to)?;
        to.set_permissions(meta.permissions())
    })?;
    Ok(true)
}

fn is_of_shell(line: &str) -> bool {
    let words = line.strip_prefix("#!").unwrap_or_default();
    let mut names = words
        .split_ascii_whitespace()
        .filter_map(|word| Path::new(word).file_name()?.to_str())
        .skip_while(|name| ["env", "-S"].contains(name));
    matches!(names.next(), Some("sh" | "bash" | "csh" | "tcsh"))
}

fn names_conda_prefix(script: &mut fs::File) -> std::io::Result<bool> {
    const NAME: &[u8] = b"CONDA_PREFIX";
    script.seek(SeekFrom::Start(0))?;
    let mut text = Vec::new();
    script.take(MAX_SHELL_TEXT).read_to_end(&mut text)?;
    Ok(text.windows(NAME.len()).any(|part| part == NAME))
}

/// The kernel ends a word at a space, and `env -S` gives the others a meaning of its own.
fn is_special(c: char) -> bool {
    matches!(c, '\\' | '"' | '\'' | '$' | '#')
}

/// `None` for a line that stays.
fn line_with_environment(line: &str, prefix: &Path) -> Option<String> {
    let command = line.strip_prefix("#!")?.trim();
    let prefix = prefix.to_str()?;
    if command.contains(is_special) || prefix.contains(|c: char| is_special(c) || c.is_whitespace())
    {
        return None;
    }
    let line =
        format!("#!/usr/bin/env -S CONDA_PREFIX={prefix} PATH={prefix}/bin:${{PATH}} {command}");
    (line.len() <= MAX_FIRST_LINE).then_some(line)
}

/// `None` for a line that stays.
fn line_with_interpreter(
    line: &str,
    prefix: &Path,
    brings: impl Fn(&str) -> bool,
) -> Option<String> {
    let command = line.strip_prefix("#!")?.trim();
    let word = |text: &str| {
        let end = text.find(|c: char| c.is_ascii_whitespace());
        end.unwrap_or(text.len())
    };
    let (interpreter, arguments) = command.split_at(word(command));
    if Path::new(interpreter).starts_with(prefix) {
        return None;
    }
    let (start, interpreter, arguments) = match Path::new(interpreter).file_name()?.to_str()? {
        "env" => {
            let command = arguments.trim_start();
            let (start, command) = match command.strip_prefix("-S") {
                Some(command) => ("/usr/bin/env -S ", command.trim_start()),
                None => ("", command),
            };
            let (interpreter, arguments) = command.split_at(word(command));
            (start, interpreter, arguments)
        }
        name => ("", name, arguments),
    };
    if !brings(interpreter) {
        return None;
    }
    let bin = prefix.join("bin");
    let bin = bin.to_str()?;
    if bin.contains(|c: char| is_special(c) || c.is_whitespace()) {
        return None;
    }
    let line = format!("#!{start}{bin}/{interpreter}{arguments}");
    (line.len() <= MAX_FIRST_LINE).then_some(line)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn a_script_gets_the_interpreter_that_its_package_brings() {
        let brings = |program: &str| ["python3", "perl"].contains(&program);
        let new = |line: &str| line_with_interpreter(line, Path::new("/opt/tools"), brings);
        for (line, wanted) in [
            ("#!/usr/bin/env python3", Some("#!/opt/tools/bin/python3")),
            ("#! /usr/bin/env perl\r", Some("#!/opt/tools/bin/perl")),
            // Linux gives `env` one argument, thus this line starts nothing.
            ("#!/usr/bin/env perl -w", Some("#!/opt/tools/bin/perl -w")),
            (
                "#!/usr/bin/env -S perl -w -T",
                Some("#!/usr/bin/env -S /opt/tools/bin/perl -w -T"),
            ),
            ("#!/usr/bin/perl -w", Some("#!/opt/tools/bin/perl -w")),
            ("#!/opt/toolsets/perl", Some("#!/opt/tools/bin/perl")),
            ("#!/opt/tools/bin/python3", None),
            ("#!/usr/bin/env python", None),
            ("#!/usr/bin/env A=1 perl", None),
            ("#!/usr/bin/env ../perl", None),
            ("#!/usr/bin/env", None),
            ("#!/bin/bash -eu", None),
            ("#!", None),
            ("import os", None),
        ] {
            assert_eq!(new(line).as_deref(), wanted, "{line}");
        }
        let longest = MAX_FIRST_LINE - "#!/opt/tools/bin/perl ".len();
        let of_length = |len: usize| new(&format!("#!/bin/perl {}", "a".repeat(len)));
        assert_eq!(of_length(longest).expect("a line").len(), MAX_FIRST_LINE);
        assert_eq!(of_length(longest + 1), None);
        assert_eq!(
            line_with_interpreter("#!/bin/perl", Path::new("/a b"), brings),
            None
        );
    }

    #[test]
    fn only_a_shell_script_gets_the_environment_of_its_tool() {
        let in_tool = |command: &str| {
            let environment = "CONDA_PREFIX=/opt/tools PATH=/opt/tools/bin:${PATH}";
            Some(format!("#!/usr/bin/env -S {environment} {command}"))
        };
        let prefix = Path::new("/opt/tools");
        for (line, wanted) in [
            ("#!/bin/bash", in_tool("/bin/bash")),
            ("#! /bin/sh -e\r", in_tool("/bin/sh -e")),
            ("#!/usr/bin/env bash", in_tool("/usr/bin/env bash")),
            (
                "#!/usr/bin/env -S bash -eu",
                in_tool("/usr/bin/env -S bash -eu"),
            ),
            ("#!/usr/bin/env tcsh", in_tool("/usr/bin/env tcsh")),
            ("#!/bin/csh -f", in_tool("/bin/csh -f")),
            ("#!/bin/sh -c 'a'", None),
        ] {
            assert!(is_of_shell(line), "{line}");
            assert_eq!(line_with_environment(line, prefix), wanted, "{line}");
        }
        for line in [
            "#!/usr/bin/env python3",
            "#!/usr/bin/perl /bin/sh",
            "#!/usr/bin/env",
            "#!",
            "bash",
        ] {
            assert!(!is_of_shell(line), "{line}");
        }
        let fixed = in_tool("").expect("a line").len();
        let of_length = |len: usize| {
            let line = format!("#!/bin/sh {}", "a".repeat(len - "/bin/sh ".len()));
            line_with_environment(&line, prefix)
        };
        let longest = of_length(MAX_FIRST_LINE - fixed).expect("a line");
        assert_eq!(longest.len(), MAX_FIRST_LINE);
        assert_eq!(of_length(MAX_FIRST_LINE - fixed + 1), None);
        assert_eq!(line_with_environment("#!/bin/sh", Path::new("/a b")), None);
    }

    #[test]
    fn the_search_for_the_variable_ends_after_one_mebibyte() {
        let limit = usize::try_from(MAX_SHELL_TEXT).expect("a length");
        for (end, wanted) in [(limit, true), (limit + 1, false)] {
            let mut script = tempfile::tempfile().expect("a file");
            let text = " ".repeat(end - "CONDA_PREFIX".len()) + "CONDA_PREFIX";
            script.write_all(text.as_bytes()).expect("write");
            assert_eq!(names_conda_prefix(&mut script).expect("read"), wanted);
        }
    }

    #[test]
    fn a_package_brings_the_programs_of_the_packages_that_it_requires() {
        let names = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        let packages = Packages {
            requires: HashMap::from([
                ("plots".to_string(), names(&["perl", "libz"])),
                ("tool".to_string(), names(&["library", "absent"])),
                ("library".to_string(), names(&["python", "tool"])),
            ]),
            programs: HashMap::from([
                ("perl".to_string(), "perl".to_string()),
                ("python3".to_string(), "python".to_string()),
            ]),
        };
        for (package, program, wanted) in [
            ("plots", "perl", true),
            ("plots", "python3", false),
            ("tool", "python3", true),
            ("tool", "perl", false),
            ("tool", "ruby", false),
            ("python", "python3", true),
        ] {
            assert_eq!(
                packages.brings(package, program),
                wanted,
                "{package} {program}"
            );
        }
    }
}
