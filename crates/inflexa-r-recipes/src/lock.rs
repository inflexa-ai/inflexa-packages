//! `inflexa-r-recipes lock`, the only writer of `r-lock.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use inflexa_catalog::r_lock::{ArchivePin, LockedPackage, LockedSource, RLock};
use inflexa_catalog::r_sources::{RSources, validate_r_sources_file};

use crate::error::{RecipeError, Result, Sanitized};
use crate::fetch::{ChannelVersions, Fetch};
use crate::generate::{
    Built, Constraints, ExplicitSource, Known, Outcome, Run, fetch_indexes, generate_packages,
    github_entry, refuse_duplicate, resolve_locked, sources_error, write_file,
};
use crate::published;
use crate::resolve::{BiocRepo, Origin, Package, Root};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRequest {
    pub sources_path: PathBuf,
    pub lock_path: PathBuf,
    /// The R packages whose rows are made again.
    pub update: Vec<String>,
    pub update_all: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LockReport {
    pub added: Vec<String>,
    /// `name old -> new: reason`.
    pub moved: Vec<String>,
    pub removed: Vec<String>,
    /// The parts of the published recipes of the new rows that do not apply.
    pub notes: Vec<String>,
}

impl fmt::Display for LockReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (label, lines) in [
            ("added", &self.added),
            ("moved", &self.moved),
            ("removed", &self.removed),
            ("note", &self.notes),
        ] {
            for line in lines {
                writeln!(f, "{label} {}", Sanitized(line))?;
            }
        }
        if !self.moved.is_empty() {
            writeln!(
                f,
                "note `--update` does not undo a move that a requirement forced: restore the lines of those packages from git together, and run `lock` again"
            )?;
        }
        if self.added.is_empty() && self.moved.is_empty() && self.removed.is_empty() {
            writeln!(f, "the lock is up to date")?;
        }
        Ok(())
    }
}

/// Make `r-lock.json` the closure of `r-sources.toml`, and change no row that
/// nothing asks to change.
pub async fn lock(request: &LockRequest, fetch: &dyn Fetch) -> Result<LockReport> {
    let sources = validate_r_sources_file(&request.sources_path).map_err(sources_error)?;
    let exists = request
        .lock_path
        .try_exists()
        .map_err(|err| RecipeError::io(request.lock_path.display(), err))?;
    let old = if exists {
        RLock::read(&request.lock_path).map_err(sources_error)?
    } else {
        RLock {
            bioconductor: sources.bioconductor.clone(),
            packages: Vec::new(),
        }
    };
    let mut rows: BTreeMap<String, LockedPackage> = old
        .packages
        .iter()
        .map(|row| (row.key(), row.clone()))
        .collect();
    let update: BTreeSet<String> = request
        .update
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    if let Some(name) = update.iter().find(|name| !rows.contains_key(*name)) {
        return Err(RecipeError::usage(format!(
            "--update {name}: r-lock.json has no row of this name"
        )));
    }

    let mut run = Run::new(fetch, &sources.bioconductor)?;
    run.locked = Some(
        rows.iter()
            .map(|(key, row)| (key.clone(), row.into()))
            .collect(),
    );
    for (key, row) in &rows {
        if request.update_all || update.contains(key) {
            run.unlock(key, "an update was asked for".to_string());
        } else if !old.agrees(row, &sources) {
            run.unlock(key, "r-sources.toml changed".to_string());
        }
    }

    let closure = resolve(&mut run, &rows, &sources).await?;
    let new: Vec<&Package> = closure
        .iter()
        .filter(|package| !run.is_locked(&package.name.to_ascii_lowercase()))
        .collect();
    let newest = if new.is_empty() {
        BTreeMap::new()
    } else {
        let names = new.iter().map(|p| p.name.to_ascii_lowercase()).collect();
        published::newest(fetch, &names).await?
    };
    let packages = new
        .into_iter()
        .map(|package| (package.clone(), Known::NewRow(&newest)))
        .collect();
    let outcomes = generate_packages(&run, &ChannelVersions::default(), packages).await?;

    let mut report = LockReport::default();
    for (key, row) in &rows {
        if closure.get(key).is_none() {
            report.removed.push(format!("{} {}", row.name, row.version));
        }
    }
    rows.retain(|key, _| closure.get(key).is_some());
    for outcome in outcomes {
        let Outcome::Built(built) = outcome else {
            continue;
        };
        let notes = built.notes.iter();
        report
            .notes
            .extend(notes.map(|note| format!("{}: {note}", built.package.name)));
        let row = new_row(*built, &sources)?;
        let line = format!("{} {}", row.name, row.version);
        match rows.get(&row.key()) {
            None => report.added.push(line),
            Some(old_row) if *old_row == row => {}
            Some(old_row) => {
                let reason = run
                    .moved
                    .get(&row.key())
                    .map_or("", |moved| moved.reason.as_str());
                report.moved.push(format!(
                    "{} {} -> {}: {reason}",
                    row.name, old_row.version, row.version
                ));
            }
        }
        rows.insert(row.key(), row);
    }
    for lines in [&mut report.added, &mut report.moved, &mut report.notes] {
        lines.sort();
    }

    let lock = RLock {
        bioconductor: sources.bioconductor.clone(),
        packages: rows.into_values().collect(),
    };
    lock.check(&sources).map_err(sources_error)?;
    write_file(&request.lock_path, lock.to_string().as_bytes())?;
    Ok(report)
}

async fn resolve(
    run: &mut Run<'_>,
    rows: &BTreeMap<String, LockedPackage>,
    sources: &RSources,
) -> Result<crate::resolve::Closure> {
    for (section, names) in [("cran", &sources.cran), ("bioc", &sources.bioc)] {
        for name in names {
            refuse_duplicate(&mut run.seen, name, section.to_string())?;
        }
    }
    for entry in &sources.git {
        refuse_duplicate(&mut run.seen, &entry.name, "git".to_string())?;
    }
    let mut roots = Vec::new();
    let mut entries: Vec<ExplicitSource> = Vec::new();
    let kept: Vec<&LockedPackage> = rows
        .iter()
        .filter(|(key, _)| run.is_locked(key))
        .map(|(_, row)| row)
        .collect();
    for entry in &sources.github {
        let row = kept
            .iter()
            .find(|row| matches!(&row.source, LockedSource::Github(locked) if locked == entry));
        match row {
            Some(row) => {
                refuse_duplicate(&mut run.seen, &row.name, github_entry(entry))?;
                roots.push(Root::Explicit(row.name.clone()));
            }
            None => entries.push(ExplicitSource::CatalogGithub(entry.clone())),
        }
    }
    for entry in &sources.git {
        if run.is_locked(&entry.name.to_ascii_lowercase()) {
            roots.push(Root::Explicit(entry.name.clone()));
        } else {
            entries.push(ExplicitSource::CatalogGit(entry.clone()));
        }
    }

    let (cran, bioc) = fetch_indexes(run.fetch, &sources.bioconductor).await?;
    crate::generate::load_explicit(run, &entries).await?;
    let declared: BTreeSet<String> = run.explicit.keys().cloned().collect();
    roots.extend(declared.iter().cloned().map(Root::Explicit));
    roots.extend(sources.cran.iter().cloned().map(Root::Cran));
    roots.extend(sources.bioc.iter().cloned().map(Root::Bioc));
    let closure = resolve_locked(run, &cran, &bioc, &roots, Constraints::All).await?;

    let missing: Vec<String> = closure
        .iter()
        .filter(|package| {
            let key = package.name.to_ascii_lowercase();
            !declared.contains(&key) && !run.is_locked(&key)
        })
        .filter_map(|package| match &package.origin {
            Origin::GitHub {
                repo,
                subdir,
                commit,
            } => {
                let subdir = match subdir {
                    Some(subdir) => format!("\nsubdir = \"{subdir}\""),
                    None => String::new(),
                };
                Some(format!(
                    "[[github]]\n# {} {}\nrepo = \"{repo}\"\ncommit = \"{commit}\"{subdir}",
                    package.name, package.r_version
                ))
            }
            Origin::Git { .. } | Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => {
                None
            }
        })
        .collect();
    if missing.is_empty() {
        return Ok(closure);
    }
    Err(RecipeError::usage(format!(
        "only a Remotes: field gives these packages. Examine each repository, and add its entry to r-sources.toml:\n\n{}",
        missing.join("\n\n")
    )))
}

fn new_row(built: Built, sources: &RSources) -> Result<LockedPackage> {
    let Built {
        package,
        sha256,
        pin,
        ..
    } = built;
    let undecided = || RecipeError::source(format!("{} has no pin of its source", package.name));
    let archive = || -> Result<ArchivePin> {
        Ok(ArchivePin {
            sha256: sha256.clone().ok_or_else(undecided)?,
        })
    };
    let source = match &package.origin {
        Origin::Cran => LockedSource::Cran(archive()?),
        Origin::Bioc(BiocRepo::Software) => LockedSource::Bioc(archive()?),
        Origin::Bioc(BiocRepo::Annotation) => LockedSource::BiocAnnotation(archive()?),
        Origin::Bioc(BiocRepo::Experiment) => LockedSource::BiocExperiment(archive()?),
        origin @ Origin::GitHub { .. } => sources
            .github
            .iter()
            .find(|entry| Origin::from(*entry) == *origin)
            .cloned()
            .map(LockedSource::Github)
            .ok_or_else(undecided)?,
        origin @ Origin::Git { .. } => sources
            .git
            .iter()
            .find(|entry| Origin::from(*entry) == *origin)
            .cloned()
            .map(LockedSource::Git)
            .ok_or_else(undecided)?,
        Origin::CranArchive { .. } => return Err(undecided()),
    };
    Ok(LockedPackage {
        name: package.name.clone(),
        version: package.r_version.clone(),
        source,
        depends: package.depends.clone(),
        imports: package.imports.clone(),
        linking_to: package.linking_to.clone(),
        published: pin,
    })
}
