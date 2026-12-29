use std::borrow::Cow;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::elf_audit::ElfAuditFailure;
use crate::install::{NeedsAttestation, NotBuilt};
use crate::load_check::LoadCheckFailure;
use crate::solve::SolveConflict;

pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_CONFLICT: u8 = 3;
pub const EXIT_NETWORK: u8 = 4;
pub const EXIT_NOT_IMPLEMENTED: u8 = 5;
pub const EXIT_ATTESTATION: u8 = 6;
pub const EXIT_REPAIR: u8 = 7;

/// The meaning of each exit code of `inflexa-pkg` and of `inflexa-r-recipes`.
const EXIT_CODES: &[(u8, &str)] = &[
    (EXIT_OK, "Success"),
    (EXIT_ERROR, "General or I/O error"),
    (
        EXIT_USAGE,
        "Usage, config, manifest, lockfile, source, or resolution error",
    ),
    (EXIT_CONFLICT, "Unsatisfiable dependency conflict (Tier 4)"),
    (EXIT_NETWORK, "Network or channel fetch error"),
    (
        EXIT_NOT_IMPLEMENTED,
        "Subcommand reserved for a later issue",
    ),
    (
        EXIT_ATTESTATION,
        "A person must attest a license, and `install plan --attestations` takes the claim",
    ),
    (
        EXIT_REPAIR,
        "A build failed, and `install plan --after` can repair it",
    ),
];

/// The help text for the codes of `of`.
pub fn exit_codes_help(of: &[u8]) -> String {
    let mut help = "Exit codes:".to_string();
    for (code, meaning) in EXIT_CODES.iter().filter(|(code, _)| of.contains(code)) {
        help.push_str(&format!("\n  {code}  {meaning}"));
    }
    help
}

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
        "unsatisfiable dependencies in `{}` ({}):\n{}{}",
        Sanitized(&.0.root.environment),
        Sanitized(&.0.root.platform),
        Sanitized(&.0.reason),
        Sanitized(&.0.hint.as_ref().map(|hint| format!("\nhint: {hint}")).unwrap_or_default())
    )]
    Conflict(Box<SolveConflict>),

    #[error("network error for {}: {}", Sanitized(.target), Sanitized(.detail))]
    Network { target: String, detail: String },

    #[error("solve error: {}", Sanitized(.0))]
    Solve(String),

    #[error("materialize error: {}", Sanitized(.0))]
    Materialize(String),

    #[error("extract error: {}", Sanitized(.0))]
    Extract(String),

    #[error("fetch error: {}", Sanitized(.0))]
    Fetch(String),

    #[error("install error: {}", Sanitized(.0))]
    Install(String),

    #[error("{0}")]
    NeedsAttestation(Box<NeedsAttestation>),

    #[error("{}", Sanitized(&.0.message))]
    NotBuilt(Box<NotBuilt>),

    /// The plan of a round that repairs the build before it. `context` names the two.
    #[error("{}: {source}", Sanitized(.context))]
    AfterRepair {
        context: String,
        source: Box<PkgError>,
    },

    #[error("the project changed after `plan`: run this install again")]
    ProjectChanged,

    #[error("missing resolved license for {}:\n{}", format_missing_count(.0.len()), format_missing_licenses(.0))]
    MissingLicense(Vec<String>),

    #[error("sbom error: {}", Sanitized(.0))]
    Sbom(String),

    #[error("elf-audit failed:\n{0}")]
    ElfAudit(ElfAuditFailure),

    #[error("load-check failed:\n{0}")]
    LoadCheck(LoadCheckFailure),

    #[error(
        "`inflexa-pkg {command}` is not implemented yet (tracked in inflexa-ai/inflexa-packages#{issue})"
    )]
    NotImplemented { command: &'static str, issue: u32 },
}

impl PkgError {
    pub fn code(&self) -> u8 {
        match self {
            Self::Usage(_)
            | Self::Config(_)
            | Self::Project(_)
            | Self::Lock(_)
            | Self::MissingLicense(_) => EXIT_USAGE,
            Self::Conflict { .. } => EXIT_CONFLICT,
            Self::Network { .. } => EXIT_NETWORK,
            Self::NotImplemented { .. } => EXIT_NOT_IMPLEMENTED,
            Self::NeedsAttestation(_) => EXIT_ATTESTATION,
            Self::NotBuilt(failure) if failure.repair.is_some() => EXIT_REPAIR,
            Self::AfterRepair { source, .. } => source.code(),
            Self::Io { .. }
            | Self::Solve(_)
            | Self::Materialize(_)
            | Self::Extract(_)
            | Self::Fetch(_)
            | Self::Install(_)
            | Self::NotBuilt(_)
            | Self::ProjectChanged
            | Self::Sbom(_)
            | Self::ElfAudit(_)
            | Self::LoadCheck(_) => EXIT_ERROR,
        }
    }

    /// The path or the network target that the error names, redacted as its text.
    pub fn target(&self) -> Option<String> {
        match self {
            Self::Io { path, .. } => Some(Sanitized(path).to_string()),
            Self::Network { target, .. } => Some(Sanitized(target).to_string()),
            Self::AfterRepair { source, .. } => source.target(),
            Self::Usage(_)
            | Self::Config(_)
            | Self::Project(_)
            | Self::Lock(_)
            | Self::Conflict(_)
            | Self::Solve(_)
            | Self::Materialize(_)
            | Self::Extract(_)
            | Self::Fetch(_)
            | Self::Install(_)
            | Self::NeedsAttestation(_)
            | Self::NotBuilt(_)
            | Self::ProjectChanged
            | Self::MissingLicense(_)
            | Self::Sbom(_)
            | Self::ElfAudit(_)
            | Self::LoadCheck(_)
            | Self::NotImplemented { .. } => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, PkgError>;

struct Sanitized<'a>(&'a str);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for ch in redact_url_userinfo(self.0).chars() {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                write!(f, "{}", ch.escape_debug())?;
            } else {
                write!(f, "{ch}")?;
            }
        }
        Ok(())
    }
}

/// Replaces the user information (`user:password@`) of each URL in `input` with `********@`.
///
/// This is a best effort for the text of a third party (an HTTP client, a child process, a
/// solver), which can quote a URL in any form. A password that is not percent-encoded can hold
/// `/`, `#`, `://`, a quote, or a parenthesis, thus a URL ends only at whitespace or a control
/// character, and the text before its last `@` is redacted. An `@` in a path redacts more than
/// necessary, which is safe. Text without `://` and a credential in a query stay as they are.
pub(crate) fn redact_url_userinfo(input: &str) -> Cow<'_, str> {
    if !input.contains("://") {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        let end = tail
            .find(|ch: char| ch.is_whitespace() || ch.is_control())
            .unwrap_or(tail.len());
        let token = &tail[..end];
        match token.rfind('@') {
            Some(at) => {
                out.push_str("********");
                out.push_str(&token[at..]);
            }
            None => out.push_str(token),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

pub fn sanitize_single_line(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in redact_url_userinfo(input).chars() {
        // A format character can change the order in which a terminal shows the line.
        let is_format = matches!(
            ch,
            '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}'
                | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{110bd}'
                | '\u{110cd}' | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'
        );
        if is_format {
            out.push_str(&ch.escape_unicode().to_string());
        } else if ch.is_control() {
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

fn collect_missing_ancestors(dir: &Path) -> Vec<PathBuf> {
    let mut to_create = Vec::new();
    let mut cur = dir;
    while !cur.as_os_str().is_empty() && !cur.exists() {
        to_create.push(cur.to_path_buf());
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() && parent != cur => cur = parent,
            _ => break,
        }
    }
    to_create
}

pub fn create_dir_all_with_mode(dir: &Path, mode: u32) -> Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    match fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => {
            return Err(PkgError::Io {
                path: dir.display().to_string(),
                source: std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "path exists and is not a directory",
                ),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(PkgError::Io {
                path: dir.display().to_string(),
                source,
            });
        }
    }

    let to_create = collect_missing_ancestors(dir);

    for d in to_create.into_iter().rev() {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(mode);
        }
        let created = match builder.create(&d) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = fs::metadata(&d).map_err(|source| PkgError::Io {
                    path: d.display().to_string(),
                    source,
                })?;
                if !meta.is_dir() {
                    return Err(PkgError::Io {
                        path: d.display().to_string(),
                        source: err,
                    });
                }
                false
            }
            Err(source) => {
                return Err(PkgError::Io {
                    path: d.display().to_string(),
                    source,
                });
            }
        };
        #[cfg(unix)]
        if created {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&d, fs::Permissions::from_mode(mode)).map_err(|source| {
                PkgError::Io {
                    path: d.display().to_string(),
                    source,
                }
            })?;
        }
    }
    Ok(())
}

pub(crate) fn canonical_dir(raw: &Path, flag: &str) -> Result<PathBuf> {
    let raw_display = sanitize_single_line(&raw.display().to_string());
    let meta = fs::metadata(raw).map_err(|source| PkgError::Io {
        path: raw_display.clone(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(PkgError::Usage(format!(
            "{flag} `{raw_display}` is not a directory"
        )));
    }
    fs::canonicalize(raw).map_err(|source| PkgError::Io {
        path: raw_display,
        source,
    })
}

pub(crate) fn read_bytes_bounded(
    path: &Path,
    max_bytes: usize,
    on_oversize: impl FnOnce() -> PkgError,
) -> Result<Vec<u8>> {
    let io_err = |source| PkgError::Io {
        path: sanitize_single_line(&path.display().to_string()),
        source,
    };
    let file = File::open(path).map_err(io_err)?;
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf).map_err(io_err)?;
    if buf.len() > max_bytes {
        return Err(on_oversize());
    }
    Ok(buf)
}

pub(crate) fn read_string_bounded(
    path: &Path,
    max_bytes: usize,
    on_oversize: impl FnOnce() -> PkgError,
) -> Result<String> {
    let buf = read_bytes_bounded(path, max_bytes, on_oversize)?;
    String::from_utf8(buf).map_err(|err| PkgError::Io {
        path: sanitize_single_line(&path.display().to_string()),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
    })
}

pub(crate) fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<String> {
    read_string_bounded(path, max_bytes, || {
        PkgError::Usage(format!(
            "file `{}` exceeds maximum size of {max_bytes} bytes",
            sanitize_single_line(&path.display().to_string())
        ))
    })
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{
        EXIT_CODES, EXIT_ERROR, PkgError, create_dir_all_with_mode, read_string_bounded,
        redact_url_userinfo,
    };

    #[test]
    fn each_exit_code_has_one_meaning() {
        for (place, (code, meaning)) in EXIT_CODES.iter().enumerate() {
            for (other, of_other) in &EXIT_CODES[place + 1..] {
                assert_ne!(code, other, "{meaning}; {of_other}");
                assert_ne!(meaning, of_other, "{code} and {other}");
            }
        }
    }

    #[test]
    fn redact_url_userinfo_replaces_credentials_only() {
        let cases = [
            ("no url here", "no url here"),
            ("https://host/simple", "https://host/simple"),
            (
                "invalid URL \"https://user:secret@host/x\" in `idx`",
                "invalid URL \"https://********@host/x\" in `idx`",
            ),
            ("http://token@h:8080", "http://********@h:8080"),
            (
                "a https://u:p@one/ b s3://k@two?q c",
                "a https://********@one/ b s3://********@two?q c",
            ),
            ("https://host/path@in-path", "https://********@in-path"),
            ("https://u:p@a@b/", "https://********@b/"),
            ("https://u:a/b#c@h/x y", "https://********@h/x y"),
            (
                "invalid URL \"https://u:p\\\"q(r'@h/x\" in `idx`",
                "invalid URL \"https://********@h/x\" in `idx`",
            ),
            ("(https://u:p@h/x)", "(https://********@h/x)"),
            (
                "https://u:p@h/x?r=https://o/y",
                "https://********@h/x?r=https://o/y",
            ),
            ("https://u:p@a/x,https://v:q@b/y", "https://********@b/y"),
            ("https://u:p://x@h/", "https://********@h/"),
        ];
        for (input, expected) in cases {
            assert_eq!(redact_url_userinfo(input), expected, "input: {input}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn create_dir_all_with_mode_preserves_existing_and_stops_on_empty_component() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().expect("tempdir");

        // Empty path is a clean no-op.
        create_dir_all_with_mode(Path::new(""), 0o755).expect("empty path ok");

        // Existing 0o700 dir must stay 0o700 when called with 0o755.
        let dir_700 = tmp.path().join("existing-700");
        fs::create_dir(&dir_700).expect("mkdir");
        fs::set_permissions(&dir_700, fs::Permissions::from_mode(0o700)).expect("chmod");
        create_dir_all_with_mode(&dir_700, 0o755).expect("existing 700 ok");
        assert_eq!(
            fs::metadata(&dir_700).expect("stat").permissions().mode() & 0o777,
            0o700
        );

        // Existing 0o755 dir must stay 0o755 when called with 0o700, and new children get 0o700.
        let dir_755 = tmp.path().join("existing-755");
        fs::create_dir(&dir_755).expect("mkdir");
        fs::set_permissions(&dir_755, fs::Permissions::from_mode(0o755)).expect("chmod");
        let child = dir_755.join("a/b");
        create_dir_all_with_mode(&child, 0o700).expect("nested 700 ok");
        assert_eq!(
            fs::metadata(&dir_755).expect("stat").permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::metadata(dir_755.join("a"))
                .expect("stat")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&child).expect("stat").permissions().mode() & 0o777,
            0o700
        );

        // Existing regular file must fail closed with Io(AlreadyExists).
        let reg = tmp.path().join("regular-file");
        fs::write(&reg, b"x").expect("write");
        let err = create_dir_all_with_mode(&reg, 0o755).expect_err("regular file must fail");
        assert!(
            matches!(err, PkgError::Io { ref source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists),
            "unexpected err: {err:?}"
        );

        // System temp_dir (root-owned `/tmp`) must succeed without EPERM chmod.
        create_dir_all_with_mode(&std::env::temp_dir(), 0o700).expect("system temp_dir ok");

        // KF68: nonexistent relative path MUST stop at empty parent component (`""`) without
        // pushing `""` into the ancestor list.
        let rel = Path::new("inflexa-nonexistent-rel-kf68-parent/sub");
        let missing = super::collect_missing_ancestors(rel);
        assert_eq!(
            missing,
            vec![
                std::path::PathBuf::from("inflexa-nonexistent-rel-kf68-parent/sub"),
                std::path::PathBuf::from("inflexa-nonexistent-rel-kf68-parent"),
            ],
            "KF68: ancestor walk must stop on empty parent component"
        );
    }

    #[test]
    fn read_string_bounded_uses_caller_error_on_oversize() {
        let tmp = TempDir::new().expect("tempdir");
        let p = tmp.path().join("big.txt");
        fs::write(&p, b"0123456789").expect("write");
        assert_eq!(
            read_string_bounded(&p, 10, || PkgError::Materialize("too big".to_string()))
                .expect("exact limit passes"),
            "0123456789"
        );
        let err = read_string_bounded(&p, 9, || PkgError::Materialize("too big".to_string()))
            .expect_err("over limit fails");
        assert_eq!(err.code(), EXIT_ERROR);
        assert!(matches!(err, PkgError::Materialize(_)), "got: {err:?}");
    }
}
