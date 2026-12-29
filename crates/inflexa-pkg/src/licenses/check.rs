//! If the license of a package is clear. What the check does not know is not clear, and a person decides.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use rattler_digest::{Sha256, compute_bytes_digest};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use spdx::detection::{LicenseType, Store, TextData};
use spdx::{AdditionItem, Expression, LicenseItem, LicenseReq, ParseMode};

use super::{Package, is_open, is_reviewed};
use crate::extract::sha256_hex;
use crate::sbom::license::{PypiLicenseMetadata, is_license_text, is_placeholder_license};
use crate::solve::nullable;

/// The most bytes of all license files of one package.
pub(crate) const MAX_LICENSE_BYTES: usize = 4 * 1024 * 1024;
const MIN_SCORE: f32 = 0.9;
/// The names of these parts are in the digest of a text with more than one part.
const STATED: &str = "License";
const METADATA_TEXT: &str = "License text";
const TOO_LARGE: &str = "License files";

static STORE: LazyLock<Store> =
    LazyLock::new(|| Store::load_inline().expect("the store is in the program"));

/// The words of a limit. An open license can have them, thus only more of them than in its text count.
static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)commerc\w*|academ\w*|research|educat\w*|personal|evaluat\w*|proprietary|confidential|profit|internal|only|must|not|without|prohibit\w*|forbid\w*|restrict\w*|agreement|fee|pay\w*|(?:^|\P{L})cc\P{L}*by\P{L}*(?:sa\P{L}*)?n[cd]|(?:^|\P{L})nc(?:\P{L}|$)|(?:^|[^\p{L}\p{N}])nd(?:\P{L}|$)",
    )
    .expect("a test uses the expression")
});

/// The words of a limit in the text of each open license. The texts of `spdx` would add 4 MB to the program,
/// thus only a test reads them, and compares this file with them.
static LIMITS_OF_OPEN: LazyLock<HashMap<&str, BTreeMap<&str, usize>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("license-limits.json")).expect("a test reads the file")
});

static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"cc[\s_-]*by|common\s+public|european\s+union\s+public|modified\s+bsd|cc0|x11|0bsd|\p{L}+|[0-9]+(?:\.[0-9]+)*")
        .expect("a test uses the expression")
});

/// `only` after a version is a part of the name, as in `GPL-3.0-only`. Elsewhere it is a word of a limit.
static ONLY_OF_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([0-9])-only\b").expect("a test uses the expression"));

static R_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\+)\s*file\s+([^\s+|]+)\s*").expect("a test uses the expression")
});

static FILE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|/)(licen[sc]e|copying|copyright|notice|unlicense|eula)[^/]*$")
        .expect("a test uses the expression")
});

/// If the name of a file is the one of a license file.
pub(crate) fn has_license_name(path: &str) -> bool {
    FILE_NAME.is_match(path)
}

/// The default of the Python build tools puts these files beside the license files.
pub(crate) fn is_list_of_authors(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.to_lowercase().starts_with("authors")
}

/// R defines the file of these licenses as the year and the holder of the copyright.
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(MIT|BSD[ _-][23][ _-]clause)( license)?$")
        .expect("a test uses the expression")
});

/// The names of the open licenses in a text that is no SPDX expression.
const FAMILIES: &str = include_str!("license-names.txt");

/// The other words that such a text can have.
const FILLERS: &str = include_str!("license-words.txt");

#[derive(Debug, Clone, PartialEq, Eq)]
enum Class {
    Open,
    Unknown,
    /// With what limits the use.
    Limited(String),
}

/// A license file of a package. The digest of more than one text has its name, thus the name must not
/// have the version of the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseFile {
    pub name: String,
    pub text: String,
}

/// The license of an R package before its build, in the report of `inflexa-r-recipes generate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RLicense {
    /// The `License` field of its `DESCRIPTION`.
    pub stated: String,
    /// Empty when the field alone is clear.
    pub files: Vec<LicenseFile>,
}

/// Each `X` of `file X` in the `License` field of an R package.
pub fn files_in_field(field: &str) -> Vec<&str> {
    let alternatives = field.split('|');
    let files = alternatives.flat_map(|text| R_FILE.captures_iter(text.trim()));
    files
        .filter_map(|file| Some(file.get(1)?.as_str()))
        .collect()
}

/// What a package says about its license, without its license files.
#[derive(Debug, Clone)]
pub struct Stated {
    license: Option<String>,
    class: Class,
    /// It names a license that is not open, and not only a file.
    names_other: bool,
    /// The license text in the metadata of a wheel.
    text: Option<LicenseFile>,
    /// The license is open, and the wheel has a license text or a field that the check does not know.
    has_more: bool,
}

impl Stated {
    /// The field of a conda record or of a `DESCRIPTION`.
    pub fn of_field(package: &str, field: Option<&str>) -> Self {
        let field = field.map(str::trim);
        let field = field.filter(|field| !is_placeholder_license(field));
        let mut class = None;
        let mut names_other = false;
        // An SPDX expression has no `|`.
        let alternatives = field.into_iter().flat_map(|field| field.split('|'));
        for text in alternatives.map(str::trim).filter(|text| !text.is_empty()) {
            let license = R_FILE.replace_all(text, "");
            let license = license.trim();
            let has_file = R_FILE.is_match(text);
            let of_name = class_of_field(package, license);
            names_other |= !license.is_empty()
                && of_name != Class::Open
                && !names_only_references(package, license);
            let of_alternative = match of_name {
                Class::Open if has_file && !TEMPLATE.is_match(license) => Class::Unknown,
                of_name @ (Class::Open | Class::Unknown | Class::Limited(_)) => of_name,
            };
            class = match (class, of_alternative) {
                (Some(Class::Open), _) | (_, Class::Open) => Some(Class::Open),
                (Some(Class::Unknown), _) | (_, Class::Unknown) => Some(Class::Unknown),
                (first, limited) => first.or(Some(limited)),
            };
        }
        Self {
            license: field.map(str::to_string),
            class: class.unwrap_or(Class::Unknown),
            names_other,
            text: None,
            has_more: false,
        }
    }

    /// A limit in one field wins, and then a text that the check does not know. Else `License-Expression`
    /// decides alone. Without it, `License` or an open classifier is sufficient.
    pub(crate) fn of_wheel(package: &str, metadata: &PypiLicenseMetadata) -> Self {
        fn given(field: &Option<String>) -> Option<&str> {
            let field = field.as_deref().map(str::trim);
            field.filter(|field| !is_placeholder_license(field))
        }
        let expression = given(&metadata.license_expression);
        let license = given(&metadata.license);
        let is_text =
            |field: &&str| is_license_text(field) && class_of_field(package, field) != Class::Open;
        let text = license.filter(is_text);
        let field = license.filter(|_| text.is_none());
        let classifiers = metadata.classifiers.iter();
        let classifiers: Vec<&str> = classifiers
            .filter_map(|classifier| classifier.trim().strip_prefix("License :: "))
            .filter(|name| !matches!(*name, "OSI Approved" | "DFSG approved"))
            .collect();

        let of_expression = expression.map(|text| class_of_field(package, text));
        let of_field = field.map(|text| class_of_field(package, text));
        let of_text = text.map(class_of_text);
        let of_classifiers = classifiers.iter().map(|name| class_of_classifier(name));
        let is_open = match &of_expression {
            Some(of) => *of == Class::Open,
            None => {
                of_field == Some(Class::Open) || of_classifiers.clone().any(|of| of == Class::Open)
            }
        };
        let all = of_expression
            .iter()
            .chain(&of_field)
            .chain(&of_text)
            .cloned();
        let all: Vec<Class> = all.chain(of_classifiers).collect();
        let limit = all.iter().find(|of| matches!(of, Class::Limited(_)));
        let class = match limit {
            Some(limit) => limit.clone(),
            None if is_open && of_text != Some(Class::Unknown) => Class::Open,
            None => Class::Unknown,
        };
        let names = expression.into_iter().chain(field).chain(classifiers);
        let names: Vec<&str> = names.collect();
        Self {
            license: (!names.is_empty()).then(|| names.join("; ")),
            names_other: class != Class::Open && !names.is_empty(),
            text: text.map(|text| LicenseFile {
                name: METADATA_TEXT.to_string(),
                text: text.to_string(),
            }),
            has_more: class == Class::Open && (text.is_some() || all.contains(&Class::Unknown)),
            class,
        }
    }

    /// Clear without a license file.
    pub fn is_open(&self) -> bool {
        self.class == Class::Open
    }
}

fn class_of_classifier(name: &str) -> Class {
    let lower = name.to_lowercase();
    if name.starts_with("OSI Approved :: ") {
        Class::Open
    } else if name == "Other/Proprietary License" {
        // PyPI has no other classifier for a license that it does not know.
        Class::Unknown
    } else if LIMIT.is_match(name) || ["home use", "aladdin"].iter().any(|of| lower.contains(of)) {
        Class::Limited(format!("the package states `{name}`"))
    } else if ["public domain", "cc0", "cecill"]
        .iter()
        .any(|open| lower.contains(open))
    {
        Class::Open
    } else {
        Class::Unknown
    }
}

fn parse(text: &str) -> Option<Expression> {
    const MODE: ParseMode = ParseMode {
        allow_slash_as_or_operator: false,
        allow_imprecise_license_names: false,
        allow_postfix_plus_on_gpl: true,
        allow_deprecated: true,
        allow_unknown: true,
    };
    Expression::parse_mode(text, MODE).ok()
}

/// The class of an SPDX expression or of the name of a license.
fn class_of_field(package: &str, text: &str) -> Class {
    let Some(expression) = parse(text) else {
        return class_of_words(text);
    };
    if expression.evaluate(|of| class_of_term(package, of) == Class::Open) {
        return Class::Open;
    }
    let terms = expression.requirements();
    let mut limits = terms
        .map(|of| class_of_term(package, &of.req))
        .filter(|of| matches!(of, Class::Limited(_)));
    limits.next().unwrap_or(Class::Unknown)
}

/// If each term of the expression that is not open is only a `LicenseRef-` with no limit. It says where the
/// text is, as `file LICENSE` of R does, thus one package has the same text to attest from the two.
fn names_only_references(package: &str, text: &str) -> bool {
    // The crate `spdx` gives the same item for a plain name.
    let is_reference =
        |of: &LicenseReq| of.addition.is_none() && text.contains(&of.license.to_string());
    parse(text).is_some_and(|expression| {
        let mut terms = expression.requirements();
        terms.all(|of| match class_of_term(package, &of.req) {
            Class::Open => true,
            Class::Unknown => is_reference(&of.req),
            Class::Limited(_) => false,
        })
    })
}

/// If the reference has the name of its package. The generator of the R recipes writes it for each license
/// file, thus `LicenseRef-Unlimited` of a package `Unlimited` is not the name of a license.
fn is_own_reference(package: &str, reference: &str) -> bool {
    let prefixes = ["bioconductor-", "r-"];
    let mut names = prefixes.iter().filter_map(|of| package.strip_prefix(of));
    reference.eq_ignore_ascii_case(package) || names.any(|of| of.eq_ignore_ascii_case(reference))
}

fn class_of_term(package: &str, term: &LicenseReq) -> Class {
    let of_license = match &term.license {
        LicenseItem::Spdx { id, .. } if is_open(id.name) => Class::Open,
        LicenseItem::Spdx { id, .. } => Class::Limited(format!(
            "`{}` is not in the list of the open licenses",
            id.name
        )),
        LicenseItem::Other(_) => {
            let name = term.license.to_string();
            let name = name.trim_start_matches("LicenseRef-");
            let words = name.trim_start_matches("Callaway-");
            match class_of_words(words.trim_start_matches("scancode-")) {
                Class::Open if is_own_reference(package, name) => Class::Unknown,
                of_name @ (Class::Open | Class::Unknown | Class::Limited(_)) => of_name,
            }
        }
    };
    let addition = match &term.addition {
        None => return of_license,
        // Of all exceptions of SPDX, only this one has a limit: no competitive or comparative use.
        Some(AdditionItem::Spdx(id)) if id.name == "freertos-exception-2.0" => {
            return Class::Limited(format!("`{}` limits the use", id.name));
        }
        Some(AdditionItem::Spdx(_)) => return of_license,
        Some(AdditionItem::Other(addition)) => addition.to_string(),
    };
    // The name of Fedora for the exceptions of the GNU runtime libraries, which only add permissions.
    let is_of_fedora =
        addition == "AdditionRef-exceptions" && term.license.to_string().contains("GPL");
    match (of_license, limit_in(&addition)) {
        (limited @ Class::Limited(_), _) | (_, Some(limited)) => limited,
        (of_license, None) if is_of_fedora => of_license,
        (Class::Open | Class::Unknown, None) => Class::Unknown,
    }
}

/// The first word of a limit in what the package states.
fn limit_in(text: &str) -> Option<Class> {
    let word = LIMIT.find(text)?.as_str();
    let word = word.trim_matches(|of: char| !of.is_alphanumeric());
    Some(Class::Limited(format!("the package states \"{word}\"")))
}

/// Open when each word is a part of the name of an open license.
fn class_of_words(text: &str) -> Class {
    let lower = text.to_lowercase();
    let lower = ONLY_OF_VERSION.replace_all(&lower, "$1");
    let mut is_named = false;
    let mut is_known = true;
    for word in WORD.find_iter(&lower) {
        let word = word.as_str().replace(['-', '_'], " ");
        let word = word.split_whitespace().collect::<Vec<_>>().join(" ");
        let is_in = |list: &str| list.lines().any(|of| of == word);
        let is_family = is_in(FAMILIES);
        is_named |= is_family;
        is_known &=
            is_family || is_in(FILLERS) || word.starts_with(|first: char| first.is_ascii_digit());
    }
    if is_named && is_known {
        return Class::Open;
    }
    limit_in(text).unwrap_or(Class::Unknown)
}

/// Open when the whole text is the one of an open license. A few other words in it pass: design.md of
/// `attest-a-license` says why, and `Decision::OpenNotStated` names the package.
fn class_of_text(text: &str) -> Class {
    // The detection removes the lines of the title and of the holder, thus a text on one line would lose
    // everything. Some build tools write a space in place of each line end into the metadata of a wheel.
    let lines = if text.contains('\n') {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.replace("  ", "\n"))
    };
    let found = STORE.analyze(&TextData::new(&lines));
    // The short notice of a license has not the words of its complete text, which the count below needs.
    if found.score < MIN_SCORE || found.license_type == LicenseType::Header {
        return Class::Unknown;
    }
    // The detection has names such as `GPL-3.0+`.
    let id = found.name.trim_end_matches('+');
    if !is_open(id) {
        return Class::Limited(format!("has the text of `{}`", found.name));
    }
    let of_license = LIMITS_OF_OPEN.get(id);
    let more = limits(text).into_iter().find(|(word, count)| {
        let of = of_license.and_then(|words| words.get(word.as_str()));
        of.is_none_or(|of| count > of)
    });
    match more {
        Some((word, _)) => Class::Limited(format!("adds \"{word}\" to `{}`", found.name)),
        None => Class::Open,
    }
}

/// How often each word of a limit is in the text.
fn limits(text: &str) -> BTreeMap<String, usize> {
    let mut words = BTreeMap::new();
    for word in LIMIT.find_iter(text) {
        let word = word.as_str().trim_matches(|of: char| !of.is_alphanumeric());
        *words.entry(word.to_lowercase()).or_insert(0) += 1;
    }
    words
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// A word limits the use, or a known license is not in the list of the open licenses.
    Limited,
    /// The check does not know the license.
    Unknown,
    /// The package says nothing about its license.
    NotStated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Unclear {
    /// What the package states.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub license: Option<String>,
    pub reason: Reason,
    /// What the check found.
    pub detail: String,
    /// What a person reads and attests.
    pub text: String,
    /// The digest of `text`.
    pub license_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Open,
    /// Its license files say that it is open and its stated license does not, or one field of a wheel says it
    /// and another one does not. The check does not read each word, thus a person can look at it.
    OpenNotStated,
    Unclear(Unclear),
}

/// `files` is `None` when the package has more than `MAX_LICENSE_BYTES` of license files.
pub fn decide(package: Package<'_>, stated: &Stated, files: Option<Vec<LicenseFile>>) -> Decision {
    if stated.is_open() {
        return if stated.has_more {
            Decision::OpenNotStated
        } else {
            Decision::Open
        };
    }
    let is_too_large = files.is_none();
    let mut files = files.unwrap_or_default();
    files.sort_by(|a, b| (&a.name, &a.text).cmp(&(&b.name, &b.text)));
    // A wheel can have one file at two places.
    files.dedup();
    files.splice(0..0, stated.text.clone());
    let has_file = !files.is_empty();
    let mut problem = match &stated.class {
        Class::Limited(detail) => Some((Reason::Limited, detail.clone())),
        Class::Open | Class::Unknown => None,
    };
    let mut others = Vec::new();
    if is_too_large {
        let detail = format!("the license files have more than {MAX_LICENSE_BYTES} bytes");
        // With the version, because nobody compares these files with the ones of another version.
        let Package { name, version, .. } = package;
        let text =
            format!("Read the license files in the archive of `{name}` {version}: {detail}.\n");
        problem.get_or_insert((Reason::Unknown, detail));
        others.push((TOO_LARGE.to_string(), text));
    }
    for file in files {
        let found = match class_of_text(&file.text) {
            Class::Open => continue,
            Class::Limited(detail) => (Reason::Limited, format!("`{}` {detail}", file.name)),
            Class::Unknown => {
                let detail = format!("the check does not know the text of `{}`", file.name);
                (Reason::Unknown, detail)
            }
        };
        if problem
            .as_ref()
            .is_none_or(|(of, _)| *of != Reason::Limited && found.0 == Reason::Limited)
        {
            problem = Some(found);
        }
        others.push((file.name, file.text));
    }
    if problem.is_none() && has_file {
        return Decision::OpenNotStated;
    }
    let (reason, detail) = problem.unwrap_or_else(|| {
        if stated.license.is_some() {
            let detail = "the check does not know the license, and there is no license file";
            (Reason::Unknown, detail.to_string())
        } else {
            let detail = "the package states no license and has no license file";
            (Reason::NotStated, detail.to_string())
        }
    });
    let has_terms = !others.is_empty();
    if let Some(license) = &stated.license
        && (stated.names_other || others.is_empty())
    {
        others.insert(0, (STATED.to_string(), license.clone()));
    }
    let text = text_of(&others);
    let license_sha256 = sha256_hex(&compute_bytes_digest::<Sha256>(text.as_bytes()));
    if is_reviewed(package, &license_sha256, has_terms) {
        return Decision::Open;
    }
    Decision::Unclear(Unclear {
        license: stated.license.clone(),
        reason,
        detail,
        text,
        license_sha256,
    })
}

/// A change of this format makes each attestation and each row of `reviewed-licenses.toml` with more than
/// one part invalid.
fn text_of(parts: &[(String, String)]) -> String {
    if let [(_, text)] = parts {
        return text.clone();
    }
    let mut out = String::new();
    for (name, text) in parts {
        out.push_str(&format!("==> {name} <==\n{text}"));
        if !text.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use spdx::identifiers::LICENSES;

    use super::*;
    use crate::solve::Ecosystem;

    const DEMO: Package<'_> = Package {
        ecosystem: Ecosystem::Conda,
        name: "demo",
        version: "1.0",
    };

    fn file(name: &str, text: &str) -> LicenseFile {
        LicenseFile {
            name: name.to_string(),
            text: text.to_string(),
        }
    }

    fn spdx_text(id: &str) -> &'static str {
        spdx::license_id(id).expect(id).text()
    }

    /// `open`, `open-not-stated`, or the reason.
    fn verdict(stated: &Stated, files: &[LicenseFile]) -> String {
        match decide(DEMO, stated, Some(files.to_vec())) {
            Decision::Open => "open".to_string(),
            Decision::OpenNotStated => "open-not-stated".to_string(),
            Decision::Unclear(unclear) => crate::output::variant_name(&unclear.reason),
        }
    }

    fn unclear(field: &str, files: &[LicenseFile]) -> Unclear {
        let stated = Stated::of_field(DEMO.name, Some(field));
        match decide(DEMO, &stated, Some(files.to_vec())) {
            Decision::Unclear(unclear) => unclear,
            open @ (Decision::Open | Decision::OpenNotStated) => panic!("{field}: {open:?}"),
        }
    }

    #[test]
    fn each_open_license_of_spdx_passes_and_no_other_one() {
        // `true` when the text of an open license asks.
        let asks = |name: &str| {
            let license = spdx::license_id(name).expect("an id");
            // An old id such as `GPL-2.0+` gives its new one.
            let name = license.name;
            let field = verdict(&Stated::of_field(DEMO.name, Some(name)), &[]);
            let text = verdict(
                &Stated::of_field(DEMO.name, None),
                &[file("LICENSE", license.text())],
            );
            if is_open(name) {
                assert_eq!(field, "open", "{name}");
                return text != "open-not-stated";
            }
            assert_ne!(text, "open-not-stated", "{name}");
            assert_ne!(field, "open", "{name}");
            false
        };
        let asked: Vec<&str> = std::thread::scope(|scope| {
            let parts: Vec<_> = LICENSES
                .chunks(LICENSES.len().div_ceil(8))
                .map(|part| {
                    let names = part.iter().map(|of| of.name);
                    scope.spawn(move || names.filter(|name| asks(name)).collect::<Vec<_>>())
                })
                .collect();
            let of_parts = parts.into_iter().map(|part| part.join().expect("a part"));
            of_parts.flatten().collect()
        });
        // Its text is too short for the detection.
        assert_eq!(asked, ["FSFAP"]);
    }

    #[test]
    fn the_file_has_the_words_of_a_limit_of_each_open_license() {
        let ids = include_str!("open-licenses.txt").lines();
        let lines = ids.map(|id| {
            let limits = serde_json::to_string(&limits(spdx_text(id))).expect("JSON");
            format!("\"{id}\":{limits}")
        });
        let expected = format!("{{\n{}\n}}\n", lines.collect::<Vec<_>>().join(",\n"));
        let file = include_str!("license-limits.json");
        assert!(file == expected, "license-limits.json must be:\n{expected}");
    }

    #[test]
    fn a_word_of_a_limit_is_in_no_list_of_open_words() {
        let words = FAMILIES.lines().chain(FILLERS.lines());
        let limits: Vec<&str> = words.filter(|word| LIMIT.is_match(word)).collect();
        assert!(limits.is_empty(), "{limits:?}");
    }

    #[test]
    fn the_stated_license_of_a_conda_or_an_r_package() {
        for (field, expected) in [
            ("MIT", "open"),
            ("GPL-2.0-only OR LicenseRef-x", "open"),
            ("BSD 3-Clause", "open"),
            ("GPL (>= 2)", "open"),
            ("GPL-3 | file LICENSE", "open"),
            ("MIT + file LICENSE", "open"),
            ("BSD_3_clause + file LICENCE", "open"),
            ("Unlimited", "open"),
            ("GPL-3.0-only WITH GCC-exception-3.1", "open"),
            ("GPL-3 + file LICENSE", "unknown"),
            ("file LICENSE", "unknown"),
            ("Modified MIT License", "unknown"),
            ("MIT WITH Acme-exceptions", "unknown"),
            ("LicenseRef-Vendor", "unknown"),
            ("LicenseRef-Public-Domain", "open"),
            // The generator writes the name of the package for its license file.
            ("LicenseRef-Zlib", "unknown"),
            ("LicenseRef-Zlib AND MIT", "unknown"),
            ("BSD-like", "unknown"),
            ("MIT-style", "unknown"),
            ("MIT only by us", "limited"),
            ("MIT-only", "limited"),
            ("GPL-3-only", "open"),
            ("GPL-2.0-only, GPL-3.0-Only, BSD", "open"),
            ("CC-BY-NC-4.0", "limited"),
            ("CC BY-NC-SA 4.0", "limited"),
            ("CC_BY_NC_4.0", "limited"),
            ("CC-BY-NC4.0", "limited"),
            ("CCBYNC", "limited"),
            ("CC-BY-NCv4.0", "limited"),
            ("CC-BY4.0ND", "limited"),
            ("BY_NC_4.0", "limited"),
            ("From 2nd Street", "unknown"),
            ("Built with gcc by NCBI", "unknown"),
            ("CC_BY_4.0", "open"),
            ("BUSL-1.1 WITH Acme-exception", "limited"),
            ("MIT WITH Non-Commercial", "limited"),
            ("GPL-2.0-or-later WITH freertos-exception-2.0", "limited"),
            ("GPL-2 with research", "limited"),
            ("GPL-3.0-only WITH exceptions", "open"),
            ("Free for academic use", "limited"),
            ("MIT AND BUSL-1.1", "limited"),
            ("GPL-3, not for commercial use", "limited"),
            ("", "not-stated"),
            ("UNKNOWN", "not-stated"),
        ] {
            assert_eq!(
                verdict(&Stated::of_field("r-zlib", Some(field)), &[]),
                expected,
                "{field}"
            );
        }
        assert_eq!(
            verdict(&Stated::of_field(DEMO.name, None), &[]),
            "not-stated"
        );
    }

    #[test]
    fn each_license_file_must_be_open_when_the_stated_license_is_not() {
        let mit = || file("LICENSE", spdx_text("MIT"));
        let vendor = || file("NOTICE", "The terms of the vendor apply.");
        let limited = format!("{}\nNot for research.\n", spdx_text("MIT"));
        for (field, files, expected) in [
            ("file LICENSE", vec![mit()], "open-not-stated"),
            ("GPL-3 + file LICENSE", vec![mit()], "open-not-stated"),
            ("", vec![mit()], "open-not-stated"),
            ("file LICENSE", vec![mit(), vendor()], "unknown"),
            ("LicenseRef-Vendor", vec![], "unknown"),
            // A limit in a later file wins.
            (
                "file LICENSE",
                vec![vendor(), file("TERMS", &limited)],
                "limited",
            ),
            // No file clears a stated limit.
            ("CC-BY-NC-4.0", vec![mit()], "limited"),
            // No file is read for an open license.
            ("MIT", vec![vendor()], "open"),
        ] {
            let stated = Stated::of_field(DEMO.name, Some(field));
            assert_eq!(verdict(&stated, &files), expected, "{field}: {files:?}");
        }
        let large = decide(
            DEMO,
            &Stated::of_field(DEMO.name, Some("file LICENSE")),
            None,
        );
        let Decision::Unclear(large) = large else {
            panic!("{large:?}")
        };
        assert_eq!(large.reason, Reason::Unknown);
        assert!(large.detail.contains("4194304 bytes"), "{}", large.detail);
    }

    #[test]
    fn files_that_nobody_read_are_never_clear() {
        let metadata = PypiLicenseMetadata {
            license: Some(spdx_text("MIT").to_string()),
            ..PypiLicenseMetadata::default()
        };
        let of = |package, stated: &Stated| match decide(package, stated, None) {
            Decision::Unclear(unclear) => unclear,
            open @ (Decision::Open | Decision::OpenNotStated) => panic!("{open:?}"),
        };
        assert_eq!(
            of(DEMO, &Stated::of_wheel("zlib", &metadata)).reason,
            Reason::Unknown
        );
        // It has a row for its empty text.
        let reviewed = |version| Package {
            name: "perl-io-string",
            version,
            ..DEMO
        };
        let silent = Stated::of_field("perl-io-string", None);
        let first = of(reviewed("1.08"), &silent);
        assert!(
            first.text.contains("`perl-io-string` 1.08"),
            "{}",
            first.text
        );
        // A claim is for the files of one version.
        assert_ne!(
            first.license_sha256,
            of(reviewed("1.09"), &silent).license_sha256
        );
    }

    #[test]
    fn the_notice_of_a_license_is_not_its_text() {
        const NOTICE: &str = "Licensed under the Apache License, Version 2.0 (the \"License\");\nyou may not use this file except in compliance with the License.\nYou may obtain a copy of the License at\n\nhttp://www.apache.org/licenses/LICENSE-2.0\n\nUnless required by applicable law or agreed to in writing, software\ndistributed under the License is distributed on an \"AS IS\" BASIS,\nWITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.\nSee the License for the specific language governing permissions and\nlimitations under the License.\n";
        for text in [
            NOTICE.to_string(),
            format!("{NOTICE}\nNot for commercial use.\n"),
        ] {
            let unclear = unclear("file LICENSE", &[file("LICENSE", &text)]);
            assert_eq!(unclear.reason, Reason::Unknown, "{text}");
        }
    }

    #[test]
    fn one_more_word_of_a_limit_in_an_open_text_asks() {
        let gpl = spdx_text("GPL-3.0-only");
        let middle = gpl.len() / 2;
        let middle = middle + gpl[middle..].find("\n\n").expect("a paragraph");
        for (text, word) in [
            (
                format!(
                    "{}\n\nThis software is for non-commercial use only.\n{}",
                    &gpl[..middle],
                    &gpl[middle..]
                ),
                "commercial",
            ),
            (
                format!("{}\nIt must stay internal.\n", spdx_text("MIT")),
                "internal",
            ),
        ] {
            let unclear = unclear("file LICENSE", &[file("LICENSE", &text)]);
            assert_eq!(unclear.reason, Reason::Limited);
            assert!(unclear.detail.contains(word), "{}", unclear.detail);
        }
    }

    /// The accepted limit of the check: design.md of `attest-a-license`, "What still passes".
    #[test]
    fn a_text_that_only_its_file_clears_is_named() {
        for text in ["You need a license from Acme.", "No resale."] {
            let text = format!("{}\n{text}\n", spdx_text("Apache-2.0"));
            let of_file = verdict(
                &Stated::of_field(DEMO.name, None),
                &[file("LICENSE", &text)],
            );
            assert_eq!(of_file, "open-not-stated", "{text}");
        }
    }

    #[test]
    fn the_fields_of_a_wheel_have_one_order() {
        const OPEN: &str = "License :: OSI Approved :: MIT License";
        const LIMITED: &str = "License :: Free for non-commercial use";
        const OTHER: &str = "License :: Other/Proprietary License";
        const RESEARCH: &str = "Only for research\nat Acme";
        let long = format!("{}\n", spdx_text("MIT"));
        // Some build tools drop the line ends.
        let one_line = long.replace('\n', " ");
        let limited = format!("{one_line} Not for research.");
        let more = format!("{long}You need a license from Acme.\n");
        for (expression, license, classifiers, expected) in [
            ("MIT", "", vec![], "open"),
            ("", "MIT", vec![], "open"),
            // Another field that the check does not know gives the package a name in the result.
            ("", "BSD", vec![OTHER], "open-not-stated"),
            ("", "", vec![OPEN, OTHER], "open-not-stated"),
            ("", "", vec![OPEN, "License :: Freeware"], "open-not-stated"),
            ("MIT", "Vendor EULA", vec![], "open-not-stated"),
            ("", "", vec![OPEN], "open"),
            ("", "", vec!["License :: OSI Approved"], "not-stated"),
            ("", "UNKNOWN", vec![], "not-stated"),
            ("", "", vec![OTHER], "unknown"),
            // The expression decides alone.
            ("LicenseRef-Vendor", "MIT", vec![OPEN], "unknown"),
            ("LicenseRef-Zlib", "", vec![], "unknown"),
            ("LicenseRef-Public-Domain", "", vec![], "open"),
            // An open classifier is sufficient beside a text that the check does not know.
            ("", "Vendor EULA", vec![OPEN], "open-not-stated"),
            ("", "Vendor EULA", vec![], "unknown"),
            // A limit in one field wins.
            ("MIT", "", vec![LIMITED], "limited"),
            ("MIT", "Free for academic use", vec![], "limited"),
            ("BUSL-1.1", "MIT", vec![OPEN], "limited"),
            ("", "Proprietary", vec![OPEN], "limited"),
            ("", "GPL-3.0-only", vec![LIMITED], "limited"),
            (
                "MIT",
                "",
                vec!["License :: Aladdin Free Public License (AFPL)"],
                "limited",
            ),
            // The text of a license in the metadata is a file.
            ("", &long, vec![], "open-not-stated"),
            ("", &one_line, vec![], "open-not-stated"),
            // The check does not read each word of a text, thus a person can look at it.
            ("", &one_line, vec![OPEN], "open-not-stated"),
            ("MIT", &more, vec![], "open-not-stated"),
            ("", &limited, vec![OPEN], "limited"),
            ("", "Terms of the vendor\napply", vec![], "unknown"),
            // No other field clears a text that the check does not know.
            ("", RESEARCH, vec![], "unknown"),
            ("", RESEARCH, vec![OPEN], "unknown"),
            ("MIT", RESEARCH, vec![], "unknown"),
        ] {
            let field = |text: &str| (!text.is_empty()).then(|| text.to_string());
            let metadata = PypiLicenseMetadata {
                license_expression: field(expression),
                license: field(license),
                classifiers: classifiers.iter().map(ToString::to_string).collect(),
                license_files: Vec::new(),
            };
            let found = verdict(&Stated::of_wheel("zlib", &metadata), &[]);
            assert_eq!(found, expected, "{expression}, {license}, {classifiers:?}");
        }
    }

    #[test]
    fn a_person_reads_what_the_digest_is_for() {
        let terms = file("LICENSE", "The terms of the vendor apply.\n");
        let mit = file("LICENSE.mit", spdx_text("MIT"));
        // One part: the file, and nothing of the open one.
        let one = unclear("file LICENSE", &[terms.clone(), mit]);
        assert_eq!(one.text, terms.text);
        assert_eq!(one.license.as_deref(), Some("file LICENSE"));
        let digest = sha256_hex(&compute_bytes_digest::<Sha256>(one.text.as_bytes()));
        assert_eq!(one.license_sha256, digest);

        let other = file("COPYING", "Other terms");
        let more = unclear("Vendor EULA", &[terms.clone(), other.clone()]);
        assert_eq!(
            more.text,
            "==> License <==\nVendor EULA\n==> COPYING <==\nOther terms\n==> LICENSE <==\nThe terms of the vendor apply.\n"
        );
        // The order of the files in the archive has no effect.
        assert_eq!(unclear("Vendor EULA", &[other, terms.clone()]), more);

        // One R package from its source, and from a channel after its build.
        let of_source = unclear("GPL-3 + file LICENSE", std::slice::from_ref(&terms));
        let of_channel = unclear(
            "GPL-3.0-only AND LicenseRef-demo",
            std::slice::from_ref(&terms),
        );
        assert_eq!(of_source.license_sha256, of_channel.license_sha256);
        assert_eq!(of_source.text, terms.text);

        // Each other term of an expression is a part, in each place.
        for field in [
            "MIT WITH Acme-exception",
            "LicenseRef-demo OR MIT WITH Acme-exception",
            "MIT AND LicenseRef-demo WITH Acme-exception",
            "LicenseRef-demo OR BUSL-1.1",
        ] {
            let of_field = unclear(field, std::slice::from_ref(&terms));
            assert_eq!(
                of_field.text,
                format!("==> License <==\n{field}\n==> LICENSE <==\n{}", terms.text)
            );
        }

        // The text in the metadata of a wheel is a part, also beside a `License-Expression`.
        let metadata = PypiLicenseMetadata {
            license_expression: Some("LicenseRef-Vendor".to_string()),
            license: Some("Ask\nus.".to_string()),
            ..PypiLicenseMetadata::default()
        };
        let Decision::Unclear(wheel) = decide(
            DEMO,
            &Stated::of_wheel("zlib", &metadata),
            Some(vec![terms.clone()]),
        ) else {
            panic!("it is not clear")
        };
        assert_eq!(
            wheel.text,
            "==> License <==\nLicenseRef-Vendor\n==> License text <==\nAsk\nus.\n==> LICENSE <==\nThe terms of the vendor apply.\n"
        );

        let nothing = unclear("", &[]);
        assert_eq!((nothing.license, nothing.text), (None, String::new()));
    }

    #[test]
    fn a_reviewed_text_is_clear() {
        // A Perl module of bioconda with no license field and no license file.
        let package = |version| Package {
            ecosystem: Ecosystem::Conda,
            name: "perl-io-string",
            version,
        };
        let of = |version| {
            decide(
                package(version),
                &Stated::of_field(DEMO.name, None),
                Some(Vec::new()),
            )
        };
        assert_eq!(of("1.08"), Decision::Open);
        assert!(matches!(of("0"), Decision::Unclear(_)));
    }
}
