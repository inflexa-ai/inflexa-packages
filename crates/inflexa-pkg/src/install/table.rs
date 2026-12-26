//! What `check` loads in a prefix, with the packages that own each target.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::elf_audit::{Roots, resolve_pkg_cache};
use crate::error::{PkgError, Result, canonical_dir};
use crate::exceptions::{LoadTarget, load_target};
use crate::load_check::{
    CheckCategory, CheckFailure, InstalledPackages, PrefixReader, RBatches, Targets, conda_files,
    discover_targets, installed_wheel_file, is_program_file, program_of_target, wheel_name,
};
use crate::solve::InstalledEnv;

pub(super) type Packages = BTreeSet<String>;

/// It is made before the code of a package runs, thus that code cannot change it.
pub(super) struct Table {
    targets: Targets,
    /// The name of each package with a record in the prefix.
    pub(super) packages: Packages,
    /// The files that the search for the targets cannot read.
    pub(super) unread: Vec<CheckFailure>,
    owners: BTreeMap<(CheckCategory, String), Packages>,
    /// The packages of each file, also of a file that another package replaced.
    files: BTreeMap<PathBuf, Packages>,
    /// The packages with a program or a top-level module of each normalized name.
    names: HashMap<String, Packages>,
    prefix: PathBuf,
}

fn normalized(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn program_key(program: &Path) -> (CheckCategory, String) {
    (CheckCategory::Cli, program.display().to_string())
}

fn is_started(program: &Path) -> bool {
    let mode = fs::metadata(program).map_or(0, |meta| meta.permissions().mode());
    mode & 0o111 != 0 && is_program_file(program).unwrap_or(false)
}

/// The packages of a file, or of each file below a folder.
fn of_path(files: &BTreeMap<PathBuf, Packages>, path: &Path) -> Packages {
    let below = files.range(path.to_path_buf()..);
    let below = below.take_while(|(file, _)| file.starts_with(path));
    below.flat_map(|(_, packages)| packages.clone()).collect()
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

impl Table {
    /// With `expected`, the prefix must have exactly the packages of this environment.
    pub(super) fn read(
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
        // The search for the targets reports each failed read of `site-packages`.
        let installed = InstalledPackages::read(&reader, conda, &mut Vec::new());
        if let Some(expected) = expected
            && let Some(difference) = installed.difference(&expected.conda, &expected.pypi)
        {
            return Err(PkgError::Usage(format!(
                "`{}` is not the ready environment `{}` of the lockfile: {difference}",
                prefix.display(),
                expected.environment
            )));
        }
        let (targets, mut unread) = discover_targets(roots, &installed.conda);
        unread.extend(of_conda);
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

    /// Whether the package has a target that the check loads. Ask before the code of a package runs.
    pub(super) fn is_loadable(&self, package: &str) -> bool {
        let mut owners = self.owners.iter();
        owners.any(|((category, target), packages)| {
            packages.contains(package)
                && (*category != CheckCategory::Cli || is_started(&self.prefix.join(target)))
        })
    }

    /// The targets with an owner in `packages`: the ones that must load, or the others.
    pub(super) fn targets_of(
        &self,
        packages: &Packages,
        must_load: &Packages,
        is_required: bool,
    ) -> Targets {
        let is_wanted = |key: (CheckCategory, String)| {
            self.owners.get(&key).is_some_and(|owners| {
                !owners.is_disjoint(packages) && owners.is_disjoint(must_load) != is_required
            })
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

    /// The packages that own what a failure names: a target, the namespaces of a batch, or a file
    /// that the check cannot read. Empty when no package has it.
    pub(super) fn owners_of(&self, failure: &CheckFailure, batches: &RBatches) -> Packages {
        let target = failure.target.as_str();
        let of_target = |target: &str| {
            let key = (failure.category, program_of_target(target).to_string());
            self.owners.get(&key).cloned()
        };
        if let Some(namespaces) = batches.get(target) {
            let owners = namespaces.iter().filter_map(|name| of_target(name));
            return owners.flatten().collect();
        }
        of_target(target).unwrap_or_else(|| of_path(&self.files, Path::new(target)))
    }
}
