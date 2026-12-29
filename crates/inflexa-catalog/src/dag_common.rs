use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use inflexa_pkg::solve::{CONNECT_TIMEOUT, READ_TIMEOUT};
use rattler_conda_types::{PackageName, Version};
use rattler_digest::{Sha256, compute_bytes_digest, compute_file_digest};
use regex::Regex;
use reqwest::redirect::Policy;
use serde::Serialize;
use url::{Host, Url};

use crate::{CatalogError, Result};

pub const VALID_SUBDIRS: [&str; 3] = ["noarch", "linux-64", "linux-aarch64"];
pub const VALID_PLATFORMS: [&str; 2] = ["linux-64", "linux-aarch64"];
/// `git` stops a transfer that stays under 1000 bytes a second for 60 seconds. It has no such limit
/// by default.
pub const GIT_LOW_SPEED: [&str; 4] = [
    "-c",
    "http.lowSpeedLimit=1000",
    "-c",
    "http.lowSpeedTime=60",
];
/// `production` is the name of the target without a prefix in `take-down.yml`.
const RESERVED_PREFIX_SEGMENTS: [&str; 5] = [
    "noarch",
    "linux-64",
    "linux-aarch64",
    "_smoke-write-probe",
    "production",
];

fn prefix_charset_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._/-]*$").expect("prefix regex is valid"))
}

fn conda_pkg_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[a-z0-9_][a-z0-9._-]*$").expect("conda pkg name regex is valid")
    })
}

fn safe_filename_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9._+-]*$").expect("safe filename regex is valid")
    })
}

fn local_http_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^/[A-Za-z0-9._/-]+$").expect("local http path regex is valid"))
}

fn context_expr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\{\{\s*([A-Za-z0-9_]+)\s*\}\}").expect("context expr regex is valid")
    })
}

fn branch_unsafe_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9._-]+").expect("branch unsafe regex is valid"))
}

fn spec_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^([a-z0-9_][a-z0-9._-]*)(?:(?:\s|[<>=!~]).*)?$")
            .expect("spec name regex is valid")
    })
}

fn conda_ver_chars_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-z._-]+$").expect("conda version chars regex is valid"))
}

fn archive_part_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9._+-]+$").expect("archive part regex is valid"))
}

#[derive(Debug, Clone)]
pub struct ParsedRecipeHeader {
    pub name: String,
    pub version: String,
    pub version_key: Version,
    pub noarch: bool,
    pub build_number: u64,
    pub deps: BTreeSet<String>,
    pub run_constraints: Vec<String>,
    pub license: Option<String>,
    pub context: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArchiveFilename {
    pub filename: String,
    pub name: String,
    pub version: String,
    pub version_key: Version,
    pub build: String,
}

/// Single parser for `<name>-<version>-<build>.conda` (and optional `.tar.bz2`) filenames (`KF53`).
pub fn parse_conda_archive_filename(
    filename: &str,
    allow_tar_bz2: bool,
    source: &str,
) -> Result<ParsedArchiveFilename> {
    if !is_safe_filename(filename) {
        return Err(CatalogError::Dag(format!(
            "unsafe archive filename in {source}: {filename:?}"
        )));
    }
    let stem = if let Some(s) = filename.strip_suffix(".conda") {
        s
    } else if allow_tar_bz2 && let Some(s) = filename.strip_suffix(".tar.bz2") {
        s
    } else {
        let expected = if allow_tar_bz2 {
            ".conda or .tar.bz2"
        } else {
            ".conda"
        };
        return Err(CatalogError::Dag(format!(
            "archive filename in {source} does not end with {expected}: {filename:?}"
        )));
    };
    let mut parts = stem.rsplitn(3, '-');
    let build = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    if name.is_empty() || version.is_empty() || build.is_empty() {
        return Err(CatalogError::Dag(format!(
            "malformed archive filename in {source}: {filename:?}"
        )));
    }
    if !is_valid_conda_pkg_name(name) {
        return Err(CatalogError::Dag(format!(
            "invalid conda package name in {source}: {filename:?}"
        )));
    }
    if !archive_part_re().is_match(version) || !archive_part_re().is_match(build) {
        return Err(CatalogError::Dag(format!(
            "invalid version/build in {source}: {filename:?}"
        )));
    }
    let version_key = parse_conda_version(version)?;
    Ok(ParsedArchiveFilename {
        filename: filename.to_string(),
        name: name.to_string(),
        version: version.to_string(),
        version_key,
        build: build.to_string(),
    })
}

/// Single parser for rattler-build `recipe.yaml` header, context, noarch, and dependencies (`KF53`, `CF46`).
pub fn parse_recipe_header(
    doc_map: &yaml_serde::Mapping,
    source_label: &str,
) -> Result<ParsedRecipeHeader> {
    let context = extract_recipe_context(doc_map);
    let Some(yaml_serde::Value::Mapping(pkg_map)) =
        doc_map.get(yaml_serde::Value::String("package".to_string()))
    else {
        return Err(CatalogError::Dag(format!(
            "recipe {source_label} is missing package.name or package.version"
        )));
    };
    let (Some(raw_name), Some(raw_version)) = (
        pkg_map.get(yaml_serde::Value::String("name".to_string())),
        pkg_map.get(yaml_serde::Value::String("version".to_string())),
    ) else {
        return Err(CatalogError::Dag(format!(
            "recipe {source_label} is missing package.name or package.version"
        )));
    };

    let name = require_recipe_scalar(raw_name, "package.name", source_label, &context)?
        .to_ascii_lowercase();
    let version = require_recipe_scalar(raw_version, "package.version", source_label, &context)?;
    if !is_valid_conda_pkg_name(&name) {
        return Err(CatalogError::Dag(format!(
            "recipe {source_label} has invalid package name: {name:?}"
        )));
    }
    let version_key = parse_conda_version(&version)?;

    let build_number = match doc_map.get("build").and_then(|build| build.get("number")) {
        None => 0,
        Some(number) => number.as_u64().ok_or_else(|| {
            CatalogError::Dag(format!(
                "recipe {source_label} has a build number that is not a whole number"
            ))
        })?,
    };

    let is_noarch = match doc_map.get(yaml_serde::Value::String("build".to_string())) {
        None | Some(yaml_serde::Value::Null) => false,
        Some(yaml_serde::Value::Mapping(build_map)) => {
            is_yaml_noarch(build_map.get(yaml_serde::Value::String("noarch".to_string())))
        }
        Some(_) => {
            return Err(CatalogError::Dag(format!(
                "recipe {source_label} has non-mapping build section"
            )));
        }
    };

    let mut run_constraints = Vec::new();
    if let Some(raw) = doc_map
        .get("requirements")
        .and_then(|requirements| requirements.get("run_constraints"))
    {
        collect_req_strings(raw, &mut run_constraints);
    }
    for spec in &mut run_constraints {
        *spec = substitute_recipe_context(spec, &context);
    }

    // Keep self-dependencies so topological sort fails closed on self-cycles (KF26).
    let deps = extract_dep_names(
        doc_map.get(yaml_serde::Value::String("requirements".to_string())),
        &context,
    );

    let license = match doc_map.get("about").and_then(|about| about.get("license")) {
        None | Some(yaml_serde::Value::Null) => None,
        Some(yaml_serde::Value::String(license)) if !license.contains("${{") => {
            Some(license.clone())
        }
        Some(_) => {
            return Err(CatalogError::Dag(format!(
                "recipe {source_label} has a license that is not a plain text"
            )));
        }
    };

    Ok(ParsedRecipeHeader {
        name,
        version,
        version_key,
        noarch: is_noarch,
        build_number,
        deps,
        run_constraints,
        license,
        context,
    })
}

pub fn is_valid_subdir(s: &str) -> bool {
    VALID_SUBDIRS.contains(&s)
}

pub fn is_valid_platform(s: &str) -> bool {
    VALID_PLATFORMS.contains(&s)
}

pub fn is_safe_filename(name: &str) -> bool {
    safe_filename_re().is_match(name) && !name.contains("..")
}

pub fn is_valid_conda_pkg_name(name: &str) -> bool {
    conda_pkg_name_re().is_match(name)
        && !name.contains("..")
        && PackageName::try_from(name).is_ok()
}

/// Parse a conda version string with R `-` -> `_` normalization via `rattler_conda_types::Version`.
pub fn parse_conda_version(raw: &str) -> Result<Version> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err(CatalogError::Dag("empty package version".to_string()));
    }
    let body = if let Some((epoch_str, rest)) = trimmed.split_once('!') {
        if epoch_str.is_empty() || !epoch_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CatalogError::Dag(format!(
                "invalid conda version epoch in {raw:?}"
            )));
        }
        rest
    } else {
        trimmed.as_str()
    };
    if body.is_empty() || !conda_ver_chars_re().is_match(body) {
        return Err(CatalogError::Dag(format!(
            "invalid conda version characters in {raw:?}"
        )));
    }
    let normalized = trimmed.replace('-', "_");
    Version::from_str(&normalized)
        .map_err(|err| CatalogError::Dag(format!("invalid conda version {raw:?}: {err}")))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let digest = compute_file_digest::<Sha256>(path).map_err(|source| CatalogError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(hex::encode(digest))
}

pub fn sha256_bytes(data: &[u8]) -> String {
    hex::encode(compute_bytes_digest::<Sha256>(data))
}

/// Map a git ref or branch name to a safe single-segment cache slug (`TF13`, C293 Rule 3).
pub fn sanitize_branch_slug(raw_ref: &str) -> String {
    let cleaned = raw_ref.trim();
    if cleaned.is_empty() || cleaned == "local" {
        return "local".to_string();
    }
    if cleaned == "main" || cleaned == "refs/heads/main" {
        return "main".to_string();
    }
    let short = cleaned
        .strip_prefix("refs/heads/")
        .or_else(|| cleaned.strip_prefix("refs/tags/"))
        .unwrap_or(cleaned);
    let lowered = short.to_ascii_lowercase();
    let replaced = branch_unsafe_re().replace_all(&lowered, "-");
    let trimmed = replaced.trim_matches(['-', '.', '_']);
    let slug: String = trimmed.chars().take(40).collect();
    let slug = if slug.is_empty() {
        "ref".to_string()
    } else {
        slug
    };
    let digest = &sha256_bytes(cleaned.as_bytes())[..8];
    format!("branch-{slug}-{digest}")
}

pub fn substitute_recipe_context(text: &str, context: &BTreeMap<String, String>) -> String {
    let stripped = text.trim();
    if !stripped.contains("${{") {
        return stripped.to_string();
    }
    context_expr_re()
        .replace_all(stripped, |caps: &regex::Captures<'_>| {
            let key = caps.get(1).map_or("", |m| m.as_str()).trim();
            context
                .get(key)
                .cloned()
                .unwrap_or_else(|| caps.get(0).map_or("", |m| m.as_str()).to_string())
        })
        .into_owned()
}

pub fn extract_recipe_context(doc: &yaml_serde::Mapping) -> BTreeMap<String, String> {
    let mut ctx = BTreeMap::new();
    let Some(yaml_serde::Value::Mapping(raw_ctx)) =
        doc.get(yaml_serde::Value::String("context".to_string()))
    else {
        return ctx;
    };
    for (k, v) in raw_ctx {
        let Some(k_str) = yaml_scalar_to_string(k) else {
            continue;
        };
        if let Some(v_str) = yaml_scalar_to_string(v) {
            ctx.insert(k_str, v_str);
        }
    }
    ctx
}

pub fn yaml_scalar_to_string(val: &yaml_serde::Value) -> Option<String> {
    match val {
        yaml_serde::Value::String(s) => Some(s.clone()),
        yaml_serde::Value::Number(n) => Some(n.to_string()),
        yaml_serde::Value::Null
        | yaml_serde::Value::Bool(_)
        | yaml_serde::Value::Sequence(_)
        | yaml_serde::Value::Mapping(_)
        | yaml_serde::Value::Tagged(_) => None,
    }
}

pub fn require_recipe_scalar(
    raw: &yaml_serde::Value,
    field: &str,
    source: &str,
    context: &BTreeMap<String, String>,
) -> Result<String> {
    let Some(scalar) = yaml_scalar_to_string(raw) else {
        return Err(CatalogError::Dag(format!(
            "recipe {source} has invalid {field}: expected string or number"
        )));
    };
    let value = substitute_recipe_context(&scalar, context);
    if value.is_empty() {
        return Err(CatalogError::Dag(format!(
            "recipe {source} has empty {field}"
        )));
    }
    Ok(value)
}

fn collect_req_strings(items: &yaml_serde::Value, out: &mut Vec<String>) {
    match items {
        yaml_serde::Value::String(s) => out.push(s.clone()),
        yaml_serde::Value::Sequence(seq) => {
            for item in seq {
                collect_req_strings(item, out);
            }
        }
        yaml_serde::Value::Mapping(map) => {
            for key in ["then", "else"] {
                if let Some(branch) = map.get(yaml_serde::Value::String(key.to_string())) {
                    collect_req_strings(branch, out);
                }
            }
        }
        yaml_serde::Value::Null
        | yaml_serde::Value::Bool(_)
        | yaml_serde::Value::Number(_)
        | yaml_serde::Value::Tagged(_) => {}
    }
}

pub fn extract_dep_names(
    requirements: Option<&yaml_serde::Value>,
    context: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let Some(yaml_serde::Value::Mapping(req_map)) = requirements else {
        return deps;
    };
    let mut raw_specs = Vec::new();
    for section in ["build", "host", "run"] {
        if let Some(val) = req_map.get(yaml_serde::Value::String(section.to_string())) {
            collect_req_strings(val, &mut raw_specs);
        }
    }
    for spec in raw_specs {
        // CF46: resolve recipe `context` templates before extracting the dependency name so
        // specs like `foo ==${{ version }}` or `${{ pkg }} >=1.0` preserve their DAG edges
        // while template-headed specs like `${{ compiler('c') }}` do not match `spec_name_re`.
        let substituted = substitute_recipe_context(&spec, context);
        let text = substituted.trim().to_ascii_lowercase();
        if text.is_empty() {
            continue;
        }
        if let Some(caps) = spec_name_re().captures(&text)
            && let Some(m) = caps.get(1)
            && is_valid_conda_pkg_name(m.as_str())
        {
            deps.insert(m.as_str().to_string());
        }
    }
    deps
}

pub fn is_yaml_noarch(val: Option<&yaml_serde::Value>) -> bool {
    match val {
        None | Some(yaml_serde::Value::Null) => false,
        Some(yaml_serde::Value::Bool(b)) => *b,
        Some(yaml_serde::Value::String(s)) => {
            let low = s.trim().to_ascii_lowercase();
            !low.is_empty() && low != "false" && low != "none"
        }
        Some(yaml_serde::Value::Number(_))
        | Some(yaml_serde::Value::Sequence(_))
        | Some(yaml_serde::Value::Mapping(_))
        | Some(yaml_serde::Value::Tagged(_)) => true,
    }
}

/// Return a safe channel label without credentials, path tokens, query strings, or fragments.
pub fn redact_channel_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return "<invalid-channel-url>".to_string();
    };
    match parsed.scheme() {
        "http" | "https" => {
            let host = match parsed.host() {
                Some(Host::Domain(d)) => d.to_string(),
                Some(Host::Ipv4(ip)) => ip.to_string(),
                Some(Host::Ipv6(ip)) => format!("[{ip}]"),
                None => "<unknown-host>".to_string(),
            };
            match parsed.port() {
                Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
                None => format!("{}://{host}", parsed.scheme()),
            }
        }
        "file" => format!("file://{}", parsed.path().trim_end_matches('/')),
        _ => "<invalid-channel-url>".to_string(),
    }
}

/// Validate and strip trailing slash from a conda channel URL (`http`, `https`, or `file`).
pub fn normalize_channel_url(raw: &str) -> Result<String> {
    let stripped = raw.trim();
    if stripped.is_empty() {
        return Err(CatalogError::Dag(
            "channel URL must not be empty".to_string(),
        ));
    }
    if stripped
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(CatalogError::Dag(
            "channel URL must not contain whitespace or control characters".to_string(),
        ));
    }

    let parsed = Url::parse(stripped)
        .map_err(|err| CatalogError::Dag(format!("invalid channel URL: {err}")))?;

    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().is_none() {
                return Err(CatalogError::Dag(
                    "channel URL is missing a host".to_string(),
                ));
            }
            if parsed.query().is_some() || parsed.fragment().is_some() {
                return Err(CatalogError::Dag(format!(
                    "channel URL {} must not carry query or fragment",
                    redact_channel_url(stripped)
                )));
            }
            Ok(stripped.trim_end_matches('/').to_string())
        }
        "file" => {
            // Check original raw string BEFORE `url::Url` collapses `..` or `.`, and require
            // literal `file://` prefix so single-slash `file:/a/b/c` fails closed (KF49).
            let after_scheme = stripped
                .strip_prefix("file://")
                .ok_or_else(|| CatalogError::Dag("invalid file:// channel URL".to_string()))?;
            if after_scheme.contains('?') || after_scheme.contains('#') {
                return Err(CatalogError::Dag(
                    "file:// channel URL must not carry query or fragment".to_string(),
                ));
            }
            let raw_path = if let Some(rest) = after_scheme.strip_prefix("localhost/") {
                format!("/{rest}")
            } else if after_scheme.starts_with('/') {
                after_scheme.to_string()
            } else {
                return Err(CatalogError::Dag(
                    "file:// channel URL must not name a remote host".to_string(),
                ));
            };
            if raw_path.contains("//") {
                return Err(CatalogError::Dag(
                    "file:// channel URL must not contain empty path segments".to_string(),
                ));
            }
            let norm_path = raw_path.trim_end_matches('/');
            let segs: Vec<&str> = if let Some(rest) = norm_path.strip_prefix('/') {
                rest.split('/').collect()
            } else {
                Vec::new()
            };
            if !norm_path.starts_with('/')
                || segs.is_empty()
                || segs.iter().any(|s| matches!(*s, "" | "." | ".."))
            {
                return Err(CatalogError::Dag(
                    "file:// channel URL must be a normalized non-root absolute path".to_string(),
                ));
            }
            Ok(format!("file://{norm_path}"))
        }
        _ => Err(CatalogError::Dag(
            "channel URL must use https://, http://, or file://".to_string(),
        )),
    }
}

/// Validate an R2 test-prefix path strictly (single owner across workflow, publish, smoke).
pub fn validate_test_prefix(prefix: &str) -> Result<String> {
    if prefix.is_empty() {
        return Err(CatalogError::Dag(
            "test_prefix must not be empty".to_string(),
        ));
    }
    if !prefix_charset_re().is_match(prefix)
        || prefix.contains("..")
        || prefix.contains("//")
        || prefix.ends_with('/')
    {
        return Err(CatalogError::Dag("--prefix has invalid format".to_string()));
    }
    let segments: Vec<&str> = prefix.split('/').collect();
    if segments.iter().any(|seg| matches!(*seg, "" | "." | "..")) {
        return Err(CatalogError::Dag(
            "--prefix has invalid format (dot or empty segment)".to_string(),
        ));
    }
    if RESERVED_PREFIX_SEGMENTS.contains(&segments[0]) {
        return Err(CatalogError::Dag(
            "--prefix must not start with reserved channel segment".to_string(),
        ));
    }
    Ok(prefix.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SmokeChannelInfo {
    pub mode: String,
    pub channel_url: String,
    pub origin_url: String,
    pub local_dir: String,
    pub docker_url: String,
}

const DISALLOWED_SMOKE_URL_MSG: &str = "disallowed channel URL (expected https://packages.inflexa.dev[/<prefix>], file://<abs-dir>, or loopback --local-http)";

/// Validate a channel URL for `smoke-install.sh` and compute its Docker URL (`KF27`, `KF37`, `KF41`).
pub fn validate_smoke_channel_url(
    raw_url: &str,
    local_http: bool,
    check_exists: bool,
    is_linux: bool,
) -> Result<SmokeChannelInfo> {
    if raw_url.is_empty() || raw_url.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20) {
        return Err(CatalogError::Dag(DISALLOWED_SMOKE_URL_MSG.to_string()));
    }

    // Strip at most ONE trailing slash so double trailing slashes (`//`) are rejected (KF27).
    let channel_url = raw_url.strip_suffix('/').unwrap_or(raw_url);
    let parsed = Url::parse(channel_url)
        .map_err(|err| CatalogError::Dag(format!("invalid channel URL: {err}")))?;

    match parsed.scheme() {
        "https" => {
            // Check raw string so explicit `:443` or `..` before normalization is rejected.
            if !channel_url.starts_with("https://packages.inflexa.dev")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.port().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
                || parsed.host_str() != Some("packages.inflexa.dev")
            {
                return Err(CatalogError::Dag(DISALLOWED_SMOKE_URL_MSG.to_string()));
            }
            if channel_url == "https://packages.inflexa.dev" {
                return Ok(SmokeChannelInfo {
                    mode: "https".to_string(),
                    channel_url: channel_url.to_string(),
                    origin_url: "https://packages.inflexa.dev".to_string(),
                    local_dir: String::new(),
                    docker_url: channel_url.to_string(),
                });
            }
            let Some(prefix_part) = channel_url.strip_prefix("https://packages.inflexa.dev/")
            else {
                return Err(CatalogError::Dag(
                    "invalid prefix in channel URL".to_string(),
                ));
            };
            validate_test_prefix(prefix_part).map_err(|err| {
                CatalogError::Dag(format!("invalid prefix in channel URL ({err})"))
            })?;
            Ok(SmokeChannelInfo {
                mode: "https".to_string(),
                channel_url: channel_url.to_string(),
                origin_url: "https://packages.inflexa.dev".to_string(),
                local_dir: String::new(),
                docker_url: channel_url.to_string(),
            })
        }
        "file" => {
            if raw_url.ends_with("//") {
                return Err(CatalogError::Dag(
                    "file:// channel URL must not end with double slash".to_string(),
                ));
            }
            let norm = normalize_channel_url(raw_url)?;
            let local_dir = norm.strip_prefix("file://").unwrap_or_default().to_string();
            if check_exists && !Path::new(&local_dir).is_dir() {
                return Err(CatalogError::Dag(format!(
                    "local channel directory does not exist: {local_dir}"
                )));
            }
            Ok(SmokeChannelInfo {
                mode: "file".to_string(),
                channel_url: norm,
                origin_url: String::new(),
                local_dir,
                docker_url: "file:///smoke-channel".to_string(),
            })
        }
        "http" if local_http => {
            let is_loopback = matches!(
                parsed.host(),
                Some(Host::Domain(d)) if d.eq_ignore_ascii_case("localhost")
            ) || matches!(
                parsed.host(),
                Some(Host::Ipv4(ip)) if ip == std::net::Ipv4Addr::LOCALHOST
            ) || matches!(
                parsed.host(),
                Some(Host::Ipv6(ip)) if ip == std::net::Ipv6Addr::LOCALHOST
            );
            let Some(port) = parsed.port() else {
                return Err(CatalogError::Dag(DISALLOWED_SMOKE_URL_MSG.to_string()));
            };
            // Inspect raw path before `url::Url` collapses `.` / `..`.
            let after_authority = channel_url
                .strip_prefix("http://")
                .and_then(|s| s.find('/').map(|idx| &s[idx..]))
                .unwrap_or("");
            if !is_loopback
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
                || raw_url.ends_with("//")
                || after_authority.contains("//")
                || !local_http_path_re().is_match(after_authority)
            {
                return Err(CatalogError::Dag(DISALLOWED_SMOKE_URL_MSG.to_string()));
            }
            let segs: Vec<&str> = after_authority
                .strip_prefix('/')
                .unwrap_or("")
                .split('/')
                .collect();
            if segs.is_empty() || segs.iter().any(|s| matches!(*s, "" | "." | "..")) {
                return Err(CatalogError::Dag(
                    "invalid path segment in local HTTP channel URL".to_string(),
                ));
            }
            // KF37: Linux containers use `--network host` with `127.0.0.1`; only non-Linux hosts
            // rewrite loopback to `host.docker.internal`.
            let docker_url = if is_linux {
                channel_url.to_string()
            } else {
                format!("http://host.docker.internal:{port}{after_authority}")
            };
            Ok(SmokeChannelInfo {
                mode: "http-local".to_string(),
                channel_url: channel_url.to_string(),
                origin_url: channel_url.to_string(),
                local_dir: String::new(),
                docker_url,
            })
        }
        _ => Err(CatalogError::Dag(DISALLOWED_SMOKE_URL_MSG.to_string())),
    }
}

pub fn set_mode_0644(path: &Path) -> Result<()> {
    set_unix_mode(path, 0o644)
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|source| CatalogError::Io {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

/// Build an HTTP client whose redirect policy permits only `http://` and `https://` targets.
pub fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client> {
    build_http_client_for(timeout_secs, &["http", "https"])
}

/// A client that follows a redirect only to a URL with one of `schemes`.
pub(crate) fn build_http_client_for(
    timeout_secs: u64,
    schemes: &'static [&'static str],
) -> Result<reqwest::Client> {
    let policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        let scheme = attempt.url().scheme().to_string();
        if !schemes.contains(&scheme.as_str()) {
            return attempt.error(format!("disallowed redirect scheme: {scheme:?}"));
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .user_agent("inflexa-dag-ci/1")
        .redirect(policy)
        .build()
        .map_err(|err| CatalogError::Dag(format!("failed to initialize HTTP client: {err}")))
}

pub fn url_filename(raw_url: &str) -> Result<String> {
    let path = if raw_url.starts_with("http://")
        || raw_url.starts_with("https://")
        || raw_url.starts_with("file://")
    {
        Url::parse(raw_url)
            .map_err(|err| CatalogError::Dag(format!("invalid archive URL: {err}")))?
            .path()
            .to_string()
    } else {
        raw_url.to_string()
    };
    // An index writes the `+` of a local version, for example `+cpu`, as `%2B`.
    let fname = path.rsplit('/').next().unwrap_or("").replace("%2B", "+");
    if !is_safe_filename(&fname) {
        return Err(CatalogError::Dag(format!(
            "invalid archive filename: {fname:?}"
        )));
    }
    Ok(fname)
}
