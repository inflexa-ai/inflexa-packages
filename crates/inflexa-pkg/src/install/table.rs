//! What `check` loads in a prefix, with the packages that own each target.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::elf_audit::{Roots, resolve_pkg_cache};
use crate::error::{PkgError, Result, canonical_dir, sanitize_single_line};
use crate::exceptions::{LoadTarget, load_target};
use crate::load_check::{
    CheckCategory, CheckFailure, InstalledPackages, PrefixReader, RBatches, Targets, conda_files,
    discover_targets, installed_wheel_file, is_no_program, is_program_file, one_line_cause,
    program_of_target, wheel_name,
};
use crate::solve::InstalledEnv;

pub(super) type Packages = BTreeSet<String>;

/// What the check loads: a module, a namespace, or the path of a program.
pub(super) type Target = (CheckCategory, String);

/// The top-level Python folders that a wheel has by mistake.
const SIDE_FOLDERS: [&str; 6] = ["doc", "docs", "example", "examples", "test", "tests"];

/// It is made before the code of a package runs, thus that code cannot change it.
pub(super) struct Table {
    targets: Targets,
    /// The name of each package with a record in the prefix.
    pub(super) packages: Packages,
    /// The files that the search for the targets cannot read.
    pub(super) unread: Vec<CheckFailure>,
    owners: BTreeMap<Target, Packages>,
    /// The packages of each file, also of a file that another package replaced.
    files: BTreeMap<PathBuf, Packages>,
    /// The packages with a program or a top-level module of each normalized name.
    names: HashMap<String, Packages>,
    prefix: PathBuf,
}

pub(super) fn normalized(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn program_key(program: &Path) -> Target {
    (CheckCategory::Cli, program.display().to_string())
}

/// The top-level name of a target.
fn name_of((category, target): &Target) -> String {
    let name = match category {
        CheckCategory::Python => target.split('.').next(),
        CheckCategory::Cli => target.rsplit('/').next(),
        CheckCategory::R => None,
    };
    normalized(name.unwrap_or(target))
}

fn is_started(program: &Path) -> bool {
    let mode = fs::metadata(program).map_or(0, |meta| meta.permissions().mode());
    mode & 0o111 != 0 && is_program_file(program).unwrap_or(false)
}

/// The packages of a file, or of each file below a folder.
fn of_path(files: &BTreeMap<PathBuf, Packages>, path: &Path) -> Packages {
    let below = below(files, path);
    below.flat_map(|(_, packages)| packages.clone()).collect()
}

/// `path` and each file below it, with the packages of each one.
fn below<'a>(
    files: &'a BTreeMap<PathBuf, Packages>,
    path: &'a Path,
) -> impl Iterator<Item = (&'a PathBuf, &'a Packages)> {
    let from_path = files.range(path.to_path_buf()..);
    from_path.take_while(move |(file, _)| file.starts_with(path))
}

/// The packages of a module and of each module below it, because Python loads the parents first.
fn of_module(modules: &BTreeMap<String, Packages>, module: &str) -> Packages {
    let children = format!("{module}.");
    let below = modules.range(children.clone()..);
    let below = below.take_while(|(module, _)| module.starts_with(&children));
    let below = below.map(|(_, packages)| packages);
    let owners = modules.get(module).into_iter().chain(below);
    owners.flatten().cloned().collect()
}

/// Refuse a ready prefix that has other packages than `expected`, before code of a package runs.
pub(super) fn refuse_other_prefix(prefix: &Path, expected: &InstalledEnv) -> Result<()> {
    let prefix = canonical_dir(prefix, "--prefix")?;
    let reader = PrefixReader {
        roots: Roots {
            prefix: &prefix,
            pkg_cache: None,
        },
        category: CheckCategory::Cli,
    };
    let conda = reader.conda_records(&mut Vec::new());
    let installed = InstalledPackages::read(&reader, conda, &mut Vec::new());
    refuse_other_packages(&installed, &prefix, expected)
}

fn refuse_other_packages(
    installed: &InstalledPackages,
    prefix: &Path,
    expected: &InstalledEnv,
) -> Result<()> {
    match installed.difference(&expected.conda, &expected.pypi) {
        None => Ok(()),
        Some(difference) => Err(PkgError::Usage(format!(
            "`{}` is not the ready environment `{}` of the lockfile: {difference}",
            prefix.display(),
            expected.environment
        ))),
    }
}

impl Table {
    /// With `expected`, the prefix must have exactly the packages of this environment.
    pub(super) fn read(
        environment: &str,
        prefix: &Path,
        pkg_cache: Option<&Path>,
        expected: Option<&InstalledEnv>,
    ) -> Result<Self> {
        let prefix = canonical_dir(prefix, "--prefix")?;
        let pkg_cache = resolve_pkg_cache(pkg_cache, std::slice::from_ref(&prefix))?;
        let roots = Roots {
            prefix: &prefix,
            pkg_cache: pkg_cache.as_deref(),
        };
        let reader = PrefixReader {
            roots,
            category: CheckCategory::Cli,
        };
        let mut of_conda = Vec::new();
        let conda = reader.conda_records(&mut of_conda);
        // Without this record, each later step finds a false reason, such as an absent package.
        if let Some(CheckFailure { target, detail, .. }) = of_conda.first() {
            return Err(PkgError::Install(sanitize_single_line(&format!(
                "the check cannot read `{target}` in the environment `{environment}`: {}",
                one_line_cause(detail)
            ))));
        }
        // The search for the targets reports each failed read of `site-packages`.
        let installed = InstalledPackages::read(&reader, conda, &mut Vec::new());
        if let Some(expected) = expected {
            refuse_other_packages(&installed, &prefix, expected)?;
        }
        let (targets, mut unread) = discover_targets(roots, &installed.conda);
        let mut files: BTreeMap<PathBuf, Packages> = BTreeMap::new();
        let mut add = |file: PathBuf, package: &str| {
            files.entry(file).or_default().insert(package.to_string());
        };
        let mut names_of_records = Packages::new();
        for record in &installed.conda {
            names_of_records.insert(record.name().as_normalized().to_string());
            let paths = &record.paths_data.paths;
            let replaced = paths
                .iter()
                .filter_map(|path| path.original_path.as_deref());
            for file in conda_files(record).chain(replaced) {
                add(file.to_path_buf(), record.name().as_normalized());
            }
        }
        for dist_info in &installed.wheels {
            let Some(name) = wheel_name(dist_info) else {
                continue;
            };
            match reader.wheel_files(dist_info) {
                Ok(paths) => paths
                    .iter()
                    .filter_map(|path| installed_wheel_file(&prefix, dist_info, path))
                    .for_each(|file| add(file, &name)),
                Err(failure) => unread.push(failure),
            }
            names_of_records.insert(name);
        }

        let mut modules: BTreeMap<String, Packages> = BTreeMap::new();
        let mut names: HashMap<String, Packages> = HashMap::new();
        for (file, packages) in &files {
            let name = match file.to_str().and_then(load_target) {
                Some(LoadTarget::Program) => file.file_name().and_then(|name| name.to_str()),
                Some(LoadTarget::PythonModule(module)) => {
                    let of_module = modules.entry(module).or_default();
                    of_module.extend(packages.iter().cloned());
                    // `lib/python3.12/site-packages/<name>`
                    let name = file.iter().nth(3).and_then(|name| name.to_str());
                    name.and_then(|name| name.split('.').next())
                }
                None => None,
            };
            if let Some(name) = name {
                let of_name = names.entry(normalized(name)).or_default();
                of_name.extend(packages.iter().cloned());
            }
        }

        let mut owners = BTreeMap::new();
        for module in &targets.modules {
            let key = (CheckCategory::Python, module.clone());
            owners.insert(key, of_module(&modules, module));
        }
        for namespace in &targets.namespaces {
            let description = format!("lib/R/library/{namespace}/DESCRIPTION");
            let packages = of_path(&files, Path::new(&description));
            owners.insert((CheckCategory::R, namespace.clone()), packages);
        }
        for program in targets.programs.keys() {
            owners.insert(program_key(program), of_path(&files, program));
        }
        Ok(Self {
            targets,
            packages: names_of_records,
            unread,
            owners,
            files,
            names,
            prefix,
        })
    }

    /// The packages that have the program or the top-level module `name`.
    pub(super) fn with_name(&self, name: &str) -> Packages {
        let packages = self.names.get(&normalized(name));
        packages.cloned().unwrap_or_default()
    }

    pub(super) fn files_below<'a>(
        &'a self,
        folder: &'a Path,
    ) -> impl Iterator<Item = (&'a PathBuf, &'a Packages)> {
        below(&self.files, folder)
    }

    pub(super) fn namespaces_of(&self, package: &str) -> Vec<String> {
        let owners = self.owners.iter();
        owners
            .filter(|((category, _), packages)| {
                *category == CheckCategory::R && packages.contains(package)
            })
            .map(|((_, namespace), _)| namespace.clone())
            .collect()
    }

    /// Whether the package has a target that the check loads. Ask before the code of a package runs.
    pub(super) fn is_loadable(&self, package: &str) -> bool {
        let mut owners = self.owners.iter();
        owners.any(|((category, target), packages)| {
            packages.contains(package)
                && (*category != CheckCategory::Cli || is_started(&self.prefix.join(target)))
        })
    }

    /// The check fails for a program that it cannot read, thus it does not pass over it.
    fn is_passed_over(&self, program: &str) -> bool {
        let path = self.prefix.join(program);
        fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && is_no_program(&path, &meta).unwrap_or(false))
    }

    /// The one place that decides which parts of a package must load. `must_load` has each package
    /// that must load, with its normalized names. The main parts are the ones with such a name, else
    /// the ones outside `SIDE_FOLDERS`, else each part. A part with the name of a request is one too: a
    /// request only adds main parts, else an unrelated request hides a broken package. Each R namespace
    /// is one too: R loads many in one process, and its crash does not name the broken one. A program
    /// that is no part is in the result, thus the install stops when the check refuses it. The result
    /// has only the packages that own a target of `packages`: a look at each program of the base is
    /// slow. Ask before the code of a package runs.
    pub(super) fn main_parts(
        &self,
        packages: &Packages,
        must_load: &HashMap<String, HashSet<String>>,
        requests: &BTreeSet<String>,
    ) -> BTreeSet<Target> {
        let requests: HashSet<String> = requests.iter().map(|name| normalized(name)).collect();
        let loaded = self.owners.values().flat_map(|owners| {
            let is_loaded = !owners.is_disjoint(packages);
            owners.iter().filter(move |_| is_loaded)
        });
        let mut parts: HashMap<&String, Vec<&Target>> = loaded
            .filter(|package| must_load.contains_key(*package))
            .map(|package| (package, Vec::new()))
            .collect();
        let mut main = BTreeSet::new();
        for (target, owners) in &self.owners {
            let is_program = target.0 == CheckCategory::Cli;
            for owner in owners {
                let Some(parts) = parts.get_mut(owner) else {
                    continue;
                };
                if is_program && self.is_passed_over(&target.1) {
                    main.insert(target.clone());
                } else {
                    parts.push(target);
                }
            }
        }
        for (package, parts) in parts {
            let is_named = |part: &&&Target| must_load[package].contains(&name_of(part));
            let is_always_main =
                |part: &&&Target| part.0 == CheckCategory::R || requests.contains(&name_of(part));
            let is_outside = |part: &&&Target| {
                part.0 != CheckCategory::Python || !SIDE_FOLDERS.contains(&name_of(part).as_str())
            };
            let named: Vec<_> = parts.iter().filter(is_named).copied().collect();
            let outside: Vec<_> = parts.iter().filter(is_outside).copied().collect();
            let always: Vec<_> = parts.iter().filter(is_always_main).copied().collect();
            let first = [named, outside, parts]
                .into_iter()
                .find(|parts| !parts.is_empty());
            main.extend(first.into_iter().flatten().chain(always).cloned());
        }
        main
    }

    /// The targets with an owner in `packages`: the ones in `main`, or the others.
    pub(super) fn targets_of(
        &self,
        packages: &Packages,
        main: &BTreeSet<Target>,
        is_main: bool,
    ) -> Targets {
        let is_wanted = |key: Target| {
            let owners = self.owners.get(&key);
            owners.is_some_and(|owners| !owners.is_disjoint(packages))
                && main.contains(&key) == is_main
        };
        let mut targets = self.targets.clone();
        let modules = &mut targets.modules;
        modules.retain(|module| is_wanted((CheckCategory::Python, module.clone())));
        let namespaces = &mut targets.namespaces;
        namespaces.retain(|namespace| is_wanted((CheckCategory::R, namespace.clone())));
        let programs = &mut targets.programs;
        programs.retain(|program, _| is_wanted(program_key(program)));
        targets
    }

    /// The targets that a failure names: one, or the namespaces of a batch. Empty for a file that the
    /// check cannot read.
    pub(super) fn targets_of_failure(
        &self,
        failure: &CheckFailure,
        batches: &RBatches,
    ) -> Vec<Target> {
        let target = failure.target.as_str();
        let one = [target.to_string()];
        let names = batches.get(target).map_or(&one[..], Vec::as_slice);
        let targets = names.iter().map(|name| {
            let name = program_of_target(name).to_string();
            (failure.category, name)
        });
        targets
            .filter(|target| self.owners.contains_key(target))
            .collect()
    }

    pub(super) fn owners_of_program(&self, target: &str) -> impl Iterator<Item = &String> {
        let program = program_of_target(target).to_string();
        let owners = self.owners.get(&(CheckCategory::Cli, program));
        owners.into_iter().flatten()
    }

    /// The packages that own `targets`, else the file that the failure names. Empty when no package
    /// has it.
    pub(super) fn owners_of(&self, failure: &CheckFailure, targets: &[Target]) -> Packages {
        if targets.is_empty() {
            return of_path(&self.files, Path::new(&failure.target));
        }
        let owners = targets.iter().filter_map(|target| self.owners.get(target));
        owners.flatten().cloned().collect()
    }
}
