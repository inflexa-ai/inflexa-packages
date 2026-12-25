use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use rattler_conda_types::{MatchSpec, PackageName, ParseStrictness, RepoDataRecord, Subdir};

use crate::error::{PkgError, Result};
use crate::solve::conda::conda_root;
use crate::solve::pypi::pypi_names;
use crate::solve::result::{Ecosystem, Requirement, SolveConflict, section};

const LIBOPENBLAS: &str = "libopenblas";

/// The requirement of `record` that permits only another build of `libopenblas` than `build`.
fn requirement_against<'a>(record: &'a RepoDataRecord, build: &str) -> Option<&'a str> {
    let package = &record.package_record;
    let mut requirements = package.depends.iter().chain(&package.constrains);
    requirements
        .find(|text| {
            PackageName::from_matchspec_str_unchecked(text).as_normalized() == LIBOPENBLAS
                && MatchSpec::from_str(text, ParseStrictness::Lenient)
                    .is_ok_and(|spec| spec.build.is_some_and(|only| !only.matches(build)))
        })
        .map(String::as_str)
}

/// The shortest path from the package `request` to one that permits only another build of
/// `libopenblas` than `build`, with its requirement.
fn path_to_requirement<'a>(
    solved: &HashMap<&'a PackageName, &'a RepoDataRecord>,
    request: &PackageName,
    build: &str,
) -> Option<(Vec<&'a RepoDataRecord>, &'a str)> {
    let first = *solved.get(request)?;
    let mut seen = HashSet::from([&first.package_record.name]);
    let mut next = VecDeque::from([vec![first]]);
    while let Some(path) = next.pop_front() {
        let record = path[path.len() - 1];
        if let Some(requirement) = requirement_against(record, build) {
            return Some((path, requirement));
        }
        for text in &record.package_record.depends {
            let name = PackageName::from_matchspec_str_unchecked(text);
            if let Some(record) = solved.get(&name)
                && seen.insert(&record.package_record.name)
            {
                next.push_back(path.iter().copied().chain([*record]).collect());
            }
        }
    }
    None
}

/// A conflict when `solved` has the OpenMP build of `libopenblas` and `base` has the pthreads build.
/// The two have the same version, thus no move shows it, and a forked R process then crashes after a
/// BLAS call.
pub(super) fn check_openblas(
    environment: &str,
    subdir: Subdir,
    requested: &[MatchSpec],
    base: &[RepoDataRecord],
    solved: &[RepoDataRecord],
) -> Result<()> {
    let build_in = |records: &[RepoDataRecord]| {
        let mut packages = records.iter().map(|record| &record.package_record);
        packages
            .find(|package| package.name.as_normalized() == LIBOPENBLAS)
            .map(|package| package.build.to_string())
    };
    let Some(build) = build_in(base).filter(|build| build.starts_with("pthreads")) else {
        return Ok(());
    };
    if build_in(solved).is_none_or(|build| !build.starts_with("openmp")) {
        return Ok(());
    }

    let solved: HashMap<&PackageName, &RepoDataRecord> = solved
        .iter()
        .map(|record| (&record.package_record.name, record))
        .collect();
    let mut chain = Vec::new();
    let mut wheels = BTreeSet::new();
    let mut reason = "`libopenblas` of the base has the pthreads build, and the solution has the OpenMP build. With that build, a forked R process (`parallel::mclapply`) crashes after a BLAS call.".to_string();
    for spec in requested {
        let Some(name) = spec.name.as_exact() else {
            continue;
        };
        let Some((path, requirement)) = path_to_requirement(&solved, name, &build) else {
            continue;
        };
        if chain.is_empty() {
            chain.push(Requirement::conda(spec));
        }
        // `pytorch-cpu` gives no Python package itself, its dependency `pytorch` does.
        wheels.extend(path.iter().find_map(|record| {
            let wheel = pypi_names(record).into_iter().next()?;
            let conda = record.package_record.name.as_source();
            Some(format!("`{wheel}` for `{conda}`"))
        }));
        let path: Vec<String> = path
            .iter()
            .map(|record| format!("`{}`", record.package_record.name.as_source()))
            .collect();
        let (needs, permits) = if path.len() == 1 {
            ("", " permits only")
        } else {
            (" needs ", ", which permits only")
        };
        reason.push_str(&format!(
            "\n- {}{needs}{}{permits} `{requirement}`",
            path[0],
            path[1..].join(", which needs ")
        ));
    }
    if !wheels.is_empty() {
        let wheels: Vec<String> = wheels.iter().cloned().collect();
        reason.push_str(&format!(
            "\nA wheel does not change `libopenblas`. A package of PyPI can replace the one of conda, in `{}`, if PyPI has it: {}.",
            section(environment, Ecosystem::Pypi),
            wheels.join(", ")
        ));
    }
    let root = conda_root(environment, subdir, requested);
    let mut conflict = SolveConflict::new(root, chain, reason).without_relax_pin();
    conflict.is_library = !wheels.is_empty();
    Err(PkgError::Conflict(Box::new(conflict)))
}
