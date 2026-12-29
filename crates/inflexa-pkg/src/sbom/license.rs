use std::collections::BTreeMap;

use cyclonedx_bom::external_models::normalized_string::NormalizedString;
use cyclonedx_bom::external_models::spdx::{SpdxExpression, SpdxIdentifier};
use cyclonedx_bom::models::attached_text::AttachedText;
use cyclonedx_bom::models::license::{License, LicenseChoice, LicenseIdentifier, Licenses};

const MAX_CONCISE_LICENSE_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PypiLicenseMetadata {
    pub license_expression: Option<String>,
    pub license: Option<String>,
    pub classifiers: Vec<String>,
    pub license_files: Vec<String>,
}

pub(crate) fn is_placeholder_license(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("UNKNOWN")
        || trimmed.eq_ignore_ascii_case("NONE")
        || trimmed.eq_ignore_ascii_case("N/A")
        || trimmed.eq_ignore_ascii_case("NOASSERTION")
        || trimmed.eq_ignore_ascii_case("NULL")
}

/// If the `License` field of a wheel has a license text and not the name of a license.
pub(crate) fn is_license_text(license: &str) -> bool {
    is_multiline(license) || license.chars().count() > MAX_CONCISE_LICENSE_NAME_CHARS
}

pub(crate) fn resolve_conda_license(raw: Option<&str>) -> Option<Licenses> {
    let value = raw?.trim();
    if is_placeholder_license(value) {
        return None;
    }
    Some(Licenses(vec![parse_spdx_or_named(value)]))
}

pub(crate) fn resolve_pypi_license(metadata: &PypiLicenseMetadata) -> Option<Licenses> {
    if let Some(expr) = metadata.license_expression.as_deref() {
        let trimmed = expr.trim();
        if !is_placeholder_license(trimmed) {
            return Some(Licenses(vec![parse_spdx_or_named(trimmed)]));
        }
    }

    let classifier_licenses = parse_license_classifiers(&metadata.classifiers);

    if let Some(raw_license) = metadata.license.as_deref() {
        let trimmed = raw_license.trim();
        if !is_placeholder_license(trimmed) {
            if !is_multiline(trimmed)
                && let Some(choice) = parse_spdx(trimmed)
            {
                return Some(Licenses(vec![choice]));
            }

            if !is_license_text(trimmed) {
                if !classifier_licenses.is_empty()
                    && classifier_licenses.iter().all(is_spdx_id_choice)
                {
                    return Some(Licenses(classifier_licenses));
                }
                return Some(Licenses(vec![LicenseChoice::License(
                    License::named_license(trimmed),
                )]));
            }

            if !classifier_licenses.is_empty() {
                return Some(Licenses(classifier_licenses));
            }

            return Some(Licenses(vec![license_with_text(trimmed)]));
        }
    }

    if !classifier_licenses.is_empty() {
        return Some(Licenses(classifier_licenses));
    }

    let from_files: Vec<LicenseChoice> = metadata
        .license_files
        .iter()
        .map(|text| text.trim())
        .filter(|text| !is_placeholder_license(text))
        .map(license_with_text)
        .collect();
    (!from_files.is_empty()).then_some(Licenses(from_files))
}

fn is_multiline(license: &str) -> bool {
    license.contains(['\n', '\r'])
}

/// Each license that a wheel states. The expression, the classifiers, and the `License` field count
/// together, because one of them can have a limit that the others do not have. Of a `License` field with a
/// complete text, the first line counts.
pub(crate) fn licenses_of_wheel(metadata: &PypiLicenseMetadata) -> Vec<String> {
    let stated = |raw: &Option<String>| {
        let raw = raw.as_deref().map(str::trim);
        raw.filter(|raw| !is_placeholder_license(raw))
            .map(str::to_string)
    };
    let classifiers = parse_license_classifiers(&metadata.classifiers);
    let mut licenses: Vec<String> = stated(&metadata.license_expression)
        .into_iter()
        .chain(classifiers.iter().map(name_of_choice))
        .collect();
    if let Some(license) = stated(&metadata.license) {
        if parse_spdx(&license).is_some() || !is_license_text(&license) {
            licenses.push(license);
        } else {
            // The parser of the metadata joins the lines, and two spaces stay of an empty line.
            let title = license.split(['\n', '\r']).next().unwrap_or_default();
            let title = title.split("  ").next().unwrap_or_default();
            licenses.push(truncate_chars(title, MAX_CONCISE_LICENSE_NAME_CHARS));
        }
    }
    licenses
}

fn name_of_choice(choice: &LicenseChoice) -> String {
    match choice {
        LicenseChoice::Expression(expression) => expression.to_string(),
        LicenseChoice::License(license) => match &license.license_identifier {
            LicenseIdentifier::SpdxId(id) => id.to_string(),
            LicenseIdentifier::Name(name) => name.to_string(),
        },
    }
}

fn license_with_text(text: &str) -> LicenseChoice {
    let title = first_non_empty_line(text)
        .map(|line| truncate_chars(line, MAX_CONCISE_LICENSE_NAME_CHARS))
        .unwrap_or_else(|| "Declared license text".to_string());
    let mut license = License::named_license(&title);
    license.text = Some(AttachedText {
        content_type: Some(NormalizedString::new("text/plain")),
        encoding: None,
        content: normalize_line_endings(text),
    });
    LicenseChoice::License(license)
}

fn exact_spdx_license_id(value: &str) -> Option<&'static str> {
    // `spdx::license_id` strips trailing `+` characters; require an exact match so non-GNU `+`
    // strings (`Apache-2.0+`, `BSD-3-Clause+`) become SPDX expressions while deprecated GNU `+`
    // strings (`GPL-2.0+`) stay literal named licenses without losing `+`.
    spdx::license_id(value)
        .filter(|id| id.name == value)
        .map(|id| id.name)
}

fn parse_spdx(value: &str) -> Option<LicenseChoice> {
    let trimmed = value.trim();
    if let Some(name) = exact_spdx_license_id(trimmed)
        && SpdxIdentifier::try_from(name.to_string()).is_ok()
    {
        return Some(LicenseChoice::License(License::license_id(name)));
    }
    if let Ok(expression) = SpdxExpression::try_from(trimmed.to_string()) {
        return Some(LicenseChoice::Expression(expression));
    }
    None
}

fn parse_spdx_or_named(value: &str) -> LicenseChoice {
    let trimmed = value.trim();
    parse_spdx(trimmed).unwrap_or_else(|| LicenseChoice::License(License::named_license(trimmed)))
}

fn is_spdx_id_choice(choice: &LicenseChoice) -> bool {
    matches!(
        choice,
        LicenseChoice::License(License {
            license_identifier: LicenseIdentifier::SpdxId(_),
            ..
        })
    )
}

fn parse_license_classifiers(classifiers: &[String]) -> Vec<LicenseChoice> {
    let mut deduped: BTreeMap<(u8, String), LicenseChoice> = BTreeMap::new();
    for raw in classifiers {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("License ::") else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("OSI Approved") {
            continue;
        }
        if let Some(spdx_id) = map_osi_trove_classifier_to_spdx(trimmed) {
            deduped.insert(
                (0, spdx_id.to_string()),
                LicenseChoice::License(License::license_id(spdx_id)),
            );
            continue;
        }
        let leaf = rest
            .rsplit("::")
            .next()
            .map(str::trim)
            .filter(|part| !part.is_empty() && !is_placeholder_license(part));
        if let Some(name) = leaf {
            let normalized = NormalizedString::new(name);
            deduped.insert(
                (1, normalized.to_string()),
                LicenseChoice::License(License::named_license(normalized.as_ref())),
            );
        }
    }
    deduped.into_values().collect()
}

fn map_osi_trove_classifier_to_spdx(classifier: &str) -> Option<&'static str> {
    match classifier {
        "License :: OSI Approved :: MIT License" => Some("MIT"),
        "License :: OSI Approved :: ISC License (ISCL)" => Some("ISC"),
        "License :: OSI Approved :: Mozilla Public License 2.0 (MPL 2.0)" => Some("MPL-2.0"),
        "License :: OSI Approved :: Mozilla Public License 1.1 (MPL 1.1)" => Some("MPL-1.1"),
        "License :: OSI Approved :: Python Software Foundation License" => Some("PSF-2.0"),
        "License :: OSI Approved :: GNU General Public License v3 (GPLv3)" => Some("GPL-3.0-only"),
        "License :: OSI Approved :: GNU General Public License v3 or later (GPLv3+)" => {
            Some("GPL-3.0-or-later")
        }
        "License :: OSI Approved :: GNU General Public License v2 (GPLv2)" => Some("GPL-2.0-only"),
        "License :: OSI Approved :: GNU General Public License v2 or later (GPLv2+)" => {
            Some("GPL-2.0-or-later")
        }
        "License :: OSI Approved :: GNU Lesser General Public License v3 (LGPLv3)" => {
            Some("LGPL-3.0-only")
        }
        "License :: OSI Approved :: GNU Lesser General Public License v3 or later (LGPLv3+)" => {
            Some("LGPL-3.0-or-later")
        }
        "License :: OSI Approved :: GNU Affero General Public License v3" => Some("AGPL-3.0-only"),
        "License :: OSI Approved :: GNU Affero General Public License v3 or later (AGPLv3+)" => {
            Some("AGPL-3.0-or-later")
        }
        "License :: OSI Approved :: zlib/libpng License" => Some("Zlib"),
        "License :: OSI Approved :: Boost Software License 1.0 (BSL-1.0)" => Some("BSL-1.0"),
        "License :: OSI Approved :: The Unlicense (Unlicense)" => Some("Unlicense"),
        "License :: OSI Approved :: Zero-Clause BSD (0BSD)" => Some("0BSD"),
        "License :: OSI Approved :: Eclipse Public License 2.0 (EPL-2.0)" => Some("EPL-2.0"),
        "License :: OSI Approved :: Eclipse Public License 1.0 (EPL-1.0)" => Some("EPL-1.0"),
        _ => None,
    }
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = input.chars().take(keep).collect();
    if max_chars >= 3 {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn normalize_line_endings(input: &str) -> String {
    input.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyclonedx_bom::models::bom::SpecVersion;
    use cyclonedx_bom::validation::Validate;

    #[test]
    fn conda_spdx_id_expression_and_named_licenses_validate() {
        let samples = [
            ("MIT", true, false),
            ("BSD-3-Clause", true, false),
            ("GPL-2.0+", false, false),
            ("GPL-3.0-only WITH GCC-exception-3.1", false, true),
            ("Apache-2.0+", false, true),
            ("BSD-3-Clause+", false, true),
            ("LicenseRef-libglvnd", false, true),
            ("GPL-2.0-only OR FTL", false, true),
            ("BSD", false, false),
            ("MIT+++", false, false),
            ("LGPL-2.1-only or MPL-1.1", false, true),
            (
                "LGPL-2.0-or-later AND LGPL-2.0-or-later WITH exceptions AND GPL-2.0-or-later",
                false,
                false,
            ),
        ];

        for (raw, expect_id, expect_expr) in samples {
            let licenses = resolve_conda_license(Some(raw)).expect("should resolve");
            let validation = licenses.validate_version(SpecVersion::V1_6);
            assert!(
                validation.passed(),
                "license {raw:?} failed CycloneDX 1.6 validation: {validation:?}"
            );
            assert_eq!(licenses.0.len(), 1);
            match &licenses.0[0] {
                LicenseChoice::License(lic) => {
                    assert!(!expect_expr, "expected expression for {raw:?}");
                    match &lic.license_identifier {
                        LicenseIdentifier::SpdxId(id) => {
                            assert!(expect_id, "unexpected spdx id {id} for {raw:?}");
                            assert_eq!(id.to_string(), raw);
                        }
                        LicenseIdentifier::Name(name) => {
                            assert!(!expect_id, "expected spdx id for {raw:?}, got name {name}");
                            assert_eq!(name.to_string(), raw);
                        }
                    }
                }
                LicenseChoice::Expression(expr) => {
                    assert!(expect_expr, "unexpected expression for {raw:?}");
                    assert_eq!(expr.to_string(), raw);
                }
            }
        }
    }

    #[test]
    fn ambiguous_trove_classifiers_remain_named_licenses() {
        for classifier in [
            "License :: OSI Approved :: GNU Lesser General Public License v2 (LGPLv2)",
            "License :: OSI Approved :: GNU Lesser General Public License v2 or later (LGPLv2+)",
            "License :: OSI Approved :: Artistic License",
            "License :: OSI Approved :: BSD License",
            "License :: OSI Approved :: Apache Software License",
        ] {
            let licenses = resolve_pypi_license(&PypiLicenseMetadata {
                license_expression: None,
                license: None,
                classifiers: vec![classifier.to_string()],
                license_files: Vec::new(),
            })
            .expect("ambiguous classifier must resolve as named license");
            assert!(licenses.validate_version(SpecVersion::V1_6).passed());
            match &licenses.0[0] {
                LicenseChoice::License(lic) => assert!(
                    matches!(lic.license_identifier, LicenseIdentifier::Name(_)),
                    "ambiguous classifier {classifier:?} must stay a named license, got {lic:?}"
                ),
                LicenseChoice::Expression(expr) => {
                    panic!("unexpected expression {expr:?} for {classifier:?}");
                }
            }
        }
    }

    #[test]
    fn placeholders_and_bare_osi_classifier_fail_resolution() {
        for placeholder in [
            "",
            "   ",
            "UNKNOWN",
            "unknown",
            "None",
            "N/A",
            "NOASSERTION",
        ] {
            assert!(
                resolve_conda_license(Some(placeholder)).is_none(),
                "conda placeholder {placeholder:?} must not resolve"
            );
            assert!(
                resolve_pypi_license(&PypiLicenseMetadata {
                    license_expression: None,
                    license: Some(placeholder.to_string()),
                    classifiers: vec!["License :: OSI Approved".to_string()],
                    license_files: Vec::new(),
                })
                .is_none(),
                "pypi placeholder {placeholder:?} must not resolve"
            );
        }
    }

    #[test]
    fn long_single_line_spdx_expression_is_not_truncated_and_prose_cap_fits_limit() {
        let long_expr = "MIT AND Apache-2.0 AND BSD-3-Clause AND BSD-2-Clause AND ISC AND Zlib AND MPL-2.0 AND LGPL-2.1-or-later AND GPL-3.0-or-later";
        assert!(long_expr.chars().count() > MAX_CONCISE_LICENSE_NAME_CHARS);
        let licenses = resolve_pypi_license(&PypiLicenseMetadata {
            license_expression: None,
            license: Some(long_expr.to_string()),
            classifiers: Vec::new(),
            license_files: Vec::new(),
        })
        .expect("long SPDX expression must resolve");
        assert!(licenses.validate_version(SpecVersion::V1_6).passed());
        match &licenses.0[0] {
            LicenseChoice::Expression(expr) => assert_eq!(expr.to_string(), long_expr),
            LicenseChoice::License(lic) => {
                panic!("long SPDX expression misclassified as license: {lic:?}");
            }
        }

        let long_prose = "Custom License Title ".repeat(10);
        let prose_licenses = resolve_pypi_license(&PypiLicenseMetadata {
            license_expression: None,
            license: Some(long_prose),
            classifiers: Vec::new(),
            license_files: Vec::new(),
        })
        .expect("long prose must resolve");
        match &prose_licenses.0[0] {
            LicenseChoice::License(lic) => match &lic.license_identifier {
                LicenseIdentifier::Name(name) => {
                    assert!(
                        name.chars().count() <= MAX_CONCISE_LICENSE_NAME_CHARS,
                        "truncated title exceeded cap: {} chars",
                        name.chars().count()
                    );
                    assert!(name.ends_with("..."));
                }
                LicenseIdentifier::SpdxId(_) => panic!("expected named license"),
            },
            LicenseChoice::Expression(_) => panic!("expected named license"),
        }
    }

    #[test]
    fn pypi_license_priority_handles_pep639_classifiers_and_multiline_text() {
        let pep639 = resolve_pypi_license(&PypiLicenseMetadata {
            license_expression: Some("LicenseRef-NVIDIA-Proprietary".to_string()),
            license: Some("BSD".to_string()),
            classifiers: vec!["License :: OSI Approved :: MIT License".to_string()],
            license_files: Vec::new(),
        })
        .expect("pep639 must resolve");
        assert!(matches!(pep639.0[0], LicenseChoice::Expression(_)));
        assert!(pep639.validate_version(SpecVersion::V1_6).passed());

        let single_with_osi = resolve_pypi_license(&PypiLicenseMetadata {
            license_expression: None,
            license: Some("MIT License".to_string()),
            classifiers: vec!["License :: OSI Approved :: MIT License".to_string()],
            license_files: Vec::new(),
        })
        .expect("single + osi classifier must resolve");
        assert!(is_spdx_id_choice(&single_with_osi.0[0]));

        let multiline_no_cls = resolve_pypi_license(&PypiLicenseMetadata {
            license_expression: None,
            license: Some("BSD 3-Clause License\n\nCopyright (c) Example".to_string()),
            classifiers: Vec::new(),
            license_files: Vec::new(),
        })
        .expect("multiline without classifier must resolve");
        assert!(
            multiline_no_cls
                .validate_version(SpecVersion::V1_6)
                .passed()
        );
        match &multiline_no_cls.0[0] {
            LicenseChoice::License(lic) => {
                assert_eq!(
                    lic.license_identifier,
                    LicenseIdentifier::Name(NormalizedString::new("BSD 3-Clause License"))
                );
                assert!(lic.text.is_some());
            }
            LicenseChoice::Expression(_) => panic!("expected named license with text"),
        }
    }
}
