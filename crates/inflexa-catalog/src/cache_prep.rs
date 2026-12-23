use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use inflexa_pkg::error::create_dir_all_with_mode;
use inflexa_pkg::lockfile::normalize_lexical_path;
use inflexa_pkg::materialize::conda::{
    CondaIndexExpectation, CondaPackageDir, CondaReadOptions, read_conda_info_file_bounded_opt,
    read_conda_package_dir,
};
use inflexa_pkg::materialize::pypi::{
    WheelEnvTarget, WheelFilenameTarget, validate_wheel_filename,
};
use rattler_conda_types::{Subdir, Version};
use rattler_digest::Sha256;
use rattler_digest::digest::Digest;
use rattler_lock::{CondaPackageData, LockFile, PypiPackageData};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;
use walkdir::WalkDir;

use crate::build_channels::BuildChannels;
use crate::dag_common::{
    VALID_SUBDIRS, build_http_client, is_safe_filename, is_valid_platform, is_valid_subdir,
    normalize_channel_url, parse_conda_archive_filename, parse_conda_version, parse_recipe_header,
    redact_channel_url, set_mode_0600, set_mode_0644, sha256_file, substitute_recipe_context,
    url_filename, yaml_scalar_to_string,
};
use crate::dag_plan::{BUILD_ORDER_FILE, read_build_order};
use crate::lock::MAX_LOCK_BYTES;
use crate::r_lock::bioconductor_archive_url;
use crate::r_sources::is_valid_sha256;
use crate::rendered::parse_rendered;
use crate::repodata::{
    REPODATA_TIMEOUT_SECS, ReconcileOutcome, ReproducibilityFinding, fetch_subdir_repodata,
    index_subdir_repodata, reconcile_archive_against_published, reqwest_error_kind,
};
use crate::{CatalogError, Result, read_file_bounded};

const HTTP_DOWNLOAD_TIMEOUT_SECS: u64 = 60;
const DOWNLOAD_WORKERS: usize = 8;
const IO_CHUNK_BYTES: usize = 128 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB compressed archive cap
const MAX_RECIPE_BYTES: usize = 4 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_GLIBC_VERSION: (u16, u16) = (2, 28);

fn archive_ext(filename: &str) -> Result<&'static str> {
    for ext in [
        ".conda", ".tar.bz2", ".tar.gz", ".tgz", ".tar.xz", ".whl", ".zip",
    ] {
        if filename.ends_with(ext) {
            return Ok(ext);
        }
    }
    Err(CatalogError::Dag(format!(
        "unsupported archive filename extension: {filename:?}"
    )))
}

fn safe_mapped_path(root: &Path, rel_str: &str) -> Result<PathBuf> {
    if rel_str.is_empty() || rel_str.contains('\0') || rel_str.contains('\\') {
        return Err(CatalogError::Dag(format!(
            "invalid relative path {rel_str:?}"
        )));
    }
    let rel_path = Path::new(rel_str);
    let mut normalized = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(p) => normalized.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CatalogError::Dag(format!(
                    "path escapes root {}: {rel_str:?}",
                    root.display()
                )));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(CatalogError::Dag(format!(
            "path escapes root {}: {rel_str:?}",
            root.display()
        )));
    }
    let resolved_root = fs::canonicalize(root).map_err(|source| CatalogError::Io {
        path: root.display().to_string(),
        source,
    })?;
    let full = resolved_root.join(&normalized);
    let parent = full.parent().unwrap_or(&resolved_root);
    let resolved_parent = fs::canonicalize(parent).map_err(|source| CatalogError::Io {
        path: parent.display().to_string(),
        source,
    })?;
    if !resolved_parent.starts_with(&resolved_root) {
        return Err(CatalogError::Dag(format!(
            "mapped path escapes root {}: {rel_str:?}",
            root.display()
        )));
    }
    Ok(full)
}

fn resolve_local_archive(
    url: &str,
    lock_dir: &Path,
    local_channel_maps: &[(String, PathBuf)],
) -> Result<Option<PathBuf>> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok(None);
    }
    let raw_path = url.strip_prefix("file://").unwrap_or(url);
    for (c_prefix, host_dir) in local_channel_maps {
        let cp = c_prefix.trim_end_matches('/');
        if let Some(rel) = raw_path.strip_prefix(cp).and_then(|s| s.strip_prefix('/')) {
            let cand = safe_mapped_path(host_dir, rel)?;
            let meta = fs::symlink_metadata(&cand).map_err(|_| {
                CatalogError::Dag(format!(
                    "mapped local archive not found or symlink: {}",
                    cand.display()
                ))
            })?;
            if !meta.file_type().is_file() {
                return Err(CatalogError::Dag(format!(
                    "mapped local archive not found or symlink: {}",
                    cand.display()
                )));
            }
            return Ok(Some(cand));
        }
    }
    let cand = if raw_path.starts_with('/') {
        PathBuf::from(raw_path)
    } else {
        lock_dir.join(raw_path)
    };
    let meta = fs::symlink_metadata(&cand).map_err(|_| {
        CatalogError::Dag(format!(
            "local archive not found or symlink: {}",
            cand.display()
        ))
    })?;
    if !meta.file_type().is_file() {
        return Err(CatalogError::Dag(format!(
            "local archive not found or symlink: {}",
            cand.display()
        )));
    }
    let resolved = fs::canonicalize(&cand).map_err(|source| CatalogError::Io {
        path: cand.display().to_string(),
        source,
    })?;
    Ok(Some(resolved))
}

/// Ensure `<store_dir>/<expected_sha256><ext>` exists with exact `expected_sha256` (atomic rename).
pub async fn fetch_verified_archive(
    client: &reqwest::Client,
    urls: &[String],
    expected_sha256: &str,
    store_dir: &Path,
    ext: &str,
    lock_dir: &Path,
    local_channel_maps: &[(String, PathBuf)],
) -> Result<PathBuf> {
    if !is_valid_sha256(expected_sha256) {
        return Err(CatalogError::Dag(format!(
            "invalid expected sha256 digest: {expected_sha256:?}"
        )));
    }
    create_dir_all_with_mode(store_dir, 0o755)?;
    let dest = store_dir.join(format!("{expected_sha256}{ext}"));

    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if meta.file_type().is_file() && sha256_file(&dest).is_ok_and(|h| h == expected_sha256) {
            return Ok(dest);
        }
        if let Err(source) = fs::remove_file(&dest)
            && source.kind() != std::io::ErrorKind::NotFound
        {
            return Err(CatalogError::Io {
                path: dest.display().to_string(),
                source,
            });
        }
    }

    let mut last_error = "no source URLs provided".to_string();
    for url in urls {
        let local_src = if url.starts_with("http://") || url.starts_with("https://") {
            None
        } else {
            match resolve_local_archive(url, lock_dir, local_channel_maps) {
                Ok(p) => p,
                Err(err) => {
                    last_error = err.to_string();
                    continue;
                }
            }
        };

        let mut tmp = tempfile::Builder::new()
            .prefix(&format!(".{}-", &expected_sha256[..12]))
            .tempfile_in(store_dir)
            .map_err(|source| CatalogError::Io {
                path: store_dir.display().to_string(),
                source,
            })?;

        let attempt_res: Result<()> = async {
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;

            if let Some(src_path) = local_src {
                let mut in_fh = File::open(&src_path).map_err(|source| CatalogError::Io {
                    path: src_path.display().to_string(),
                    source,
                })?;
                let mut buf = vec![0u8; IO_CHUNK_BYTES];
                loop {
                    let n = in_fh.read(&mut buf).map_err(|source| CatalogError::Io {
                        path: src_path.display().to_string(),
                        source,
                    })?;
                    if n == 0 {
                        break;
                    }
                    total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                    if total > MAX_DOWNLOAD_BYTES {
                        return Err(CatalogError::Dag(format!(
                            "archive exceeds {MAX_DOWNLOAD_BYTES} bytes"
                        )));
                    }
                    hasher.update(&buf[..n]);
                    tmp.as_file_mut()
                        .write_all(&buf[..n])
                        .map_err(|source| CatalogError::Io {
                            path: tmp.path().display().to_string(),
                            source,
                        })?;
                }
            } else {
                let mut resp = client.get(url).send().await.map_err(|err| {
                    CatalogError::Dag(format!(
                        "{}: {}",
                        redact_channel_url(url),
                        reqwest_error_kind(&err)
                    ))
                })?;
                if resp.status() != reqwest::StatusCode::OK {
                    return Err(CatalogError::Dag(format!(
                        "{}: HTTP {}",
                        redact_channel_url(url),
                        resp.status().as_u16()
                    )));
                }
                while let Some(chunk) = resp.chunk().await.map_err(|err| {
                    CatalogError::Dag(format!(
                        "{}: {}",
                        redact_channel_url(url),
                        reqwest_error_kind(&err)
                    ))
                })? {
                    total = total.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
                    if total > MAX_DOWNLOAD_BYTES {
                        return Err(CatalogError::Dag(format!(
                            "archive from {} exceeds {MAX_DOWNLOAD_BYTES} bytes",
                            redact_channel_url(url)
                        )));
                    }
                    hasher.update(&chunk);
                    tmp.as_file_mut()
                        .write_all(&chunk)
                        .map_err(|source| CatalogError::Io {
                            path: tmp.path().display().to_string(),
                            source,
                        })?;
                }
            }

            let got_sha = hex::encode(hasher.finalize());
            if got_sha != expected_sha256 {
                return Err(CatalogError::Dag(format!(
                    "sha256 mismatch for {} (expected {expected_sha256}, got {got_sha})",
                    redact_channel_url(url)
                )));
            }
            tmp.as_file_mut()
                .flush()
                .map_err(|source| CatalogError::Io {
                    path: tmp.path().display().to_string(),
                    source,
                })?;
            set_mode_0644(tmp.path())?;
            Ok(())
        }
        .await;

        match attempt_res {
            Ok(()) => {
                persist_atomic(tmp, &dest)?;
                return Ok(dest);
            }
            Err(err) => {
                last_error = err.to_string();
                drop(tmp);
            }
        }
    }

    Err(CatalogError::Dag(format!(
        "failed fetching verified archive {expected_sha256}{ext}: {last_error}"
    )))
}

fn persist_atomic(tmp: NamedTempFile, dest: &Path) -> Result<()> {
    tmp.persist(dest).map_err(|err| CatalogError::Io {
        path: dest.display().to_string(),
        source: err.error,
    })?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Recipe condition evaluator (CF17) & `prepare-recipes`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum CondToken {
    Ident(String),
    Str(String),
    And,
    Or,
    Not,
    Eq,
    Ne,
    LParen,
    RParen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CondVal {
    Bool(bool),
    Str(String),
}

impl CondVal {
    fn truthy(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Str(s) => !s.is_empty(),
        }
    }
}

fn tokenize_condition(expr: &str) -> Option<Vec<CondToken>> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '(' => {
                tokens.push(CondToken::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(CondToken::RParen);
                i += 1;
            }
            '=' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(CondToken::Eq);
                i += 2;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(CondToken::Ne);
                i += 2;
            }
            '\'' | '"' => {
                let quote = ch;
                i += 1;
                let mut s = String::new();
                while i < chars.len() && chars[i] != quote {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    s.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
                i += 1;
                tokens.push(CondToken::Str(s));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                match word.as_str() {
                    "and" => tokens.push(CondToken::And),
                    "or" => tokens.push(CondToken::Or),
                    "not" => tokens.push(CondToken::Not),
                    _ => tokens.push(CondToken::Ident(word)),
                }
            }
            _ => return None,
        }
    }
    Some(tokens)
}

struct CondParser<'a> {
    tokens: &'a [CondToken],
    pos: usize,
    target_platform: &'a str,
}

impl<'a> CondParser<'a> {
    fn parse_or(&mut self) -> Option<CondVal> {
        let mut left = self.parse_and()?;
        while matches!(self.tokens.get(self.pos), Some(CondToken::Or)) {
            self.pos += 1;
            let right = self.parse_and()?;
            left = CondVal::Bool(left.truthy() || right.truthy());
        }
        Some(left)
    }

    fn parse_and(&mut self) -> Option<CondVal> {
        let mut left = self.parse_not()?;
        while matches!(self.tokens.get(self.pos), Some(CondToken::And)) {
            self.pos += 1;
            let right = self.parse_not()?;
            left = CondVal::Bool(left.truthy() && right.truthy());
        }
        Some(left)
    }

    fn parse_not(&mut self) -> Option<CondVal> {
        if matches!(self.tokens.get(self.pos), Some(CondToken::Not)) {
            self.pos += 1;
            let val = self.parse_not()?;
            return Some(CondVal::Bool(!val.truthy()));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Option<CondVal> {
        let left = self.parse_atom()?;
        match self.tokens.get(self.pos) {
            Some(CondToken::Eq) => {
                self.pos += 1;
                let right = self.parse_atom()?;
                Some(CondVal::Bool(left == right))
            }
            Some(CondToken::Ne) => {
                self.pos += 1;
                let right = self.parse_atom()?;
                Some(CondVal::Bool(left != right))
            }
            _ => Some(left),
        }
    }

    fn parse_atom(&mut self) -> Option<CondVal> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        match tok {
            CondToken::LParen => {
                let inner = self.parse_or()?;
                if !matches!(self.tokens.get(self.pos), Some(CondToken::RParen)) {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            CondToken::Str(s) => Some(CondVal::Str(s.clone())),
            CondToken::Ident(name) => self.resolve_ident(name),
            CondToken::And
            | CondToken::Or
            | CondToken::Not
            | CondToken::Eq
            | CondToken::Ne
            | CondToken::RParen => None,
        }
    }

    fn resolve_ident(&self, name: &str) -> Option<CondVal> {
        let tp = self.target_platform;
        match name {
            "true" | "True" => Some(CondVal::Bool(true)),
            "false" | "False" => Some(CondVal::Bool(false)),
            "linux" => Some(CondVal::Bool(tp.starts_with("linux-"))),
            "unix" => Some(CondVal::Bool(
                tp.starts_with("linux-") || tp.starts_with("osx-"),
            )),
            "osx" => Some(CondVal::Bool(tp.starts_with("osx-"))),
            "win" => Some(CondVal::Bool(tp.starts_with("win-"))),
            "x86_64" => Some(CondVal::Bool(matches!(
                tp,
                "linux-64" | "osx-64" | "win-64"
            ))),
            "aarch64" => Some(CondVal::Bool(tp == "linux-aarch64")),
            "arm64" => Some(CondVal::Bool(matches!(tp, "linux-aarch64" | "osx-arm64"))),
            "target_platform" | "build_platform" | "host_platform" => {
                Some(CondVal::Str(tp.to_string()))
            }
            _ => None,
        }
    }
}

/// Safely evaluate a rattler-build `if:` selector for `target_platform` (`CF17`).
/// Returns `None` when unrecognized so callers conservatively pre-cache both branches.
pub fn eval_recipe_condition(expr: &yaml_serde::Value, target_platform: &str) -> Option<bool> {
    match expr {
        yaml_serde::Value::Bool(b) => Some(*b),
        yaml_serde::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let tokens = tokenize_condition(trimmed)?;
            let mut parser = CondParser {
                tokens: &tokens,
                pos: 0,
                target_platform,
            };
            let val = parser.parse_or()?;
            if parser.pos != tokens.len() {
                return None;
            }
            Some(val.truthy())
        }
        yaml_serde::Value::Null
        | yaml_serde::Value::Number(_)
        | yaml_serde::Value::Sequence(_)
        | yaml_serde::Value::Mapping(_)
        | yaml_serde::Value::Tagged(_) => None,
    }
}

async fn precache_source_node(
    client: &reqwest::Client,
    node: &mut yaml_serde::Value,
    target_platform: &str,
    context: &BTreeMap<String, String>,
    r_sources_store: &Path,
    source_shas: &mut Vec<String>,
) -> Result<(usize, bool)> {
    let mut cached = 0usize;
    let mut mutated = false;

    match node {
        yaml_serde::Value::Sequence(seq) => {
            for item in seq.iter_mut() {
                let (c, m) = Box::pin(precache_source_node(
                    client,
                    item,
                    target_platform,
                    context,
                    r_sources_store,
                    source_shas,
                ))
                .await?;
                cached += c;
                mutated = mutated || m;
            }
            Ok((cached, mutated))
        }
        yaml_serde::Value::Mapping(map) => {
            let if_key = yaml_serde::Value::String("if".to_string());
            let then_key = yaml_serde::Value::String("then".to_string());
            let else_key = yaml_serde::Value::String("else".to_string());

            if let Some(if_expr) = map.get(&if_key).cloned()
                && (map.contains_key(&then_key) || map.contains_key(&else_key))
            {
                let cond = eval_recipe_condition(&if_expr, target_platform);
                if matches!(cond, Some(true) | None)
                    && let Some(then_node) = map.get_mut(&then_key)
                {
                    let (c, m) = Box::pin(precache_source_node(
                        client,
                        then_node,
                        target_platform,
                        context,
                        r_sources_store,
                        source_shas,
                    ))
                    .await?;
                    cached += c;
                    mutated = mutated || m;
                }
                if matches!(cond, Some(false) | None)
                    && let Some(else_node) = map.get_mut(&else_key)
                {
                    let (c, m) = Box::pin(precache_source_node(
                        client,
                        else_node,
                        target_platform,
                        context,
                        r_sources_store,
                        source_shas,
                    ))
                    .await?;
                    cached += c;
                    mutated = mutated || m;
                }
                return Ok((cached, mutated));
            }

            let url_key = yaml_serde::Value::String("url".to_string());
            let sha_key = yaml_serde::Value::String("sha256".to_string());
            let (Some(raw_url), Some(raw_sha)) = (map.get(&url_key), map.get(&sha_key)) else {
                return Ok((0, false));
            };
            let Some(sha_scalar) = yaml_scalar_to_string(raw_sha) else {
                return Ok((0, false));
            };
            let sha = substitute_recipe_context(&sha_scalar, context).to_ascii_lowercase();
            if !is_valid_sha256(&sha) {
                return Ok((0, false));
            }

            let mut urls = Vec::new();
            match raw_url {
                yaml_serde::Value::Sequence(seq) => {
                    for u in seq {
                        if let Some(s) = yaml_scalar_to_string(u) {
                            let sub = substitute_recipe_context(&s, context);
                            if !sub.is_empty() {
                                urls.push(sub);
                            }
                        }
                    }
                }
                yaml_serde::Value::String(s) => {
                    let sub = substitute_recipe_context(s, context);
                    if !sub.is_empty() {
                        urls.push(sub);
                    }
                }
                yaml_serde::Value::Number(n) => {
                    let sub = substitute_recipe_context(&n.to_string(), context);
                    if !sub.is_empty() {
                        urls.push(sub);
                    }
                }
                yaml_serde::Value::Null
                | yaml_serde::Value::Bool(_)
                | yaml_serde::Value::Mapping(_)
                | yaml_serde::Value::Tagged(_) => {}
            }

            let http_urls: Vec<String> = urls
                .iter()
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                .cloned()
                .collect();
            if http_urls.is_empty() {
                return Ok((0, false));
            }

            let first_fname = Url::parse(&http_urls[0])
                .map(|u| u.path().rsplit('/').next().unwrap_or("").to_string())
                .unwrap_or_default();
            let mut ext = ".tar.gz";
            for cand in [".tar.gz", ".tgz", ".tar.bz2", ".tar.xz", ".zip"] {
                if first_fname.ends_with(cand) {
                    ext = cand;
                    break;
                }
            }

            // The recipe does not name this folder: a new URL in it changes the
            // key of each package that is built already.
            let archive_urls: Vec<String> = http_urls
                .iter()
                .filter_map(|url| bioconductor_archive_url(url))
                .collect();
            fetch_verified_archive(
                client,
                &[http_urls, archive_urls].concat(),
                &sha,
                r_sources_store,
                ext,
                Path::new("."),
                &[],
            )
            .await?;
            source_shas.push(sha.clone());

            let cached_url = format!("file:///cache/r-sources/{sha}{ext}");
            if !urls.contains(&cached_url) {
                let mut new_urls = Vec::with_capacity(urls.len() + 1);
                new_urls.push(yaml_serde::Value::String(cached_url));
                for u in urls {
                    new_urls.push(yaml_serde::Value::String(u));
                }
                map.insert(url_key, yaml_serde::Value::Sequence(new_urls));
                mutated = true;
            }
            Ok((1, mutated))
        }
        yaml_serde::Value::Null
        | yaml_serde::Value::Bool(_)
        | yaml_serde::Value::Number(_)
        | yaml_serde::Value::String(_)
        | yaml_serde::Value::Tagged(_) => Ok((0, false)),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedRecipeMeta {
    pub name: String,
    pub version: String,
    pub noarch: bool,
    pub expected_subdir: String,
    pub deps: Vec<String>,
    pub source_sha256s: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildWavesPlan {
    pub target_platform: String,
    pub noarch_build_platform: String,
    pub waves: Vec<Vec<String>>,
    pub recipes: BTreeMap<String, StagedRecipeMeta>,
}

/// Pre-cache verified recipe sources (including `Conditional`, `CF17`) into `<cache>/r-sources/`
/// and emit the waves of the `build-order.json` of `recipes_dir` (`build-plan.json` + optional
/// `waves.tsv`).
pub async fn prepare_recipes_with_r_source_cache(
    recipes_dir: &Path,
    cache_dir: &Path,
    out_recipes_dir: &Path,
    plan_out: &Path,
    waves_tsv_out: Option<&Path>,
    target_platform: &str,
    noarch_build_platform: &str,
) -> Result<usize> {
    if !is_valid_platform(target_platform) || !is_valid_platform(noarch_build_platform) {
        return Err(CatalogError::Dag(
            "target-platform and noarch-build-platform must be linux-64 or linux-aarch64"
                .to_string(),
        ));
    }

    let order = read_build_order(recipes_dir)?;

    if out_recipes_dir.exists() || fs::symlink_metadata(out_recipes_dir).is_ok() {
        fs::remove_dir_all(out_recipes_dir).map_err(|source| CatalogError::Io {
            path: out_recipes_dir.display().to_string(),
            source,
        })?;
    }
    create_dir_all_with_mode(out_recipes_dir, 0o755)?;
    let r_sources_store = cache_dir.join("r-sources");
    create_dir_all_with_mode(&r_sources_store, 0o755)?;

    for entry in WalkDir::new(recipes_dir).follow_links(false) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!("failed walking {}: {err}", recipes_dir.display()))
        })?;
        if entry.file_type().is_symlink() {
            return Err(CatalogError::Dag(format!(
                "symlink inside recipes directory is forbidden: {}",
                entry.path().display()
            )));
        }
        let rel = entry
            .path()
            .strip_prefix(recipes_dir)
            .map_err(|err| CatalogError::Dag(format!("strip_prefix failed: {err}")))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dst = out_recipes_dir.join(rel);
        if entry.file_type().is_dir() {
            create_dir_all_with_mode(&dst, 0o755)?;
        } else if entry.file_type().is_file() {
            if let Some(p) = dst.parent() {
                create_dir_all_with_mode(p, 0o755)?;
            }
            fs::copy(entry.path(), &dst).map_err(|source| CatalogError::Io {
                path: dst.display().to_string(),
                source,
            })?;
            set_mode_0644(&dst)?;
        }
    }

    let client = build_http_client(HTTP_DOWNLOAD_TIMEOUT_SECS)?;
    let mut recipe_files = Vec::new();
    for entry in WalkDir::new(out_recipes_dir).follow_links(false) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!(
                "failed walking {}: {err}",
                out_recipes_dir.display()
            ))
        })?;
        if entry.file_type().is_file() && entry.file_name() == "recipe.yaml" {
            recipe_files.push(entry.into_path());
        }
    }
    recipe_files.sort();

    let mut recipes_meta: BTreeMap<String, StagedRecipeMeta> = BTreeMap::new();
    let mut cached_sources = 0usize;

    for recipe_file in recipe_files {
        let pkg_dir = recipe_file.parent().unwrap_or(out_recipes_dir);
        let source_label = recipe_file.display().to_string();
        let raw_text = read_file_bounded(&recipe_file, MAX_RECIPE_BYTES)?;
        let mut doc: yaml_serde::Value = yaml_serde::from_str(&raw_text)
            .map_err(|err| CatalogError::Dag(format!("invalid YAML in {source_label}: {err}")))?;
        let Some(doc_map) = doc.as_mapping_mut() else {
            return Err(CatalogError::Dag(format!(
                "recipe {source_label} is not a YAML mapping"
            )));
        };

        let hdr = parse_recipe_header(doc_map, &source_label)?;
        let pkg_name = hdr.name;
        let pkg_version = hdr.version;
        let is_noarch = hdr.noarch;
        let context = hdr.context;
        let deps = order.needs.get(&pkg_name).ok_or_else(|| {
            CatalogError::Dag(format!(
                "{BUILD_ORDER_FILE} has no recipe {pkg_name:?} of {source_label}"
            ))
        })?;

        if pkg_dir != out_recipes_dir.join(&pkg_name) {
            return Err(CatalogError::Dag(format!(
                "recipe {pkg_name:?} is not in the directory of its name: {source_label}"
            )));
        }
        if is_noarch && target_platform != noarch_build_platform {
            return Err(CatalogError::Dag(format!(
                "forbidden noarch recipe {pkg_name:?} scheduled for {target_platform} (noarch owner is {noarch_build_platform})"
            )));
        }
        let expected_subdir = if is_noarch {
            "noarch".to_string()
        } else {
            target_platform.to_string()
        };

        let mut source_shas = Vec::new();
        let mut mutated = false;
        let src_key = yaml_serde::Value::String("source".to_string());
        if let Some(src_node) = doc_map.get_mut(&src_key) {
            let (c_cnt, m) = precache_source_node(
                &client,
                src_node,
                target_platform,
                &context,
                &r_sources_store,
                &mut source_shas,
            )
            .await?;
            cached_sources += c_cnt;
            mutated = m;
        }
        if mutated {
            let dumped = yaml_serde::to_string(&doc).map_err(|err| {
                CatalogError::Dag(format!("failed serializing staged {source_label}: {err}"))
            })?;
            fs::write(&recipe_file, dumped).map_err(|source| CatalogError::Io {
                path: source_label.clone(),
                source,
            })?;
            set_mode_0644(&recipe_file)?;
        }

        source_shas.sort();
        source_shas.dedup();
        recipes_meta.insert(
            pkg_name.clone(),
            StagedRecipeMeta {
                name: pkg_name,
                version: pkg_version,
                noarch: is_noarch,
                expected_subdir,
                deps: deps.iter().cloned().collect(),
                source_sha256s: source_shas,
            },
        );
    }

    let waves = order.waves;
    let mut ordered: Vec<&String> = waves.iter().flatten().collect();
    ordered.sort();
    if !ordered.into_iter().eq(recipes_meta.keys()) {
        return Err(CatalogError::Dag(format!(
            "the waves of {BUILD_ORDER_FILE} do not hold each recipe of {} one time",
            recipes_dir.display()
        )));
    }
    let plan_doc = BuildWavesPlan {
        target_platform: target_platform.to_string(),
        noarch_build_platform: noarch_build_platform.to_string(),
        waves: waves.clone(),
        recipes: recipes_meta.clone(),
    };
    let json = serde_json::to_string_pretty(&plan_doc)
        .map_err(|err| CatalogError::Dag(format!("failed serializing build plan: {err}")))?;
    fs::write(plan_out, format!("{json}\n")).map_err(|source| CatalogError::Io {
        path: plan_out.display().to_string(),
        source,
    })?;
    set_mode_0644(plan_out)?;

    if let Some(tsv_path) = waves_tsv_out {
        let mut tsv = String::new();
        for (wave_idx, wave) in waves.iter().enumerate() {
            for name in wave {
                let meta = &recipes_meta[name];
                tsv.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\n",
                    wave_idx + 1,
                    meta.name,
                    meta.expected_subdir,
                    meta.version,
                    if meta.noarch { "true" } else { "false" }
                ));
            }
        }
        fs::write(tsv_path, tsv).map_err(|source| CatalogError::Io {
            path: tsv_path.display().to_string(),
            source,
        })?;
        set_mode_0644(tsv_path)?;
    }

    Ok(cached_sources)
}

// ---------------------------------------------------------------------------
// Per-recipe `.conda` output check, `info/index.json` + `info/recipe/` check,
// and `C295` reproducibility reconciliation against live channel repodata
// ---------------------------------------------------------------------------

/// Inspect a private per-recipe `/out` directory (`TF12`, `CF15`): require EXACTLY ONE regular
/// non-symlink `.conda` archive in `<expected_subdir>/<filename>.conda` matching `(name, version)`.
/// The other directories of `/out` hold sources and work files of the recipe, not outputs.
pub fn find_built_conda(
    recipe_out: &Path,
    expected_name: &str,
    expected_version: &str,
    expected_subdir: &str,
) -> Result<(PathBuf, String)> {
    let resolved_out = fs::canonicalize(recipe_out).map_err(|source| CatalogError::Io {
        path: recipe_out.display().to_string(),
        source,
    })?;
    let mut found = Vec::new();
    let output_dirs = VALID_SUBDIRS.map(|subdir| resolved_out.join(subdir));
    for entry in output_dirs
        .iter()
        .filter(|dir| fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()))
        .flat_map(|dir| WalkDir::new(dir).min_depth(1).follow_links(false))
    {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!("failed walking {}: {err}", resolved_out.display()))
        })?;
        let path = entry.path();
        let is_conda = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".conda"));
        if !is_conda {
            continue;
        }
        if entry.file_type().is_symlink() || !entry.file_type().is_file() {
            return Err(CatalogError::Dag(format!(
                "recipe {expected_name:?} emitted symlinked or non-regular .conda: {}",
                path.display()
            )));
        }
        found.push(path.to_path_buf());
    }
    found.sort();

    if found.len() != 1 {
        let rels: Vec<String> = found
            .iter()
            .map(|p| {
                p.strip_prefix(&resolved_out)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        return Err(CatalogError::Dag(format!(
            "recipe {expected_name:?} must emit exactly 1 .conda archive in its private /out, found {rels:?} (TF12/CF15)"
        )));
    }

    let archive = found.remove(0);
    let rel = archive
        .strip_prefix(&resolved_out)
        .unwrap_or(&archive)
        .to_string_lossy()
        .replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() != 2 || parts[0] != expected_subdir {
        return Err(CatalogError::Dag(format!(
            "recipe {expected_name:?} emitted {rel:?}, expected under {expected_subdir}/ (TF12)"
        )));
    }
    let fname = parts[1];
    let parsed_fn = parse_conda_archive_filename(fname, false, "built .conda")?;
    if parsed_fn.name != expected_name.to_ascii_lowercase()
        || parsed_fn.version_key != parse_conda_version(expected_version)?
    {
        return Err(CatalogError::Dag(format!(
            "built .conda filename {fname:?} does not match planned {expected_name}=={expected_version} (TF12)"
        )));
    }
    Ok((archive, fname.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltCondaResult {
    pub status: String, // "built" | "published"
    pub reproducibility_finding: Option<ReproducibilityFinding>,
    pub name: String,
    pub version: String,
    pub subdir: String,
    pub filename: String,
    pub sha256: String,
    pub archive_path: String,
}

/// Whether a package can install the file `path`. A build script that we copied from another
/// channel can write a file that an installer, a shell, R, or Python runs by itself. Thus an R
/// package has its files only in its own library. Another package has programs and libraries, and
/// each directory below `lib/` and `share/` has the name of its package, so that no package can
/// write through a link of another package.
fn is_permitted_place(path: &Path, package: &str) -> bool {
    let path = normalize_lexical_path(path);
    let parts: Option<Vec<&str>> = path
        .components()
        .map(|part| match part {
            Component::Normal(part) => part.to_str(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect();
    match parts.as_deref() {
        Some(["lib", "R", "library", library, _, ..]) => package
            .strip_prefix("r-")
            .is_some_and(|name| library.eq_ignore_ascii_case(name)),
        _ if package.starts_with("r-") => false,
        Some(["lib", file]) => is_shared_library(file),
        Some(["include", _]) => true,
        Some(["bin", program]) => !program.starts_with('.'),
        Some(["lib" | "share", dir, _, ..]) => *dir == package,
        _ => false,
    }
}

fn is_shared_library(file: &str) -> bool {
    let name = file.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    name.ends_with(".so")
}

/// Refuse each file outside the permitted places, and each file that `paths.json` does not name.
fn check_places(package: &CondaPackageDir, name: &str) -> Result<()> {
    let refuse = |path: &Path, why: &str| {
        Err(CatalogError::Dag(format!(
            "built package {name} has {}, which {why}",
            path.display()
        )))
    };
    if package.index_json.noarch.is_python() {
        return Err(CatalogError::Dag(format!(
            "built package {name} is `noarch: python`: an installer writes programs that `info/paths.json` does not name"
        )));
    }
    let mut listed = BTreeSet::new();
    for entry in &package.paths_json.paths {
        if !is_permitted_place(&entry.relative_path, name) {
            return refuse(
                &entry.relative_path,
                "is not in a place that a package can use: an installer or a shell can run it at the user",
            );
        }
        listed.insert(normalize_lexical_path(&entry.relative_path));
    }
    for entry in WalkDir::new(&package.package_dir).min_depth(1) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!(
                "failed walking {}: {err}",
                package.package_dir.display()
            ))
        })?;
        let path = entry
            .path()
            .strip_prefix(&package.package_dir)
            .unwrap_or(entry.path());
        if !entry.file_type().is_dir() && !path.starts_with("info") && !listed.contains(path) {
            return refuse(path, "`info/paths.json` does not name");
        }
    }
    Ok(())
}

/// Compare the environments that the builder solved with the channels of the build. The pre-check
/// compares only the solve that it made itself.
pub fn check_built_environments(
    extracted_pkg_dir: &Path,
    name: &str,
    channels: &BuildChannels,
) -> Result<()> {
    let rendered = "info/recipe/rendered_recipe.yaml";
    let text = read_conda_info_file_bounded_opt(
        extracted_pkg_dir,
        Path::new("recipe/rendered_recipe.yaml"),
        MAX_RECIPE_BYTES,
        name,
    )
    .map_err(|err| CatalogError::Dag(format!("invalid {rendered} of {name}: {err}")))?
    .ok_or_else(|| CatalogError::Dag(format!("built package {name} has no {rendered}")))?;
    for output in parse_rendered(&text, rendered)? {
        let host = output.finalized_dependencies.host.as_ref();
        // Each recipe of an R package has r-base in `host`, so an archive without it gives nothing to compare.
        if name.starts_with("r-")
            && !host.is_some_and(|host| host.resolved.iter().any(|record| record.name == "r-base"))
        {
            return Err(CatalogError::Dag(format!(
                "built package {name} records no host environment with r-base in {rendered}"
            )));
        }
        let foreign = channels.foreign(output.finalized_dependencies.resolved());
        if !foreign.is_empty() {
            return Err(CatalogError::Dag(format!(
                "the build of {name} used a package of another channel: {}",
                foreign.into_iter().collect::<Vec<_>>().join(", ")
            )));
        }
    }
    Ok(())
}

/// Verify `info/index.json` and `info/recipe/` of a `.conda` extracted by `inflexa-pkg extract`
/// via the single `inflexa_pkg::materialize::conda` reader (`C301` Point 1, `KF44`/`TF14`, `TF12`)
/// and reconcile against live channel repodata into ephemeral `reconcile_dir` (`C295`, `C301` Point 2).
#[allow(
    clippy::too_many_arguments,
    reason = "CLI subcommand parameters map directly to build worker arguments"
)]
pub async fn verify_built_conda(
    archive_path: &Path,
    extracted_pkg_dir: &Path,
    expected_name: &str,
    expected_version: &str,
    expected_subdir: &str,
    expected_noarch: bool,
    channel_url: Option<&str>,
    reconcile_dir: Option<&Path>,
) -> Result<BuiltCondaResult> {
    // C301 Point 1 + C305 Point 1 (KF44/TF14/KF58): delegate all `.conda` directory, metadata,
    // `index.json`, and `paths.json` checks exclusively to `inflexa_pkg::materialize::conda`.
    let expected_ver = parse_conda_version(expected_version)?;
    let package = read_conda_package_dir(
        extracted_pkg_dir,
        expected_name,
        "built conda archive",
        CondaReadOptions {
            require_paths_json: true,
            verify_paths_sha256: true,
            enforce_install_rules: false,
        },
        CondaIndexExpectation::BuiltRecipe {
            expected_name,
            expected_version: &expected_ver,
            expected_subdir,
            expected_noarch,
        },
    )
    .map_err(|err| {
        CatalogError::Dag(format!(
            "invalid extracted conda package {}: {err}",
            extracted_pkg_dir.display()
        ))
    })?;

    check_places(&package, expected_name)?;

    // Theo [32] + KF44/TF14: read `info/recipe/rendered_recipe.yaml` (or `recipe.yaml`) strictly
    // through `inflexa_pkg::materialize::conda::read_conda_info_file_bounded_opt` so symlinked
    // `info/` or `info/recipe/` directories and non-regular files fail closed.
    let (recipe_label, rdoc_text) = match read_conda_info_file_bounded_opt(
        extracted_pkg_dir,
        Path::new("recipe/rendered_recipe.yaml"),
        MAX_RECIPE_BYTES,
        expected_name,
    )
    .map_err(|err| CatalogError::Dag(format!("invalid built .conda recipe metadata: {err}")))?
    {
        Some(text) => ("info/recipe/rendered_recipe.yaml", text),
        None => match read_conda_info_file_bounded_opt(
            extracted_pkg_dir,
            Path::new("recipe/recipe.yaml"),
            MAX_RECIPE_BYTES,
            expected_name,
        )
        .map_err(|err| CatalogError::Dag(format!("invalid built .conda recipe metadata: {err}")))?
        {
            Some(text) => ("info/recipe/recipe.yaml", text),
            None => {
                return Err(CatalogError::Dag(format!(
                    "built .conda archive {} is missing info/recipe/rendered_recipe.yaml and recipe.yaml",
                    extracted_pkg_dir.display()
                )));
            }
        },
    };
    let rdoc: yaml_serde::Value = yaml_serde::from_str(&rdoc_text)
        .map_err(|err| CatalogError::Dag(format!("invalid YAML in {recipe_label}: {err}")))?;
    let Some(rdoc_map) = rdoc.as_mapping() else {
        return Err(CatalogError::Dag(format!("invalid YAML in {recipe_label}")));
    };
    let inner_map = match rdoc_map.get(yaml_serde::Value::String("recipe".to_string())) {
        Some(yaml_serde::Value::Mapping(m)) => m,
        _ => rdoc_map,
    };
    let r_hdr = parse_recipe_header(inner_map, recipe_label)?;
    if r_hdr.name != expected_name.to_ascii_lowercase()
        || r_hdr.version_key != parse_conda_version(expected_version)?
    {
        return Err(CatalogError::Dag(format!(
            "built .conda {recipe_label} declares {}=={}, expected {expected_name}=={expected_version} (TF12)",
            r_hdr.name, r_hdr.version
        )));
    }

    let filename = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CatalogError::Dag("invalid archive path".to_string()))?
        .to_string();
    let rebuilt_sha = sha256_file(archive_path)?;

    // C295 + C301 Point 2: Reconcile against live channel repodata into ephemeral `reconcile_dir`
    // (NEVER writing `.conda` outputs into persistent `--cache-dir`). If `(name, version, filename)`
    // is already published, NEVER overwrite it; report a reproducibility finding if sha256 differs.
    if let Some(raw_chan) = channel_url {
        let norm_chan = normalize_channel_url(raw_chan)?;
        let client = build_http_client(REPODATA_TIMEOUT_SECS)?;
        if let Some(repodata) = fetch_subdir_repodata(&client, &norm_chan, expected_subdir).await? {
            let mut live = crate::repodata::LiveChannelIndex::default();
            index_subdir_repodata(&mut live, expected_subdir, &repodata)?;
            match reconcile_archive_against_published(
                expected_subdir,
                &filename,
                expected_name,
                expected_version,
                &rebuilt_sha,
                &live,
            )? {
                ReconcileOutcome::NotPublished => {}
                ReconcileOutcome::PublishedIdentical { published_sha256 } => {
                    let store = reconcile_dir.ok_or_else(|| {
                        CatalogError::Dag(
                            "--reconcile-dir is required when reconciling against --channel"
                                .to_string(),
                        )
                    })?;
                    let pub_url = format!("{norm_chan}/{expected_subdir}/{filename}");
                    let pub_path = fetch_verified_archive(
                        &client,
                        &[pub_url],
                        &published_sha256,
                        store,
                        ".conda",
                        Path::new("."),
                        &[],
                    )
                    .await?;
                    return Ok(BuiltCondaResult {
                        status: "published".to_string(),
                        reproducibility_finding: None,
                        name: expected_name.to_ascii_lowercase(),
                        version: expected_version.to_string(),
                        subdir: expected_subdir.to_string(),
                        filename,
                        sha256: published_sha256,
                        archive_path: pub_path.display().to_string(),
                    });
                }
                ReconcileOutcome::PublishedDifferent(finding) => {
                    eprintln!(
                        "[reproducibility-finding] {}/{} ({}=={}): rebuilt sha256 {} differs from published sha256 {}; keeping published artifact without overwrite",
                        finding.subdir,
                        finding.filename,
                        finding.name,
                        finding.version,
                        finding.rebuilt_sha256,
                        finding.published_sha256
                    );
                    let store = reconcile_dir.ok_or_else(|| {
                        CatalogError::Dag(
                            "--reconcile-dir is required when reconciling against --channel"
                                .to_string(),
                        )
                    })?;
                    let pub_url = format!("{norm_chan}/{expected_subdir}/{filename}");
                    let pub_path = fetch_verified_archive(
                        &client,
                        &[pub_url],
                        &finding.published_sha256,
                        store,
                        ".conda",
                        Path::new("."),
                        &[],
                    )
                    .await?;
                    let pub_sha = finding.published_sha256.clone();
                    return Ok(BuiltCondaResult {
                        status: "published".to_string(),
                        reproducibility_finding: Some(finding),
                        name: expected_name.to_ascii_lowercase(),
                        version: expected_version.to_string(),
                        subdir: expected_subdir.to_string(),
                        filename,
                        sha256: pub_sha,
                        archive_path: pub_path.display().to_string(),
                    });
                }
            }
        }
    }

    Ok(BuiltCondaResult {
        status: "built".to_string(),
        reproducibility_finding: None,
        name: expected_name.to_ascii_lowercase(),
        version: expected_version.to_string(),
        subdir: expected_subdir.to_string(),
        filename,
        sha256: rebuilt_sha,
        archive_path: archive_path.display().to_string(),
    })
}

fn read_build_plan(plan_path: &Path) -> Result<BuildWavesPlan> {
    serde_json::from_str(&read_file_bounded(plan_path, MAX_JSON_BYTES)?)
        .map_err(|err| CatalogError::Dag(format!("invalid build-plan.json: {err}")))
}

fn check_wave_index(plan: &BuildWavesPlan, wave_idx: usize) -> Result<()> {
    if wave_idx == 0 || wave_idx > plan.waves.len() {
        return Err(CatalogError::Dag(format!(
            "wave index {wave_idx} out of range (1..={})",
            plan.waves.len()
        )));
    }
    Ok(())
}

/// The worker of a recipe writes `results/<name>.json` as its last step, so the file
/// exists only when the build and each check of the recipe passed.
fn has_build_result(results_dir: &Path, name: &str) -> Result<bool> {
    let path = results_dir.join(format!("{name}.json"));
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(CatalogError::Io {
            path: path.display().to_string(),
            source,
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureStatus {
    /// The build ran and left no build result.
    Failed,
    /// A dependency failed or was skipped, so the build did not run.
    Skipped,
}

/// One entry of `build-failures.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeFailure {
    pub name: String,
    pub subdir: String,
    pub status: FailureStatus,
    /// The failed or skipped recipes that a skipped recipe needs, also through a recipe that
    /// this build does not build.
    pub because: Vec<String>,
}

/// The noarch recipes that failed or were skipped in the build of the noarch owner. The
/// arch recipes of that build are not the recipes of this build, so they block nothing.
fn read_upstream_failures(path: Option<&Path>) -> Result<BTreeSet<String>> {
    let Some(path) = path else {
        return Ok(BTreeSet::new());
    };
    let failures: Vec<RecipeFailure> =
        serde_json::from_str(&read_file_bounded(path, MAX_JSON_BYTES)?).map_err(|err| {
            CatalogError::Dag(format!(
                "invalid upstream build failures {}: {err}",
                path.display()
            ))
        })?;
    Ok(failures
        .into_iter()
        .filter(|failure| failure.subdir == "noarch")
        .map(|failure| failure.name)
        .collect())
}

fn blocking_deps(
    meta: &StagedRecipeMeta,
    failures: &BTreeMap<String, RecipeFailure>,
    upstream: &BTreeSet<String>,
) -> Vec<String> {
    let blocking: BTreeSet<&String> = meta
        .deps
        .iter()
        .filter(|dep| failures.contains_key(*dep) || upstream.contains(*dep))
        .collect();
    blocking.into_iter().cloned().collect()
}

/// The failed and skipped recipes of the first `waves` waves of `plan`.
fn classify_waves(
    plan: &BuildWavesPlan,
    results_dir: &Path,
    upstream: &BTreeSet<String>,
    waves: usize,
) -> Result<BTreeMap<String, RecipeFailure>> {
    let mut failures = BTreeMap::new();
    for wave in &plan.waves[..waves] {
        for name in wave {
            let meta = plan.recipes.get(name).ok_or_else(|| {
                CatalogError::Dag(format!("missing recipe {name:?} in build-plan.json"))
            })?;
            let because = blocking_deps(meta, &failures, upstream);
            let status = if !because.is_empty() {
                FailureStatus::Skipped
            } else if !has_build_result(results_dir, name)? {
                FailureStatus::Failed
            } else {
                continue;
            };
            failures.insert(
                name.clone(),
                RecipeFailure {
                    name: name.clone(),
                    subdir: meta.expected_subdir.clone(),
                    status,
                    because,
                },
            );
        }
    }
    Ok(failures)
}

/// The recipes of wave `wave_idx` that must not build: a dependency failed or was skipped in
/// an earlier wave, or is a failed or skipped noarch recipe of `upstream_failures`.
pub fn skipped_recipes(
    plan_path: &Path,
    wave_idx: usize,
    results_dir: &Path,
    upstream_failures: Option<&Path>,
) -> Result<Vec<RecipeFailure>> {
    let plan = read_build_plan(plan_path)?;
    check_wave_index(&plan, wave_idx)?;
    let upstream = read_upstream_failures(upstream_failures)?;
    let failures = classify_waves(&plan, results_dir, &upstream, wave_idx - 1)?;
    let mut skipped = Vec::new();
    for name in &plan.waves[wave_idx - 1] {
        let meta = plan.recipes.get(name).ok_or_else(|| {
            CatalogError::Dag(format!("missing recipe {name:?} in build-plan.json"))
        })?;
        let because = blocking_deps(meta, &failures, &upstream);
        if !because.is_empty() {
            skipped.push(RecipeFailure {
                name: name.clone(),
                subdir: meta.expected_subdir.clone(),
                status: FailureStatus::Skipped,
                because,
            });
        }
    }
    Ok(skipped)
}

/// Collect one completed wave's verified results into `output_dir` (new only) and `intra_chan`
/// (new + reconciled published), and record any `C295` reproducibility findings. A recipe
/// without a build result failed or was skipped: `check_build_complete` reports it.
pub fn collect_wave(
    plan_path: &Path,
    wave_idx: usize,
    results_dir: &Path,
    output_dir: &Path,
    intra_chan: &Path,
    repro_out: &Path,
) -> Result<()> {
    let plan = read_build_plan(plan_path)?;
    check_wave_index(&plan, wave_idx)?;
    let mut findings: Vec<ReproducibilityFinding> = if repro_out.is_file() {
        serde_json::from_str(&read_file_bounded(repro_out, MAX_JSON_BYTES)?).map_err(|err| {
            CatalogError::Dag(format!("invalid reproducibility-findings.json: {err}"))
        })?
    } else {
        Vec::new()
    };

    for pkg_name in &plan.waves[wave_idx - 1] {
        let meta = plan.recipes.get(pkg_name).ok_or_else(|| {
            CatalogError::Dag(format!("missing recipe {pkg_name:?} in build-plan.json"))
        })?;
        if !has_build_result(results_dir, pkg_name)? {
            continue;
        }
        let res_path = results_dir.join(format!("{pkg_name}.json"));
        let res: BuiltCondaResult =
            serde_json::from_str(&read_file_bounded(&res_path, MAX_JSON_BYTES)?).map_err(
                |err| {
                    CatalogError::Dag(format!(
                        "missing or invalid build result for {pkg_name:?}: {err}"
                    ))
                },
            )?;
        if res.name != meta.name
            || res.subdir != meta.expected_subdir
            || parse_conda_version(&res.version)? != parse_conda_version(&meta.version)?
        {
            return Err(CatalogError::Dag(format!(
                "build result mismatch for {pkg_name:?}: got {}/{}=={}, expected {}/{}=={}",
                res.subdir, res.name, res.version, meta.expected_subdir, meta.name, meta.version
            )));
        }
        let src = Path::new(&res.archive_path);
        let dst_intra_sd = intra_chan.join(&res.subdir);
        create_dir_all_with_mode(&dst_intra_sd, 0o755)?;
        let dst_intra = dst_intra_sd.join(&res.filename);
        fs::copy(src, &dst_intra).map_err(|source| CatalogError::Io {
            path: dst_intra.display().to_string(),
            source,
        })?;
        set_mode_0644(&dst_intra)?;

        if res.status == "built" {
            let dst_out_sd = output_dir.join(&res.subdir);
            create_dir_all_with_mode(&dst_out_sd, 0o755)?;
            let dst_out = dst_out_sd.join(&res.filename);
            fs::copy(src, &dst_out).map_err(|source| CatalogError::Io {
                path: dst_out.display().to_string(),
                source,
            })?;
            set_mode_0644(&dst_out)?;
        } else if res.status == "published" {
            if let Some(finding) = res.reproducibility_finding {
                findings.push(finding);
            }
        } else {
            return Err(CatalogError::Dag(format!(
                "unknown build result status {:?} for {pkg_name:?}",
                res.status
            )));
        }
    }

    findings.sort_by(|a, b| (&a.subdir, &a.filename).cmp(&(&b.subdir, &b.filename)));
    let json = serde_json::to_string_pretty(&findings)
        .map_err(|err| CatalogError::Dag(format!("failed serializing findings: {err}")))?;
    fs::write(repro_out, format!("{json}\n")).map_err(|source| CatalogError::Io {
        path: repro_out.display().to_string(),
        source,
    })?;
    set_mode_0644(repro_out)?;
    Ok(())
}

/// Assert every planned `(name, normalized version, expected_subdir)` completed with valid status
/// (`CF15`, `KF52`), and optionally emit `manifest-reconciled.sha256` covering `status == "published"`
/// entries so unlocked C295-reconciled runs hand published digests cleanly to `publish.sh` (`CF55`).
/// `failures_out` gets each failed and skipped recipe, or `[]` when each planned recipe completed.
pub fn check_build_complete(
    plan_path: &Path,
    results_dir: &Path,
    reconciled_manifest_out: Option<&Path>,
    upstream_failures: Option<&Path>,
    failures_out: Option<&Path>,
) -> Result<()> {
    let plan = read_build_plan(plan_path)?;
    let upstream = read_upstream_failures(upstream_failures)?;
    let mut planned_set: BTreeSet<(String, Version, String)> = BTreeSet::new();
    for m in plan.recipes.values() {
        planned_set.insert((
            m.name.clone(),
            parse_conda_version(&m.version)?,
            m.expected_subdir.clone(),
        ));
    }
    let mut completed_set: BTreeSet<(String, Version, String)> = BTreeSet::new();
    let mut reconciled_entries: BTreeMap<String, String> = BTreeMap::new();
    for entry in fs::read_dir(results_dir).map_err(|source| CatalogError::Io {
        path: results_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| CatalogError::Io {
            path: results_dir.display().to_string(),
            source,
        })?;
        if entry.path().extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let res: BuiltCondaResult =
            serde_json::from_str(&read_file_bounded(&entry.path(), MAX_JSON_BYTES)?).map_err(
                |err| {
                    CatalogError::Dag(format!(
                        "invalid build result {}: {err}",
                        entry.path().display()
                    ))
                },
            )?;
        if res.status != "built" && res.status != "published" {
            return Err(CatalogError::Dag(format!(
                "invalid build result status {:?} in {}",
                res.status,
                entry.path().display()
            )));
        }
        let ver_key = parse_conda_version(&res.version)?;
        let key = (res.name.clone(), ver_key.clone(), res.subdir.clone());
        if !completed_set.insert(key.clone()) {
            return Err(CatalogError::Dag(format!(
                "duplicate build result for {}/{}=={}",
                key.2, key.0, key.1
            )));
        }
        if res.status == "published" {
            if !is_valid_subdir(&res.subdir) || !is_valid_sha256(&res.sha256) {
                return Err(CatalogError::Dag(format!(
                    "invalid reconciled build result in {}",
                    entry.path().display()
                )));
            }
            let parsed = parse_conda_archive_filename(&res.filename, false, "build result")?;
            if parsed.name != res.name.to_ascii_lowercase() || parsed.version_key != ver_key {
                return Err(CatalogError::Dag(format!(
                    "reconciled build result filename {:?} ({}=={}) does not match result identity {}=={} in {}",
                    res.filename,
                    parsed.name,
                    parsed.version,
                    res.name,
                    res.version,
                    entry.path().display()
                )));
            }
            let rel = format!("{}/{}", res.subdir, res.filename);
            if reconciled_entries.insert(rel.clone(), res.sha256).is_some() {
                return Err(CatalogError::Dag(format!(
                    "duplicate reconciled build archive {rel} in {}",
                    entry.path().display()
                )));
            }
        }
    }
    let missing: Vec<_> = planned_set.difference(&completed_set).collect();
    let extra: Vec<_> = completed_set.difference(&planned_set).collect();
    if !extra.is_empty() {
        return Err(CatalogError::Dag(format!(
            "built package set does not equal planned recipe set (missing={missing:?}, extra={extra:?}, CF15)"
        )));
    }
    if let Some(out_path) = reconciled_manifest_out {
        let mut body = String::new();
        for (rel, sha) in &reconciled_entries {
            body.push_str(&format!("{sha}  {rel}\n"));
        }
        fs::write(out_path, body).map_err(|source| CatalogError::Io {
            path: out_path.display().to_string(),
            source,
        })?;
        set_mode_0644(out_path)?;
    }
    let failures = classify_waves(&plan, results_dir, &upstream, plan.waves.len())?;
    let missing_names: BTreeSet<&String> = missing.iter().map(|(name, _, _)| name).collect();
    if !failures.keys().eq(missing_names.iter().copied()) {
        return Err(CatalogError::Dag(format!(
            "built package set does not equal planned recipe set (missing={missing:?}, extra={extra:?}, CF15)"
        )));
    }
    if let Some(out_path) = failures_out {
        let list: Vec<&RecipeFailure> = failures.values().collect();
        let json = serde_json::to_string_pretty(&list).map_err(|err| {
            CatalogError::Dag(format!("failed serializing build failures: {err}"))
        })?;
        fs::write(out_path, format!("{json}\n")).map_err(|source| CatalogError::Io {
            path: out_path.display().to_string(),
            source,
        })?;
        set_mode_0644(out_path)?;
    }
    if failures.is_empty() {
        return Ok(());
    }
    let mut report = String::new();
    for failure in failures.values() {
        match failure.status {
            FailureStatus::Failed => {
                report.push_str(&format!("\n  failed  {}/{}", failure.subdir, failure.name));
            }
            FailureStatus::Skipped => report.push_str(&format!(
                "\n  skipped {}/{} (needs {})",
                failure.subdir,
                failure.name,
                failure.because.join(", ")
            )),
        }
    }
    Err(CatalogError::Dag(format!(
        "{} of {} planned recipe(s) did not complete (CF15):{report}",
        failures.len(),
        planned_set.len()
    )))
}

// ---------------------------------------------------------------------------
// `fetch-cache` (C288 + C293 + C294 + C295: archive-only, ZERO `built-wheels/`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdistBuildEntry {
    pub env: String,
    pub c_pref: String,
    pub name: String,
    pub version: String,
    pub filename: String,
    pub sdist_store: String,
    pub sdist_sha256: String,
    pub sdist_rel: String,
    pub py_ver: Option<(u8, u8)>,
    pub glibc: (u16, u16),
}

fn resolve_path_before_create(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| CatalogError::Io {
                path: ".".to_string(),
                source,
            })?
            .join(path)
    };
    if abs.exists() {
        return fs::canonicalize(&abs).map_err(|source| CatalogError::Io {
            path: abs.display().to_string(),
            source,
        });
    }
    // KF62 / CF62: normalize lexical `.` and `..` via the single workspace helper BEFORE
    // walking up to the nearest existing ancestor for `fs::canonicalize`.
    let normalized = normalize_lexical_path(&abs);
    let mut existing = normalized.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                match existing.parent() {
                    Some(parent) if parent != existing => existing = parent,
                    _ => break,
                }
            }
            None => break,
        }
    }
    let mut resolved = if existing.exists() {
        fs::canonicalize(existing).map_err(|source| CatalogError::Io {
            path: existing.display().to_string(),
            source,
        })?
    } else {
        existing.to_path_buf()
    };
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn container_prefix_for_env(env_name: &str) -> String {
    match env_name {
        "default" => "/opt/env".to_string(),
        "tools" => "/opt/tools".to_string(),
        other => format!("/opt/{other}"),
    }
}

fn parse_virtual_glibc(virtual_packages: &[String]) -> (u16, u16) {
    for spec in virtual_packages {
        if let Some(rest) = spec.strip_prefix("__glibc=") {
            let ver = rest.split('=').next().unwrap_or(rest).trim();
            let mut parts = ver.split('.');
            if let (Some(maj_s), Some(min_s)) = (parts.next(), parts.next())
                && let (Ok(maj), Ok(min)) = (maj_s.parse::<u16>(), min_s.parse::<u16>())
            {
                return (maj, min);
            }
        }
    }
    DEFAULT_GLIBC_VERSION
}

fn index_built_conda_dirs(built_dirs: &[PathBuf]) -> Result<BTreeMap<String, PathBuf>> {
    let mut indexed: BTreeMap<String, PathBuf> = BTreeMap::new();
    for root in built_dirs {
        if !root.is_dir() {
            return Err(CatalogError::Dag(format!(
                "--built-packages-dir does not exist: {}",
                root.display()
            )));
        }
        let resolved = fs::canonicalize(root).map_err(|source| CatalogError::Io {
            path: root.display().to_string(),
            source,
        })?;
        for entry in WalkDir::new(&resolved).follow_links(false) {
            let entry = entry.map_err(|err| {
                CatalogError::Dag(format!("failed walking {}: {err}", resolved.display()))
            })?;
            let path = entry.path();
            let is_conda = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".conda"));
            if !is_conda {
                continue;
            }
            if entry.file_type().is_symlink() {
                return Err(CatalogError::Dag(format!(
                    "symlinked built archive is forbidden: {}",
                    path.display()
                )));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = path
                .strip_prefix(&resolved)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let parts: Vec<&str> = rel.split('/').collect();
            if parts.len() != 2 || !is_valid_subdir(parts[0]) {
                return Err(CatalogError::Dag(format!(
                    "built archive outside valid subdir: {rel}"
                )));
            }
            if let Some(prev) = indexed.get(&rel)
                && sha256_file(prev)? != sha256_file(path)?
            {
                return Err(CatalogError::Dag(format!(
                    "conflicting built archives for {rel}"
                )));
            }
            indexed.insert(rel, path.to_path_buf());
        }
    }
    Ok(indexed)
}

struct BuiltChannelMatcher {
    http_prefixes: Vec<String>,
    file_prefixes: Vec<String>,
}

impl BuiltChannelMatcher {
    fn from_raw(channels: &[String]) -> Result<Self> {
        let mut http_prefixes = Vec::new();
        let mut file_prefixes = Vec::new();
        for raw in channels {
            let norm = normalize_channel_url(raw)?;
            if let Some(raw_dir) = norm.strip_prefix("file://") {
                let p1 = format!("{}/", raw_dir.trim_end_matches('/'));
                if !file_prefixes.contains(&p1) {
                    file_prefixes.push(p1);
                }
                if let Ok(canon) = fs::canonicalize(raw_dir) {
                    let p2 = format!("{}/", canon.to_string_lossy().trim_end_matches('/'));
                    if !file_prefixes.contains(&p2) {
                        file_prefixes.push(p2);
                    }
                }
            } else {
                http_prefixes.push(format!("{}/", norm.trim_end_matches('/')));
            }
        }
        Ok(Self {
            http_prefixes,
            file_prefixes,
        })
    }

    fn match_rel(&self, url: &str) -> Option<String> {
        let rel = if let Some(r) = self.http_prefixes.iter().find_map(|p| url.strip_prefix(p)) {
            r
        } else if !self.file_prefixes.is_empty()
            && !url.starts_with("http://")
            && !url.starts_with("https://")
        {
            let cand = url.strip_prefix("file://").unwrap_or(url);
            self.file_prefixes
                .iter()
                .find_map(|p| cand.strip_prefix(p))?
        } else {
            return None;
        };
        let parts: Vec<&str> = rel.split('/').collect();
        if parts.len() == 2
            && is_valid_subdir(parts[0])
            && is_safe_filename(parts[1])
            && parts[1].ends_with(".conda")
        {
            Some(rel.to_string())
        } else {
            None
        }
    }
}

/// Download & SHA-256-verify upstream locked conda/PyPI archives into persistent
/// `<cache-dir>/{conda,pypi}/` and stage local or handed-off built `.conda` archives strictly into
/// ephemeral `<run-archives-dir>/{conda,pypi}/` (outputs NEVER touch `--cache-dir`, `C295`/`CF44`/
/// `CF47`/`C301` Point 2), and plan fresh sdist builds.
#[allow(
    clippy::too_many_arguments,
    reason = "CLI subcommand options map directly to fetch_locked_archives"
)]
pub async fn fetch_locked_archives(
    lock_path: &Path,
    cache_dir: &Path,
    run_archives_dir: &Path,
    environments: &[String],
    platform: &str,
    local_channel_maps: &[(String, PathBuf)],
    built_packages_dirs: &[PathBuf],
    built_channels: &[String],
    sdist_plan_out: Option<&Path>,
    sdist_rows_out: Option<&Path>,
    conda_lock_dir: Option<&Path>,
) -> Result<(usize, usize, Vec<SdistBuildEntry>)> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported platform: {platform:?}"
        )));
    }
    if !built_packages_dirs.is_empty() && built_channels.is_empty() {
        return Err(CatalogError::Usage(
            "--built-channel <url> is required with --built-packages-dir (CF47)".to_string(),
        ));
    }
    // TF21 / C295 / C301 Point 2: reject overlapping `--run-archives-dir` and `--cache-dir`
    // BEFORE creating any directory so ephemeral built/local outputs can never land inside
    // the persistent builder cache.
    let canon_cache = resolve_path_before_create(cache_dir)?;
    let canon_run = resolve_path_before_create(run_archives_dir)?;
    if canon_run.starts_with(&canon_cache) || canon_cache.starts_with(&canon_run) {
        return Err(CatalogError::Usage(format!(
            "--run-archives-dir ({}) must not equal or overlap --cache-dir ({}) (C295/TF21)",
            run_archives_dir.display(),
            cache_dir.display()
        )));
    }
    let built_matcher = BuiltChannelMatcher::from_raw(built_channels)?;
    let target_subdir = Subdir::from_str(platform)
        .map_err(|err| CatalogError::Dag(format!("invalid platform {platform:?}: {err}")))?;

    let lock_raw = read_file_bounded(lock_path, MAX_LOCK_BYTES)?;
    let lock = LockFile::from_str_with_base_directory(&lock_raw, None).map_err(|err| {
        CatalogError::Dag(format!(
            "failed loading lockfile {}: {err}",
            lock_path.display()
        ))
    })?;

    let mut env_conda_urls: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut env_pypi_urls: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut env_py_ver: BTreeMap<String, Option<(u8, u8)>> = BTreeMap::new();
    let mut env_glibc: BTreeMap<String, (u16, u16)> = BTreeMap::new();
    let mut all_conda: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
    let mut all_pypi: BTreeMap<String, (String, &'static str, String, String)> = BTreeMap::new();

    for env_name in environments {
        let env = lock.environment(env_name).ok_or_else(|| {
            CatalogError::Dag(format!(
                "environment {env_name:?} missing from {}",
                lock_path.display()
            ))
        })?;
        let plat = env
            .platforms()
            .find(|p| p.subdir() == target_subdir)
            .ok_or_else(|| {
                CatalogError::Dag(format!(
                    "platform {platform:?} missing from environment {env_name:?} in {}",
                    lock_path.display()
                ))
            })?;

        let glibc = parse_virtual_glibc(plat.virtual_packages());
        env_glibc.insert(env_name.clone(), glibc);

        let mut c_urls = Vec::new();
        let mut p_urls = Vec::new();
        let mut py_ver: Option<(u8, u8)> = None;

        if let Some(conda_pkgs) = env.conda_packages(plat) {
            for pkg in conda_pkgs {
                let CondaPackageData::Binary(bin) = pkg else {
                    return Err(CatalogError::Dag(format!(
                        "unsupported conda source entry in {env_name:?} ({platform})"
                    )));
                };
                let url = bin.location.as_str().trim().to_string();
                let sha = bin.package_record.sha256.map(hex::encode).ok_or_else(|| {
                    CatalogError::Dag(format!("locked conda record missing valid sha256: {url}"))
                })?;
                let fname = url_filename(&url)?;
                let ext = archive_ext(&fname)?;
                if ext != ".conda" && ext != ".tar.bz2" {
                    return Err(CatalogError::Dag(format!(
                        "unsupported conda archive extension: {fname:?}"
                    )));
                }
                if bin.package_record.name.as_normalized() == "python" {
                    let ver_s = bin.package_record.version.to_string();
                    let mut segs = ver_s.split('.');
                    if let (Some(maj_s), Some(min_s)) = (segs.next(), segs.next())
                        && let (Ok(maj), Ok(min)) = (maj_s.parse::<u8>(), min_s.parse::<u8>())
                    {
                        py_ver = Some((maj, min));
                    }
                }
                c_urls.push(url.clone());
                all_conda.insert(url, (sha, ext));
            }
        }

        if let Some(pypi_pkgs) = env.pypi_packages(plat) {
            for pkg in pypi_pkgs {
                let PypiPackageData::Distribution(dist) = pkg else {
                    return Err(CatalogError::Dag(format!(
                        "unsupported PyPI source entry in {env_name:?} ({platform})"
                    )));
                };
                let url = dist.location.inner().as_str().trim().to_string();
                let sha = dist
                    .hash
                    .as_ref()
                    .and_then(|h| h.sha256())
                    .map(|h| hex::encode(*h))
                    .ok_or_else(|| {
                        CatalogError::Dag(format!("locked PyPI record missing valid sha256: {url}"))
                    })?;
                let name = dist.name.as_ref().to_string();
                let version = dist.version.to_string();
                if name.is_empty() || version.is_empty() {
                    return Err(CatalogError::Dag(format!(
                        "locked PyPI record missing name/version: {url}"
                    )));
                }
                let fname = url_filename(&url)?;
                let ext = archive_ext(&fname)?;
                if !matches!(ext, ".whl" | ".tar.gz" | ".tgz" | ".zip") {
                    return Err(CatalogError::Dag(format!(
                        "unsupported PyPI archive extension: {fname:?}"
                    )));
                }
                p_urls.push(url.clone());
                all_pypi.insert(url, (sha, ext, name, version));
            }
        }

        env_conda_urls.insert(env_name.clone(), c_urls);
        env_pypi_urls.insert(env_name.clone(), p_urls);
        env_py_ver.insert(env_name.clone(), py_ver);
    }

    let conda_store = cache_dir.join("conda");
    let pypi_store = cache_dir.join("pypi");
    let run_conda_store = run_archives_dir.join("conda");
    let run_pypi_store = run_archives_dir.join("pypi");
    create_dir_all_with_mode(cache_dir, 0o755)?;
    create_dir_all_with_mode(&conda_store, 0o755)?;
    create_dir_all_with_mode(&pypi_store, 0o755)?;
    create_dir_all_with_mode(run_archives_dir, 0o755)?;
    create_dir_all_with_mode(&run_conda_store, 0o755)?;
    create_dir_all_with_mode(&run_pypi_store, 0o755)?;

    let lock_dir = fs::canonicalize(lock_path)
        .map_err(|source| CatalogError::Io {
            path: lock_path.display().to_string(),
            source,
        })?
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let built_conda_index = index_built_conda_dirs(built_packages_dirs)?;

    let mut fetch_tasks: Vec<(Vec<String>, String, PathBuf, &'static str)> = Vec::new();
    for (url, (sha, ext)) in &all_conda {
        // CF47: Substitute handed-off built `.conda` archives ONLY when the locked URL belongs
        // to an explicit `--built-channel`, never across arbitrary channels like `conda-forge`.
        // CF44 / C301 Point 2: Stage handed-off built archives and local (`file://`/path) archives
        // strictly in ephemeral `run_conda_store`, NEVER in persistent `<cache-dir>/conda/`.
        let is_http = url.starts_with("http://") || url.starts_with("https://");
        let (urls, target_store) = if let Some(built_rel) = built_matcher.match_rel(url)
            && let Some(built_file) = built_conda_index.get(&built_rel)
        {
            let got_built_sha = sha256_file(built_file)?;
            if got_built_sha != *sha {
                return Err(CatalogError::Dag(format!(
                    "built .conda archive {built_rel} sha256 {got_built_sha} does not match locked sha256 {sha} in {} (CF16)",
                    lock_path.display()
                )));
            }
            (
                vec![format!("file://{}", built_file.display())],
                run_conda_store.clone(),
            )
        } else if !is_http {
            (vec![url.clone()], run_conda_store.clone())
        } else {
            (vec![url.clone()], conda_store.clone())
        };
        fetch_tasks.push((urls, sha.clone(), target_store, *ext));
    }
    for (url, (sha, ext, _, _)) in &all_pypi {
        let is_http = url.starts_with("http://") || url.starts_with("https://");
        let target_store = if is_http {
            pypi_store.clone()
        } else {
            run_pypi_store.clone()
        };
        fetch_tasks.push((vec![url.clone()], sha.clone(), target_store, *ext));
    }

    if !fetch_tasks.is_empty() {
        let client = build_http_client(HTTP_DOWNLOAD_TIMEOUT_SECS)?;
        let sem = Arc::new(Semaphore::new(DOWNLOAD_WORKERS));
        let maps_arc = Arc::new(local_channel_maps.to_vec());
        let lock_dir_arc = Arc::new(lock_dir);
        let mut join_set: JoinSet<Result<PathBuf>> = JoinSet::new();
        for (u_list, sha, sdir, ext) in fetch_tasks {
            let permit = Arc::clone(&sem)
                .acquire_owned()
                .await
                .map_err(|err| CatalogError::Dag(format!("download semaphore closed: {err}")))?;
            let cli = client.clone();
            let maps = Arc::clone(&maps_arc);
            let ldir = Arc::clone(&lock_dir_arc);
            join_set.spawn(async move {
                let _permit = permit;
                fetch_verified_archive(&cli, &u_list, &sha, &sdir, ext, &ldir, &maps).await
            });
        }
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    join_set.abort_all();
                    return Err(err);
                }
                Err(err) => {
                    join_set.abort_all();
                    return Err(CatalogError::Dag(format!("download worker failed: {err}")));
                }
            }
        }
    }

    // C295: Schedule EVERY locked PyPI sdist for fresh compilation in a throwaway `provisioner`
    // container (ZERO persistent `built-wheels/` output cache).
    let mut sdist_builds = Vec::new();
    let mut envs_needing_conda_lock = BTreeSet::new();
    for env_name in environments {
        let py_ver = env_py_ver.get(env_name).copied().flatten();
        let glibc = env_glibc
            .get(env_name)
            .copied()
            .unwrap_or(DEFAULT_GLIBC_VERSION);
        let mut sorted_p_urls = env_pypi_urls.get(env_name).cloned().unwrap_or_default();
        sorted_p_urls.sort();
        for url in sorted_p_urls {
            let (sha, ext, name, version) = &all_pypi[&url];
            if *ext == ".whl" {
                continue;
            }
            let fname = url_filename(&url)?;
            let is_http = url.starts_with("http://") || url.starts_with("https://");
            let sdist_store = if is_http {
                "cache".to_string()
            } else {
                "run-archives".to_string()
            };
            envs_needing_conda_lock.insert(env_name.clone());
            sdist_builds.push(SdistBuildEntry {
                env: env_name.clone(),
                c_pref: container_prefix_for_env(env_name),
                name: name.clone(),
                version: version.clone(),
                filename: fname,
                sdist_store,
                sdist_sha256: sha.clone(),
                sdist_rel: format!("pypi/{sha}{ext}"),
                py_ver,
                glibc,
            });
        }
    }

    if !sdist_builds.is_empty() {
        let Some(c_lock_dir) = conda_lock_dir else {
            let names: Vec<String> = sdist_builds
                .iter()
                .map(|s| format!("{}:{}=={}", s.env, s.name, s.version))
                .collect();
            return Err(CatalogError::Dag(format!(
                "PyPI sdists require --conda-lock-dir: {}",
                names.join(", ")
            )));
        };
        create_dir_all_with_mode(c_lock_dir, 0o755)?;
        let raw_doc: yaml_serde::Value = yaml_serde::from_str(&lock_raw)
            .map_err(|err| CatalogError::Dag(format!("invalid lockfile YAML: {err}")))?;
        let Some(raw_map) = raw_doc.as_mapping() else {
            return Err(CatalogError::Dag(
                "lockfile root is not a YAML mapping".to_string(),
            ));
        };
        let envs_map = raw_map
            .get(yaml_serde::Value::String("environments".to_string()))
            .and_then(yaml_serde::Value::as_mapping);
        let raw_pkgs = raw_map
            .get(yaml_serde::Value::String("packages".to_string()))
            .and_then(yaml_serde::Value::as_sequence);

        for env_name in &envs_needing_conda_lock {
            let c_urls = env_conda_urls.get(env_name).cloned().unwrap_or_default();
            let c_url_set: BTreeSet<&str> = c_urls.iter().map(String::as_str).collect();
            let mut out_doc = yaml_serde::Mapping::new();
            if let Some(ver) = raw_map.get(yaml_serde::Value::String("version".to_string())) {
                out_doc.insert(
                    yaml_serde::Value::String("version".to_string()),
                    ver.clone(),
                );
            }
            if let Some(plats) = raw_map.get(yaml_serde::Value::String("platforms".to_string())) {
                out_doc.insert(
                    yaml_serde::Value::String("platforms".to_string()),
                    plats.clone(),
                );
            }
            let env_raw_map = envs_map
                .and_then(|m| m.get(yaml_serde::Value::String(env_name.clone())))
                .and_then(yaml_serde::Value::as_mapping);
            let channels_val = env_raw_map
                .and_then(|em| em.get(yaml_serde::Value::String("channels".to_string())))
                .cloned()
                .unwrap_or_else(|| yaml_serde::Value::Sequence(Vec::new()));

            let mut env_entry = yaml_serde::Mapping::new();
            env_entry.insert(
                yaml_serde::Value::String("channels".to_string()),
                channels_val,
            );
            let mut env_pkgs_by_plat = yaml_serde::Mapping::new();
            // Preserve the exact raw YAML `conda:` strings (e.g. `file:///...` vs bare path) so
            // `environments.<env>.packages.<platform>` and `packages:` stay 1-to-1 after round-trip.
            let plat_list: Vec<yaml_serde::Value> = env_raw_map
                .and_then(|em| em.get(yaml_serde::Value::String("packages".to_string())))
                .and_then(yaml_serde::Value::as_mapping)
                .and_then(|pm| pm.get(yaml_serde::Value::String(platform.to_string())))
                .and_then(yaml_serde::Value::as_sequence)
                .map(|seq| {
                    seq.iter()
                        .filter(|item| {
                            item.as_mapping().is_some_and(|m| {
                                m.contains_key(yaml_serde::Value::String("conda".to_string()))
                            })
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let raw_url_set: BTreeSet<String> = plat_list
                .iter()
                .filter_map(|item| {
                    item.as_mapping()
                        .and_then(|m| m.get(yaml_serde::Value::String("conda".to_string())))
                        .and_then(yaml_serde::Value::as_str)
                        .map(|s| s.trim().to_string())
                })
                .collect();
            env_pkgs_by_plat.insert(
                yaml_serde::Value::String(platform.to_string()),
                yaml_serde::Value::Sequence(plat_list),
            );
            env_entry.insert(
                yaml_serde::Value::String("packages".to_string()),
                yaml_serde::Value::Mapping(env_pkgs_by_plat),
            );
            let mut out_envs = yaml_serde::Mapping::new();
            out_envs.insert(
                yaml_serde::Value::String(env_name.clone()),
                yaml_serde::Value::Mapping(env_entry),
            );
            out_doc.insert(
                yaml_serde::Value::String("environments".to_string()),
                yaml_serde::Value::Mapping(out_envs),
            );

            let filtered_pkgs: Vec<yaml_serde::Value> = raw_pkgs
                .into_iter()
                .flatten()
                .filter(|rec| {
                    rec.as_mapping()
                        .and_then(|m| m.get(yaml_serde::Value::String("conda".to_string())))
                        .and_then(yaml_serde::Value::as_str)
                        .is_some_and(|u| {
                            let trimmed = u.trim();
                            raw_url_set.contains(trimmed)
                                || c_url_set.contains(trimmed)
                                || trimmed
                                    .strip_prefix("file://")
                                    .is_some_and(|p| c_url_set.contains(p))
                        })
                })
                .cloned()
                .collect();
            out_doc.insert(
                yaml_serde::Value::String("packages".to_string()),
                yaml_serde::Value::Sequence(filtered_pkgs),
            );

            let serialized =
                yaml_serde::to_string(&yaml_serde::Value::Mapping(out_doc)).map_err(|err| {
                    CatalogError::Dag(format!("failed serializing conda-only lockfile: {err}"))
                })?;
            // Validate round-trip through `rattler_lock::LockFile`.
            let _ = LockFile::from_str_with_base_directory(&serialized, None).map_err(|err| {
                CatalogError::Dag(format!(
                    "generated conda-only-{env_name}.lock failed rattler_lock check: {err}"
                ))
            })?;
            let lock_out = c_lock_dir.join(format!("conda-only-{env_name}.lock"));
            fs::write(&lock_out, serialized).map_err(|source| CatalogError::Io {
                path: lock_out.display().to_string(),
                source,
            })?;
            set_mode_0644(&lock_out)?;
        }
    }

    if let Some(plan_out) = sdist_plan_out {
        let json = serde_json::to_string_pretty(&sdist_builds)
            .map_err(|err| CatalogError::Dag(format!("failed serializing sdist plan: {err}")))?;
        fs::write(plan_out, format!("{json}\n")).map_err(|source| CatalogError::Io {
            path: plan_out.display().to_string(),
            source,
        })?;
        set_mode_0644(plan_out)?;
    }

    if let Some(rows_out) = sdist_rows_out {
        let mut tsv = String::new();
        for b in &sdist_builds {
            // KF46: Emit explicit "-" sentinel when Python version is absent so bash
            // `IFS=$'\t' read` never collapses consecutive tab delimiters.
            let pv = match b.py_ver {
                Some((maj, min)) => format!("{maj}.{min}"),
                None => "-".to_string(),
            };
            tsv.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}.{}\n",
                b.env,
                b.c_pref,
                b.name,
                b.version,
                b.sdist_store,
                b.sdist_rel,
                b.sdist_sha256,
                pv,
                b.glibc.0,
                b.glibc.1
            ));
        }
        fs::write(rows_out, tsv).map_err(|source| CatalogError::Io {
            path: rows_out.display().to_string(),
            source,
        })?;
        set_mode_0644(rows_out)?;
    }

    Ok((all_conda.len(), all_pypi.len(), sdist_builds))
}

// ---------------------------------------------------------------------------
// `verify-built-wheel` (KF36, C305 Point 1 via `inflexa_pkg::materialize::pypi`, ZERO `built-wheels/` cache)
// ---------------------------------------------------------------------------

pub fn verify_built_wheel(
    out_dir: &Path,
    expected_name: &str,
    expected_version: &str,
    platform: &str,
    python_version: Option<(u8, u8)>,
    glibc: (u16, u16),
) -> Result<PathBuf> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported platform: {platform:?}"
        )));
    }
    let meta = fs::symlink_metadata(out_dir).map_err(|_| {
        CatalogError::Dag(format!(
            "missing sdist output directory for {expected_name}=={expected_version}: {}",
            out_dir.display()
        ))
    })?;
    if !meta.file_type().is_dir() {
        return Err(CatalogError::Dag(format!(
            "sdist output path is not a directory: {}",
            out_dir.display()
        )));
    }

    let mut entries = Vec::new();
    let mut whls = Vec::new();
    for entry in fs::read_dir(out_dir).map_err(|source| CatalogError::Io {
        path: out_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| CatalogError::Io {
            path: out_dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        let name_s = entry.file_name().to_string_lossy().into_owned();
        entries.push(name_s.clone());
        if name_s.ends_with(".whl") {
            whls.push(path);
        }
    }
    entries.sort();
    whls.sort();

    if whls.len() != 1 {
        return Err(CatalogError::Dag(format!(
            "sdist build for {expected_name}=={expected_version} must emit exactly 1 regular .whl file, found {entries:?}"
        )));
    }
    let whl = &whls[0];
    let wmeta = fs::symlink_metadata(whl).map_err(|source| CatalogError::Io {
        path: whl.display().to_string(),
        source,
    })?;
    if !wmeta.file_type().is_file() {
        return Err(CatalogError::Dag(format!(
            "emitted wheel {} is not a regular file",
            whl.display()
        )));
    }
    let filename = whl
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CatalogError::Dag("wheel filename is not UTF-8".to_string()))?;
    if !is_safe_filename(filename) {
        return Err(CatalogError::Dag(format!(
            "unsafe wheel filename: {filename:?}"
        )));
    }

    let target_subdir = Subdir::from_str(platform)
        .map_err(|err| CatalogError::Dag(format!("invalid platform {platform:?}: {err}")))?;
    let env_target = match python_version {
        Some(py_ver) => Some(WheelEnvTarget::from_versions(target_subdir, py_ver, glibc)?),
        None => None,
    };
    let target = match env_target.as_ref() {
        Some(et) => WheelFilenameTarget::Env(et),
        None => WheelFilenameTarget::Platform(target_subdir),
    };
    let _ = validate_wheel_filename(filename, Some((expected_name, expected_version)), target)?;

    fs::canonicalize(whl).map_err(|source| CatalogError::Io {
        path: whl.display().to_string(),
        source,
    })
}

// ---------------------------------------------------------------------------
// Generated `pixi.lock` checks (`gate.sh packages` & `smoke-install.sh`) via `rattler_lock`
// ---------------------------------------------------------------------------

fn matches_local_channel(
    url: &str,
    rel: &str,
    container_mount: &str,
    lock_dir: &Path,
    local_chan_resolved: &Path,
) -> bool {
    if url.starts_with("http://") || url.starts_with("https://") {
        return false;
    }
    let expected_container = format!("{container_mount}/{rel}");
    let target_resolved = fs::canonicalize(local_chan_resolved.join(rel))
        .unwrap_or_else(|_| local_chan_resolved.join(rel));

    if let Some(raw_path) = url.strip_prefix("file://") {
        if raw_path == expected_container {
            return true;
        }
        if raw_path.starts_with('/') {
            return fs::canonicalize(raw_path)
                .map(|p| p == target_resolved)
                .unwrap_or(false);
        }
        return false;
    }
    if url == expected_container {
        return true;
    }
    let candidate = if url.starts_with('/') {
        PathBuf::from(url)
    } else {
        lock_dir.join(url)
    };
    fs::canonicalize(&candidate)
        .map(|p| p == target_resolved)
        .unwrap_or(false)
}

/// Verify generated `pixi.lock` in `gate.sh packages` resolved every newly built package
/// from the verified local channel with exact manifest SHA-256 (`CF04`).
pub fn check_local_lock(
    lock_path: &Path,
    specs_path: &Path,
    platform: &str,
    local_chan: &Path,
) -> Result<()> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported platform: {platform:?}"
        )));
    }
    let target_subdir = Subdir::from_str(platform)
        .map_err(|err| CatalogError::Dag(format!("invalid platform {platform:?}: {err}")))?;
    let raw = read_file_bounded(lock_path, MAX_LOCK_BYTES)?;
    let lock = LockFile::from_str_with_base_directory(&raw, None).map_err(|err| {
        CatalogError::Dag(format!(
            "invalid generated lockfile {}: {err}",
            lock_path.display()
        ))
    })?;
    let env = lock.environment("default").ok_or_else(|| {
        CatalogError::Dag(format!(
            "generated lockfile {} missing default environment",
            lock_path.display()
        ))
    })?;
    let plat = env
        .platforms()
        .find(|p| p.subdir() == target_subdir)
        .ok_or_else(|| {
            CatalogError::Dag(format!(
                "generated lockfile {} missing platform {platform}",
                lock_path.display()
            ))
        })?;

    let mut env_pkgs: BTreeMap<String, String> = BTreeMap::new();
    if let Some(pkgs) = env.conda_packages(plat) {
        for pkg in pkgs {
            if let CondaPackageData::Binary(bin) = pkg {
                let url = bin.location.as_str().trim().to_string();
                let sha = bin
                    .package_record
                    .sha256
                    .map(hex::encode)
                    .unwrap_or_default();
                env_pkgs.insert(url, sha);
            }
        }
    }

    let local_chan_resolved = fs::canonicalize(local_chan).map_err(|source| CatalogError::Io {
        path: local_chan.display().to_string(),
        source,
    })?;
    let lock_dir = fs::canonicalize(lock_path)
        .map_err(|source| CatalogError::Io {
            path: lock_path.display().to_string(),
            source,
        })?
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let specs_raw = read_file_bounded(specs_path, MAX_JSON_BYTES)?;
    for line in specs_raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 6 {
            return Err(CatalogError::Dag(format!("invalid specs row: {line:?}")));
        }
        let (sd, fn_name, exp_sha) = (cols[0], cols[1], cols[5]);
        let rel = format!("{sd}/{fn_name}");
        let matched = env_pkgs.iter().find(|(u, _)| {
            matches_local_channel(u, &rel, "/local-pkgs", &lock_dir, &local_chan_resolved)
        });
        let Some((_url, got_sha)) = matched else {
            let urls: Vec<&String> = env_pkgs.keys().collect();
            return Err(CatalogError::Dag(format!(
                "generated pixi.lock did not resolve newly built package {rel} from verified local channel (env_urls={urls:?})"
            )));
        };
        if got_sha != exp_sha {
            return Err(CatalogError::Dag(format!(
                "generated pixi.lock sha256 mismatch for {rel} (expected {exp_sha}, got {})",
                if got_sha.is_empty() {
                    "<missing>"
                } else {
                    got_sha
                }
            )));
        }
    }
    Ok(())
}

/// Verify generated `pixi.lock` in `smoke-install.sh` (`KF27`, `C294` Rule 5 via `rattler_lock`).
pub fn check_smoke_lock(
    lock_path: &Path,
    mode: &str,
    pixi_channel_url: &str,
    local_dir: Option<&Path>,
    platform: &str,
    rel: Option<&str>,
    expected_sha: Option<&str>,
) -> Result<()> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported platform: {platform:?}"
        )));
    }
    let target_subdir = Subdir::from_str(platform)
        .map_err(|err| CatalogError::Dag(format!("invalid platform {platform:?}: {err}")))?;
    let raw = read_file_bounded(lock_path, MAX_LOCK_BYTES)?;
    let lock = LockFile::from_str_with_base_directory(&raw, None).map_err(|err| {
        CatalogError::Dag(format!(
            "invalid generated lockfile {}: {err}",
            lock_path.display()
        ))
    })?;
    let env = lock.environment("default").ok_or_else(|| {
        CatalogError::Dag(format!(
            "generated lockfile {} missing default environment",
            lock_path.display()
        ))
    })?;
    let lock_dir = fs::canonicalize(lock_path)
        .map_err(|source| CatalogError::Io {
            path: lock_path.display().to_string(),
            source,
        })?
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    if let Some(rel_path) = rel {
        let plat = env
            .platforms()
            .find(|p| p.subdir() == target_subdir)
            .ok_or_else(|| {
                CatalogError::Dag(format!(
                    "generated lockfile {} missing platform {platform}",
                    lock_path.display()
                ))
            })?;
        let mut env_pkgs: BTreeMap<String, String> = BTreeMap::new();
        if let Some(pkgs) = env.conda_packages(plat) {
            for pkg in pkgs {
                if let CondaPackageData::Binary(bin) = pkg {
                    let u = bin.location.as_str().trim().to_string();
                    let sha = bin
                        .package_record
                        .sha256
                        .map(hex::encode)
                        .unwrap_or_default();
                    env_pkgs.insert(u, sha);
                }
            }
        }

        let check_sha = |got_sha: &str| -> Result<()> {
            if let Some(exp) = expected_sha
                && !exp.is_empty()
                && got_sha != exp
            {
                return Err(CatalogError::Dag(format!(
                    "pixi.lock sha256 mismatch for {rel_path}: expected {exp}, got {}",
                    if got_sha.is_empty() {
                        "<missing>"
                    } else {
                        got_sha
                    }
                )));
            }
            Ok(())
        };

        if mode != "file" {
            let expected_url = format!("{}/{rel_path}", pixi_channel_url.trim_end_matches('/'));
            let Some(got_sha) = env_pkgs.get(&expected_url) else {
                return Err(CatalogError::Dag(format!(
                    "pixi.lock did not resolve exact published archive {expected_url}"
                )));
            };
            return check_sha(got_sha);
        }

        let local_root = local_dir.ok_or_else(|| {
            CatalogError::Dag("--local-dir is required for file mode".to_string())
        })?;
        let local_resolved = fs::canonicalize(local_root).map_err(|source| CatalogError::Io {
            path: local_root.display().to_string(),
            source,
        })?;
        for (url, got_sha) in &env_pkgs {
            if matches_local_channel(url, rel_path, "/smoke-channel", &lock_dir, &local_resolved) {
                return check_sha(got_sha);
            }
        }
        return Err(CatalogError::Dag(format!(
            "pixi.lock did not resolve exact local channel archive {rel_path} from {pixi_channel_url}"
        )));
    }

    // Empty-target fallback: assert the channel itself was recorded in `environments.default.channels`.
    let channels: Vec<String> = env
        .channels()
        .iter()
        .map(|c| c.url.trim().trim_end_matches('/').to_string())
        .collect();
    if mode != "file" {
        let needle = pixi_channel_url.trim_end_matches('/');
        if !channels.iter().any(|c| c == needle) {
            return Err(CatalogError::Dag(format!(
                "pixi.lock did not record channel {needle}/"
            )));
        }
        return Ok(());
    }

    let local_root = local_dir
        .ok_or_else(|| CatalogError::Dag("--local-dir is required for file mode".to_string()))?;
    let local_resolved = fs::canonicalize(local_root).map_err(|source| CatalogError::Io {
        path: local_root.display().to_string(),
        source,
    })?;
    for val in &channels {
        if val.starts_with("http://") || val.starts_with("https://") {
            continue;
        }
        if let Some(raw_p) = val.strip_prefix("file://") {
            if raw_p == "/smoke-channel"
                || (raw_p.starts_with('/')
                    && fs::canonicalize(raw_p).is_ok_and(|p| p == local_resolved))
            {
                return Ok(());
            }
        } else if val == "/smoke-channel" {
            return Ok(());
        } else {
            let cand = if val.starts_with('/') {
                PathBuf::from(val)
            } else {
                lock_dir.join(val)
            };
            if fs::canonicalize(&cand).is_ok_and(|p| p == local_resolved) {
                return Ok(());
            }
        }
    }
    Err(CatalogError::Dag(format!(
        "pixi.lock did not record local channel {pixi_channel_url}/"
    )))
}

// ---------------------------------------------------------------------------
// Strict JSON gate verifier (`Q5`, `KF13`) and S3 auth writer
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct MaterializeGateDoc {
    schema: u64,
    outcome: String,
    mode: String,
    #[serde(default)]
    environment: String,
    copied_executable_bytes: u64,
    prefix_bytes: u64,
}

#[derive(Deserialize)]
struct SimpleGateDoc {
    schema: u64,
    outcome: String,
}

/// Strictly validate JSON output of `inflexa-pkg` (`extract`, `materialize`, `elf-audit`, `load-check`).
/// Deserializing into `u64` natively rejects booleans, strings, floats, and negative numbers (`KF13`).
pub fn check_gate_json(kind: &str, json_path: &Path, enforce_share: bool) -> Result<()> {
    let raw = read_file_bounded(json_path, MAX_JSON_BYTES)?;
    match kind {
        "extract" => {
            let doc: SimpleGateDoc = serde_json::from_str(&raw).map_err(|err| {
                CatalogError::Dag(format!(
                    "invalid extract JSON {}: {err}",
                    json_path.display()
                ))
            })?;
            if doc.schema != 1 || doc.outcome != "extracted" {
                return Err(CatalogError::Dag(format!(
                    "inflexa-pkg extract did not report schema=1 outcome=extracted (got schema={}, outcome={:?})",
                    doc.schema, doc.outcome
                )));
            }
            Ok(())
        }
        "materialize" => {
            let doc: MaterializeGateDoc = serde_json::from_str(&raw).map_err(|err| {
                CatalogError::Dag(format!(
                    "missing or invalid integer copied_executable_bytes/prefix_bytes or materialize JSON: {err}"
                ))
            })?;
            if doc.schema != 1 {
                return Err(CatalogError::Dag(format!(
                    "unexpected materialize JSON schema: {}",
                    doc.schema
                )));
            }
            if doc.outcome != "materialized" {
                return Err(CatalogError::Dag(format!(
                    "materialize did not succeed (outcome={:?})",
                    doc.outcome
                )));
            }
            if doc.mode != "symlink" {
                return Err(CatalogError::Dag(format!(
                    "expected materialize mode == 'symlink', got {:?}",
                    doc.mode
                )));
            }
            let env = if doc.environment.is_empty() {
                "<unknown>"
            } else {
                &doc.environment
            };
            #[allow(
                clippy::cast_precision_loss,
                reason = "percentage is display-only; enforcement uses exact u128 integer arithmetic"
            )]
            let pct = if doc.prefix_bytes > 0 {
                (doc.copied_executable_bytes as f64) * 100.0 / (doc.prefix_bytes as f64)
            } else {
                0.0
            };
            println!(
                "materialize[{env}]: mode={} copied_executable_bytes={} prefix_bytes={} share={pct:.2}%",
                doc.mode, doc.copied_executable_bytes, doc.prefix_bytes
            );
            if enforce_share && doc.prefix_bytes == 0 {
                return Err(CatalogError::Dag(format!(
                    "materialized prefix `{env}` has zero prefix_bytes under enforce mode"
                )));
            }
            if enforce_share
                && u128::from(doc.copied_executable_bytes) * 10 > u128::from(doc.prefix_bytes)
            {
                return Err(CatalogError::Dag(format!(
                    "#33 copied executable share for `{env}` exceeds 10%: {} / {} bytes ({pct:.2}%)",
                    doc.copied_executable_bytes, doc.prefix_bytes
                )));
            }
            Ok(())
        }
        "elf-audit" | "load-check" => {
            let doc: SimpleGateDoc = serde_json::from_str(&raw).map_err(|err| {
                CatalogError::Dag(format!(
                    "invalid {kind} JSON {}: {err}",
                    json_path.display()
                ))
            })?;
            if doc.schema != 1 || doc.outcome != "passed" {
                return Err(CatalogError::Dag(format!(
                    "{kind} JSON did not report schema=1 outcome=passed (got schema={}, outcome={:?})",
                    doc.schema, doc.outcome
                )));
            }
            Ok(())
        }
        other => Err(CatalogError::Usage(format!(
            "unknown --kind {other:?} (expected extract, materialize, elf-audit, or load-check)"
        ))),
    }
}

/// Write `0600` `RATTLER_AUTH_FILE` JSON from `AUTH_BUCKET`/`AUTH_KEY`/`AUTH_SECRET` env vars.
pub fn write_s3_auth_from_env(out_path: &Path) -> Result<()> {
    let bucket = std::env::var("AUTH_BUCKET")
        .map_err(|_| CatalogError::Dag("AUTH_BUCKET env var must be set".to_string()))?;
    let key = std::env::var("AUTH_KEY")
        .map_err(|_| CatalogError::Dag("AUTH_KEY env var must be set".to_string()))?;
    let secret = std::env::var("AUTH_SECRET")
        .map_err(|_| CatalogError::Dag("AUTH_SECRET env var must be set".to_string()))?;

    let doc = serde_json::json!({
        bucket: {
            "S3Credentials": {
                "access_key_id": key,
                "secret_access_key": secret,
            }
        }
    });
    let body = serde_json::to_string(&doc)
        .map_err(|err| CatalogError::Dag(format!("failed serializing auth.json: {err}")))?;
    // KF49 / TF19 / KF55 / CF57 / TF20: create only missing parent dirs with mode 0700 (never
    // mutating an existing directory's permissions) and write secrets only to a mode-0600 tempfile
    // before atomic persist so no world-readable window ever exists.
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    create_dir_all_with_mode(parent, 0o700)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".rattler-auth-")
        .tempfile_in(parent)
        .map_err(|source| CatalogError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    set_mode_0600(tmp.path())?;
    tmp.as_file_mut()
        .write_all(format!("{body}\n").as_bytes())
        .map_err(|source| CatalogError::Io {
            path: tmp.path().display().to_string(),
            source,
        })?;
    tmp.as_file_mut()
        .flush()
        .map_err(|source| CatalogError::Io {
            path: tmp.path().display().to_string(),
            source,
        })?;
    persist_atomic(tmp, out_path)?;
    set_mode_0600(out_path)?;
    Ok(())
}
