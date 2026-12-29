pub mod build_channels;
pub mod build_paths;
pub mod cache_prep;
pub mod channel_packages;
pub mod conda_names;
pub mod corrections;
pub mod dag_common;
pub mod dag_plan;
pub mod image_sources;
pub mod license_texts;
pub mod licenses;
pub mod lock;
pub mod manifest;
pub mod output_key;
pub mod precheck;
pub mod r_lock;
pub mod r_sources;
pub mod repodata;
pub mod sources;
pub mod takedowns;

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug)]
pub enum CatalogError {
    Io {
        path: String,
        source: std::io::Error,
    },
    Toml(String),
    Lock(String),
    Validation(Vec<String>),
    Usage(String),
    Dag(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "failed to access {path:?}: {source}"),
            Self::Toml(msg) => {
                write!(f, "TOML parse error: ")?;
                write_escaped_diagnostic(f, msg)
            }
            Self::Lock(msg) => {
                write!(f, "lockfile parse error: ")?;
                write_escaped_diagnostic(f, msg)
            }
            Self::Validation(errors) => {
                write!(f, "validation failed:")?;
                for err in errors {
                    write!(f, "\n  - {err}")?;
                }
                Ok(())
            }
            Self::Usage(msg) => write!(f, "{msg}"),
            Self::Dag(msg) => {
                write!(f, "error: ")?;
                write_escaped_diagnostic(f, msg)
            }
        }
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toml(_) | Self::Lock(_) | Self::Validation(_) | Self::Usage(_) | Self::Dag(_) => {
                None
            }
        }
    }
}

pub type Result<T> = std::result::Result<T, CatalogError>;

impl From<inflexa_pkg::error::PkgError> for CatalogError {
    fn from(err: inflexa_pkg::error::PkgError) -> Self {
        use inflexa_pkg::error::PkgError;
        match err {
            PkgError::Io { path, source } => Self::Io { path, source },
            PkgError::Usage(msg) => Self::Usage(msg),
            other @ (PkgError::Config(_)
            | PkgError::Project(_)
            | PkgError::Lock(_)
            | PkgError::Conflict(_)
            | PkgError::Network { .. }
            | PkgError::Solve(_)
            | PkgError::Materialize(_)
            | PkgError::Extract(_)
            | PkgError::Fetch(_)
            | PkgError::Install(_)
            | PkgError::MissingLicense(_)
            | PkgError::Sbom(_)
            | PkgError::ElfAudit(_)
            | PkgError::LoadCheck(_)
            | PkgError::NeedsAttestation(_)
            | PkgError::NotBuilt(_)
            | PkgError::AfterRepair { .. }
            | PkgError::ProjectChanged
            | PkgError::NotImplemented { .. }) => Self::Dag(other.to_string()),
        }
    }
}

fn write_escaped_diagnostic(f: &mut fmt::Formatter<'_>, msg: &str) -> fmt::Result {
    for ch in msg.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t') {
            write!(f, "{}", ch.escape_debug())?;
        } else {
            write!(f, "{ch}")?;
        }
    }
    Ok(())
}

pub fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<String> {
    let bytes = read_bytes_bounded(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|err| CatalogError::Io {
        path: path.display().to_string(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
    })
}

pub(crate) fn read_bytes_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let io_err = |source| CatalogError::Io {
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
        return Err(CatalogError::Validation(vec![format!(
            "file {:?} exceeds maximum size of {max_bytes} bytes",
            path.display()
        )]));
    }
    Ok(buf)
}
