use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{CatalogError, Result, read_file_bounded};

pub const MAX_R_SOURCES_BYTES: usize = 1024 * 1024;

const ALLOWED_GIT_HOSTS: [&str; 1] = ["git.bioconductor.org"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RSources {
    pub bioconductor: String,
    pub cran: Vec<String>,
    pub bioc: Vec<String>,
    #[serde(default)]
    pub github: Vec<GithubSource>,
    #[serde(default)]
    pub git: Vec<GitSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubSource {
    pub repo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    pub commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSource {
    pub name: String,
    pub url: String,
    pub commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
}

pub fn validate_r_sources_file(path: &Path) -> Result<RSources> {
    let content = read_file_bounded(path, MAX_R_SOURCES_BYTES)?;
    validate_r_sources_str(&content)
}

pub fn validate_r_sources_str(content: &str) -> Result<RSources> {
    let sources: RSources =
        toml::from_str(content).map_err(|e| CatalogError::Toml(e.to_string()))?;
    validate_r_sources(&sources)?;
    Ok(sources)
}

pub fn validate_r_sources(sources: &RSources) -> Result<()> {
    let mut errors = Vec::new();

    if !is_dotted_numeric(&sources.bioconductor, 2) {
        errors.push(format!(
            "bioconductor {:?} must have format X.Y",
            sources.bioconductor
        ));
    }

    let mut r_seen: HashMap<String, (&'static str, String)> = HashMap::new();
    for name in &sources.cran {
        check_r_name("cran", name, &mut r_seen, &mut errors);
    }
    for name in &sources.bioc {
        check_r_name("bioc", name, &mut r_seen, &mut errors);
    }
    for entry in &sources.git {
        check_r_name("git", &entry.name, &mut r_seen, &mut errors);
        if !is_valid_https_url(&entry.url) {
            errors.push(format!(
                "git entry {:?} must use an https:// URL on an allowed git host with a valid repository path",
                entry.name
            ));
        }
        if !is_commit_sha(&entry.commit) {
            errors.push(format!(
                "git entry {:?} commit {:?} must be a 40-character lowercase hex SHA",
                entry.name, entry.commit
            ));
        }
        if let Some(subdir) = &entry.subdir {
            validate_subdir("git", &entry.name, subdir, &mut errors);
        }
    }

    let mut gh_seen = HashSet::new();
    for entry in &sources.github {
        if !is_valid_github_repo(&entry.repo) {
            errors.push(format!(
                "github entry {:?} has invalid owner/repo format",
                entry.repo
            ));
        }
        if !is_commit_sha(&entry.commit) {
            errors.push(format!(
                "github entry {:?} commit {:?} must be a 40-character lowercase hex SHA",
                entry.repo, entry.commit
            ));
        }
        if let Some(tag) = &entry.tag
            && !is_valid_tag(tag)
        {
            errors.push(format!(
                "github entry {:?} uses floating or invalid tag {tag:?}",
                entry.repo
            ));
        }
        if let Some(subdir) = &entry.subdir {
            validate_subdir("github", &entry.repo, subdir, &mut errors);
        }
        let key = (
            entry.repo.to_ascii_lowercase(),
            entry.subdir.as_deref().unwrap_or("").to_ascii_lowercase(),
        );
        if !gh_seen.insert(key) {
            errors.push(format!(
                "duplicate github entry {:?} (subdir {:?})",
                entry.repo,
                entry.subdir.as_deref().unwrap_or("")
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(CatalogError::Validation(errors))
    }
}

fn check_r_name(
    section: &'static str,
    name: &str,
    seen: &mut HashMap<String, (&'static str, String)>,
    errors: &mut Vec<String>,
) {
    if !is_valid_r_name(name) {
        errors.push(format!(
            "{section} entry {name:?} is not a valid R package name"
        ));
    }
    let key = name.to_ascii_lowercase();
    if let Some((prev_sec, prev_name)) = seen.insert(key, (section, name.to_string())) {
        errors.push(format!(
            "duplicate R package {name:?} in {section} (conflicts with {prev_name:?} in {prev_sec})"
        ));
    }
}

fn validate_subdir(section: &str, label: &str, subdir: &str, errors: &mut Vec<String>) {
    if !is_valid_subdir(subdir) {
        errors.push(format!(
            "{section} entry {label:?} has invalid subdir {subdir:?}"
        ));
    }
}

pub fn is_valid_subdir(subdir: &str) -> bool {
    !subdir.is_empty()
        && subdir.split('/').all(|seg| {
            !seg.is_empty()
                && !seg.starts_with('-')
                && !seg.starts_with('.')
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
}

fn is_dotted_numeric(value: &str, segments: usize) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == segments
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_valid_r_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    bytes[0].is_ascii_alphabetic()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'.')
}

pub fn is_valid_github_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(name) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || owner.is_empty() || name.is_empty() {
        return false;
    }
    let owner_ok = owner
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--");
    let name_ok = !name.starts_with('-')
        && !name.starts_with('.')
        && !name.to_ascii_lowercase().ends_with(".git")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    owner_ok && name_ok
}

fn is_valid_tag(tag: &str) -> bool {
    let chars_ok = tag
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if !chars_ok || tag.contains("..") || tag.ends_with('.') {
        return false;
    }
    let lower = tag.to_ascii_lowercase();
    if lower.ends_with(".lock") {
        return false;
    }
    !matches!(
        lower.as_str(),
        "head"
            | "main"
            | "master"
            | "devel"
            | "dev"
            | "latest"
            | "nightly"
            | "stable"
            | "release"
            | "canary"
            | "edge"
    )
}

pub fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_https_url(url: &str) -> bool {
    let Some(after) = url.strip_prefix("https://") else {
        return false;
    };
    let Some((host, path)) = after.split_once('/') else {
        return false;
    };
    if !ALLOWED_GIT_HOSTS.contains(&host) || path.is_empty() {
        return false;
    }
    path.split('/').all(|seg| {
        !seg.is_empty()
            && !seg.starts_with('-')
            && !seg.starts_with('.')
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}
