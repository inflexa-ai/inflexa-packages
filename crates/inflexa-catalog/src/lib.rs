pub mod lock;
pub mod r_sources;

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
        }
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toml(_) | Self::Lock(_) | Self::Validation(_) | Self::Usage(_) => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, CatalogError>;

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

pub(crate) fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<String> {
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
    String::from_utf8(buf)
        .map_err(|err| io_err(std::io::Error::new(std::io::ErrorKind::InvalidData, err)))
}
