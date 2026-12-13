use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use tempfile::NamedTempFile;

pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_CONFLICT: u8 = 3;
pub const EXIT_NETWORK: u8 = 4;
pub const EXIT_NOT_IMPLEMENTED: u8 = 5;

pub const EXIT_CODES_HELP: &str = "\
Exit codes:
  0  Success
  1  General or I/O error
  2  CLI usage, config, manifest, or lockfile validation error
  3  Unsatisfiable dependency conflict (Tier 4)
  4  Network or channel fetch error
  5  Subcommand reserved for a later issue";

#[derive(Debug, thiserror::Error)]
pub enum PkgError {
    #[error("{}", Sanitized(.0))]
    Usage(String),

    #[error("failed to access `{}`: {}", Sanitized(.path), Sanitized(&.source.to_string()))]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid channel configuration: {}", Sanitized(.0))]
    Config(String),

    #[error("invalid project manifest: {}", Sanitized(.0))]
    Project(String),

    #[error("lockfile error: {}", Sanitized(.0))]
    Lock(String),

    #[error(
        "unsatisfiable dependencies in `{}` ({}):\n{}",
        Sanitized(.environment),
        Sanitized(.platform),
        Sanitized(.detail)
    )]
    Conflict {
        environment: String,
        platform: String,
        detail: String,
    },

    #[error("network error for {}: {}", Sanitized(.target), Sanitized(.detail))]
    Network { target: String, detail: String },

    #[error("solve error: {}", Sanitized(.0))]
    Solve(String),

    #[error("materialize error: {}", Sanitized(.0))]
    Materialize(String),

    #[error("missing resolved license for {}:\n{}", format_missing_count(.0.len()), format_missing_licenses(.0))]
    MissingLicense(Vec<String>),

    #[error("sbom error: {}", Sanitized(.0))]
    Sbom(String),

    #[error("elf-audit failed:\n{}", Sanitized(.0))]
    ElfAudit(String),

    #[error("load-check failed:\n{}", Sanitized(.0))]
    LoadCheck(String),

    #[error(
        "`inflexa-pkg {command}` is not implemented yet (tracked in inflexa-ai/inflexa-packages#{issue})"
    )]
    NotImplemented { command: &'static str, issue: u32 },
}

impl PkgError {
    pub fn exit_code(&self) -> ExitCode {
        let code = match self {
            Self::Usage(_)
            | Self::Config(_)
            | Self::Project(_)
            | Self::Lock(_)
            | Self::MissingLicense(_) => EXIT_USAGE,
            Self::Conflict { .. } => EXIT_CONFLICT,
            Self::Network { .. } => EXIT_NETWORK,
            Self::NotImplemented { .. } => EXIT_NOT_IMPLEMENTED,
            Self::Io { .. }
            | Self::Solve(_)
            | Self::Materialize(_)
            | Self::Sbom(_)
            | Self::ElfAudit(_)
            | Self::LoadCheck(_) => EXIT_ERROR,
        };
        ExitCode::from(code)
    }
}

pub type Result<T> = std::result::Result<T, PkgError>;

struct Sanitized<'a>(&'a str);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for ch in self.0.chars() {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                write!(f, "{}", ch.escape_debug())?;
            } else {
                write!(f, "{ch}")?;
            }
        }
        Ok(())
    }
}

pub(crate) fn sanitize_single_line(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_control() {
            out.push_str(&ch.escape_debug().to_string());
        } else {
            out.push(ch);
        }
    }
    out
}

fn format_missing_count(count: usize) -> String {
    if count == 1 {
        "1 package".to_string()
    } else {
        format!("{count} packages")
    }
}

fn format_missing_licenses(entries: &[String]) -> String {
    entries
        .iter()
        .map(|entry| format!("  - {}", sanitize_single_line(entry)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        let piece = cause.to_string();
        if !piece.is_empty() && !out.contains(&piece) {
            out.push_str(": ");
            out.push_str(&piece);
        }
        source = cause.source();
    }
    out
}

pub(crate) fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<String> {
    let io_err = |source| PkgError::Io {
        path: path.display().to_string(),
        source,
    };
    let file = File::open(path).map_err(io_err)?;
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf).map_err(io_err)?;
    if buf.len() > max_bytes {
        return Err(PkgError::Usage(format!(
            "file `{}` exceeds maximum size of {max_bytes} bytes",
            path.display()
        )));
    }
    String::from_utf8(buf)
        .map_err(|err| io_err(std::io::Error::new(std::io::ErrorKind::InvalidData, err)))
}

pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let io_err = |source| PkgError::Io {
        path: path.display().to_string(),
        source,
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(io_err)?;

    let mut tmp = NamedTempFile::new_in(parent).map_err(io_err)?;
    tmp.write_all(content.as_bytes()).map_err(io_err)?;
    tmp.as_file().sync_all().map_err(io_err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // `NamedTempFile` creates mode 0600 files; mark lockfiles world-readable so non-owner
        // sandbox UIDs can read `project.lock` and `envs/<name>.lock`.
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(io_err)?;
    }
    tmp.persist(path).map_err(|err| io_err(err.error))?;
    Ok(())
}
