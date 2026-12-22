//! The render of a `meta.yaml.template` of conda-build. The line selectors and
//! the Jinja template see a closed set of names: a name, a key, or a syntax
//! that is not in it stops the run, because a guess would change a build with
//! no error.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use minijinja::value::Kwargs;
use minijinja::{Environment, UndefinedBehavior, Value};
use rattler_conda_types::{MatchSpec, ParseStrictness};
use regex::Regex;
use serde_json::{Map, Value as Json};
use url::Url;

use super::{is_inside, is_r_package};
use crate::builder::parse_archive_name;
use crate::recipe::r_base_series;
use crate::sysreqs::Mapped;

type Result<T> = std::result::Result<T, String>;

/// The steps of one render. The largest template of the closure takes less
/// than 2000.
const FUEL: u64 = 100_000;

const TARGETS: [&str; 2] = ["linux-64", "linux-aarch64"];

/// The build facts that a template declares, in the syntax of rattler-build.
#[derive(Debug, PartialEq, Eq)]
pub struct Declared {
    /// The packages that are not R packages, by section.
    pub system: Mapped,
    pub rpaths: Vec<String>,
    pub patches: Vec<String>,
    /// Whether `build.sh` and the patches build the R source archive of the
    /// package, whose root is the package directory.
    pub builds_r_archive: bool,
    pub notes: Vec<String>,
}

/// `rpaths`, `script`, and `script_env`, which `facts` reads, and the keys
/// that do not change what the script builds.
const BUILD_KEYS: &[&str] = &[
    "rpaths",
    "script",
    "script_env",
    "number",
    "skip",
    "noarch",
    "run_exports",
    "missing_dso_whitelist",
    "ignore_run_exports_from",
    "ignore_prefix_files",
];
const SOURCE_KEYS: &[&str] = &["url", "fn", "sha256", "md5", "patches"];
const TOP_KEYS: &[&str] = &[
    "package",
    "source",
    "build",
    "requirements",
    "test",
    "about",
    "extra",
];

/// Render `template` of the package `r_name` (lowercase) for each target.
/// `config` is the `conda_build_config.yaml` of the same archive.
pub fn declared(template: &str, config: &str, r_name: &str) -> Result<Declared> {
    let config: Json = if config.is_empty() {
        Json::Null
    } else {
        serde_saphyr::from_str(config).map_err(|err| format!("conda_build_config.yaml: {err}"))?
    };
    let config: BTreeMap<&str, &str> = config
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)))
        .collect();
    let [first, second] = TARGETS.map(|target| {
        let (mut declared, script_env) = facts(&render(template, &config, target)?, r_name)?;
        if script_env {
            declared.notes.push(format!(
                "the published recipe sets build.script_env for {target}, which is left out"
            ));
        }
        Ok::<_, String>(declared)
    });
    let (mut first, second) = (first?, second?);
    let notes = [std::mem::take(&mut first.notes), second.notes.clone()].concat();
    let second = Declared {
        notes: Vec::new(),
        ..second
    };
    if first != second {
        return Err(format!(
            "the published recipe differs between {} and {}: {first:?} and {second:?}",
            TARGETS[0], TARGETS[1]
        ));
    }
    Ok(Declared { notes, ..first })
}

/// The selector of a line, as conda-build reads it: `# [win]` at the end.
static SELECTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)\s*(?:#.*\[([^\[\]]+)\][^()]*|\[([^\[\]]+)\])$")
        .expect("the selector pattern compiles")
});

fn environment<'a>() -> Environment<'a> {
    let mut env = Environment::empty();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_fuel(Some(FUEL));
    env.add_filter("replace", minijinja::filters::replace);
    env.add_filter("lower", minijinja::filters::lower);
    env.add_function("compiler", |language: String| {
        format!("${{{{ compiler('{language}') }}}}")
    });
    env.add_function("stdlib", |language: String| {
        format!("${{{{ stdlib('{language}') }}}}")
    });
    env.add_function("pin_subpackage", |name: String, _: Kwargs| name);
    env.add_function("pin_compatible", |name: String, args: Kwargs| {
        let mut pin = format!("${{{{ pin_compatible('{name}'");
        if let Some(bound) = args.get::<Option<String>>("max_pin")? {
            pin.push_str(&format!(", upper_bound='{bound}'"));
        }
        if let Some(exact) = args.get::<Option<bool>>("exact")? {
            pin.push_str(&format!(", exact={exact}"));
        }
        args.assert_all_used()?;
        Ok::<_, minijinja::Error>(pin + ") }}")
    });
    env
}

const FUNCTIONS: [&str; 4] = ["compiler", "stdlib", "pin_subpackage", "pin_compatible"];

/// The only expressions of rattler-build that a requirement can hold: each
/// other `${{` of the published text would run in the render of our recipe.
static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\$\{\{ (compiler|stdlib|pin_compatible)\('([A-Za-z0-9._-]+)'(?:, upper_bound='x(?:\.x)*')?(?:, exact=(?:true|false))?\) \}\}$",
    )
    .expect("the pattern of a call compiles")
});

fn variables(config: &BTreeMap<&str, &str>, target: &str) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Value> = config
        .iter()
        .map(|(name, value)| (name.to_string(), Value::from(*value)))
        .collect();
    for (name, value) in [
        ("linux", true),
        ("unix", true),
        ("aarch64", target == "linux-aarch64"),
        ("win", false),
        ("win32", false),
        ("osx", false),
        ("arm64", false),
        ("ppc64le", false),
    ] {
        out.insert(name.to_string(), Value::from(value));
    }
    for name in ["target_platform", "build_platform"] {
        out.insert(name.to_string(), Value::from(target));
    }
    // The archive can be a build for another R.
    out.insert("r_base".to_string(), Value::from(r_base_series()));
    out.insert(
        "environ".to_string(),
        Value::from_object(BTreeMap::from([("PREFIX", "$PREFIX")])),
    );
    out
}

fn render(template: &str, config: &BTreeMap<&str, &str>, target: &str) -> Result<Json> {
    let env = environment();
    let variables = variables(config, target);
    let refuse_unknown = |names: std::collections::HashSet<String>| {
        let unknown: BTreeSet<&String> = names
            .iter()
            .filter(|name| !variables.contains_key(*name) && !FUNCTIONS.contains(&name.as_str()))
            .collect();
        if unknown.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "the published recipe uses unknown names: {unknown:?}"
            ))
        }
    };
    let mut text = String::new();
    for line in template.lines().map(str::trim_end) {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let kept = match SELECTOR.captures(line) {
            None => line,
            Some(captures) => {
                let selector = captures.get(2).or(captures.get(3));
                let selector = selector.map_or("", |selector| selector.as_str());
                let failed = |err| format!("selector [{selector}]: {err:#}");
                let expression = env.compile_expression(selector).map_err(failed)?;
                refuse_unknown(expression.undeclared_variables(false))?;
                if !expression.eval(&variables).map_err(failed)?.is_true() {
                    continue;
                }
                captures.get(1).map_or("", |line| line.as_str())
            }
        };
        text.push_str(kept);
        text.push('\n');
    }
    let failed = |err: minijinja::Error| format!("meta.yaml.template: {err:#}");
    let template = env.template_from_str(&text).map_err(failed)?;
    refuse_unknown(template.undeclared_variables(false))?;
    let rendered = template.render(&variables).map_err(failed)?;
    serde_saphyr::from_str(&rendered).map_err(|err| format!("meta.yaml.template: {err}"))
}

/// The map at `key`, or an empty one, whose keys are all in `known`.
fn section<'a>(doc: &'a Json, key: &str, known: &[&str]) -> Result<Option<&'a Map<String, Json>>> {
    let map = match doc.get(key) {
        None | Some(Json::Null) => return Ok(None),
        Some(Json::Object(map)) => map,
        Some(Json::Bool(_) | Json::Number(_) | Json::String(_) | Json::Array(_)) => {
            return Err(format!("{key} is not a map"));
        }
    };
    refuse_unknown_keys(map, &format!("{key}."), known)?;
    Ok(Some(map))
}

fn refuse_unknown_keys(map: &Map<String, Json>, label: &str, known: &[&str]) -> Result<()> {
    match map.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(format!("unknown key {label}{key}")),
        None => Ok(()),
    }
}

/// A string or a list of strings. A selector can leave an empty item.
fn strings(map: Option<&Map<String, Json>>, key: &str) -> Result<Vec<String>> {
    let items = match map.and_then(|map| map.get(key)) {
        None | Some(Json::Null) => return Ok(Vec::new()),
        Some(Json::Array(items)) => items.as_slice(),
        Some(item) => std::slice::from_ref(item),
    };
    items
        .iter()
        .filter(|item| !item.is_null())
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{key} has {item}, which is not a string"))
        })
        .collect()
}

/// The paths at `key`. Each one is relative, stays inside of its root, and
/// holds no character that rattler-build reads as an expression.
fn paths(map: Option<&Map<String, Json>>, key: &str) -> Result<Vec<String>> {
    let paths = strings(map, key)?;
    match paths.iter().find(|path| {
        !is_inside(Path::new(path))
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+/".contains(&b))
    }) {
        Some(path) => Err(format!("{key} has {path:?}, which is not a plain path")),
        None => Ok(paths),
    }
}

/// Whether `url` is `src/contrib/<Package>_<R version>.tar.gz` of the package.
fn is_r_archive(url: &str, r_name: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        url.path().contains("/src/contrib/")
            && url
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .and_then(parse_archive_name)
                .is_some_and(|(name, _)| name.eq_ignore_ascii_case(r_name))
    })
}

/// The facts of a rendered recipe, and whether it sets `build.script_env`.
fn facts(doc: &Json, r_name: &str) -> Result<(Declared, bool)> {
    let top = doc.as_object().ok_or("the recipe is not a map")?;
    refuse_unknown_keys(top, "", TOP_KEYS)?;
    let source = section(doc, "source", SOURCE_KEYS)?;
    let build = section(doc, "build", BUILD_KEYS)?;
    let requirements = section(doc, "requirements", &["build", "host", "run"])?;
    let system = |key| -> Result<Vec<String>> {
        strings(requirements, key)?
            .iter()
            .filter_map(|text| requirement(text).transpose())
            .collect()
    };
    let mut rpaths = paths(build, "rpaths")?;
    let mut seen = BTreeSet::new();
    rpaths.retain(|rpath| seen.insert(rpath.clone()));
    if rpaths.is_empty() {
        return Err("the published recipe has no build.rpaths".to_string());
    }
    // conda-build runs `build.script` in place of `build.sh`.
    let has_script = build.is_some_and(|build| build.contains_key("script"));
    let builds_r_archive = !has_script
        && strings(source, "url")?
            .iter()
            .any(|url| is_r_archive(url, r_name));
    let declared = Declared {
        system: Mapped {
            build: system("build")?,
            host: system("host")?,
            run: system("run")?,
            unmapped: Vec::new(),
        },
        rpaths,
        patches: paths(source, "patches")?,
        builds_r_archive,
        notes: Vec::new(),
    };
    let script_env = build.is_some_and(|build| build.contains_key("script_env"));
    Ok((declared, script_env))
}

/// A requirement in the syntax of rattler-build, with one space between the
/// name and the constraint. `None` for an R package, which `DESCRIPTION`
/// decides, and for `stdlib`, which needs the variants of conda-forge.
fn requirement(text: &str) -> Result<Option<String>> {
    let text = text.trim();
    if let Some(call) = CALL.captures(text) {
        let left_out = &call[1] == "stdlib" || is_r_package(&call[2]);
        return Ok((!left_out).then(|| text.to_string()));
    }
    let end = text
        .find(|c: char| c.is_whitespace() || "<>=!~".contains(c))
        .unwrap_or(text.len());
    let (name, constraint) = text.split_at(end);
    // An R version, such as `1.5-0`, is not a conda version, thus the name
    // decides before the spec parses.
    if is_r_package(name) {
        return Ok(None);
    }
    let words: Vec<&str> = constraint.split_whitespace().collect();
    let spec = match words[..] {
        [] => name.to_string(),
        // conda-build reads a bare version as a prefix, and rattler-build as
        // the exact version.
        [version]
            if version.starts_with(|c: char| c.is_ascii_digit())
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b)) =>
        {
            format!("{name} {version}.*")
        }
        _ => format!("{name} {}", words.join(" ")),
    };
    let refuse = |detail: String| {
        format!("the requirement {text:?} is not a name with a version and a build{detail}")
    };
    if !spec
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ._-+*<>=!~,|".contains(&b))
    {
        return Err(refuse(String::new()));
    }
    MatchSpec::from_str(&spec, ParseStrictness::Strict)
        .map_err(|err| refuse(format!(": {err}")))?;
    Ok(Some(spec))
}
