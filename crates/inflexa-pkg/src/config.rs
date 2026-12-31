use std::path::Path;
use std::str::FromStr;

use rattler_conda_types::{Channel, ChannelConfig as RattlerChannelConfig, Subdir};
use serde::Deserialize;
use url::Url;

use crate::error::{PkgError, Result, read_file_bounded};

pub const MAX_CONFIG_BYTES: usize = 256 * 1024;

pub const DEFAULT_CONDA_FORGE_CHANNEL: &str = "https://conda.anaconda.org/conda-forge";
pub const DEFAULT_BIOCONDA_CHANNEL: &str = "https://conda.anaconda.org/bioconda";
pub const INFLEXA_CHANNEL: &str = "https://packages.inflexa.dev";
pub const DEFAULT_PYPI_INDEX: &str = "https://pypi.org/simple";

#[derive(Debug, Clone)]
pub struct ChannelConfig {
    pub default: DefaultChannels,
    pub tools: ToolsChannels,
}

#[derive(Debug, Clone)]
pub struct DefaultChannels {
    pub conda_channels: Vec<Channel>,
    pub r2_channel: Option<Channel>,
    pub pypi_indexes: Vec<Url>,
}

#[derive(Debug, Clone)]
pub struct ToolsChannels {
    pub conda_channels: Vec<Channel>,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        let raw = RawChannelConfig::default();
        // Built-in defaults are static HTTPS channel constants with `bioconda` only in `tools`.
        Self::from_raw(raw).expect("built-in default channel configuration must be valid")
    }
}

impl ChannelConfig {
    pub fn from_file(path: &Path) -> Result<Self> {
        let content = read_file_bounded(path, MAX_CONFIG_BYTES)?;
        Self::from_toml_str(&content)
    }

    pub fn from_toml_str(content: &str) -> Result<Self> {
        let raw: RawChannelConfig =
            toml::from_str(content).map_err(|err| toml_error(content, &err))?;
        Self::from_raw(raw)
    }

    /// The default channels with the public channel of Inflexa, which has the R packages of the
    /// catalog.
    pub(crate) fn with_inflexa_channel() -> Result<Self> {
        let mut raw = RawChannelConfig::default();
        raw.default.r2_channel = Some(INFLEXA_CHANNEL.to_string());
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawChannelConfig) -> Result<Self> {
        let rattler_cfg = RattlerChannelConfig::default_with_root_dir(
            std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf()),
        );

        if raw.default.conda_channels.is_empty() {
            return Err(PkgError::Config(
                "`[default].conda_channels` must not be empty".to_string(),
            ));
        }

        let mut default_conda = Vec::with_capacity(raw.default.conda_channels.len());
        for (index, entry) in raw.default.conda_channels.iter().enumerate() {
            let field = format!("default.conda_channels[{index}]");
            let channel = parse_conda_channel(entry, &rattler_cfg, &field)?;
            if is_bioconda_channel(&channel, entry) {
                return Err(PkgError::Config(format!(
                    "the `bioconda` channel at `{field}` is forbidden in `[default]`; attach `bioconda` only to `[tools]`"
                )));
            }
            default_conda.push(channel);
        }

        let r2_channel = match raw.default.r2_channel.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(entry) => {
                let channel = parse_conda_channel(entry, &rattler_cfg, "default.r2_channel")?;
                if is_bioconda_channel(&channel, entry) {
                    return Err(PkgError::Config(
                        "the `bioconda` channel is forbidden in `[default].r2_channel`".to_string(),
                    ));
                }
                Some(channel)
            }
        };

        if raw.default.pypi_indexes.is_empty() {
            return Err(PkgError::Config(
                "`[default].pypi_indexes` must not be empty".to_string(),
            ));
        }

        let mut pypi_indexes = Vec::with_capacity(raw.default.pypi_indexes.len());
        for (index, entry) in raw.default.pypi_indexes.iter().enumerate() {
            let url = parse_pypi_index_url(entry, &format!("default.pypi_indexes[{index}]"))?;
            pypi_indexes.push(url);
        }

        if raw.tools.conda_channels.is_empty() {
            return Err(PkgError::Config(
                "`[tools].conda_channels` must not be empty".to_string(),
            ));
        }

        let mut tools_conda = Vec::with_capacity(raw.tools.conda_channels.len());
        for (index, entry) in raw.tools.conda_channels.iter().enumerate() {
            let field = format!("tools.conda_channels[{index}]");
            let channel = parse_conda_channel(entry, &rattler_cfg, &field)?;
            tools_conda.push(channel);
        }

        Ok(Self {
            default: DefaultChannels {
                conda_channels: default_conda,
                r2_channel,
                pypi_indexes,
            },
            tools: ToolsChannels {
                conda_channels: tools_conda,
            },
        })
    }
}

pub fn is_supported_platform(subdir: Subdir) -> bool {
    matches!(
        subdir,
        Subdir::Linux64 | Subdir::LinuxAarch64 | Subdir::Osx64 | Subdir::OsxArm64
    )
}

pub fn parse_supported_platform(raw: &str) -> std::result::Result<Subdir, String> {
    let trimmed = raw.trim();
    let subdir = Subdir::from_str(trimmed).map_err(|err| format!("{raw:?}: {err}"))?;
    if !is_supported_platform(subdir) {
        return Err(format!(
            "{raw:?} is unsupported; supported platforms are linux-64, linux-aarch64, osx-64, osx-arm64"
        ));
    }
    Ok(subdir)
}

pub(crate) const R_BASE: &str = "r-base";

/// Whether the package `name` is R or a part of it, and not an R package that a tool selects.
pub(crate) fn is_r_itself(name: &str) -> bool {
    matches!(name, R_BASE | "r" | "r-recommended" | "_r-mutex")
}

pub fn is_forbidden_tools_r_package(name: &str) -> bool {
    name == "r"
        || name.starts_with("r-")
        || name.starts_with("_r-")
        || name.starts_with("bioconductor-")
}

fn parse_conda_channel(
    raw: &str,
    rattler_cfg: &RattlerChannelConfig,
    field: &str,
) -> Result<Channel> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PkgError::Config(format!(
            "`{field}` contains an empty channel entry"
        )));
    }
    // The text of `ParseChannelError` quotes the entry, which can hold credentials.
    let channel = Channel::from_str(trimmed, rattler_cfg).map_err(|_| {
        PkgError::Config(format!(
            "invalid channel at `{field}`: not a channel name, a path, or a URL"
        ))
    })?;
    if !matches!(channel.base_url.url().scheme(), "https" | "http" | "file") {
        return Err(PkgError::Config(format!(
            "unsupported channel URL scheme at `{field}`: use https, http, or file"
        )));
    }
    Ok(channel)
}

fn parse_pypi_index_url(raw: &str, field: &str) -> Result<Url> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed)
        .map_err(|err| PkgError::Config(format!("invalid URL at `{field}`: {err}")))?;
    // The scheme of an entry without `://` (`user:password@host`) is the user name.
    if !matches!(url.scheme(), "https" | "http" | "file") {
        return Err(PkgError::Config(format!(
            "unsupported URL scheme at `{field}`: use https, http, or file"
        )));
    }
    Ok(url)
}

/// The position of a TOML error. The message of the parser can quote a value of the file, and
/// a value can hold credentials.
fn toml_error(content: &str, err: &toml::de::Error) -> PkgError {
    let Some(span) = err.span() else {
        return PkgError::Config("invalid TOML".to_string());
    };
    let before = &content[..content.floor_char_boundary(span.start)];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |text| text.chars().count())
        + 1;
    PkgError::Config(format!("invalid TOML at line {line}, column {column}"))
}

impl ToolsChannels {
    pub(crate) fn bioconda(&self) -> Option<&Channel> {
        let mut channels = self.conda_channels.iter();
        channels.find(|channel| is_bioconda_channel(channel, ""))
    }
}

fn is_bioconda_channel(channel: &Channel, raw: &str) -> bool {
    if raw.trim().eq_ignore_ascii_case("bioconda") {
        return true;
    }
    if let Some(name) = channel.name.as_deref()
        && name.eq_ignore_ascii_case("bioconda")
    {
        return true;
    }
    channel
        .base_url
        .url()
        .path_segments()
        .is_some_and(|mut segs| segs.any(|seg| seg.eq_ignore_ascii_case("bioconda")))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChannelConfig {
    #[serde(default)]
    default: RawDefaultChannels,
    #[serde(default)]
    tools: RawToolsChannels,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefaultChannels {
    #[serde(default = "default_conda_channels")]
    conda_channels: Vec<String>,
    #[serde(default)]
    r2_channel: Option<String>,
    #[serde(default = "default_pypi_indexes")]
    pypi_indexes: Vec<String>,
}

impl Default for RawDefaultChannels {
    fn default() -> Self {
        Self {
            conda_channels: default_conda_channels(),
            r2_channel: None,
            pypi_indexes: default_pypi_indexes(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToolsChannels {
    #[serde(default = "default_tools_channels")]
    conda_channels: Vec<String>,
}

impl Default for RawToolsChannels {
    fn default() -> Self {
        Self {
            conda_channels: default_tools_channels(),
        }
    }
}

fn default_conda_channels() -> Vec<String> {
    vec![DEFAULT_CONDA_FORGE_CHANNEL.to_string()]
}

fn default_pypi_indexes() -> Vec<String> {
    vec![DEFAULT_PYPI_INDEX.to_string()]
}

fn default_tools_channels() -> Vec<String> {
    vec![
        DEFAULT_CONDA_FORGE_CHANNEL.to_string(),
        DEFAULT_BIOCONDA_CHANNEL.to_string(),
    ]
}
