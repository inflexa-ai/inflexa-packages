use std::borrow::Cow;
use std::path::Path;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Serialize, Serializer};

use crate::error::{EXIT_NETWORK, EXIT_NOT_IMPLEMENTED, EXIT_USAGE, PkgError, redact_url_userinfo};

pub const SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutput {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

pub trait Report {
    fn format_report(&self) -> String;

    /// Each one is a line on stderr, with and without `--json`.
    fn warnings(&self) -> Vec<&str> {
        Vec::new()
    }
}

/// Serializes a path as the text of `Path::display`, as the text reports print it, so that a
/// path that is not UTF-8 cannot fail the JSON result.
pub fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.display().to_string())
}

/// The name that serde gives a unit variant, so that the JSON and the text report share one
/// owner of each name.
pub fn variant_name<T: Serialize>(value: &T) -> String {
    // Each caller passes a unit variant of an enum without a tag, which serializes as a string.
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        other => panic!("a unit variant serializes as a JSON string, got {other:?}"),
    }
}

/// Serializes the text of a child process or a solver with the URL credentials redacted, as
/// the text report prints it.
pub fn serialize_redacted<S: Serializer>(text: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&redact_url_userinfo(text))
}

#[derive(Debug, Clone, Copy)]
pub struct SchemaVersion;

impl Serialize for SchemaVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(SCHEMA_VERSION)
    }
}

impl JsonSchema for SchemaVersion {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "SchemaVersion".into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "integer", "const": SCHEMA_VERSION })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[schemars(rename = "{T}", extend("unevaluatedProperties" = false))]
pub struct Versioned<T> {
    pub schema: SchemaVersion,
    #[serde(flatten)]
    pub result: T,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorClass {
    Usage,
    Io,
    Network,
    /// `install activate` found another active generation than `plan` did.
    ProjectChanged,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ErrorReport {
    pub class: ErrorClass,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl From<&PkgError> for ErrorReport {
    fn from(err: &PkgError) -> Self {
        let class = match (err, err.code()) {
            (PkgError::ProjectChanged, _) => ErrorClass::ProjectChanged,
            (_, EXIT_USAGE | EXIT_NOT_IMPLEMENTED) => ErrorClass::Usage,
            (_, EXIT_NETWORK) => ErrorClass::Network,
            _ => ErrorClass::Io,
        };
        Self {
            class,
            message: err.to_string(),
            target: err.target(),
        }
    }
}

/// The result of a run that ended before a subcommand ran (a `clap` usage error).
#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
enum ErrorOnly {
    Error { error: ErrorReport },
}

pub fn render_json<T: Serialize>(result: T) -> String {
    let doc = Versioned {
        schema: SchemaVersion,
        result,
    };
    // The result types hold only strings, integers, lists, and string-keyed maps, which
    // `serde_json` always serializes.
    let mut out = serde_json::to_string(&doc).expect("a result serializes to JSON");
    out.push('\n');
    out
}

pub fn render_schema<T: JsonSchema>() -> String {
    let schema = schemars::schema_for!(Versioned<T>);
    // A `Schema` is a `serde_json::Value`, which always serializes.
    let mut out = serde_json::to_string_pretty(&schema).expect("a schema serializes to JSON");
    out.push('\n');
    out
}

pub fn error_json(err: &PkgError) -> String {
    render_json(ErrorOnly::Error {
        error: ErrorReport::from(err),
    })
}

/// Maps the run of a subcommand to its streams and exit code.
///
/// The exit code always comes from `PkgError::code`, with or without `--json`.
pub fn emit<S: Report, T: Serialize>(
    json: bool,
    run: Result<S, PkgError>,
    to_result: impl FnOnce(Result<S, PkgError>) -> T,
) -> CliOutput {
    let (report, messages, code) = match &run {
        Ok(summary) => {
            let warnings = summary.warnings();
            let lines = warnings.iter().map(|text| format!("warning: {text}\n"));
            (summary.format_report(), lines.collect(), 0)
        }
        Err(err) => (String::new(), format!("{err}\n"), err.code()),
    };
    if !json {
        return CliOutput {
            stdout: report,
            stderr: messages,
            code,
        };
    }
    CliOutput {
        stdout: render_json(to_result(run)),
        stderr: report + &messages,
        code,
    }
}
