//! One change of the recipe of one package. The caller, the result of a failed build, and
//! `project.toml` give it as the same text, and the generator applies it.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MAX_NAME_BYTES: usize = 100;
const MAX_CODE_BYTES: usize = 4096;

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct Repair {
    /// The conda name of the package.
    pub package: String,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Change {
    /// The packages of one rule of the table of the generator.
    Library(String),
    /// The conda name of an R package that the package uses and does not declare.
    Package(String),
    /// The build command of the generator, in place of the script of the published recipe.
    Script,
    /// R code that gets the data of the package at the end of its build. Only the caller gives it.
    Data(String),
}

/// The names that a compiler, a linker, and `pkg-config` have for one library of the generator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryNames {
    pub rule: String,
    /// One that ends in `/` or `_` is the start of a name.
    pub headers: Vec<String>,
    pub links: Vec<String>,
    pub modules: Vec<String>,
}

/// Whether `name` has the permitted form. A log of a build can give a name, thus this is the only
/// text of a stranger that a message can have.
pub(crate) fn is_plain_name(name: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+/-".contains(&b))
}

/// The conda name of an R package.
fn is_r_package(name: &str) -> bool {
    name.strip_prefix("r-").is_some_and(|name| {
        name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.')
    }) && is_plain_name(name)
}

fn is_code(code: &str) -> bool {
    !code.trim().is_empty() && code.len() <= MAX_CODE_BYTES && !code.contains('\0')
}

impl fmt::Display for Repair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}=", self.package)?;
        match &self.change {
            Change::Library(rule) => write!(f, "library:{rule}"),
            Change::Package(name) => write!(f, "package:{name}"),
            Change::Script => f.write_str("script"),
            Change::Data(code) => write!(f, "data:{code}"),
        }
    }
}

impl Repair {
    pub(crate) fn is_data(&self) -> bool {
        matches!(self.change, Change::Data(_))
    }
}

impl From<Repair> for String {
    fn from(repair: Repair) -> Self {
        repair.to_string()
    }
}

impl FromStr for Repair {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parsed = text.split_once('=').and_then(|(package, change)| {
            let change = match change.split_once(':') {
                Some(("library", rule)) if is_plain_name(rule) => Change::Library(rule.to_string()),
                Some(("package", name)) if is_r_package(name) => Change::Package(name.to_string()),
                Some(("data", code)) if is_code(code) => Change::Data(code.to_string()),
                None if change == "script" => Change::Script,
                _ => return None,
            };
            is_r_package(package).then(|| Self {
                package: package.to_string(),
                change,
            })
        });
        parsed.ok_or_else(|| {
            format!(
                "malformed repair {text:?}: use r-<name>=library:<library>, r-<name>=package:r-<name>, r-<name>=script, or r-<name>=data:<R code> with at most {MAX_CODE_BYTES} bytes"
            )
        })
    }
}

impl TryFrom<String> for Repair {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_repair_is_the_same_text_everywhere() {
        for text in [
            "r-rhpc=library:liblzma",
            "r-scenic=package:r-ggrepel",
            "r-rstanarm=script",
            "r-msigdbr=data:msigdbr::msigdbr()",
            "r-demo=data:x <- \"$HOME='a'\"\nf(x)",
        ] {
            let repair: Repair = text.parse().unwrap();
            assert_eq!(repair.to_string(), text);
            assert_eq!(serde_json::to_value(&repair).unwrap(), text);
        }
    }

    #[test]
    fn another_text_is_no_repair() {
        for text in [
            "",
            "r-demo",
            "demo=script",
            "r-demo=script:rm",
            "r-demo=library:",
            "r-demo=library:a b",
            "r-demo=library:a\nb",
            "r-demo=package:ggrepel",
            "r-demo=package:r-GGrepel",
            "r-demo=package:r-ggrepel >=1",
            "r-demo=flag:-O0",
            "r-../demo=script",
            "r-demo=data:",
            "r-demo=data: \n",
            "r-demo=data:f(\0)",
        ] {
            let err = text.parse::<Repair>().unwrap_err();
            assert!(err.starts_with("malformed repair"), "{text}: {err}");
        }
        let long = format!("r-demo=library:{}", "a".repeat(MAX_NAME_BYTES + 1));
        assert!(long.parse::<Repair>().is_err());
        let data = |count| format!("r-demo=data:{}", "a".repeat(count)).parse::<Repair>();
        assert!(data(MAX_CODE_BYTES).is_ok());
        assert!(data(MAX_CODE_BYTES + 1).is_err());
    }
}
