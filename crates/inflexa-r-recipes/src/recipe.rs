use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

/// The R version that the recipes build against, as the issue and
/// `ARCHITECTURE.md` settle it. The catalog pins the same version in `pixi.toml`.
pub const R_BASE_SPEC: &str = "r-base ==4.6.2";

/// The series of `R_BASE_SPEC`, such as `4.6`, which conda-forge calls `r_base`.
pub fn r_base_series() -> &'static str {
    let version = R_BASE_SPEC.trim_start_matches(|c: char| !c.is_ascii_digit());
    version
        .rsplit_once('.')
        .map_or(version, |(series, _)| series)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recipe {
    pub package: PackageHeader,
    pub source: Vec<Source>,
    pub build: Build,
    pub requirements: Requirements,
    pub tests: Vec<Test>,
    pub about: About,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageHeader {
    pub name: String,
    pub version: String,
}

/// A source entry. `Conditional` is the `if: / then:` map of rattler-build that
/// selects list items per platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Source {
    Url(UrlSource),
    Git(GitSource),
    Conditional(Conditional),
}

/// The address of the package, which is the first source.
pub fn address(sources: &[Source]) -> String {
    match sources.first() {
        Some(Source::Url(source)) => source.url.first().cloned().unwrap_or_default(),
        Some(Source::Git(source)) => format!("{}@{}", source.git, source.rev),
        Some(Source::Conditional(of)) => address(&of.then),
        None => String::new(),
    }
}

impl From<UrlSource> for Source {
    fn from(url: UrlSource) -> Self {
        Self::Url(url)
    }
}

impl From<GitSource> for Source {
    fn from(git: GitSource) -> Self {
        Self::Git(git)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UrlSource {
    pub url: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_directory: Option<String>,
    /// The patches of the recipe directory, in the order to apply.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitSource {
    pub git: String,
    pub rev: String,
    /// The patches of the recipe directory, in the order to apply.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conditional {
    #[serde(rename = "if")]
    pub condition: String,
    pub then: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Build {
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub noarch: Option<String>,
    pub script: Script,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_linking: Option<DynamicLinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<PackageFiles>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Script {
    /// The commands of the build, in order. rattler-build writes a list as a
    /// script with one command per line.
    Commands(Vec<String>),
    /// A script of the recipe directory.
    File {
        file: String,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DynamicLinking {
    pub rpaths: Vec<String>,
}

/// The globs of the new files of the prefix that stay out of the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageFiles {
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Requirements {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub build: Vec<String>,
    pub host: Vec<String>,
    pub run: Vec<String>,
}

/// One item of `tests`: a `script` test of shell commands that run in the
/// built prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Test {
    pub script: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct About {
    pub homepage: String,
    pub license: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub license_file: Vec<String>,
    pub summary: String,
    pub description: String,
}

impl Requirements {
    /// The requirements that a solver can read before the build. The version
    /// of a `pin_compatible` is the one of the host environment, thus only its
    /// name stays.
    pub fn for_solver(&self) -> SolverRequirements {
        let plain = |requirements: &[String]| {
            requirements
                .iter()
                .filter_map(|requirement| match requirement.strip_prefix("${{ ") {
                    None => Some(requirement.clone()),
                    Some(call) => call
                        .strip_prefix("pin_compatible('")
                        .and_then(|call| call.split_once('\''))
                        .map(|(name, _)| name.to_string()),
                })
                .collect()
        };
        SolverRequirements {
            host: plain(&self.host),
            run: plain(&self.run),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SolverRequirements {
    pub host: Vec<String>,
    pub run: Vec<String>,
}

impl fmt::Display for Recipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let yaml = serde_saphyr::to_string(self).map_err(|_| fmt::Error)?;
        f.write_str(&yaml)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Recipe {
        Recipe {
            package: PackageHeader {
                name: "r-v8".to_string(),
                version: "8.3.0".to_string(),
            },
            source: vec![
                Source::Url(UrlSource {
                    url: vec![
                        "https://cran.r-project.org/src/contrib/V8_8.3.0.tar.gz".to_string(),
                        "https://cran.r-project.org/src/contrib/Archive/V8/V8_8.3.0.tar.gz"
                            .to_string(),
                    ],
                    sha256: Some("abc".to_string()),
                    target_directory: None,
                    patches: Vec::new(),
                }),
                Source::Conditional(Conditional {
                    condition: "linux and x86_64".to_string(),
                    then: vec![Source::Url(UrlSource {
                        url: vec![
                            "https://github.com/jeroen/build-v8-static/releases/download/12.4.254.21/v8-debian-11-amd64.tar.gz".to_string(),
                        ],
                        sha256: Some("6b3c".to_string()),
                        target_directory: Some(".deps".to_string()),
                        patches: Vec::new(),
                    })],
                }),
            ],
            build: Build {
                number: 0,
                noarch: None,
                script: Script::Commands(vec![
                    "export V8_PKG_CFLAGS=\"-I$PWD/.deps/include\"".to_string(),
                    "export V8_PKG_LIBS=\"-L$PWD/.deps/lib -lv8_monolith\"".to_string(),
                    "R CMD INSTALL .".to_string(),
                ]),
                dynamic_linking: Some(DynamicLinking {
                    rpaths: vec!["lib/R/lib/".to_string(), "lib/".to_string()],
                }),
                files: None,
            },
            requirements: Requirements {
                build: vec![
                    "${{ compiler('c') }}".to_string(),
                    "${{ compiler('cxx') }}".to_string(),
                    "make".to_string(),
                ],
                host: vec![
                    R_BASE_SPEC.to_string(),
                    "r-rcpp >=0.12.12".to_string(),
                    "jags".to_string(),
                ],
                run: vec![R_BASE_SPEC.to_string(), "r-rcpp >=0.12.12".to_string()],
            },
            tests: vec![Test {
                script: vec!["R -e \"library('V8')\"".to_string()],
            }],
            about: About {
                homepage: "https://github.com/jeroen/v8".to_string(),
                license: "MIT".to_string(),
                license_file: vec!["LICENSE".to_string()],
                summary: "Embedded JavaScript".to_string(),
                description: "An R interface to V8: with a colon.\nIt runs JavaScript.".to_string(),
            },
        }
    }

    fn parse(yaml: &str) -> serde_json::Value {
        serde_saphyr::from_str(yaml).expect("valid YAML")
    }

    fn same_tree(recipe: &Recipe) {
        let yaml = recipe.to_string();
        assert_eq!(
            parse(&yaml),
            serde_json::to_value(recipe).expect("serializes"),
            "{yaml}"
        );
    }

    #[test]
    fn emits_the_sections_in_block_style() {
        let yaml = sample().to_string();
        for needle in [
            "package:\n  name: r-v8\n",
            "source:\n- url:\n  - https://cran.r-project.org/src/contrib/V8_8.3.0.tar.gz\n  - https://cran.r-project.org/src/contrib/Archive/V8/V8_8.3.0.tar.gz\n  sha256: abc\n",
            "- if: linux and x86_64\n  then:\n  - url:\n",
            "    sha256: 6b3c\n    target_directory: .deps\n",
            "build:\n  number: 0\n  script:\n  - export V8_PKG_CFLAGS=\"-I$PWD/.deps/include\"\n  - export V8_PKG_LIBS=\"-L$PWD/.deps/lib -lv8_monolith\"\n  - R CMD INSTALL .\n  dynamic_linking:\n    rpaths:\n    - lib/R/lib/\n    - lib/\n",
            "requirements:\n  build:\n  - ${{ compiler('c') }}\n  - ${{ compiler('cxx') }}\n  - make\n  host:\n  - r-base ==4.6.2\n  - r-rcpp >=0.12.12\n  - jags\n  run:\n  - r-base ==4.6.2\n  - r-rcpp >=0.12.12\n",
            "tests:\n- script:\n  - R -e \"library('V8')\"\n",
            "about:\n  homepage: https://github.com/jeroen/v8\n  license: MIT\n  license_file:\n  - LICENSE\n  summary: Embedded JavaScript\n",
        ] {
            assert!(yaml.contains(needle), "missing {needle:?} in:\n{yaml}");
        }
        same_tree(&sample());
    }

    /// A version that reads as a number, a text with an indented line or a
    /// tab, and a Jinja expression stay strings.
    #[test]
    fn strings_stay_strings() {
        let recipe = Recipe {
            package: PackageHeader {
                name: "r-alpha".to_string(),
                version: "1.25".to_string(),
            },
            about: About {
                description: "first\n  indented line\ntab\tline".to_string(),
                summary: "${{ compiler('c') }}: yes".to_string(),
                ..sample().about
            },
            ..sample()
        };
        let parsed = parse(&recipe.to_string());
        assert_eq!(
            parsed["package"]["version"],
            serde_json::json!("1.25"),
            "{}",
            recipe
        );
        assert_eq!(
            parsed["about"]["description"],
            serde_json::json!("first\n  indented line\ntab\tline")
        );
        assert_eq!(
            parsed["about"]["summary"],
            serde_json::json!("${{ compiler('c') }}: yes")
        );
    }

    #[test]
    fn noarch_and_empty_sections_are_written_compactly() {
        let recipe = Recipe {
            source: vec![Source::Git(GitSource {
                git: "https://git.bioconductor.org/packages/DEP".to_string(),
                rev: "251eef42dac5d6e648742ab8b79b8322d6218533".to_string(),
                patches: Vec::new(),
            })],
            build: Build {
                number: 0,
                noarch: Some("generic".to_string()),
                script: Script::Commands(vec!["R CMD INSTALL .".to_string()]),
                dynamic_linking: None,
                files: None,
            },
            requirements: Requirements {
                build: Vec::new(),
                host: vec![R_BASE_SPEC.to_string()],
                run: vec![R_BASE_SPEC.to_string()],
            },
            about: About {
                license_file: Vec::new(),
                description: "One line.".to_string(),
                ..sample().about
            },
            ..sample()
        };
        let yaml = recipe.to_string();
        assert!(yaml.contains("  noarch: generic\n"), "{yaml}");
        assert!(
            yaml.contains("source:\n- git: https://git.bioconductor.org/packages/DEP\n  rev: 251eef42dac5d6e648742ab8b79b8322d6218533\n"),
            "{yaml}"
        );
        assert!(yaml.contains("  script:\n  - R CMD INSTALL .\n"), "{yaml}");
        assert!(!yaml.contains("dynamic_linking"), "{yaml}");
        assert!(!yaml.contains("license_file"), "{yaml}");
        assert!(!yaml.contains("sha256"), "{yaml}");
        assert!(yaml.contains("  description: One line.\n"), "{yaml}");
        same_tree(&recipe);
    }
}
