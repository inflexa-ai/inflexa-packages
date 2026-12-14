use std::fmt;
use std::process::ExitCode;

pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_NETWORK: u8 = 4;

pub const EXIT_CODES_HELP: &str = "\
Exit codes:
  0  Success
  1  I/O error
  2  Usage, validation, source, or resolution error
  4  Network or channel fetch error";

#[derive(Debug, thiserror::Error)]
pub enum RecipeError {
    /// The text of the operator, printed as written.
    #[error("{0}")]
    Usage(String),

    #[error("failed to access `{}`: {}", Sanitized(.path), Sanitized(&.source.to_string()))]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid {}: {}", Sanitized(.file), Sanitized(.detail))]
    Parse { file: String, detail: String },

    /// The text of the operator, printed as written.
    #[error("{0}")]
    Sources(String),

    #[error("network error for {}: {}", Sanitized(.target), Sanitized(.detail))]
    Network { target: String, detail: String },

    #[error(
        "R package \"{name}\" is given by two sources: {first} and {second}",
        name = Sanitized(.name),
        first = Sanitized(.first),
        second = Sanitized(.second)
    )]
    DuplicateName {
        name: String,
        first: String,
        second: String,
    },

    #[error("no source gives these R packages: {missing}", missing = Sanitized(.missing))]
    Unresolved { missing: String },

    #[error("git error for {}: {}", Sanitized(.url), Sanitized(.detail))]
    Git { url: String, detail: String },

    #[error("{}", Sanitized(.0))]
    Source(String),
}

impl RecipeError {
    pub fn exit_code(&self) -> ExitCode {
        let code = match self {
            Self::Usage(_)
            | Self::Parse { .. }
            | Self::Sources(_)
            | Self::DuplicateName { .. }
            | Self::Unresolved { .. }
            | Self::Source(_) => EXIT_USAGE,
            Self::Network { .. } | Self::Git { .. } => EXIT_NETWORK,
            Self::Io { .. } => EXIT_ERROR,
        };
        ExitCode::from(code)
    }

    pub fn io(path: impl fmt::Display, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_string(),
            source,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    pub fn source(message: impl Into<String>) -> Self {
        Self::Source(message.into())
    }

    pub fn network(target: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Network {
            target: target.into(),
            detail: detail.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, RecipeError>;

/// Writes each character that is not a letter, a digit, ASCII punctuation, or
/// a space as its Rust escape (`\n`, `\u{202e}`), because upstream metadata
/// reaches the terminal and the log: a line break can start a forged log
/// line, and a format character such as U+202E can change what the terminal
/// shows.
pub struct Sanitized<'a>(pub &'a str);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for ch in self.0.chars() {
            if !(ch.is_alphanumeric() || ch.is_ascii_punctuation() || ch == ' ') {
                write!(f, "{}", ch.escape_default())?;
            } else {
                write!(f, "{ch}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{RecipeError, Sanitized};

    /// A format character such as U+202E (right-to-left override) can reorder
    /// the text of a terminal, so it is escaped. A letter of any script is
    /// kept.
    #[test]
    fn sanitized_escapes_bidi_format_characters() {
        let text = Sanitized("caf\u{e9} \u{202e}txt.exe\u{1b}[0m \u{20ac}").to_string();
        assert_eq!(text, "caf\u{e9} \\u{202e}txt.exe\\u{1b}[0m \\u{20ac}");
    }

    /// A line break of upstream text cannot start a line of the log, such as
    /// a GitHub Actions workflow command.
    #[test]
    fn sanitized_escapes_line_breaks() {
        let text = Sanitized("abc\n::warning::x\r\tend").to_string();
        assert_eq!(text, "abc\\n::warning::x\\r\\tend");
    }

    /// The text of the operator, such as a TOML error with its source lines,
    /// is printed as written.
    #[test]
    fn operator_text_keeps_its_lines() {
        assert_eq!(
            RecipeError::Sources("line 1\n  | x = \n".to_string()).to_string(),
            "line 1\n  | x = \n"
        );
        assert_eq!(RecipeError::usage("a\nb").to_string(), "a\nb");
    }
}
