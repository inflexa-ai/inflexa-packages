//! The claims of a person about licenses that are not clear.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{PkgError, Result, read_file_bounded, write_atomic};
use crate::output::SCHEMA_VERSION;
use crate::solve::Ecosystem;

const MAX_ATTESTATIONS_BYTES: usize = 16 * 1024 * 1024;

static PERSON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9A-Za-z._-]{1,128}$").expect("a test uses the expression"));
static SHA256: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("a test uses the expression"));
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("^([0-9]{4})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$")
        .expect("a test uses the expression")
});

fn is_date(text: &str) -> bool {
    let Some(parts) = DATE.captures(text) else {
        return false;
    };
    let [year, month, day] = parts
        .extract()
        .1
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if is_leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day <= days
}

/// Why a person can use a package whose license is not clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Claim {
    /// The person owns the package.
    Owner,
    /// The organization of the person owns the package or has a permission.
    Organization,
    LicensePermitsUse,
}

/// The claim of a person about one license text of one package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attestation {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub license_sha256: String,
    pub claim: Claim,
    /// An opaque id, because the SBOM can go to other people.
    pub person: String,
    pub date: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: u8,
    attestations: Vec<Attestation>,
}

/// The claims, by the package and its text.
#[derive(Debug, Clone, Default)]
pub struct Attestations(BTreeMap<(Ecosystem, String, String), Attestation>);

impl Attestations {
    pub fn read(path: &Path) -> Result<Self> {
        let invalid = |detail: String| {
            PkgError::Usage(format!(
                "invalid attestations `{}`: {detail}",
                path.display()
            ))
        };
        let text = read_file_bounded(path, MAX_ATTESTATIONS_BYTES)?;
        let document: Document =
            serde_json::from_str(&text).map_err(|err| invalid(err.to_string()))?;
        if document.schema != SCHEMA_VERSION {
            return Err(invalid(format!("`schema` is not {SCHEMA_VERSION}")));
        }
        let mut attestations = Self::default();
        for attestation in document.attestations {
            let name = attestation.name.clone();
            let problem = if !PERSON.is_match(&attestation.person) {
                "`person` must be an id of 1 to 128 ASCII letters, digits, `-`, `_`, or `.`, and not an email address"
            } else if !SHA256.is_match(&attestation.license_sha256) {
                "`license_sha256` is not a SHA-256 in lower case"
            } else if !is_date(&attestation.date) {
                "`date` is not a date in the form YYYY-MM-DD"
            } else if !attestations.add(attestation) {
                "one text has two entries"
            } else {
                continue;
            };
            return Err(invalid(format!("`{name}`: {problem}")));
        }
        Ok(attestations)
    }

    pub fn of(
        &self,
        ecosystem: Ecosystem,
        name: &str,
        license_sha256: &str,
    ) -> Option<&Attestation> {
        let key = (ecosystem, name.to_string(), license_sha256.to_string());
        self.0.get(&key)
    }

    /// Whether the text had no claim.
    fn add(&mut self, attestation: Attestation) -> bool {
        let Attestation {
            ecosystem,
            name,
            license_sha256,
            ..
        } = &attestation;
        match self
            .0
            .entry((*ecosystem, name.clone(), license_sha256.clone()))
        {
            Entry::Vacant(place) => {
                place.insert(attestation);
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Of two claims about a text, the one of `self` stays.
    pub fn extend(&mut self, more: impl IntoIterator<Item = Attestation>) {
        for attestation in more {
            self.add(attestation);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn of_package(
        &self,
        ecosystem: Ecosystem,
        name: &str,
    ) -> impl Iterator<Item = &Attestation> {
        let all = self.0.values();
        all.filter(move |of| of.ecosystem == ecosystem && of.name == name)
    }

    /// In the format and with the limit of `read`.
    pub fn write(self, path: &Path) -> Result<()> {
        let document = Document {
            schema: SCHEMA_VERSION,
            attestations: self.0.into_values().collect(),
        };
        // It has only strings and lists, which JSON can always hold.
        let mut text = serde_json::to_string_pretty(&document).expect("a document");
        text.push('\n');
        if text.len() > MAX_ATTESTATIONS_BYTES {
            return Err(PkgError::Usage(format!(
                "the attestations of the project have more than {MAX_ATTESTATIONS_BYTES} bytes"
            )));
        }
        write_atomic(path, &text)
    }
}

impl IntoIterator for Attestations {
    type Item = Attestation;
    type IntoIter =
        std::collections::btree_map::IntoValues<(Ecosystem, String, String), Attestation>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Attestations> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("attestations.json");
        std::fs::write(&path, text).expect("write");
        Attestations::read(&path)
    }

    #[test]
    fn a_generation_gets_no_file_that_the_next_step_refuses() {
        let claims = (0..70_000).map(|idx| Attestation {
            ecosystem: Ecosystem::Conda,
            name: format!("r-demo-{idx}"),
            license_sha256: "a".repeat(64),
            claim: Claim::Owner,
            person: "user-17".to_string(),
            date: "2026-12-29".to_string(),
        });
        let mut attestations = Attestations::default();
        attestations.extend(claims);
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("attestations.json");
        let err = attestations.write(&path).expect_err("it is too large");
        assert!(matches!(err, PkgError::Usage(_)), "{err:?}");
        assert!(err.to_string().contains("16777216 bytes"), "{err}");
        assert!(!path.exists());
    }

    #[test]
    fn a_file_with_a_wrong_entry_is_refused() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let entry = format!(
            r#"{{"ecosystem":"conda","name":"r-demo","license_sha256":"{a}","claim":"owner","person":"user-17","date":"2026-12-29"}}"#
        );
        let file = |entries: &str| format!(r#"{{"schema":1,"attestations":[{entries}]}}"#);
        let good = file(&entry);
        let of_good = read(&good).expect("a file");
        assert!(of_good.of(Ecosystem::Conda, "r-demo", &a).is_some());
        assert!(of_good.of(Ecosystem::Conda, "r-demo", &b).is_none());
        assert!(of_good.of(Ecosystem::Conda, "r-other", &a).is_none());
        assert!(of_good.of(Ecosystem::Pypi, "r-demo", &a).is_none());

        for date in ["2024-02-29", "2000-02-29", "2026-12-31", "2026-04-30"] {
            read(&good.replace("2026-12-29", date)).expect(date);
        }

        for (text, problem) in [
            (
                good.replace("\"schema\":1", "\"schema\":2"),
                "`schema` is not 1",
            ),
            (good.replace("owner", "agent"), "unknown variant `agent`"),
            (
                good.replace("\"conda\"", "\"cran\""),
                "unknown variant `cran`",
            ),
            (good.replace("\"claim\"", "\"why\""), "unknown field `why`"),
            (
                good.replace("\"claim\":\"owner\",", ""),
                "missing field `claim`",
            ),
            (good.replace("user-17", "a@b.test"), "not an email address"),
            (good.replace("user-17", ""), "`person` must be an id"),
            (
                good.replace("user-17", &"a".repeat(129)),
                "`person` must be an id",
            ),
            (
                good.replace("2026-12-29", "2026-13-29"),
                "`date` is not a date",
            ),
            (
                good.replace("2026-12-29", "2026-02-29"),
                "`date` is not a date",
            ),
            (
                good.replace("2026-12-29", "1900-02-29"),
                "`date` is not a date",
            ),
            (
                good.replace("2026-12-29", "2026-04-31"),
                "`date` is not a date",
            ),
            (good.replace(&a, "aa"), "`license_sha256` is not a SHA-256"),
            (
                good.replace(&a, &"A".repeat(64)),
                "`license_sha256` is not a SHA-256",
            ),
            (
                good.replace("2026-12-29", "29.12.2026"),
                "`date` is not a date",
            ),
            (
                file(&format!("{entry},{entry}")),
                "`r-demo`: one text has two entries",
            ),
        ] {
            let err = read(&text).expect_err(problem);
            assert!(matches!(err, PkgError::Usage(_)), "{err:?}");
            assert!(err.to_string().contains(problem), "{problem}: {err}");
        }
    }
}
