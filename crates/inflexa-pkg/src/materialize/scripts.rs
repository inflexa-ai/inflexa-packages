use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::error::{PkgError, Result};
use crate::materialize::conda::atomic_replace_path;

/// Linux reads 256 bytes of a program, and the end of the line must be in them.
const MAX_FIRST_LINE: usize = 255;

/// Give each script of `bin/` the environment of its tool, in its first line. `bin/` of `tools` is the
/// last folder of the `PATH` of a session, thus `#!/usr/bin/env python3` finds the Python of `default`,
/// which does not have the modules of the tool.
pub(super) fn set_environment_of_scripts(prefix: &Path) -> Result<()> {
    let bin = prefix.join("bin");
    let io_error = |path: &Path| {
        let path = path.display().to_string();
        move |source| PkgError::Io { path, source }
    };
    let entries = match fs::read_dir(&bin) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(io_error(&bin))?,
    };
    let real_prefix = prefix.canonicalize().map_err(io_error(prefix))?;
    for entry in entries {
        let path = entry.map_err(io_error(&bin))?.path();
        // A link of a layer can name a file of the ready environment below it.
        let Ok(program) = path.canonicalize() else {
            continue;
        };
        if program.starts_with(&real_prefix) {
            set_environment_of_script(&program, prefix).map_err(io_error(&program))?;
        }
    }
    Ok(())
}

fn set_environment_of_script(program: &Path, prefix: &Path) -> std::io::Result<()> {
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
    let Some(line) = line.and_then(|line| first_line(line, prefix)) else {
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

/// The new first line, or `None` for a line that stays. An interpreter of `prefix` already has the
/// modules of the tool.
fn first_line(line: &str, prefix: &Path) -> Option<String> {
    let command = line.strip_prefix("#!")?.trim();
    let interpreter = command.split_ascii_whitespace().next()?;
    if Path::new(interpreter).starts_with(prefix) {
        return None;
    }
    let prefix = prefix.to_str()?;
    // `env -S` gives each of these characters a meaning of its own.
    let is_special = |c| matches!(c, '\\' | '"' | '\'' | '$' | '#');
    if command.contains(is_special) || prefix.contains(|c: char| is_special(c) || c.is_whitespace())
    {
        return None;
    }
    let line =
        format!("#!/usr/bin/env -S CONDA_PREFIX={prefix} PATH={prefix}/bin:${{PATH}} {command}");
    (line.len() <= MAX_FIRST_LINE).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_finds_its_interpreter_outside_of_the_prefix_gets_the_environment() {
        let new = |line: &str| first_line(line, Path::new("/opt/tools"));
        let in_tool = |command: &str| {
            let environment = "CONDA_PREFIX=/opt/tools PATH=/opt/tools/bin:${PATH}";
            Some(format!("#!/usr/bin/env -S {environment} {command}"))
        };
        for (line, wanted) in [
            ("#!/usr/bin/env python3", in_tool("/usr/bin/env python3")),
            ("#! /usr/bin/env perl\r", in_tool("/usr/bin/env perl")),
            (
                "#!/usr/bin/env -S Rscript --vanilla",
                in_tool("/usr/bin/env -S Rscript --vanilla"),
            ),
            ("#!/bin/bash -eu", in_tool("/bin/bash -eu")),
            ("#!/usr/bin/perl -w", in_tool("/usr/bin/perl -w")),
            ("#!/opt/tools/bin/python", None),
            ("#!/opt/toolsets/python", in_tool("/opt/toolsets/python")),
            ("#!", None),
            ("import os", None),
            ("#!/bin/sh -c 'a'", None),
            ("#!/usr/bin/env -S python ${A}", None),
            ("#!/usr/bin/env python # a", None),
        ] {
            assert_eq!(new(line), wanted, "{line}");
            // `bin/` can have two links to one script.
            assert_eq!(wanted.and_then(|line| new(&line)), None, "{line}");
        }
        let fixed = in_tool("").expect("a line").len();
        let of_length = |len: usize| format!("#!{}", "a".repeat(len));
        let longest = new(&of_length(MAX_FIRST_LINE - fixed));
        assert_eq!(longest.expect("a line").len(), MAX_FIRST_LINE);
        assert_eq!(new(&of_length(MAX_FIRST_LINE - fixed + 1)), None);
        assert_eq!(first_line("#!/bin/sh", Path::new("/a b")), None);
    }
}
