use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rattler_conda_types::PrefixRecord;

use crate::elf_audit::Roots;
use crate::error::{PkgError, Result};
use crate::load_check::{CheckCategory, PrefixReader, conda_files};
use crate::lockfile::required_names;
use crate::materialize::conda::atomic_replace_path;

/// Linux reads 256 bytes of a program, and the end of the line must be in them.
const MAX_FIRST_LINE: usize = 255;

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
pub(super) fn set_interpreters(prefix: &Path, ready: Option<&Path>) -> Result<()> {
    let io_error = |path: &Path| {
        let path = path.display().to_string();
        move |source| PkgError::Io { path, source }
    };
    let real_prefix = prefix.canonicalize().map_err(io_error(prefix))?;
    let new = records_of(&real_prefix)?;
    let mut all = new.clone();
    if let Some(ready) = ready {
        all.extend(records_of(ready)?);
    }
    let packages = Packages::of(&all);
    for record in &new {
        let package = record.name().as_normalized();
        for file in programs_of(record) {
            // A link of a layer can name a file of the ready environment below it.
            let Ok(program) = prefix.join(file).canonicalize() else {
                continue;
            };
            if program.starts_with(&real_prefix) {
                let brings = |program: &str| packages.brings(package, program);
                set_interpreter(&program, prefix, brings).map_err(io_error(&program))?;
            }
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

fn set_interpreter(
    program: &Path,
    prefix: &Path,
    brings: impl Fn(&str) -> bool,
) -> std::io::Result<()> {
    let meta = fs::metadata(program)?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Ok(());
    }
    let mut from = fs::File::open(program)?;
    let mut head = Vec::new();
    from.by_ref()
        .take(MAX_FIRST_LINE as u64 + 1)
        .read_to_end(&mut head)?;
    let Some(end) = head.iter().position(|byte| *byte == b'\n') else {
        return Ok(());
    };
    let line = std::str::from_utf8(&head[..end]).ok();
    let Some(line) = line.and_then(|line| first_line(line, prefix, brings)) else {
        return Ok(());
    };
    // A new file, because this one can be a hard link into the package cache.
    atomic_replace_path(program, |new| {
        let mut to = fs::File::create_new(new)?;
        (&from).seek(SeekFrom::Start(end as u64))?;
        std::io::copy(&mut line.as_bytes().chain(&from), &mut to)?;
        to.set_permissions(meta.permissions())
    })
}

/// The new first line, or `None` for a line that stays.
fn first_line(line: &str, prefix: &Path, brings: impl Fn(&str) -> bool) -> Option<String> {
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
    // The kernel ends the interpreter at a space, and `env -S` gives the others a meaning of its own.
    if bin.contains(|c: char| c.is_whitespace() || matches!(c, '\\' | '"' | '\'' | '$' | '#')) {
        return None;
    }
    let line = format!("#!{start}{bin}/{interpreter}{arguments}");
    (line.len() <= MAX_FIRST_LINE).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_gets_the_interpreter_that_its_package_brings() {
        let brings = |program: &str| ["python3", "perl"].contains(&program);
        let new = |line: &str| first_line(line, Path::new("/opt/tools"), brings);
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
        assert_eq!(first_line("#!/bin/perl", Path::new("/a b"), brings), None);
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
