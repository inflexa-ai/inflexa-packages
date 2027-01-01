use std::collections::{BTreeMap, BTreeSet};

use inflexa_catalog::r_lock::{LockedPackage, LockedSource, conda_version};

use crate::dcf::{Dependency, Description, is_base_package};
use crate::error::{RecipeError, Result};
use inflexa_catalog::r_sources::{GitSource, GithubSource};

/// The three repositories of a Bioconductor release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiocRepo {
    Software,
    Annotation,
    Experiment,
}

/// The path segment of the Bioconductor repository under its version.
pub fn bioc_path(repo: BiocRepo) -> &'static str {
    match repo {
        BiocRepo::Software => "bioc",
        BiocRepo::Annotation => "data/annotation",
        BiocRepo::Experiment => "data/experiment",
    }
}

/// Where a package of the closure comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Cran,
    Bioc(BiocRepo),
    /// A root that the CRAN index lacks, or the older version of a dependency that lost a name: a file of
    /// `https://cran.r-project.org/src/contrib/Archive/<name>/`.
    CranArchive {
        file: String,
    },
    GitHub {
        repo: String,
        subdir: Option<String>,
        commit: String,
    },
    Git {
        url: String,
        subdir: Option<String>,
        commit: String,
    },
}

impl Origin {
    /// The path of a file of the package directory, from the root of the repository.
    pub fn path_of(&self, name: &str) -> String {
        match self {
            Self::GitHub { subdir, .. } | Self::Git { subdir, .. } => subdir
                .as_ref()
                .map_or_else(|| name.to_string(), |subdir| format!("{subdir}/{name}")),
            Self::Cran | Self::Bioc(_) | Self::CranArchive { .. } => name.to_string(),
        }
    }
}

/// The packages that `PACKAGES` gives, by lowercase name.
pub type Index = BTreeMap<String, IndexSlot>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSlot {
    pub origin: Origin,
    pub entry: crate::dcf::IndexEntry,
}

/// A package whose `DESCRIPTION` was read at a pinned commit, or from the
/// CRAN archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitPackage {
    pub origin: Origin,
    pub description: Description,
    /// Whether the package directory has a `src` entry, of any type.
    pub has_src: bool,
}

/// A root of the closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Root {
    /// A name of the CRAN index, or of the CRAN archive when the run read it.
    Cran(String),
    /// A name of the Bioconductor indexes.
    Bioc(String),
    /// A name that an explicit source gives (lowercase key).
    Explicit(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// The conda version: `-` is `_`.
    pub version: String,
    /// The version as R writes it, for the file name of the source archive.
    pub r_version: String,
    pub origin: Origin,
    /// The `MD5sum` of the `PACKAGES` record, to check the downloaded archive.
    pub md5sum: Option<String>,
    pub depends: Vec<Dependency>,
    pub imports: Vec<Dependency>,
    pub linking_to: Vec<Dependency>,
    /// What a repair and the `NAMESPACE` add to `Imports`, and the bound of a dependency that lost a name.
    pub undeclared: Vec<Dependency>,
    pub needed_by: BTreeSet<String>,
}

impl From<&LockedPackage> for Package {
    fn from(row: &LockedPackage) -> Self {
        Self {
            name: row.name.clone(),
            version: conda_version(&row.version),
            r_version: row.version.clone(),
            origin: match &row.source {
                LockedSource::Cran(_) => Origin::Cran,
                LockedSource::Bioc(_) => Origin::Bioc(BiocRepo::Software),
                LockedSource::BiocAnnotation(_) => Origin::Bioc(BiocRepo::Annotation),
                LockedSource::BiocExperiment(_) => Origin::Bioc(BiocRepo::Experiment),
                LockedSource::Github(entry) => Origin::from(entry),
                LockedSource::Git(entry) => Origin::from(entry),
            },
            md5sum: None,
            depends: row.depends.clone(),
            imports: row.imports.clone(),
            linking_to: row.linking_to.clone(),
            undeclared: Vec::new(),
            needed_by: BTreeSet::new(),
        }
    }
}

impl From<&GithubSource> for Origin {
    fn from(entry: &GithubSource) -> Self {
        Self::GitHub {
            repo: entry.repo.clone(),
            subdir: entry.subdir.clone(),
            commit: entry.commit.clone(),
        }
    }
}

impl From<&GitSource> for Origin {
    fn from(entry: &GitSource) -> Self {
        Self::Git {
            url: entry.url.clone(),
            subdir: entry.subdir.clone(),
            commit: entry.commit.clone(),
        }
    }
}

impl Package {
    pub(crate) fn dependencies(&self) -> impl Iterator<Item = &Dependency> {
        self.depends
            .iter()
            .chain(&self.imports)
            .chain(&self.linking_to)
            .chain(&self.undeclared)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Closure {
    pub packages: BTreeMap<String, Package>,
}

impl Closure {
    pub fn get(&self, name_key: &str) -> Option<&Package> {
        self.packages.get(name_key)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Package> {
        self.packages.values()
    }

    /// Each constraint that the closure does not satisfy, as the package that
    /// has it, the dependency, and the package that is there.
    pub fn violations(&self) -> Result<Vec<(&Package, &Dependency, &Package)>> {
        let mut violations = Vec::new();
        for package in self.iter() {
            for dependency in package.dependencies() {
                let Some(needed) = self.get(&dependency.name.to_ascii_lowercase()) else {
                    continue;
                };
                let satisfied = dependency
                    .is_satisfied_by(&needed.version)
                    .map_err(|detail| {
                        RecipeError::source(format!(
                            "{} needs {dependency}: {detail}",
                            package.name
                        ))
                    })?;
                if !satisfied {
                    violations.push((package, dependency, needed));
                }
            }
        }
        Ok(violations)
    }
}

/// The dependencies that no source gives, with the packages that need them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unresolved {
    pub missing: BTreeMap<String, BTreeSet<String>>,
}

impl Unresolved {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.missing.keys().map(String::as_str)
    }
}

impl From<Unresolved> for RecipeError {
    fn from(unresolved: Unresolved) -> Self {
        let detail = unresolved
            .missing
            .iter()
            .map(|(name, needed_by)| {
                let mut needed_by: Vec<&str> = needed_by.iter().map(String::as_str).collect();
                needed_by.sort_unstable();
                if needed_by.is_empty() {
                    format!("{name} (a root)")
                } else {
                    format!("{name} (needed by {})", needed_by.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        RecipeError::Unresolved { missing: detail }
    }
}

impl std::fmt::Display for Unresolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let error: RecipeError = self.clone().into();
        write!(f, "{error}")
    }
}

/// The inputs of the resolution: the locked packages, the indexes, and the
/// explicit sources, all by lowercase name. A locked package hides each other
/// record of its name.
pub struct Resolver<'a> {
    pub locked: &'a BTreeMap<String, Package>,
    pub cran: &'a Index,
    pub bioc: &'a Index,
    pub explicit: &'a BTreeMap<String, ExplicitPackage>,
    /// The dependencies that a repair or its `NAMESPACE` gives a package.
    pub undeclared: &'a BTreeMap<String, Vec<Dependency>>,
}

impl Resolver<'_> {
    /// Resolve the closure of `roots` over `Depends`, `Imports`, and
    /// `LinkingTo`. An explicit source wins over an index for a dependency.
    pub fn resolve(&self, roots: &[Root]) -> std::result::Result<Closure, Unresolved> {
        let mut packages: BTreeMap<String, Package> = BTreeMap::new();
        let mut missing: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut queue: Vec<String> = Vec::new();

        for root in roots {
            let key = match root {
                Root::Cran(name) | Root::Bioc(name) | Root::Explicit(name) => {
                    name.to_ascii_lowercase()
                }
            };
            match self.lookup_root(root, &key) {
                Some(package) => {
                    packages.insert(key.clone(), package);
                    queue.push(key);
                }
                None => {
                    missing.entry(key).or_default();
                }
            }
        }

        while let Some(key) = queue.pop() {
            let Some(dependencies) = packages
                .get(&key)
                .map(|package| package.dependencies().cloned().collect::<Vec<_>>())
            else {
                continue;
            };
            for dependency in dependencies {
                let dep_key = dependency.name.to_ascii_lowercase();
                if is_base_package(&dep_key) {
                    continue;
                }
                if let Some(package) = packages.get_mut(&dep_key) {
                    package.needed_by.insert(key.clone());
                    continue;
                }
                match self.lookup_dependency(&dep_key) {
                    Some(mut package) => {
                        package.needed_by.insert(key.clone());
                        packages.insert(dep_key.clone(), package);
                        queue.push(dep_key);
                    }
                    None => {
                        missing.entry(dep_key).or_default().insert(key.clone());
                    }
                }
            }
        }

        if !missing.is_empty() {
            return Err(Unresolved { missing });
        }

        Ok(Closure { packages })
    }

    /// A root resolves in the index that the operator named, or in the
    /// explicit sources. `key` is the lowercase name of the root.
    fn lookup_root(&self, root: &Root, key: &str) -> Option<Package> {
        if let Some(package) = self.locked.get(key) {
            return Some(package.clone());
        }
        match root {
            Root::Cran(_) => self.index_package(self.cran, key).or_else(|| {
                self.explicit_package(key)
                    .filter(|package| matches!(package.origin, Origin::CranArchive { .. }))
            }),
            Root::Bioc(_) => self.index_package(self.bioc, key),
            Root::Explicit(_) => self.explicit_package(key),
        }
    }

    /// A dependency resolves in the locked packages, then in the explicit
    /// sources, then in CRAN, then in Bioconductor.
    fn lookup_dependency(&self, key: &str) -> Option<Package> {
        self.locked
            .get(key)
            .cloned()
            .or_else(|| self.explicit_package(key))
            .or_else(|| self.index_package(self.cran, key))
            .or_else(|| self.index_package(self.bioc, key))
    }

    fn explicit_package(&self, key: &str) -> Option<Package> {
        let explicit = self.explicit.get(key)?;
        let description = &explicit.description;
        Some(Package {
            name: description.name.clone(),
            version: description.version.clone(),
            r_version: description.r_version.clone(),
            origin: explicit.origin.clone(),
            md5sum: None,
            depends: description.depends.clone(),
            imports: description.imports.clone(),
            linking_to: description.linking_to.clone(),
            undeclared: self.undeclared.get(key).cloned().unwrap_or_default(),
            needed_by: BTreeSet::new(),
        })
    }

    fn index_package(&self, index: &Index, key: &str) -> Option<Package> {
        let slot = index.get(key)?;
        Some(Package {
            name: slot.entry.name.clone(),
            version: slot.entry.version.clone(),
            r_version: slot.entry.r_version.clone(),
            origin: slot.origin.clone(),
            md5sum: slot.entry.md5sum.clone(),
            depends: slot.entry.depends.clone(),
            imports: slot.entry.imports.clone(),
            linking_to: slot.entry.linking_to.clone(),
            undeclared: self.undeclared.get(key).cloned().unwrap_or_default(),
            needed_by: BTreeSet::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dcf::parse_index;

    fn cran() -> Index {
        let entries = parse_index(
            "\
Package: rjags
Version: 5-6
Depends: R (>= 2.14.0), coda (>= 0.13)
Imports: methods
License: GPL (== 2)
NeedsCompilation: yes

Package: coda
Version: 0.19-4
Imports: stats, utils, MASS
License: GPL (>= 2)
NeedsCompilation: no

Package: MASS
Version: 7.3-60
Imports: methods
License: GPL-2 | GPL-3
NeedsCompilation: yes

Package: two
Version: 1.0
Imports: cranshared
NeedsCompilation: no
",
            "cran-PACKAGES",
        )
        .expect("fixture parses");
        entries
            .into_iter()
            .map(|entry| {
                (
                    entry.name.to_ascii_lowercase(),
                    IndexSlot {
                        origin: Origin::Cran,
                        entry,
                    },
                )
            })
            .collect()
    }

    fn bioc() -> Index {
        let entries = parse_index(
            "\
Package: biocpkg
Version: 1.0
Imports: rjags, BiocGenerics
License: Artistic-2.0
NeedsCompilation: no

Package: BiocGenerics
Version: 0.50.0
Depends: R (>= 4.1.0), methods
License: Artistic-2.0
NeedsCompilation: no
",
            "bioc-PACKAGES",
        )
        .expect("fixture parses");
        entries
            .into_iter()
            .map(|entry| {
                (
                    entry.name.to_ascii_lowercase(),
                    IndexSlot {
                        origin: Origin::Bioc(BiocRepo::Software),
                        entry,
                    },
                )
            })
            .collect()
    }

    fn explicit(description: &str, origin: Origin) -> (String, ExplicitPackage) {
        let description = Description::parse(description, "DESCRIPTION").expect("fixture parses");
        let key = description.name.to_ascii_lowercase();
        (
            key.clone(),
            ExplicitPackage {
                origin,
                description,
                has_src: false,
            },
        )
    }

    #[test]
    fn the_closure_follows_depends_imports_and_linkingto_once() {
        let cran = cran();
        let bioc = bioc();
        let explicit = BTreeMap::new();
        let resolver = Resolver {
            locked: &BTreeMap::new(),
            cran: &cran,
            bioc: &bioc,
            explicit: &explicit,
            undeclared: &BTreeMap::new(),
        };
        let closure = resolver
            .resolve(&[
                Root::Cran("rjags".to_string()),
                Root::Bioc("biocpkg".to_string()),
            ])
            .expect("resolves");
        let names: Vec<&str> = closure.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["BiocGenerics", "biocpkg", "coda", "MASS", "rjags"]);
        let coda = closure.get("coda").expect("in closure");
        assert_eq!(coda.needed_by.iter().collect::<Vec<_>>(), ["rjags"]);
        let rjags = closure.get("rjags").expect("in closure");
        assert_eq!(rjags.needed_by.iter().collect::<Vec<_>>(), ["biocpkg"]);
        assert_eq!(coda.version, "0.19_4");
        assert_eq!(coda.origin, Origin::Cran);
    }

    #[test]
    fn an_explicit_source_wins_over_an_index_for_a_dependency() {
        let cran = cran();
        let bioc = bioc();
        let (key, package) = explicit(
            "Package: coda\nTitle: T\nVersion: 9.9\nDescription: D.\nLicense: MIT\nImports: stats\n",
            Origin::GitHub {
                repo: "example/coda".to_string(),
                subdir: None,
                commit: "abc".to_string(),
            },
        );
        let explicit = BTreeMap::from([(key, package)]);
        let resolver = Resolver {
            locked: &BTreeMap::new(),
            cran: &cran,
            bioc: &bioc,
            explicit: &explicit,
            undeclared: &BTreeMap::new(),
        };
        let closure = resolver
            .resolve(&[Root::Cran("rjags".to_string())])
            .expect("resolves");
        let coda = closure.get("coda").expect("in closure");
        assert_eq!(coda.version, "9.9");
        assert!(matches!(coda.origin, Origin::GitHub { .. }));
    }

    #[test]
    fn a_missing_dependency_names_the_packages_that_need_it() {
        let cran = cran();
        let bioc = bioc();
        let explicit = BTreeMap::new();
        let resolver = Resolver {
            locked: &BTreeMap::new(),
            cran: &cran,
            bioc: &bioc,
            explicit: &explicit,
            undeclared: &BTreeMap::new(),
        };
        let err = resolver
            .resolve(&[
                Root::Cran("two".to_string()),
                Root::Cran("nowhere".to_string()),
            ])
            .expect_err("must fail");
        let text = err.to_string();
        assert!(
            text.contains(
                "no source gives these R packages: cranshared (needed by two); nowhere (a root)"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_bioc_root_that_only_cran_has_is_missing() {
        let cran = cran();
        let bioc = bioc();
        let explicit = BTreeMap::new();
        let resolver = Resolver {
            locked: &BTreeMap::new(),
            cran: &cran,
            bioc: &bioc,
            explicit: &explicit,
            undeclared: &BTreeMap::new(),
        };
        let err = resolver
            .resolve(&[Root::Bioc("rjags".to_string())])
            .expect_err("a --bioc root must be in the Bioc index");
        assert!(err.to_string().contains("rjags (a root)"), "{err}");
    }

    /// A root of an index does not resolve in a repository of the same name:
    /// that is a second source, which the run refuses before.
    #[test]
    fn an_index_root_does_not_fall_back_to_an_explicit_source() {
        let cran = cran();
        let bioc = bioc();
        let (key, package) = explicit(
            "Package: onlyexplicit\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
            Origin::GitHub {
                repo: "example/onlyexplicit".to_string(),
                subdir: None,
                commit: "abc".to_string(),
            },
        );
        let explicit = BTreeMap::from([(key, package)]);
        let resolver = Resolver {
            locked: &BTreeMap::new(),
            cran: &cran,
            bioc: &bioc,
            explicit: &explicit,
            undeclared: &BTreeMap::new(),
        };
        let err = resolver
            .resolve(&[Root::Cran("onlyexplicit".to_string())])
            .expect_err("the CRAN index lacks the name");
        assert!(err.to_string().contains("onlyexplicit (a root)"), "{err}");
    }
}
