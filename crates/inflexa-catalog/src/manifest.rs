use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use walkdir::WalkDir;

use crate::dag_common::{
    VALID_SUBDIRS, is_valid_platform, is_valid_subdir, parse_conda_archive_filename, set_mode_0644,
    sha256_file,
};
use crate::r_sources::is_valid_sha256;
use crate::repodata::{
    LiveChannelIndex, ReconcileOutcome, ReproducibilityFinding, parse_repodata_bytes,
    reconcile_archive_against_published,
};
use crate::{CatalogError, Result, read_bytes_bounded, read_file_bounded};

const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_PLAN_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPODATA_BYTES: usize = 64 * 1024 * 1024;

fn manifest_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^([0-9a-f]{64})  ((?:noarch|linux-64|linux-aarch64)/[A-Za-z0-9_][A-Za-z0-9._+-]*\.conda)$",
        )
        .expect("manifest line regex is valid")
    })
}

fn archive_entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(noarch|linux-64|linux-aarch64)/([A-Za-z0-9_][A-Za-z0-9._+-]*\.conda)$")
            .expect("archive entry regex is valid")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArchiveEntry {
    pub subdir: String,
    pub filename: String,
    pub name: String,
    pub version: String,
    pub build: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedManifests {
    /// All verified local `.conda` files (`rel -> rebuilt sha256`).
    pub all_verified: BTreeMap<String, String>,
    /// Reconciled effective channel digests (`rel -> published sha256 if reconciled else rebuilt sha256`, `KF45`/`CF49`).
    pub effective: BTreeMap<String, String>,
    /// Subset to upload (excludes archives already present in live repodata when `--channel` is given).
    pub to_upload: BTreeMap<String, String>,
    /// Reproducibility findings where rebuilt `sha256` differs from live published `sha256` (`C295`).
    pub reproducibility_findings: Vec<ReproducibilityFinding>,
}

pub fn parse_manifest_line(raw: &str, source: &str) -> Result<(String, String)> {
    let Some(caps) = manifest_line_re().captures(raw) else {
        return Err(CatalogError::Dag(format!(
            "invalid manifest entry at {source}"
        )));
    };
    let sha = caps.get(1).map_or("", |m| m.as_str());
    let rel = caps.get(2).map_or("", |m| m.as_str());
    if rel.contains("..") {
        return Err(CatalogError::Dag(format!(
            "invalid manifest entry at {source}"
        )));
    }
    Ok((sha.to_string(), rel.to_string()))
}

pub fn parse_archive_entry(rel: &str, source: &str) -> Result<ParsedArchiveEntry> {
    let Some(caps) = archive_entry_re().captures(rel) else {
        return Err(CatalogError::Dag(format!(
            "invalid archive entry in {source}: {rel:?}"
        )));
    };
    if rel.contains("..") {
        return Err(CatalogError::Dag(format!(
            "invalid archive entry in {source}: {rel:?}"
        )));
    }
    let subdir = caps.get(1).map_or("", |m| m.as_str());
    let fname = caps.get(2).map_or("", |m| m.as_str());
    let parsed = parse_conda_archive_filename(fname, false, source)?;
    Ok(ParsedArchiveEntry {
        subdir: subdir.to_string(),
        filename: parsed.filename,
        name: parsed.name,
        version: parsed.version,
        build: parsed.build,
    })
}

fn parse_verified_manifest_specs(
    specs: &[String],
    flag_name: &str,
    allowed: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>> {
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    for spec in specs {
        let Some((exp_msha, mpath_str)) = spec.split_once(':') else {
            return Err(CatalogError::Dag(format!(
                "{flag_name} must have format <sha256>:<path>, got {spec:?}"
            )));
        };
        if !is_valid_sha256(exp_msha) {
            return Err(CatalogError::Dag(format!(
                "{flag_name} expected digest must be 64 lowercase hex characters"
            )));
        }
        let mpath = Path::new(mpath_str);
        let meta = fs::symlink_metadata(mpath).map_err(|_| {
            CatalogError::Dag(format!(
                "manifest file does not exist or is not a regular file: {}",
                mpath.display()
            ))
        })?;
        if !meta.file_type().is_file() {
            return Err(CatalogError::Dag(format!(
                "manifest file does not exist or is not a regular file: {}",
                mpath.display()
            )));
        }
        let got_msha = sha256_file(mpath)?;
        if got_msha != exp_msha {
            let mname = mpath
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(mpath_str);
            return Err(CatalogError::Dag(format!(
                "manifest file sha256 mismatch for {mname} (expected {exp_msha}, got {got_msha})"
            )));
        }
        let content = read_file_bounded(mpath, MAX_MANIFEST_BYTES)?;
        let mname = mpath
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(mpath_str);
        for (idx, raw) in content.lines().enumerate() {
            if raw.trim().is_empty() {
                continue;
            }
            let (sha, rel) = parse_manifest_line(raw, &format!("{mname}:{}", idx + 1))?;
            let subdir = rel.split('/').next().unwrap_or("");
            if !allowed.contains(subdir) {
                return Err(CatalogError::Dag(format!(
                    "manifest entry {rel} uses disallowed subdir {subdir:?} (allowed: {allowed:?})"
                )));
            }
            if entries.contains_key(&rel) {
                return Err(CatalogError::Dag(format!("duplicate manifest entry {rel}")));
            }
            entries.insert(rel, sha);
        }
    }
    Ok(entries)
}

pub fn verify_manifests(
    packages_dir: &Path,
    manifest_specs: &[String],
    reconciled_manifest_specs: &[String],
    allowed_subdirs: Option<&BTreeSet<String>>,
    check_noarch_repodata: bool,
    plan_path: Option<&Path>,
    live_channel: Option<&LiveChannelIndex>,
) -> Result<VerifiedManifests> {
    if !packages_dir.is_dir() {
        return Err(CatalogError::Dag(format!(
            "packages directory does not exist: {}",
            packages_dir.display()
        )));
    }
    if manifest_specs.is_empty() {
        return Err(CatalogError::Dag(
            "at least one --manifest <sha256>:<path> is required".to_string(),
        ));
    }

    let allowed: BTreeSet<String> = match allowed_subdirs {
        Some(set) => {
            if set.is_empty() || set.iter().any(|s| !is_valid_subdir(s)) {
                return Err(CatalogError::Dag(format!(
                    "invalid allowed subdirs: {set:?}"
                )));
            }
            set.clone()
        }
        None => VALID_SUBDIRS.iter().map(|s| (*s).to_string()).collect(),
    };

    let expected = parse_verified_manifest_specs(manifest_specs, "--manifest", &allowed)?;
    let reconciled = parse_verified_manifest_specs(
        reconciled_manifest_specs,
        "--reconciled-manifest",
        &allowed,
    )?;

    let resolved_pkgs = fs::canonicalize(packages_dir).map_err(|source| CatalogError::Io {
        path: packages_dir.display().to_string(),
        source,
    })?;
    let mut disk_files = Vec::new();
    for entry in WalkDir::new(&resolved_pkgs).follow_links(false) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!("failed walking {}: {err}", resolved_pkgs.display()))
        })?;
        let path = entry.path();
        let is_conda = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".conda"));
        if !is_conda {
            continue;
        }
        let rel = path
            .strip_prefix(&resolved_pkgs)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if entry.file_type().is_symlink() {
            return Err(CatalogError::Dag(format!(
                "symlinked .conda archive is forbidden: {rel}"
            )));
        }
        if entry.file_type().is_file() {
            disk_files.push(rel);
        }
    }
    disk_files.sort();

    let expected_keys: Vec<String> = expected.keys().cloned().collect();
    if disk_files != expected_keys {
        let exp_set: BTreeSet<&str> = expected_keys.iter().map(String::as_str).collect();
        let got_set: BTreeSet<&str> = disk_files.iter().map(String::as_str).collect();
        let missing: Vec<&str> = exp_set.difference(&got_set).copied().collect();
        let extra: Vec<&str> = got_set.difference(&exp_set).copied().collect();
        return Err(CatalogError::Dag(format!(
            "packages directory mismatch against verified manifests (missing={missing:?}, extra={extra:?})"
        )));
    }

    for (rel, exp_sha) in &expected {
        let full = resolved_pkgs.join(rel);
        let got_sha = sha256_file(&full)?;
        if got_sha != *exp_sha {
            return Err(CatalogError::Dag(format!(
                "archive sha256 mismatch for {rel} (expected {exp_sha}, got {got_sha})"
            )));
        }
    }

    if check_noarch_repodata {
        let noarch_expected: BTreeMap<String, String> = expected
            .iter()
            .filter_map(|(rel, sha)| {
                rel.strip_prefix("noarch/")
                    .map(|fn_name| (fn_name.to_string(), sha.clone()))
            })
            .collect();
        if !noarch_expected.is_empty() {
            let repodata_path = resolved_pkgs.join("noarch/repodata.json");
            let meta = fs::symlink_metadata(&repodata_path).map_err(|_| {
                CatalogError::Dag(format!(
                    "missing noarch/repodata.json in handoff channel {}",
                    resolved_pkgs.display()
                ))
            })?;
            if !meta.file_type().is_file() {
                return Err(CatalogError::Dag(format!(
                    "missing noarch/repodata.json in handoff channel {}",
                    resolved_pkgs.display()
                )));
            }
            let raw = read_bytes_bounded(&repodata_path, MAX_REPODATA_BYTES)?;
            let repodata = parse_repodata_bytes(&raw, "noarch", "handoff noarch/repodata.json")?;
            if !repodata.packages.is_empty() {
                return Err(CatalogError::Dag(
                    "handoff noarch/repodata.json must not contain legacy .tar.bz2 packages"
                        .to_string(),
                ));
            }
            let mut got_map: BTreeMap<String, Option<String>> = BTreeMap::new();
            for (ident, rec) in &repodata.conda_packages {
                got_map.insert(ident.to_file_name(), rec.sha256.map(hex::encode));
            }
            let got_keys: BTreeSet<&String> = got_map.keys().collect();
            let exp_keys: BTreeSet<&String> = noarch_expected.keys().collect();
            if got_keys != exp_keys {
                return Err(CatalogError::Dag(
                    "handoff noarch/repodata.json entries do not match verified manifest"
                        .to_string(),
                ));
            }
            for (fn_name, exp_sha) in &noarch_expected {
                let got_sha = got_map
                    .get(fn_name)
                    .and_then(|o| o.as_deref())
                    .unwrap_or("");
                if got_sha != exp_sha {
                    return Err(CatalogError::Dag(format!(
                        "handoff noarch/repodata.json sha256 mismatch for {fn_name} (expected {exp_sha}, got {got_sha})"
                    )));
                }
            }
        }
    }

    // Reconcile verified archives against live published repodata when `--channel` is given (C295).
    // Effective SHA-256 is the published SHA-256 if already published (never overwrite), else rebuilt SHA-256.
    let mut to_upload = BTreeMap::new();
    let mut effective_sha = BTreeMap::new();
    let mut reproducibility_findings = Vec::new();
    for (rel, rebuilt_sha) in &expected {
        if let Some(live) = live_channel {
            let parsed = parse_archive_entry(rel, "manifest")?;
            match reconcile_archive_against_published(
                &parsed.subdir,
                &parsed.filename,
                &parsed.name,
                &parsed.version,
                rebuilt_sha,
                live,
            )? {
                ReconcileOutcome::NotPublished => {
                    to_upload.insert(rel.clone(), rebuilt_sha.clone());
                    effective_sha.insert(rel.clone(), rebuilt_sha.clone());
                }
                ReconcileOutcome::PublishedIdentical { published_sha256 } => {
                    effective_sha.insert(rel.clone(), published_sha256);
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
                    effective_sha.insert(rel.clone(), finding.published_sha256.clone());
                    reproducibility_findings.push(finding);
                }
            }
        } else {
            to_upload.insert(rel.clone(), rebuilt_sha.clone());
            effective_sha.insert(rel.clone(), rebuilt_sha.clone());
        }
    }

    // CF55: Confirm every `--reconciled-manifest` entry against live `--channel` repodata before
    // admitting it into `effective_sha` (never uploaded, never blindly trusted from a builder).
    for (rel, claimed_sha) in &reconciled {
        if expected.contains_key(rel) {
            return Err(CatalogError::Dag(format!(
                "reconciled manifest entry {rel} also appears in new-build --manifest"
            )));
        }
        let parsed = parse_archive_entry(rel, "reconciled manifest")?;
        let Some(live) = live_channel else {
            return Err(CatalogError::Dag(format!(
                "non-empty --reconciled-manifest ({rel}) requires --channel to verify published digest (CF55)"
            )));
        };
        let Some(live_rec) = live
            .files
            .get(&parsed.subdir)
            .and_then(|m| m.get(&parsed.filename))
        else {
            return Err(CatalogError::Dag(format!(
                "reconciled manifest entry {rel} is absent from live channel repodata (CF55)"
            )));
        };
        let parsed_ver = crate::dag_common::parse_conda_version(&parsed.version)?;
        if live_rec.name != parsed.name || live_rec.version_key != parsed_ver {
            return Err(CatalogError::Dag(format!(
                "live channel repodata identity mismatch for reconciled archive {rel}: live has {}=={}, expected {}=={} (CF55)",
                live_rec.name, live_rec.version, parsed.name, parsed.version
            )));
        }
        let Some(live_sha) = live_rec.sha256.as_deref().filter(|s| is_valid_sha256(s)) else {
            return Err(CatalogError::Dag(format!(
                "live channel repodata is missing valid sha256 for reconciled archive {rel} (CF55)"
            )));
        };
        if live_sha != claimed_sha {
            return Err(CatalogError::Dag(format!(
                "reconciled manifest sha256 mismatch for {rel} against live channel repodata (claimed {claimed_sha}, live {live_sha}, CF55)"
            )));
        }
        effective_sha.insert(rel.clone(), live_sha.to_string());
    }

    if let Some(plan_file) = plan_path {
        let meta = fs::symlink_metadata(plan_file).map_err(|_| {
            CatalogError::Dag(format!(
                "plan file does not exist or is not a regular file: {}",
                plan_file.display()
            ))
        })?;
        if !meta.file_type().is_file() {
            return Err(CatalogError::Dag(format!(
                "plan file does not exist or is not a regular file: {}",
                plan_file.display()
            )));
        }
        let raw = read_file_bounded(plan_file, MAX_PLAN_BYTES)?;
        let plan_doc: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
            CatalogError::Dag(format!("invalid plan JSON {}: {err}", plan_file.display()))
        })?;
        let Some(plan_obj) = plan_doc.as_object() else {
            return Err(CatalogError::Dag(format!(
                "plan file {} is not a JSON object",
                plan_file.display()
            )));
        };
        let Some(planned_val) = plan_obj.get("planned_locked_archives") else {
            return Err(CatalogError::Dag(
                "plan.json is missing required planned_locked_archives list (KF40)".to_string(),
            ));
        };
        let Some(planned_list) = planned_val.as_array() else {
            return Err(CatalogError::Dag(
                "plan.json planned_locked_archives must be a list".to_string(),
            ));
        };
        for item in planned_list {
            let Some(obj) = item.as_object() else {
                return Err(CatalogError::Dag(
                    "invalid entry in plan.json planned_locked_archives".to_string(),
                ));
            };
            let sd = obj
                .get("subdir")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let fn_name = obj
                .get("filename")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let req_sha = obj
                .get("sha256")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !is_valid_subdir(sd) || fn_name.is_empty() || !is_valid_sha256(&req_sha) {
                return Err(CatalogError::Dag(format!(
                    "malformed planned_locked_archives entry: {item}"
                )));
            }
            let rel = format!("{sd}/{fn_name}");
            let eff_sha = if let Some(sha) = effective_sha.get(&rel) {
                sha.clone()
            } else if let Some(live_rec) = live_channel
                .and_then(|lc| lc.files.get(sd))
                .and_then(|m| m.get(fn_name))
                && let Some(live_sha) = live_rec.sha256.as_deref()
                && is_valid_sha256(live_sha)
            {
                // KF45 / CF48 / KF61: `build.sh` omits C295-reconciled already-published archives
                // from `manifest.sha256`. Accept `.conda` archives only when `live_channel` carries
                // the exact locked digest and record them in `effective` for `smoke-live` (`CF49`).
                let parsed_fn = parse_conda_archive_filename(fn_name, false, "plan.json")?;
                if live_rec.name != parsed_fn.name || live_rec.version_key != parsed_fn.version_key
                {
                    return Err(CatalogError::Dag(format!(
                        "live channel repodata filename collision for planned locked archive {rel}: live has {}=={}, expected {}=={}",
                        live_rec.name, live_rec.version, parsed_fn.name, parsed_fn.version
                    )));
                }
                effective_sha.insert(rel.clone(), live_sha.to_string());
                live_sha.to_string()
            } else {
                return Err(CatalogError::Dag(format!(
                    "planned locked archive {rel} from plan.json was not produced in verified manifests or live channel (CF12)"
                )));
            };
            if eff_sha != req_sha {
                return Err(CatalogError::Dag(format!(
                    "planned locked archive {rel} sha256 mismatch against verified manifests/live channel (plan/lock expected {req_sha}, effective {eff_sha}, CF12)"
                )));
            }
        }
    }

    Ok(VerifiedManifests {
        all_verified: expected,
        effective: effective_sha,
        to_upload,
        reproducibility_findings,
    })
}

pub fn format_specs_for_platform(
    expected: &BTreeMap<String, String>,
    platform: &str,
) -> Result<Vec<String>> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!("invalid platform: {platform:?}")));
    }
    let mut specs = Vec::new();
    for (rel, exp_sha) in expected {
        let parsed = parse_archive_entry(rel, "manifest")?;
        if parsed.subdir != "noarch" && parsed.subdir != platform {
            continue;
        }
        specs.push(format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            parsed.subdir, parsed.filename, parsed.name, parsed.version, parsed.build, exp_sha
        ));
    }
    Ok(specs)
}

/// Write a deterministic `LC_ALL=C`-sorted `manifest.sha256` covering `.conda` files in `subdirs`.
pub fn write_manifest(packages_dir: &Path, out_file: &Path, subdirs: &[String]) -> Result<usize> {
    let mut rels = BTreeSet::new();
    for sd in subdirs {
        if !is_valid_subdir(sd) {
            return Err(CatalogError::Dag(format!("invalid subdir {sd:?}")));
        }
        let sd_dir = packages_dir.join(sd);
        if !sd_dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&sd_dir).map_err(|source| CatalogError::Io {
            path: sd_dir.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| CatalogError::Io {
                path: sd_dir.display().to_string(),
                source,
            })?;
            let meta = entry.metadata().map_err(|source| CatalogError::Io {
                path: entry.path().display().to_string(),
                source,
            })?;
            let fname = entry.file_name();
            let Some(fname_str) = fname.to_str() else {
                continue;
            };
            if meta.is_file() && fname_str.ends_with(".conda") {
                rels.insert(format!("{sd}/{fname_str}"));
            }
        }
    }

    let mut out = String::new();
    for rel in &rels {
        let digest = sha256_file(&packages_dir.join(rel))?;
        out.push_str(&format!("{digest}  {rel}\n"));
    }
    fs::write(out_file, out).map_err(|source| CatalogError::Io {
        path: out_file.display().to_string(),
        source,
    })?;
    set_mode_0644(out_file)?;
    Ok(rels.len())
}

/// Validate `--manifest` and `--expect-archive` entries for `smoke-install.sh` (`KF15`, `CF07`, `CF20`, `KF43`).
pub fn select_smoke_target(
    platform: &str,
    manifest_files: &[PathBuf],
    expect_archives: &[String],
    expected_out: &Path,
    target_out: &Path,
) -> Result<()> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "invalid --platform: {platform:?}"
        )));
    }
    let mut manifest_entries: BTreeMap<String, (ParsedArchiveEntry, String)> = BTreeMap::new();
    let mut all_entries: BTreeSet<String> = BTreeSet::new();

    for mf in manifest_files {
        if !mf.is_file() {
            return Err(CatalogError::Dag(format!(
                "manifest not found: {}",
                mf.display()
            )));
        }
        let content = read_file_bounded(mf, MAX_MANIFEST_BYTES)?;
        for (idx, raw) in content.lines().enumerate() {
            if raw.trim().is_empty() {
                continue;
            }
            let src = format!("{}:{}", mf.display(), idx + 1);
            let (sha, rel) = parse_manifest_line(raw, &src)?;
            let parsed = parse_archive_entry(&rel, &src)?;
            all_entries.insert(rel.clone());
            manifest_entries.insert(rel, (parsed, sha));
        }
    }

    let mut explicit_parsed: Vec<(ParsedArchiveEntry, String)> = Vec::new();
    for ea in expect_archives {
        if ea.is_empty() {
            return Err(CatalogError::Dag(
                "--expect-archive must not be empty".to_string(),
            ));
        }
        let parsed = parse_archive_entry(ea, "--expect-archive")
            .map_err(|_| CatalogError::Dag(format!("invalid expected archive entry: {ea:?}")))?;
        let sha = manifest_entries
            .get(ea)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        all_entries.insert(ea.clone());
        explicit_parsed.push((parsed, sha));
    }

    if !explicit_parsed.is_empty()
        && !explicit_parsed
            .iter()
            .any(|(p, _)| p.subdir == "noarch" || p.subdir == platform)
    {
        let got: Vec<String> = explicit_parsed
            .iter()
            .map(|(p, _)| format!("{}/{}", p.subdir, p.filename))
            .collect();
        return Err(CatalogError::Dag(format!(
            "--expect-archive has no archive compatible with --platform {platform} (got {got:?})"
        )));
    }

    let expected_body = if all_entries.is_empty() {
        String::new()
    } else {
        let mut s = all_entries.into_iter().collect::<Vec<_>>().join("\n");
        s.push('\n');
        s
    };
    fs::write(expected_out, expected_body).map_err(|source| CatalogError::Io {
        path: expected_out.display().to_string(),
        source,
    })?;

    // CF20: Compatible explicit `--expect-archive` entries take priority over sorted manifest entries.
    let chosen = explicit_parsed
        .iter()
        .find(|(p, _)| p.subdir == platform)
        .or_else(|| explicit_parsed.iter().find(|(p, _)| p.subdir == "noarch"))
        .or_else(|| {
            manifest_entries
                .values()
                .find(|(p, _)| p.subdir == platform)
        })
        .or_else(|| {
            manifest_entries
                .values()
                .find(|(p, _)| p.subdir == "noarch")
        });

    let target_body = match chosen {
        Some((p, sha)) => format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            p.subdir,
            p.filename,
            p.name,
            p.version,
            p.build,
            if sha.is_empty() { "-" } else { sha.as_str() }
        ),
        None => String::new(),
    };
    fs::write(target_out, target_body).map_err(|source| CatalogError::Io {
        path: target_out.display().to_string(),
        source,
    })?;
    Ok(())
}
