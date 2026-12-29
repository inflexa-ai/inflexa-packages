pub(crate) mod license;
pub(crate) mod pypi;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use cyclonedx_bom::external_models::uri::{Purl, Uri};
use cyclonedx_bom::models::bom::{Bom, SpecVersion};
use cyclonedx_bom::models::component::{Classification, Component, Components};
use cyclonedx_bom::models::external_reference::{
    ExternalReference, ExternalReferenceType, ExternalReferences,
};
use cyclonedx_bom::models::hash::{Hash, HashAlgorithm, HashValue, Hashes};
use cyclonedx_bom::models::license::Licenses;
use cyclonedx_bom::models::metadata::Metadata;
use cyclonedx_bom::models::property::{Properties, Property};
use cyclonedx_bom::models::tool::Tools;
use cyclonedx_bom::validation::Validate;
use purl::GenericPurlBuilder;
use rattler_conda_types::Subdir;
use rattler_digest::{Sha256, compute_bytes_digest};
use rattler_lock::{
    CondaBinaryData, CondaPackageData, LockFile, PackageHashes, PypiDistributionData,
    PypiPackageData, UrlOrPath,
};
use url::Url;

use schemars::JsonSchema;
use serde::Serialize;

use crate::error::{PkgError, Result, sanitize_single_line, write_atomic};
use crate::licenses::Attestations;
use crate::output::{ErrorReport, Report, serialize_path};
use crate::sbom::license::{
    is_placeholder_license, licenses_of_wheel, resolve_conda_license, resolve_pypi_license,
};
use crate::sbom::pypi::{
    DEFAULT_PYPI_ORIGIN, Fallback, PypiArtifactQuery, fetch_pypi_licenses, index_origin_from_url,
    read_pypi_licenses_from_pkg_cache, redact_url_for_error, strip_url_for_sbom,
};
use crate::solve::{Ecosystem, read_lockfile, strip_url_credentials};

#[derive(Debug, Clone)]
pub struct SbomRequest {
    pub lockfile_path: PathBuf,
    pub output_path: PathBuf,
    pub platforms: Option<Vec<Subdir>>,
    pub environments: Option<Vec<String>>,
    pub pkg_cache: Option<PathBuf>,
    pub attestations: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SbomSummary {
    #[serde(rename = "output", serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub output_path: PathBuf,
    #[serde(rename = "components")]
    pub component_count: usize,
    #[serde(rename = "conda")]
    pub conda_count: usize,
    #[serde(rename = "pypi")]
    pub pypi_count: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum SbomResult {
    Written(SbomSummary),
    Error { error: ErrorReport },
}

impl SbomResult {
    pub fn from_run(run: Result<SbomSummary>) -> Self {
        match run {
            Ok(summary) => Self::Written(summary),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

impl Report for SbomSummary {
    fn format_report(&self) -> String {
        format!(
            "wrote CycloneDX 1.6 SBOM ({} components: {} conda, {} pypi): {}\n",
            self.component_count,
            self.conda_count,
            self.pypi_count,
            self.output_path.display()
        )
    }
}

struct CollectedConda {
    canonical_location: String,
    distribution_url: Option<Url>,
    name: String,
    version: String,
    build: String,
    subdir: String,
    file_name: String,
    channel: Option<String>,
    license: Option<String>,
    sha256: Option<String>,
    md5: Option<String>,
    environments: BTreeSet<String>,
    platforms: BTreeSet<String>,
}

struct CollectedPypi {
    canonical_location: String,
    raw_url: String,
    url: Url,
    name: String,
    version: String,
    file_name: String,
    index_origin: Option<String>,
    sha256: Option<String>,
    md5: Option<String>,
    environments: BTreeSet<String>,
    platforms: BTreeSet<String>,
}

struct BuiltComponent {
    sort_key: (u8, String, String, String, String, String),
    base_bom_ref: String,
    canonical_location: String,
    component: Component,
}

pub async fn generate_sbom(request: SbomRequest) -> Result<SbomSummary> {
    let lock = read_lockfile(&request.lockfile_path)?;
    let attestations = request.attestations.as_deref().map(Attestations::read);
    let attestations = attestations.transpose()?.unwrap_or_default();
    let (rendered, conda_count, pypi_count) = render_sbom_json(
        &lock,
        request.platforms.as_deref(),
        request.environments.as_deref(),
        request.pkg_cache.as_deref(),
        &attestations,
    )
    .await?;

    write_atomic(&request.output_path, &rendered)?;

    Ok(SbomSummary {
        output_path: request.output_path,
        component_count: conda_count + pypi_count,
        conda_count,
        pypi_count,
    })
}

pub async fn render_sbom_json(
    lock: &LockFile,
    platform_filter: Option<&[Subdir]>,
    env_filter: Option<&[String]>,
    pkg_cache: Option<&Path>,
    attestations: &Attestations,
) -> Result<(String, usize, usize)> {
    let (conda_items, pypi_items) =
        collect_artifacts(lock, platform_filter, env_filter, pkg_cache.is_some())?;

    let pypi_queries = pypi_queries(&pypi_items);

    let pypi_metadata = match pkg_cache {
        Some(cache_dir) => read_pypi_licenses_from_pkg_cache(&pypi_queries, cache_dir)?,
        None => fetch_pypi_licenses(&pypi_queries, Fallback::Release).await?,
    };

    let mut missing_licenses: Vec<String> = Vec::new();
    let mut built_components: Vec<BuiltComponent> =
        Vec::with_capacity(conda_items.len() + pypi_items.len());

    for item in conda_items.values() {
        let claims = claims_of(attestations, Ecosystem::Conda, &item.name);
        let licenses = resolve_conda_license(item.license.as_deref());
        if licenses.is_none() && claims.is_empty() {
            missing_licenses.push(format!(
                "conda {} {} ({})",
                item.name, item.version, item.canonical_location
            ));
            continue;
        }
        built_components.push(build_conda_component(item, licenses, claims)?);
    }

    for item in pypi_items.values() {
        let meta = pypi_metadata
            .get(&item.canonical_location)
            .cloned()
            .unwrap_or_default();
        let claims = claims_of(attestations, Ecosystem::Pypi, &item.name);
        let licenses = resolve_pypi_license(&meta);
        if licenses.is_none() && claims.is_empty() {
            let hint = if pkg_cache.is_none() && item.url.path().ends_with(".whl") {
                "; `--pkg-cache` also reads the license files of a wheel"
            } else {
                ""
            };
            missing_licenses.push(format!(
                "pypi {} {} ({}{hint})",
                item.name,
                item.version,
                redact_url_for_error(&item.url)
            ));
            continue;
        }
        built_components.push(build_pypi_component(item, licenses, claims)?);
    }

    if !missing_licenses.is_empty() {
        missing_licenses.sort();
        missing_licenses.dedup();
        return Err(PkgError::MissingLicense(missing_licenses));
    }

    let mut base_ref_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &built_components {
        *base_ref_counts
            .entry(entry.base_bom_ref.clone())
            .or_insert(0) += 1;
    }

    built_components.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));

    let components: Vec<Component> = built_components
        .into_iter()
        .map(|mut entry| {
            let count = base_ref_counts
                .get(&entry.base_bom_ref)
                .copied()
                .unwrap_or(0);
            let bom_ref = if count > 1 {
                let url_hash = encode_hex(
                    compute_bytes_digest::<Sha256>(entry.canonical_location.as_bytes()).as_slice(),
                );
                format!("{}#{}", entry.base_bom_ref, &url_hash[..12])
            } else {
                entry.base_bom_ref
            };
            entry.component.bom_ref = Some(bom_ref);
            entry.component
        })
        .collect();

    let bom = build_bom(components);
    let validation = bom.validate_version(SpecVersion::V1_6);
    if !validation.passed() {
        return Err(PkgError::Sbom(format!(
            "generated CycloneDX 1.6 BOM failed validation: {validation:?}"
        )));
    }

    let mut buf = Vec::new();
    bom.output_as_json(&mut buf, SpecVersion::V1_6)
        .map_err(|err| PkgError::Sbom(format!("failed to serialize CycloneDX 1.6 JSON: {err}")))?;
    buf.push(b'\n');

    let json = String::from_utf8(buf)
        .map_err(|err| PkgError::Sbom(format!("invalid UTF-8 in CycloneDX JSON: {err}")))?;

    Ok((json, conda_items.len(), pypi_items.len()))
}

fn pypi_queries(items: &BTreeMap<String, CollectedPypi>) -> Vec<PypiArtifactQuery> {
    items
        .values()
        .map(|item| PypiArtifactQuery {
            canonical_location: item.canonical_location.clone(),
            url: item.url.clone(),
            name: item.name.clone(),
            version: item.version.clone(),
            index_origin: item
                .index_origin
                .clone()
                .unwrap_or_else(|| DEFAULT_PYPI_ORIGIN.to_string()),
            sha256: item.sha256.clone(),
        })
        .collect()
}

/// An archive of a lock, with each license that it states.
#[derive(Debug, Clone)]
pub struct StatedLicenses {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub version: String,
    /// All of them apply. Empty when the package states none.
    pub licenses: Vec<String>,
    /// The digest that the lock pins. `None` for a recipe, which has no archive yet.
    pub sha256: Option<String>,
}

impl StatedLicenses {
    pub fn of_conda(
        name: String,
        version: String,
        license: Option<String>,
        sha256: Option<String>,
    ) -> Self {
        Self {
            ecosystem: Ecosystem::Conda,
            name,
            version,
            licenses: license
                .filter(|raw| !is_placeholder_license(raw))
                .into_iter()
                .collect(),
            sha256,
        }
    }
}

/// The licenses that each archive of each environment and platform of the lock states. PyPI gives the
/// ones of a wheel.
pub async fn stated_licenses(lock: &LockFile) -> Result<Vec<StatedLicenses>> {
    let (conda_items, pypi_items) = collect_artifacts(lock, None, None, false)?;
    let metadata = fetch_pypi_licenses(&pypi_queries(&pypi_items), Fallback::Nothing).await?;
    let mut stated: Vec<StatedLicenses> = conda_items
        .into_values()
        .map(|item| {
            let sha256 = pinned(item.sha256, &item.file_name)?;
            let (name, version) = (item.name, item.version);
            Ok(StatedLicenses::of_conda(
                name,
                version,
                item.license,
                Some(sha256),
            ))
        })
        .collect::<Result<_>>()?;
    for item in pypi_items.into_values() {
        let Some(metadata) = metadata.get(&item.canonical_location) else {
            return Err(PkgError::Network {
                target: redact_url_for_error(&item.url),
                detail: "the index has no metadata of this file".to_string(),
            });
        };
        stated.push(StatedLicenses {
            ecosystem: Ecosystem::Pypi,
            licenses: licenses_of_wheel(metadata),
            sha256: Some(pinned(item.sha256, &item.file_name)?),
            name: item.name,
            version: item.version,
        });
    }
    Ok(stated)
}

fn pinned(sha256: Option<String>, file_name: &str) -> Result<String> {
    sha256.ok_or_else(|| PkgError::Lock(format!("the lock has no SHA-256 for `{file_name}`")))
}

fn collect_artifacts(
    lock: &LockFile,
    platform_filter: Option<&[Subdir]>,
    env_filter: Option<&[String]>,
    offline_pkg_cache: bool,
) -> Result<(
    BTreeMap<String, CollectedConda>,
    BTreeMap<String, CollectedPypi>,
)> {
    let available_envs: BTreeSet<String> = lock
        .environments()
        .map(|(name, _)| name.to_string())
        .collect();
    if let Some(requested_envs) = env_filter {
        for env_name in requested_envs {
            if !available_envs.contains(env_name) {
                return Err(PkgError::Usage(format!(
                    "environment `{env_name}` not found in lockfile"
                )));
            }
        }
    }

    let available_platforms: BTreeSet<Subdir> = lock.platforms().map(|p| p.subdir()).collect();
    if let Some(requested_platforms) = platform_filter {
        for subdir in requested_platforms {
            if !available_platforms.contains(subdir) {
                return Err(PkgError::Usage(format!(
                    "platform `{subdir}` not found in lockfile"
                )));
            }
        }
    }

    let selected_envs: BTreeSet<String> = match env_filter {
        Some(list) => list.iter().cloned().collect(),
        None => available_envs,
    };
    let selected_platforms: BTreeSet<Subdir> = match platform_filter {
        Some(list) => list.iter().copied().collect(),
        None => available_platforms,
    };

    let mut conda_map: BTreeMap<String, CollectedConda> = BTreeMap::new();
    let mut pypi_map: BTreeMap<String, CollectedPypi> = BTreeMap::new();

    for env_name in &selected_envs {
        let Some(env) = lock.environment(env_name) else {
            continue;
        };
        let env_index_origin = env.pypi_indexes().and_then(|indexes| {
            indexes
                .indexes
                .iter()
                .find_map(|url| index_origin_from_url(&strip_url_credentials(url)))
        });

        let mut platforms: Vec<_> = lock
            .platforms()
            .filter(|p| selected_platforms.contains(&p.subdir()))
            .collect();
        platforms.sort_by(|a, b| a.name().as_str().cmp(b.name().as_str()));

        for platform in platforms {
            let platform_name = platform.name().as_str().to_string();

            if let Some(packages) = env.conda_packages(platform) {
                for pkg in packages {
                    match pkg {
                        CondaPackageData::Binary(binary) => {
                            collect_conda_binary(&mut conda_map, binary, env_name, &platform_name)?;
                        }
                        CondaPackageData::Source(source) => {
                            return Err(PkgError::Lock(format!(
                                "unsupported conda source entry {:?} in `{env_name}` ({platform_name})",
                                redact_url_or_path_for_error(&source.location)
                            )));
                        }
                    }
                }
            }

            if let Some(packages) = env.pypi_packages(platform) {
                for pkg in packages {
                    match pkg {
                        PypiPackageData::Distribution(dist) => {
                            collect_pypi_dist(
                                &mut pypi_map,
                                dist,
                                env_name,
                                &platform_name,
                                env_index_origin.as_deref(),
                                offline_pkg_cache,
                            )?;
                        }
                        PypiPackageData::Source(source) => {
                            return Err(PkgError::Lock(format!(
                                "unsupported PyPI source entry {:?} in `{env_name}` ({platform_name})",
                                redact_url_or_path_for_error(source.location.inner())
                            )));
                        }
                    }
                }
            }
        }
    }

    Ok((conda_map, pypi_map))
}

fn collect_conda_binary(
    conda_map: &mut BTreeMap<String, CollectedConda>,
    binary: &CondaBinaryData,
    env_name: &str,
    platform_name: &str,
) -> Result<()> {
    let (canonical_location, distribution_url) = match &binary.location {
        UrlOrPath::Url(url) => {
            if !matches!(url.scheme(), "https" | "http" | "file") {
                return Err(PkgError::Lock(format!(
                    "unsupported conda URL scheme {:?} for {:?} in `{env_name}` ({platform_name})",
                    url.scheme(),
                    redact_url_for_error(url)
                )));
            }
            let clean = strip_url_for_sbom(url);
            let dist_url = matches!(clean.scheme(), "https" | "http").then(|| clean.clone());
            (clean.to_string(), dist_url)
        }
        UrlOrPath::Path(path) => (path.as_str().to_string(), None),
    };

    let record = &binary.package_record;
    let candidate = CollectedConda {
        canonical_location: canonical_location.clone(),
        distribution_url: distribution_url.clone(),
        name: record.name.as_normalized().to_string(),
        version: record.version.to_string(),
        build: record.build.to_string(),
        subdir: record.subdir.clone(),
        file_name: binary.file_name.to_file_name(),
        channel: extract_conda_channel_qualifier(binary, distribution_url.as_ref()),
        license: record.license.clone(),
        sha256: record.sha256.as_ref().map(|d| encode_hex(d.as_slice())),
        md5: record.md5.as_ref().map(|d| encode_hex(d.as_slice())),
        environments: BTreeSet::new(),
        platforms: BTreeSet::new(),
    };

    if let Some(existing) = conda_map.get_mut(&canonical_location) {
        if existing.name != candidate.name
            || existing.version != candidate.version
            || existing.build != candidate.build
            || existing.subdir != candidate.subdir
            || existing.file_name != candidate.file_name
            || existing.channel != candidate.channel
            || existing.license != candidate.license
            || existing.sha256 != candidate.sha256
            || existing.md5 != candidate.md5
        {
            return Err(PkgError::Lock(format!(
                "conflicting conda lockfile entries share location {:?} in `{env_name}` ({platform_name})",
                redact_url_or_path_for_error(&binary.location)
            )));
        }
        existing.environments.insert(env_name.to_string());
        existing.platforms.insert(platform_name.to_string());
        return Ok(());
    }

    let mut entry = candidate;
    entry.environments.insert(env_name.to_string());
    entry.platforms.insert(platform_name.to_string());
    conda_map.insert(canonical_location, entry);
    Ok(())
}

fn collect_pypi_dist(
    pypi_map: &mut BTreeMap<String, CollectedPypi>,
    dist: &PypiDistributionData,
    env_name: &str,
    platform_name: &str,
    env_index_origin: Option<&str>,
    offline_pkg_cache: bool,
) -> Result<()> {
    let (url, raw_url) = match dist.location.inner() {
        UrlOrPath::Url(url) => {
            if !matches!(url.scheme(), "https" | "http") {
                return Err(PkgError::Lock(format!(
                    "unsupported PyPI URL scheme {:?} for {:?} in `{}` ({})",
                    url.scheme(),
                    redact_url_for_error(url),
                    sanitize_single_line(env_name),
                    sanitize_single_line(platform_name)
                )));
            }
            (strip_url_for_sbom(url), url.as_str().to_string())
        }
        UrlOrPath::Path(path) => {
            return Err(PkgError::Lock(format!(
                "unsupported local PyPI path {:?} in `{}` ({})",
                path.as_str(),
                sanitize_single_line(env_name),
                sanitize_single_line(platform_name)
            )));
        }
    };

    let canonical_location = url.to_string();
    let index_origin = dist
        .index_url
        .as_ref()
        .map(strip_url_credentials)
        .and_then(|u| index_origin_from_url(&u))
        .or_else(|| env_index_origin.map(ToString::to_string));

    let name = dist.name.as_ref().to_string();
    let version = dist.version.to_string();
    let file_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|seg| !seg.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{name}-{version}"));
    let sha256 = dist
        .hash
        .as_ref()
        .and_then(PackageHashes::sha256)
        .map(|d| encode_hex(d.as_slice()));
    let md5 = dist
        .hash
        .as_ref()
        .and_then(PackageHashes::md5)
        .map(|d| encode_hex(d.as_slice()));

    if let Some(existing) = pypi_map.get_mut(&canonical_location) {
        let offline_raw_url_conflict = offline_pkg_cache
            && existing.raw_url != raw_url
            && !(existing.sha256.is_some() && existing.sha256 == sha256);
        if existing.name != name
            || existing.version != version
            || existing.sha256 != sha256
            || existing.md5 != md5
            || offline_raw_url_conflict
        {
            return Err(PkgError::Lock(format!(
                "conflicting PyPI lockfile entries share location {:?} in `{}` ({})",
                redact_url_for_error(&url),
                sanitize_single_line(env_name),
                sanitize_single_line(platform_name)
            )));
        }
        if existing.index_origin.is_none() {
            existing.index_origin = index_origin;
        }
        existing.environments.insert(env_name.to_string());
        existing.platforms.insert(platform_name.to_string());
        return Ok(());
    }

    let mut environments = BTreeSet::new();
    environments.insert(env_name.to_string());
    let mut platforms = BTreeSet::new();
    platforms.insert(platform_name.to_string());
    pypi_map.insert(
        canonical_location.clone(),
        CollectedPypi {
            canonical_location,
            raw_url,
            url,
            name,
            version,
            file_name,
            index_origin,
            sha256,
            md5,
            environments,
            platforms,
        },
    );
    Ok(())
}

fn redact_url_or_path_for_error(location: &UrlOrPath) -> String {
    match location {
        UrlOrPath::Url(url) => redact_url_for_error(url),
        UrlOrPath::Path(path) => path.as_str().to_string(),
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// One property for each claim of a person about the package.
fn claims_of(attestations: &Attestations, ecosystem: Ecosystem, name: &str) -> Vec<Property> {
    let claims = attestations.of_package(ecosystem, name);
    let properties = claims.map(|claim| {
        // A claim has only strings.
        let claim = serde_json::to_string(claim).expect("a claim serializes to JSON");
        Property::new("inflexa:attestation", &claim)
    });
    properties.collect()
}

fn build_conda_component(
    item: &CollectedConda,
    licenses: Option<Licenses>,
    mut props: Vec<Property>,
) -> Result<BuiltComponent> {
    let purl_str = build_conda_purl(item)?;
    let purl = Purl::from_str(&purl_str).map_err(|()| {
        PkgError::Sbom(format!(
            "failed to construct CycloneDX PURL {purl_str:?} for conda package {}",
            item.name
        ))
    })?;

    let hashes = build_hashes(item.sha256.as_deref(), item.md5.as_deref());
    let external_references = item.distribution_url.as_ref().map(|url| {
        ExternalReferences(vec![ExternalReference::new(
            ExternalReferenceType::Distribution,
            Uri::new(url.as_str()),
        )])
    });

    props.extend([
        Property::new("inflexa:build", &item.build),
        Property::new("inflexa:ecosystem", "conda"),
        Property::new("inflexa:subdir", &item.subdir),
    ]);
    for env in &item.environments {
        props.push(Property::new("inflexa:environment", env));
    }
    for plat in &item.platforms {
        props.push(Property::new("inflexa:platform", plat));
    }
    sort_properties(&mut props);

    let mut component = Component::new(Classification::Library, &item.name, &item.version, None);
    component.purl = Some(purl);
    component.hashes = hashes;
    component.licenses = licenses;
    component.external_references = external_references;
    component.properties = Some(Properties(props));

    let sort_key = (
        0,
        item.name.clone(),
        item.version.clone(),
        purl_str,
        item.canonical_location.clone(),
        item.sha256.clone().unwrap_or_default(),
    );

    Ok(BuiltComponent {
        sort_key,
        base_bom_ref: format!("conda/{}/{}", item.subdir, item.file_name),
        canonical_location: item.canonical_location.clone(),
        component,
    })
}

fn build_pypi_component(
    item: &CollectedPypi,
    licenses: Option<Licenses>,
    mut props: Vec<Property>,
) -> Result<BuiltComponent> {
    let purl_str = build_pypi_purl(&item.name, &item.version)?;
    let purl = Purl::from_str(&purl_str).map_err(|()| {
        PkgError::Sbom(format!(
            "failed to construct CycloneDX PURL {purl_str:?} for PyPI package {}",
            item.name
        ))
    })?;

    let hashes = build_hashes(item.sha256.as_deref(), item.md5.as_deref());
    let external_references = Some(ExternalReferences(vec![ExternalReference::new(
        ExternalReferenceType::Distribution,
        Uri::new(item.url.as_str()),
    )]));

    props.push(Property::new("inflexa:ecosystem", "pypi"));
    for env in &item.environments {
        props.push(Property::new("inflexa:environment", env));
    }
    for plat in &item.platforms {
        props.push(Property::new("inflexa:platform", plat));
    }
    sort_properties(&mut props);

    let mut component = Component::new(Classification::Library, &item.name, &item.version, None);
    component.purl = Some(purl);
    component.hashes = hashes;
    component.licenses = licenses;
    component.external_references = external_references;
    component.properties = Some(Properties(props));

    let sort_key = (
        1,
        item.name.clone(),
        item.version.clone(),
        purl_str,
        item.canonical_location.clone(),
        item.sha256.clone().unwrap_or_default(),
    );

    Ok(BuiltComponent {
        sort_key,
        base_bom_ref: format!("pypi/{}", item.file_name),
        canonical_location: item.canonical_location.clone(),
        component,
    })
}

fn build_conda_purl(item: &CollectedConda) -> Result<String> {
    let mut builder = GenericPurlBuilder::new("conda".to_string(), &item.name)
        .with_version(&item.version)
        .with_qualifier("build", &item.build)
        .map_err(|err| PkgError::Sbom(format!("invalid conda PURL build qualifier: {err}")))?
        .with_qualifier("subdir", &item.subdir)
        .map_err(|err| PkgError::Sbom(format!("invalid conda PURL subdir qualifier: {err}")))?;

    if let Some(channel) = item.channel.as_deref() {
        builder = builder.with_qualifier("channel", channel).map_err(|err| {
            PkgError::Sbom(format!("invalid conda PURL channel qualifier: {err}"))
        })?;
    }

    if let Some(ext) = conda_archive_type(&item.file_name) {
        builder = builder
            .with_qualifier("type", ext)
            .map_err(|err| PkgError::Sbom(format!("invalid conda PURL type qualifier: {err}")))?;
    }

    let built = builder.build().map_err(|err| {
        PkgError::Sbom(format!(
            "failed to build conda PURL for {} {}: {err}",
            item.name, item.version
        ))
    })?;
    Ok(built.to_string())
}

fn build_pypi_purl(name: &str, version: &str) -> Result<String> {
    let built = GenericPurlBuilder::new("pypi".to_string(), name)
        .with_version(version)
        .build()
        .map_err(|err| {
            PkgError::Sbom(format!(
                "failed to build PyPI PURL for {name} {version}: {err}"
            ))
        })?;
    Ok(built.to_string())
}

fn conda_archive_type(file_name: &str) -> Option<&'static str> {
    if file_name.ends_with(".conda") {
        Some("conda")
    } else if file_name.ends_with(".tar.bz2") {
        Some("tar.bz2")
    } else {
        None
    }
}

fn extract_conda_channel_qualifier(
    binary: &CondaBinaryData,
    distribution_url: Option<&Url>,
) -> Option<String> {
    if let Some(channel) = &binary.channel {
        let clean = strip_url_for_sbom(channel.url());
        if !matches!(clean.scheme(), "https" | "http") {
            return None;
        }
        return Some(short_channel_name(&clean));
    }
    let url = distribution_url?;
    let mut segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if segments.len() >= 2 {
        // Drop `<subdir>/<filename>` from `<channel>/<subdir>/<filename>` (handles root-mounted channels).
        segments.truncate(segments.len() - 2);
        let mut base = url.clone();
        if segments.is_empty() {
            base.set_path("/");
        } else {
            base.set_path(&format!("/{}", segments.join("/")));
        }
        base.set_query(None);
        base.set_fragment(None);
        return Some(short_channel_name(&base));
    }
    None
}

fn short_channel_name(channel_url: &Url) -> String {
    if channel_url.host_str() == Some("conda.anaconda.org") {
        let segments: Vec<&str> = channel_url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        if segments.len() == 1 {
            return segments[0].to_string();
        }
    }
    channel_url.as_str().trim_end_matches('/').to_string()
}

fn sort_properties(props: &mut [Property]) {
    props.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| (*a.value).cmp(&*b.value)));
}

fn build_hashes(sha256: Option<&str>, md5: Option<&str>) -> Option<Hashes> {
    let mut out = Vec::new();
    if let Some(hex) = sha256 {
        out.push(Hash {
            alg: HashAlgorithm::SHA_256,
            content: HashValue(hex.to_string()),
        });
    }
    if let Some(hex) = md5 {
        out.push(Hash {
            alg: HashAlgorithm::MD5,
            content: HashValue(hex.to_string()),
        });
    }
    if out.is_empty() {
        None
    } else {
        Some(Hashes(out))
    }
}

fn build_bom(components: Vec<Component>) -> Bom {
    let tool = Component::new(
        Classification::Application,
        "inflexa-pkg",
        env!("CARGO_PKG_VERSION"),
        None,
    );

    Bom {
        version: 1,
        // Omit serialNumber and metadata.timestamp so identical inputs emit identical bytes.
        serial_number: None,
        metadata: Some(Metadata {
            timestamp: None,
            tools: Some(Tools::Object {
                services: None,
                components: Some(Components(vec![tool])),
            }),
            authors: None,
            component: None,
            manufacture: None,
            supplier: None,
            licenses: None,
            properties: None,
            lifecycles: None,
            manufacturer: None,
            distribution_constraints: None,
        }),
        components: Some(Components(components)),
        services: None,
        external_references: None,
        dependencies: None,
        compositions: None,
        properties: None,
        vulnerabilities: None,
        signature: None,
        annotations: None,
        formulation: None,
        declarations: None,
        definitions: None,
        citations: None,
        spec_version: SpecVersion::V1_6,
    }
}
