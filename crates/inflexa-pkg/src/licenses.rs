//! The licenses that are open, and the license texts that a review of this repository read. The catalog
//! and an install share them.

mod attestation;
mod check;

use std::collections::HashSet;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::solve::Ecosystem;

pub use attestation::{Attestation, Attestations, Claim};
pub use check::{Decision, LicenseFile, RLicense, Reason, Stated, Unclear, decide, files_in_field};
pub(crate) use check::{MAX_LICENSE_BYTES, has_license_name, is_list_of_authors};

static OPEN_LICENSES: LazyLock<HashSet<&str>> =
    LazyLock::new(|| include_str!("licenses/open-licenses.txt").lines().collect());

static REVIEWED: LazyLock<Vec<ReviewedLicense>> = LazyLock::new(|| {
    let file: ReviewedFile = toml::from_str(include_str!("licenses/reviewed-licenses.toml"))
        .expect("a test reads the embedded file");
    file.license
});

/// If the SPDX id is the one of an open license. An id such as `GPL-2.0+` is not in the list, only
/// `GPL-2.0-or-later`.
pub fn is_open(id: &str) -> bool {
    OPEN_LICENSES.contains(id)
}

/// Where a package goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// Our public channel.
    Catalog,
    /// The project of a user.
    Install,
}

#[derive(Debug, Clone, Copy)]
pub struct Package<'a> {
    pub ecosystem: Ecosystem,
    /// In the normalized form of the ecosystem.
    pub name: &'a str,
    pub version: &'a str,
}

/// If a review cleared this license text of the package. `has_terms` says that the text has the terms of
/// a license file, and not only the name of a license or of the holder of the copyright: only then a
/// change of the license changes the text.
pub fn is_reviewed(package: Package<'_>, license_sha256: &str, has_terms: bool, of: For) -> bool {
    has_row(&REVIEWED, package, license_sha256, has_terms, of)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Proof {
    /// The words permit the use and the distribution for each person.
    Text,
    /// The authors gave a permission to us.
    Permission,
}

/// A license text that a review in this repository cleared. A row also has a link and a reason, for the
/// person who reads the review.
#[derive(Debug, Clone, Deserialize)]
struct ReviewedLicense {
    ecosystem: Ecosystem,
    name: String,
    /// The version that the link is for. A text without a license file never changes, thus it proves
    /// nothing about another version, and only a row with a version clears it.
    version: Option<String>,
    license_sha256: String,
    proof: Proof,
}

#[derive(Deserialize)]
struct ReviewedFile {
    license: Vec<ReviewedLicense>,
}

fn has_row(
    rows: &[ReviewedLicense],
    package: Package<'_>,
    license_sha256: &str,
    has_terms: bool,
    of: For,
) -> bool {
    rows.iter().any(|row| {
        let is_of_version = match &row.version {
            Some(version) => version == package.version,
            None => has_terms,
        };
        row.ecosystem == package.ecosystem
            && row.name == package.name
            && is_of_version
            && row.license_sha256 == license_sha256
            && (row.proof == Proof::Text || of == For::Catalog)
    })
}

#[cfg(test)]
mod tests {
    use rattler_digest::{Sha256, compute_bytes_digest, parse_digest_from_hex};
    use regex::Regex;

    use super::*;
    use crate::extract::sha256_hex;

    const ROWS: &str = include_str!("licenses/reviewed-licenses.toml");

    const DEMO: Package<'_> = Package {
        ecosystem: Ecosystem::Conda,
        name: "demo",
        version: "1.0",
    };

    #[test]
    fn each_open_license_is_an_id_of_spdx() {
        let text = include_str!("licenses/open-licenses.txt");
        let ids: Vec<&str> = text.lines().collect();
        assert!(ids.is_sorted_by(|a, b| a < b));
        for id in ids {
            let license = spdx::license_id(id).filter(|of| of.name == id);
            assert!(license.is_some(), "{id}");
        }
    }

    #[test]
    fn a_license_that_limits_the_use_is_not_open() {
        for id in ["MIT", "GPL-2.0-or-later", "CC-BY-4.0", "Artistic-2.0"] {
            assert!(is_open(id), "{id}");
        }
        for id in [
            "",
            "Aladdin",
            "BSD-3-Clause-No-Military-License",
            "BSD-3-Clause-No-Nuclear-License",
            "BUSL-1.1",
            "CC-BY-NC-4.0",
            "CC-BY-ND-4.0",
            "EPICS",
            "Elastic-2.0",
            "Hippocratic-2.1",
            "JSON",
            "MS-LPL",
            "PolyForm-Noncommercial-1.0.0",
            "SSPL-1.0",
            "python-ldap",
            // The generator gives this id to the `Unlimited` of R, and also to a package with this name.
            "LicenseRef-Unlimited",
            "LicenseRef-Vendor",
        ] {
            assert!(!is_open(id), "{id}");
        }
    }

    fn digest_of(text: &str) -> String {
        sha256_hex(&compute_bytes_digest::<Sha256>(text.as_bytes()))
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        ecosystem: Ecosystem,
        name: String,
        version: Option<String>,
        license_sha256: String,
        #[serde(rename = "proof")]
        _proof: Proof,
        link: String,
        reason: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rows {
        license: Vec<Row>,
    }

    /// The first problem of the rows.
    fn problem_of(rows: &str) -> Option<String> {
        let rows = match toml::from_str::<Rows>(rows) {
            Ok(rows) => rows.license,
            Err(err) => return Some(err.to_string()),
        };
        let matches = |pattern: &str, text: &str| {
            let pattern = Regex::new(pattern).expect("a pattern");
            pattern.is_match(text)
        };
        // A file of a release of CPAN, or of a commit or a tag with a version.
        let fixed_link = r"^https://(metacpan\.org/release/[^/]+/[^/]+-v?\d[^/]*|(github\.com/[^/]+/[^/]+|gitlab\.[^/]+/[^/]+/[^/]+/-)/blob/([^/?#]*\d\.\d+|[0-9a-f]{40}))/[^?#]+$";
        let mut seen = HashSet::new();
        for row in &rows {
            let name = match row.ecosystem {
                Ecosystem::Conda => "^[a-z0-9_.-]+$",
                Ecosystem::Pypi => "^[a-z0-9]+(-[a-z0-9]+)*$",
            };
            let digest = &row.license_sha256;
            let is_digest = parse_digest_from_hex::<Sha256>(digest).is_some()
                && *digest == digest.to_lowercase();
            let version = row.version.as_deref();
            let problem = if !matches(name, &row.name) {
                "the name is not the normalized name of one package"
            } else if !is_digest {
                "`license_sha256` is not a SHA-256"
            } else if version.is_some_and(|of| !matches("^[0-9A-Za-z_.!+-]+$", of)) {
                "the version is not one version"
            } else if version.is_none() && *digest == digest_of("") {
                "a row for an empty text must have a version"
            } else if !matches(fixed_link, &row.link) {
                "the link is not a release or a commit"
            } else if row.reason.trim().is_empty() {
                "the reason is empty"
            } else if !seen.insert((row.ecosystem, &row.name, &row.version, digest)) {
                "the same text has two rows"
            } else {
                continue;
            };
            return Some(format!("`{}`: {problem}", row.name));
        }
        None
    }

    #[test]
    fn the_reviewed_licenses_are_valid() {
        assert_eq!(problem_of(ROWS), None);
        let good = format!(
            "[[license]]\necosystem = \"conda\"\nname = \"demo\"\nversion = \"1.0\"\nlicense_sha256 = \"{}\"\nproof = \"text\"\nlink = \"https://github.com/x/tool-2/blob/v1.0/LICENSE\"\nreason = \"read\"\n",
            digest_of("")
        );
        assert_eq!(problem_of(&good), None);
        let version = "version = \"1.0\"\n";
        for (rows, problem) in [
            (good.replace("demo", "perl-*"), "one package"),
            (good.replace("demo", "Demo"), "one package"),
            (
                good.replace("conda", "pypi").replace("demo", "de_mo"),
                "one package",
            ),
            (good.replace("e3b0", "E3B0"), "SHA-256"),
            (good.replace("e3b0", ""), "SHA-256"),
            (good.replace(version, "version = \"1.*\"\n"), "one version"),
            (good.replace(version, "version = \"\"\n"), "one version"),
            (good.replace(version, ""), "must have a version"),
            (good.replace("read", " "), "reason is empty"),
            (format!("{good}{good}"), "two rows"),
            (format!("{good}other = 1\n"), "unknown field `other`"),
            (
                good.replace("\"text\"", "\"fame\""),
                "unknown variant `fame`",
            ),
        ] {
            let found = problem_of(&rows).expect(problem);
            assert!(found.contains(problem), "{found}");
        }
        let link = "https://github.com/x/tool-2/blob/v1.0/LICENSE";
        for branch in [
            "http://github.com/x/tool-2/blob/v1.0/LICENSE",
            "https://github.com/x/tool-2/blob/main/LICENSE",
            "https://github.com/x/tool-2/blob/next/v1.0/LICENSE",
            "https://github.com/x/tool-2/blob/v1.0-dev/LICENSE",
            "https://github.com/x/tool-2/blob/main?plain=1.0/LICENSE",
            "https://github.com/x/tool-2/raw/refs/heads/1.0/LICENSE",
            "https://github.com/x/tool-2/tree/main",
            "https://raw.githubusercontent.com/x/tool-2/next/LICENSE",
            "https://metacpan.org/release/X/Tool/source/LICENSE",
            "https://x.test/v1.0/LICENSE",
        ] {
            let found = problem_of(&good.replace(link, branch)).expect(branch);
            assert!(found.contains("not a release or a commit"), "{found}");
        }
        let two = format!("{good}{}", good.replace(version, "version = \"2.0\"\n"));
        assert_eq!(problem_of(&two), None);
    }

    fn row(version: Option<&str>, text: &str, proof: Proof) -> ReviewedLicense {
        ReviewedLicense {
            ecosystem: Ecosystem::Conda,
            name: "demo".to_string(),
            version: version.map(str::to_string),
            license_sha256: digest_of(text),
            proof,
        }
    }

    #[test]
    fn a_row_clears_one_text_of_one_package_for_its_proof() {
        let digest = digest_of("Ask us.");
        let clears = |proof, package, digest: &str, of| {
            has_row(&[row(None, "Ask us.", proof)], package, digest, true, of)
        };
        assert!(clears(Proof::Text, DEMO, &digest, For::Install));
        assert!(clears(Proof::Text, DEMO, &digest, For::Catalog));
        assert!(clears(Proof::Permission, DEMO, &digest, For::Catalog));
        assert!(!clears(Proof::Permission, DEMO, &digest, For::Install));
        let version = Package {
            version: "2.0",
            ..DEMO
        };
        assert!(clears(Proof::Text, version, &digest, For::Install));
        for of in [For::Install, For::Catalog] {
            let changed = digest_of("Ask us first.");
            assert!(!clears(Proof::Text, DEMO, &changed, of));
            let name = Package {
                name: "demo2",
                ..DEMO
            };
            assert!(!clears(Proof::Text, name, &digest, of));
            let ecosystem = Package {
                ecosystem: Ecosystem::Pypi,
                ..DEMO
            };
            assert!(!clears(Proof::Text, ecosystem, &digest, of));
        }
    }

    #[test]
    fn a_row_for_a_text_without_a_license_file_clears_only_its_version() {
        // Also a name such as `LicenseRef-demo` says nothing when the license of a new version changes.
        for text in ["", "LicenseRef-demo"] {
            let digest = digest_of(text);
            let clears = |version, package| {
                let rows = [row(version, text, Proof::Text)];
                has_row(&rows, package, &digest, false, For::Install)
            };
            let next = Package {
                version: "1.1",
                ..DEMO
            };
            assert!(clears(Some("1.0"), DEMO), "{text}");
            assert!(!clears(Some("1.0"), next), "{text}");
            assert!(!clears(None, DEMO), "{text}");
        }
    }

    #[test]
    fn an_embedded_row_clears_its_version() {
        let check = |version| {
            let package = Package {
                ecosystem: Ecosystem::Conda,
                name: "perl-io-string",
                version,
            };
            is_reviewed(package, &digest_of(""), false, For::Install)
        };
        assert!(check("1.08"));
        assert!(!check("99"));
    }

    #[test]
    fn an_embedded_row_without_a_version_needs_a_text_with_terms() {
        let row = REVIEWED.iter().find(|row| row.version.is_none());
        let row = row.expect("a row without a version");
        let package = Package {
            ecosystem: row.ecosystem,
            name: &row.name,
            version: "99",
        };
        let check = |has_terms| is_reviewed(package, &row.license_sha256, has_terms, For::Catalog);
        assert!(check(true));
        assert!(!check(false));
    }
}
