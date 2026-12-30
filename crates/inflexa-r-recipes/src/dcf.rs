use std::sync::LazyLock;

use deb822_fast::{Deb822, Paragraph};
use r_description::Version;
use r_description::lossy::{Relation, Relations};
use regex::Regex;

use crate::error::{RecipeError, Result};
use crate::fetch::{GitHubRef, parse_github_ref};

pub use inflexa_catalog::r_lock::{Dependency, is_base_package};

fn dependency(relation: Relation) -> Dependency {
    Dependency {
        name: relation.name,
        constraint: relation
            .version
            .map(|(op, version)| format!("{op}{version}")),
    }
}

fn parse_relations(
    paragraph: &Paragraph,
    field: &str,
    file: &str,
    package: &str,
) -> Result<Vec<Dependency>> {
    let raw = paragraph.get(field).unwrap_or("");
    let relations: Relations = raw
        .parse()
        .map_err(|err| parse_error(file, package, format!("{field}: {err}")))?;
    Ok(relations
        .0
        .into_iter()
        .filter(|relation| relation.name != "R")
        .map(dependency)
        .collect())
}

fn parse_error(file: &str, package: &str, detail: impl std::fmt::Display) -> RecipeError {
    RecipeError::Parse {
        file: file.to_string(),
        detail: format!("record {package:?}: {detail}"),
    }
}

/// The conda version of an R version: R separates components with `.` or `-`,
/// and conda writes `-` as `_` (the conda-forge convention).
pub fn conda_version(r_version: &str) -> Result<String> {
    let trimmed = r_version.trim();
    trimmed
        .parse::<Version>()
        .map_err(|_| parse_error("version", trimmed, "not an R version"))?;
    Ok(inflexa_catalog::r_lock::conda_version(trimmed))
}

fn raw_r_version(paragraph: &Paragraph, file: &str, package: &str) -> Result<String> {
    let raw = paragraph
        .get("Version")
        .ok_or_else(|| parse_error(file, package, "missing Version"))?;
    let trimmed = raw.trim();
    trimmed
        .parse::<Version>()
        .map_err(|_| parse_error(file, package, "not an R version"))?;
    Ok(trimmed.to_string())
}

fn required_field(paragraph: &Paragraph, field: &str, file: &str, package: &str) -> Result<String> {
    paragraph
        .get(field)
        .map(|value| value.trim().to_string())
        .ok_or_else(|| parse_error(file, package, format!("missing {field}")))
}

fn md5sum(raw: &str, file: &str, package: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 32 || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(parse_error(file, package, "MD5sum is not 32 hex digits"));
    }
    Ok(trimmed.to_string())
}

fn package_name(paragraph: &Paragraph, file: &str) -> Result<String> {
    let name = paragraph
        .get("Package")
        .ok_or_else(|| parse_error(file, "<record>", "missing Package"))?
        .trim()
        .to_string();
    if !inflexa_catalog::r_sources::is_valid_r_name(&name) {
        return Err(parse_error(file, &name, "not a valid R package name"));
    }
    Ok(name)
}

fn needs_compilation(paragraph: &Paragraph) -> Option<bool> {
    paragraph
        .get("NeedsCompilation")
        .map(|value| value.trim().eq_ignore_ascii_case("yes"))
}

/// A record of a `PACKAGES` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub name: String,
    /// The conda version: `-` is `_`.
    pub version: String,
    /// The version as R writes it, for the file name of the source archive.
    pub r_version: String,
    pub needs_compilation: bool,
    pub md5sum: Option<String>,
    /// The `Path` field of a record of a version-specific subtree of CRAN,
    /// such as `4.7.0/Recommended` for the recommended packages of the next R
    /// series. The same package is also listed without `Path` for the current
    /// R release.
    pub path: Option<String>,
    pub depends: Vec<Dependency>,
    pub imports: Vec<Dependency>,
    pub linking_to: Vec<Dependency>,
}

impl IndexEntry {
    fn from_paragraph(paragraph: &Paragraph, file: &str) -> Result<Self> {
        let name = package_name(paragraph, file)?;
        let r_version = raw_r_version(paragraph, file, &name)?;
        Ok(Self {
            version: conda_version(&r_version)?,
            r_version,
            needs_compilation: needs_compilation(paragraph).unwrap_or(false),
            md5sum: paragraph
                .get("MD5sum")
                .map(|value| md5sum(value, file, &name))
                .transpose()?,
            path: paragraph.get("Path").map(|value| value.trim().to_string()),
            depends: parse_relations(paragraph, "Depends", file, &name)?,
            imports: parse_relations(paragraph, "Imports", file, &name)?,
            linking_to: parse_relations(paragraph, "LinkingTo", file, &name)?,
            name,
        })
    }
}

/// The text in the form that the format library reads: LF line endings, and
/// each line of white space empty. `read.dcf` of R ends a record at such a
/// line, and Debian control format reads it as a continuation line.
fn normal_lines(text: &str) -> String {
    text.lines()
        .flat_map(|line| {
            let blank = line.bytes().all(|b| matches!(b, b' ' | b'\t'));
            [if blank { "" } else { line }, "\n"]
        })
        .collect()
}

/// Parse a `PACKAGES` file in Debian control format.
pub fn parse_index(text: &str, file: &str) -> Result<Vec<IndexEntry>> {
    let text = normal_lines(text);
    let doc: Deb822 = text
        .parse()
        .map_err(|err| parse_error(file, "<file>", err))?;
    doc.iter()
        .map(|paragraph| IndexEntry::from_paragraph(paragraph, file))
        .collect()
}

/// A GitHub entry of a `Remotes:` field: what `--github` takes, with `<package>=`, `github::`, or the
/// two in front, in each order and each one time. The `DESCRIPTION` of the source decides the name,
/// thus `<package>` does not.
static REMOTE: LazyLock<Regex> = LazyLock::new(|| {
    let package = "[A-Za-z][A-Za-z0-9.]*[A-Za-z0-9]";
    let entry = format!("^(?:(?:github::)?(?:{package}=)?|{package}=github::)([^:=]+)$");
    Regex::new(&entry).expect("the pattern is valid")
});

fn parse_remotes(raw: &str) -> Vec<GitHubRef> {
    let entries = raw.split(',').map(str::trim);
    entries
        .filter_map(|entry| parse_github_ref(&REMOTE.captures(entry)?[1]))
        .collect()
}

const JINJA_DELIMITERS: [&str; 3] = ["{{", "{%", "{#"];

/// The fields that a person reads, and that no program reads.
const FREE_TEXT: [&str; 2] = ["Title", "Description"];

/// The text with a space inside each Jinja delimiter, thus no `{` is before
/// one of the characters that make it a delimiter. `whisker` has
/// `{{mustache}}` in its Title.
fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '{' | '%' | '#') && plain.ends_with('{') {
            plain.push(' ');
        }
        plain.push(c);
    }
    plain
}

/// `rattler-build` renders each string of the recipe as a Jinja template on
/// the build host. A field that holds a Jinja delimiter is refused where the
/// text enters. `plain_text` changes the two fields of `FREE_TEXT` instead.
fn refuse_template(paragraph: &Paragraph, file: &str, package: &str) -> Result<()> {
    for (field, value) in paragraph.iter() {
        if FREE_TEXT.contains(&field) {
            continue;
        }
        if let Some(delimiter) = JINJA_DELIMITERS.into_iter().find(|d| value.contains(d)) {
            return Err(parse_error(
                file,
                package,
                format!("{field} holds the Jinja delimiter {delimiter:?}"),
            ));
        }
    }
    Ok(())
}

/// A `DESCRIPTION` file of one package source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    pub name: String,
    /// The conda version: `-` is `_`.
    pub version: String,
    /// The version as R writes it, for the file name of the source archive.
    pub r_version: String,
    pub title: String,
    pub description: String,
    pub license: String,
    pub url: Option<String>,
    pub needs_compilation: Option<bool>,
    pub system_requirements: Option<String>,
    pub remotes: Vec<GitHubRef>,
    pub depends: Vec<Dependency>,
    pub imports: Vec<Dependency>,
    pub linking_to: Vec<Dependency>,
}

impl Description {
    pub fn parse(text: &str, file: &str) -> Result<Self> {
        let text = normal_lines(text);
        let doc: Deb822 = text
            .parse()
            .map_err(|err| parse_error(file, "<file>", err))?;
        let mut paragraphs = doc.iter();
        let paragraph = paragraphs
            .next()
            .ok_or_else(|| parse_error(file, "<file>", "no record"))?;
        let name = package_name(paragraph, file)?;
        // R stops here too. The fields after the line can be dependencies.
        if paragraphs.next().is_some() {
            return Err(parse_error(file, &name, "contains a blank line"));
        }
        refuse_template(paragraph, file, &name)?;
        let r_version = raw_r_version(paragraph, file, &name)?;
        Ok(Self {
            version: conda_version(&r_version)?,
            r_version,
            depends: parse_relations(paragraph, "Depends", file, &name)?,
            imports: parse_relations(paragraph, "Imports", file, &name)?,
            linking_to: parse_relations(paragraph, "LinkingTo", file, &name)?,
            remotes: parse_remotes(paragraph.get("Remotes").unwrap_or("")),
            needs_compilation: needs_compilation(paragraph),
            url: paragraph.get("URL").map(|value| value.trim().to_string()),
            system_requirements: paragraph
                .get("SystemRequirements")
                .map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|value| !value.is_empty()),
            title: plain_text(&required_field(paragraph, "Title", file, &name)?),
            description: plain_text(&required_field(paragraph, "Description", file, &name)?),
            license: required_field(paragraph, "License", file, &name)?,
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGES: &str = "\
Package: rjags
Version: 5-6
Depends: R (>= 2.14.0), coda (>= 0.13)
Suggests: tcltk
License: GPL (== 2)
MD5sum: 83054db7f321df161b45ca0befcd3e94
NeedsCompilation: yes

Package: glue
Version: 1.8.1
Depends: R (>= 4.1)
Imports: methods
License: MIT + file LICENSE
MD5sum: 24e3cd382f52015c929538a5208d11aa
NeedsCompilation: no
";

    #[test]
    fn parses_index_records() {
        let entries = parse_index(PACKAGES, "cran-PACKAGES").expect("fixture must parse");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "rjags");
        assert_eq!(entries[0].version, "5_6");
        assert_eq!(entries[0].r_version, "5-6");
        assert_eq!(
            entries[0].depends,
            vec![Dependency {
                name: "coda".to_string(),
                constraint: Some(">=0.13".to_string()),
            }]
        );
        assert!(entries[0].needs_compilation);
        assert_eq!(
            entries[0].md5sum.as_deref(),
            Some("83054db7f321df161b45ca0befcd3e94")
        );
        assert!(!entries[1].needs_compilation);
        assert_eq!(entries[1].imports[0].conda_spec(), "r-methods");
    }

    /// An `MD5sum` is 32 hex digits: a continuation line cannot carry other
    /// text into an error message.
    #[test]
    fn refuses_an_md5sum_that_is_not_32_hex_digits() {
        for md5sum in ["abc", "83054db7f321df161b45ca0befcd3e9\n ::warning::x"] {
            let err = parse_index(
                &format!("Package: foo\nVersion: 1.0\nMD5sum: {md5sum}\n"),
                "PACKAGES",
            )
            .expect_err("not an MD5");
            assert_eq!(
                err.to_string(),
                "invalid PACKAGES: record \"foo\": MD5sum is not 32 hex digits"
            );
        }
    }

    #[test]
    fn refuses_a_record_without_version() {
        let err = parse_index("Package: foo\nImports: bar\n", "PACKAGES").expect_err("must fail");
        assert!(
            err.to_string().contains("record \"foo\": missing Version"),
            "{err}"
        );
    }

    #[test]
    fn refuses_a_bad_dependency_list() {
        let err = parse_index("Package: foo\nVersion: 1.0\nImports: bar (\n", "PACKAGES")
            .expect_err("must fail");
        assert!(err.to_string().contains("Imports"), "{err}");
    }

    #[test]
    fn refuses_an_invalid_package_name() {
        let err = parse_index("Package: -foo\nVersion: 1.0\n", "PACKAGES").expect_err("must fail");
        assert!(
            err.to_string().contains("not a valid R package name"),
            "{err}"
        );
    }

    #[test]
    fn parses_a_description() {
        let description = Description::parse(
            "Package: V8\nTitle: Embedded JavaScript\nVersion: 8.3.0\n\
             Description: An R interface to V8.\nLicense: MIT + file LICENSE\n\
             SystemRequirements: On Linux you can build against libv8-dev (Debian)\n  or v8-devel (Fedora).\n\
             NeedsCompilation: yes\nImports: Rcpp (>= 0.12.12), jsonlite (>= 1.0), curl (>= 1.0), utils\n\
             LinkingTo: Rcpp\nRemotes: r-lib/cli, tidyrverse/dplyr@main\n",
            "V8/DESCRIPTION",
        )
        .expect("fixture must parse");
        assert_eq!(description.name, "V8");
        assert_eq!(description.version, "8.3.0");
        assert_eq!(description.r_version, "8.3.0");
        assert_eq!(
            description.system_requirements.as_deref(),
            Some("On Linux you can build against libv8-dev (Debian) or v8-devel (Fedora).")
        );
        assert_eq!(description.needs_compilation, Some(true));
        assert_eq!(
            description
                .imports
                .iter()
                .map(Dependency::conda_spec)
                .collect::<Vec<_>>(),
            [
                "r-rcpp >=0.12.12",
                "r-jsonlite >=1.0",
                "r-curl >=1.0",
                "r-utils"
            ]
        );
        assert_eq!(description.linking_to[0].conda_spec(), "r-rcpp");
        assert_eq!(
            description.remotes,
            vec![
                GitHubRef {
                    repo: "r-lib/cli".to_string(),
                    subdir: None,
                    reference: None,
                },
                GitHubRef {
                    repo: "tidyrverse/dplyr".to_string(),
                    subdir: None,
                    reference: Some("main".to_string()),
                },
            ]
        );
    }

    #[test]
    fn crlf_line_endings_parse() {
        let description = Description::parse(
            "Package: EPIC\r\nTitle: T\r\nVersion: 1.1.7\r\nDescription: D.\r\nLicense: GPL-3\r\nImports: stats,\r\n    utils\r\n",
            "EPIC/DESCRIPTION",
        )
        .expect("a DESCRIPTION with CRLF line endings parses");
        assert_eq!(description.name, "EPIC");
        assert_eq!(description.version, "1.1.7");
        assert_eq!(description.license, "GPL-3");
        assert_eq!(description.imports.len(), 2);
        let entries = parse_index(
            "Package: alpha\r\nVersion: 1.0\r\nLicense: MIT\r\n\r\nPackage: beta\r\nVersion: 2.0\r\nLicense: MIT\r\n",
            "PACKAGES",
        )
        .expect("a PACKAGES file with CRLF line endings parses");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].name, "beta");
    }

    /// `read.dcf` of R reads a line that has only spaces and tabs as an empty
    /// line. The `DESCRIPTION` of CytoTRACE2 1.1.0 ends with such lines.
    #[test]
    fn a_line_with_only_white_space_ends_a_record() {
        let text = "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D\n  goes on.\nLicense: MIT\nImports:\n    stats,\n    utils";
        let plain = Description::parse(text, "pkg/DESCRIPTION").expect("parses");
        for end in [
            "\n    \n    ",
            "\n    \n",
            "\n\t\n \n\n",
            "\r\n    \r\n  ",
            "\n    \n\n    \n",
        ] {
            assert_eq!(
                Description::parse(&format!("{text}{end}"), "pkg/DESCRIPTION")
                    .map_err(|err| err.to_string()),
                Ok(plain.clone()),
                "the end is {end:?}"
            );
        }
        let entries = parse_index(
            "Package: alpha\nVersion: 1.0\n  \nPackage: beta\nVersion: 2.0\n",
            "PACKAGES",
        )
        .map_err(|err| err.to_string())
        .expect("two records");
        assert_eq!(
            entries.iter().map(|entry| &entry.name).collect::<Vec<_>>(),
            ["alpha", "beta"]
        );
    }

    #[test]
    fn a_description_with_a_blank_line_between_its_fields_is_refused() {
        for blank in ["", "    ", "\t"] {
            let text = format!(
                "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D\nLicense: MIT\n{blank}\nImports: rlang\n"
            );
            let err = Description::parse(&text, "pkg/DESCRIPTION").expect_err("a blank line");
            assert_eq!(
                err.to_string(),
                parse_error("pkg/DESCRIPTION", "pkg", "contains a blank line").to_string()
            );
        }
    }

    #[test]
    fn a_remote_can_name_its_package() {
        let description = Description::parse(
            "Package: TwoSampleMR\nTitle: T\nVersion: 0.7.10\nDescription: D.\nLicense: GPL-2\nRemotes: gqi/MRMix, MRPRESSO=rondolab/MR-PRESSO, MRMix=gqi/MRMix@main\n",
            "TwoSampleMR/DESCRIPTION",
        )
        .expect("parses");
        assert_eq!(
            description.remotes,
            vec![
                GitHubRef {
                    repo: "gqi/MRMix".to_string(),
                    subdir: None,
                    reference: None
                },
                GitHubRef {
                    repo: "rondolab/MR-PRESSO".to_string(),
                    subdir: None,
                    reference: None
                },
                GitHubRef {
                    repo: "gqi/MRMix".to_string(),
                    subdir: None,
                    reference: Some("main".to_string())
                },
            ]
        );
    }

    #[test]
    fn a_remote_has_the_form_of_a_github_root() {
        for (entry, source) in [
            ("o/r", Some("o/r")),
            ("github::o/r", Some("o/r")),
            ("github::o/r/a/b@v1", Some("o/r/a/b@v1")),
            ("pkg=github::o/r/sub", Some("o/r/sub")),
            ("gitlab::o/r", None),
            ("bioc::release/pkg", None),
            ("url::https://example.org/pkg.tar.gz", None),
            ("git::https://example.org/pkg.git", None),
            ("o/r#12", None),
            ("o/r@*release", None),
            ("o/r/../x", None),
            ("o/r/", None),
            ("github::github::o/r", None),
            ("github::pkg=github::o/r", None),
            ("pkg=github::github::o/r", None),
            ("pkg=pkg=o/r", None),
            ("github::pkg=o/r/sub", Some("o/r/sub")),
            ("gitlab::pkg=o/r", None),
            ("o/r@main=x", None),
            ("o/r@a=b/c", None),
            ("gitlab::o/r@a=b/c", None),
            ("=o/r", None),
            ("url::https://example.org/get?pkg=o/r", None),
        ] {
            let source = source.map(|text| parse_github_ref(text).expect("a GitHub root"));
            let source: Vec<GitHubRef> = source.into_iter().collect();
            assert_eq!(parse_remotes(entry), source, "{entry}");
        }
    }

    #[test]
    fn a_field_that_holds_a_jinja_delimiter_is_refused() {
        for field in [
            "License: {{ x }}",
            "License: MIT\nURL: https://x.org/{% raw %}",
            "License: MIT\nSystemRequirements: {# a comment",
        ] {
            let text = format!("Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\n{field}\n");
            let err = Description::parse(&text, "pkg/DESCRIPTION").expect_err("a Jinja delimiter");
            assert!(
                err.to_string().contains("holds the Jinja delimiter"),
                "{err}"
            );
        }
    }

    #[test]
    fn a_jinja_delimiter_in_the_free_text_becomes_plain_text() {
        for (text, plain) in [
            ("{{mustache}} for R", "{ {mustache}} for R"),
            ("${{ env.get('X') }}", "${ { env.get('X') }}"),
            ("{{{x}}} {{{{y", "{ { {x}}} { { { {y"),
            ("{% raw %} {# a #}", "{ % raw %} { # a #}"),
            ("{{% {{# {%{%", "{ { % { { # { %{ %"),
            ("{\n {x}} {{\n y}}", "{\n{x}} { {\ny}}"),
            ("f <- function(x) { x } {}", "f <- function(x) { x } {}"),
        ] {
            let description = Description::parse(
                &format!(
                    "Package: pkg\nTitle: {text}\nVersion: 1.0\nDescription: {text}\nLicense: MIT\n"
                ),
                "pkg/DESCRIPTION",
            )
            .expect("the free text is no reason to stop");
            assert_eq!(description.title, plain);
            assert_eq!(description.description, plain);
        }
    }

    /// Each text of up to five characters that can form a delimiter.
    #[test]
    fn no_jinja_delimiter_stays_in_a_plain_text() {
        let mut texts = vec![String::new()];
        for _ in 0..5 {
            texts = texts
                .iter()
                .flat_map(|text| ["", "{", "%", "#", "\n", "$", "}"].map(|c| format!("{text}{c}")))
                .collect();
            for text in &texts {
                let plain = plain_text(text);
                assert!(
                    !JINJA_DELIMITERS.iter().any(|d| plain.contains(d)),
                    "{text:?} gives {plain:?}"
                );
            }
        }
    }

    #[test]
    fn a_remote_ref_obeyes_the_rule_of_a_github_ref() {
        let description = Description::parse(
            "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nRemotes: o/a@v1.0, o/b@refs/pull/7/head, o/c@../../../../user, o/d@, o/e@refs//head, o/f@./x, g/..@main, -h/r, i/.hidden, i/ok\n",
            "pkg/DESCRIPTION",
        )
        .expect("parses");
        assert_eq!(
            description
                .remotes
                .iter()
                .map(|remote| (remote.repo.as_str(), remote.reference.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("o/a", Some("v1.0")),
                ("o/b", Some("refs/pull/7/head")),
                ("i/ok", None)
            ]
        );
    }

    /// BayesSpace 1.24.0 of Bioconductor 3.24 writes its `URL` without a
    /// scheme. The generator reads `URL` as text for the homepage, and reads no
    /// `BugReports`, `Suggests`, or `Additional_repositories`, thus their form
    /// cannot refuse a package.
    #[test]
    fn fields_that_the_generator_does_not_read_do_not_refuse_a_package() {
        let description = Description::parse(
            "Package: BayesSpace\nType: Package\nVersion: 1.24.0\n\
             Title: Clustering and Resolution Enhancement of Spatial Transcriptomes\n\
             Description: Tools for clustering and enhancing the resolution of\n    spatial gene expression experiments.\n\
             License: MIT + file LICENSE\nSuggests: testthat (\n\
             Additional_repositories: not a url\n\
             BugReports: https://github.com/edward130603/BayesSpace/issues\n\
             URL: edward130603.github.io/BayesSpace\n",
            "BayesSpace/DESCRIPTION",
        )
        .expect("a DESCRIPTION parses whatever the form of the fields that the generator does not read");
        assert_eq!(description.name, "BayesSpace");
        assert_eq!(description.version, "1.24.0");
        assert_eq!(
            description.title,
            "Clustering and Resolution Enhancement of Spatial Transcriptomes"
        );
        assert_eq!(description.license, "MIT + file LICENSE");
        assert_eq!(
            description.url.as_deref(),
            Some("edward130603.github.io/BayesSpace")
        );
    }

    #[test]
    fn a_description_without_a_field_of_the_recipe_is_refused() {
        for field in ["Title", "Description", "License"] {
            let text = [
                "Package: foo",
                "Version: 1.0",
                "Title: T",
                "Description: D.",
                "License: MIT",
            ]
            .into_iter()
            .filter(|line| !line.starts_with(&format!("{field}:")))
            .collect::<Vec<_>>()
            .join("\n");
            let err = Description::parse(&text, "foo/DESCRIPTION").expect_err("a missing field");
            assert_eq!(
                err.to_string(),
                format!("invalid foo/DESCRIPTION: record \"foo\": missing {field}")
            );
        }
    }

    #[test]
    fn a_description_without_needs_compilation_keeps_none() {
        let description = Description::parse(
            "Package: foo\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
            "DESCRIPTION",
        )
        .expect("fixture must parse");
        assert_eq!(description.needs_compilation, None);
        assert!(description.remotes.is_empty());
    }

    #[test]
    fn conda_versions_replace_dashes() {
        assert_eq!(conda_version("5-6").expect("valid"), "5_6");
        assert_eq!(conda_version("7.3-53.1").expect("valid"), "7.3_53.1");
        assert_eq!(conda_version(" 1.2.3 ").expect("valid"), "1.2.3");
        assert!(conda_version("").is_err());
        assert!(conda_version("abc").is_err());
    }

    #[test]
    fn conda_reads_underscore_versions_like_r_dots() {
        use rattler_conda_types::ParseStrictness;
        use std::str::FromStr;
        let underscore =
            rattler_conda_types::Version::from_str("5_6").expect("valid conda version");
        let dots = rattler_conda_types::Version::from_str("5.6").expect("valid conda version");
        let bound = rattler_conda_types::VersionSpec::from_str(">=5.6", ParseStrictness::Strict)
            .expect("valid spec");
        assert!(
            bound.matches(&underscore),
            "a constraint rendered with dots must match the underscore version of the package"
        );
        assert_eq!(underscore, dots);
    }
}
