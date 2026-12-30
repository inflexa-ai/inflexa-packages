//! The cause of a failed build, and the repairs that are possible for it.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::data::way_out;
use super::log::{Absent, Facts, File};
use super::read_json;
use crate::error::{PkgError, Result};
use crate::repair::{Change, LibraryNames, Repair, is_plain_name};
use crate::solve::nullable;

/// The limit of the time in which a build writes nothing.
pub(super) const SILENCE: Duration = Duration::from_secs(60 * 60);
/// The builds of a package that fails, over all rounds of an install.
const MAX_BUILDS: u64 = 3;
const MAX_ROUNDS: usize = 3;
const REPORT: &str = "report it at https://github.com/inflexa-ai/inflexa-packages/issues";

/// The first one that the output of the build shows is the cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CauseKind {
    /// The build wrote nothing for the limit, and it is stopped.
    NoOutput,
    /// The kernel stopped a compiler.
    Memory,
    /// A header, a name of `-l`, or a module of `pkg-config` is absent, and a library that we know has
    /// it.
    Library,
    /// The same, and no library that we know has it.
    File,
    RPackage,
    Compiler,
    Download,
    /// The code of `--data` ended with an error.
    DataError,
    /// The code of `--data` reached the limit of its time.
    DataTime,
    /// The code of `--data` wrote more than the limit.
    DataSize,
    /// The code of `--data` wrote no file into its home folder.
    DataNoFile,
    Unknown,
}

impl CauseKind {
    fn is_of_data(self) -> bool {
        match self {
            Self::DataError | Self::DataTime | Self::DataSize | Self::DataNoFile => true,
            Self::NoOutput
            | Self::Memory
            | Self::Library
            | Self::File
            | Self::RPackage
            | Self::Compiler
            | Self::Download
            | Self::Unknown => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cause {
    pub kind: CauseKind,
    /// The name of what is absent.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub name: Option<String>,
}

/// The failed builds of one package in one round of an install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildFailure {
    pub package: String,
    pub version: String,
    pub cause: Cause,
    pub builds: u32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct NotBuilt {
    /// One for each round of this install, and the last one is the one of this round.
    pub failures: Vec<BuildFailure>,
    /// The possible repairs. The caller selects one of them with `--repair`.
    pub candidates: Vec<Repair>,
    /// The one of `candidates` that `plan --after` takes. `null` stops the install.
    #[schemars(required, schema_with = "nullable::<Repair>")]
    pub repair: Option<Repair>,
    /// The repairs that this install selected and that the recipes of this round have. The next round
    /// takes the ones of the active generation from the generation that is active then.
    pub repairs: Vec<Repair>,
    pub message: String,
}

fn has_file(library: &LibraryNames, kind: File, name: &str) -> bool {
    match kind {
        File::Header => library
            .headers
            .iter()
            .any(|of| of == name || (of.ends_with(['/', '_']) && name.starts_with(of.as_str()))),
        File::Link => library.links.iter().any(|of| of == name),
        File::Module => library.modules.iter().any(|of| of == name),
    }
}

/// What `build` must know to find the cause of a failure and its repairs.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Knowledge {
    pub(super) libraries: Vec<LibraryNames>,
    /// The conda name of each R package that a repair can add.
    pub(super) known: BTreeSet<String>,
    /// The conda name of each R package in the lock that `plan` solved.
    pub(super) project: BTreeSet<String>,
    /// The ones that the project has and that a recipe takes.
    pub(super) repairs: Vec<Repair>,
    /// The ones that the active generation has.
    pub(super) stored: BTreeSet<Repair>,
    /// The ones of the rounds before.
    pub(super) failures: Vec<BuildFailure>,
}

/// The recipe of the build.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OfRecipe {
    pub(super) version: String,
    pub(super) noarch: bool,
    /// The rules of the libraries that it has.
    pub(super) libraries: BTreeSet<String>,
    /// The patches and the files of its script, from the published recipe.
    pub(super) from_published: Vec<String>,
    /// The conda name of each R package that it needs at run time.
    pub(super) packages: BTreeSet<String>,
    /// The bytes of the unpacked source archive. `None` for a git tree.
    pub(super) unpacked: Option<u64>,
}

fn builds_of(failures: &[BuildFailure], package: &str) -> u64 {
    let of_package = failures.iter().filter(|of| of.package == package);
    of_package.map(|of| u64::from(of.builds)).sum()
}

impl Knowledge {
    /// `facts` are the ones of the last build, or `None` when it wrote nothing for the limit.
    pub(super) fn not_built(
        &self,
        package: &str,
        recipe: &OfRecipe,
        facts: Option<&Facts>,
        builds: u32,
    ) -> NotBuilt {
        let (cause, changes) = self.cause(package, recipe, facts);
        let candidates: Vec<Repair> = changes
            .into_iter()
            .map(|change| Repair {
                package: package.to_string(),
                change,
            })
            .filter(|repair| !self.repairs.contains(repair))
            // A package that does not load itself gives its own name.
            .filter(|repair| repair.change != Change::Package(package.to_string()))
            .collect();
        let is_automatic = match &candidates[..] {
            [one] => match &one.change {
                Change::Package(name) => self.project.contains(name),
                Change::Library(_) | Change::Script => true,
                Change::Data(_) => false,
            },
            _ => false,
        };
        let mut before = self.failures.iter().rev();
        let last = before.find(|of| of.package == package);
        let is_new = last.is_none_or(|of| of.cause != cause);
        let failure = BuildFailure {
            package: package.to_string(),
            version: recipe.version.clone(),
            cause,
            builds,
        };
        let failures = [&self.failures[..], std::slice::from_ref(&failure)].concat();
        let can_repair = is_automatic
            && is_new
            && failures.len() < MAX_ROUNDS
            && builds_of(&failures, package) < MAX_BUILDS;
        let repair = candidates.first().filter(|_| can_repair).cloned();
        NotBuilt {
            message: self.message(&failure, &candidates, repair.as_ref()),
            failures,
            candidates,
            repair,
            // The caller gives the code again, because a build script can forge this result.
            repairs: self
                .of_install()
                .filter(|of| !of.is_data())
                .cloned()
                .collect(),
        }
    }

    fn of_install(&self) -> impl Iterator<Item = &Repair> {
        let repairs = self.repairs.iter();
        repairs.filter(|of| !self.stored.contains(of))
    }

    /// Whether the package failed also with one job in a round before. The next build can be its last
    /// one, thus the number of the jobs must not be a reason for its failure.
    pub(super) fn needs_one_job(&self, package: &str) -> bool {
        let mut of_package = self.failures.iter().filter(|of| of.package == package);
        of_package.any(|of| of.builds > 1)
    }

    fn cause(
        &self,
        package: &str,
        recipe: &OfRecipe,
        facts: Option<&Facts>,
    ) -> (Cause, Vec<Change>) {
        let of = |kind, name| Cause { kind, name };
        let Some(facts) = facts else {
            return (of(CauseKind::NoOutput, None), Vec::new());
        };
        // Each package can write the line of the fault.
        let has_data = |of: &Repair| of.package == package && of.is_data();
        if let Some(kind) = facts.data.filter(|_| self.repairs.iter().any(has_data)) {
            return (of(kind, None), Vec::new());
        }
        if facts.memory {
            return (of(CauseKind::Memory, None), Vec::new());
        }
        let mut library = None;
        let mut file = None;
        let mut r_package = None;
        let mut changes = Vec::new();
        for absent in &facts.absent {
            match absent {
                Absent::File(kind, name) => {
                    let has =
                        |of: &&LibraryNames| name.as_ref().is_some_and(|n| has_file(of, *kind, n));
                    let mut found = self.libraries.iter().filter(has).peekable();
                    if found.peek().is_none() {
                        file.get_or_insert(name);
                        continue;
                    }
                    library.get_or_insert(name);
                    // The generator adds a library to a compiled package only.
                    let is_new =
                        |of: &&LibraryNames| !recipe.noarch && !recipe.libraries.contains(&of.rule);
                    changes.extend(
                        found
                            .filter(is_new)
                            .map(|of| Change::Library(of.rule.clone())),
                    );
                }
                Absent::RPackage(name) => {
                    r_package.get_or_insert(name);
                    let conda = name.as_ref().map(|n| format!("r-{}", n.to_lowercase()));
                    let known = conda.filter(|name| {
                        self.known.contains(name) && !recipe.packages.contains(name)
                    });
                    changes.extend(known.map(Change::Package));
                }
            }
        }
        let cause = if let Some(name) = library {
            of(CauseKind::Library, name.clone())
        } else if let Some(name) = file {
            of(CauseKind::File, name.clone())
        } else if let Some(name) = r_package {
            of(CauseKind::RPackage, name.clone())
        } else if facts.compiler {
            of(CauseKind::Compiler, None)
        } else if facts.download {
            of(CauseKind::Download, None)
        } else {
            of(CauseKind::Unknown, None)
        };
        let can_be_the_script = matches!(
            cause.kind,
            CauseKind::Library | CauseKind::File | CauseKind::Compiler | CauseKind::Unknown
        );
        // No repair changes the source that the recipe names.
        if can_be_the_script && !facts.checksum && !recipe.from_published.is_empty() {
            changes.push(Change::Script);
        }
        // Two names can be of one library.
        let mut seen = BTreeSet::new();
        changes.retain(|change| seen.insert(change.clone()));
        (cause, changes)
    }

    fn message(
        &self,
        failure: &BuildFailure,
        candidates: &[Repair],
        repair: Option<&Repair>,
    ) -> String {
        let BuildFailure {
            package,
            version,
            cause,
            ..
        } = failure;
        let name = cause.name.as_ref().map(|name| format!("`{name}`"));
        let file = name.clone().unwrap_or("a file".to_string());
        let minutes = SILENCE.as_secs() / 60;
        let why = match cause.kind {
            CauseKind::NoOutput => {
                format!("it wrote nothing for {minutes} minutes, thus it was stopped")
            }
            CauseKind::Memory => "a compiler did not get enough memory".to_string(),
            CauseKind::Library => format!("it did not find {file}, a part of a library"),
            CauseKind::File => {
                format!("it did not find {file}, and our table has no library for it")
            }
            CauseKind::RPackage => format!(
                "it did not find {}",
                name.map_or("an R package".to_string(), |name| format!(
                    "the R package {name}"
                ))
            ),
            CauseKind::Compiler => "the compiler found an error in its source".to_string(),
            CauseKind::Download => "a download failed".to_string(),
            CauseKind::DataError => "the code of its `--data` ended with an error".to_string(),
            CauseKind::DataTime => {
                "the code of its `--data` did not end in 30 minutes, the limit".to_string()
            }
            CauseKind::DataSize => {
                "the code of its `--data` wrote more than 1 GiB, the limit, because each session copies the data at its start".to_string()
            }
            CauseKind::DataNoFile => {
                "the code of its `--data` wrote no file below `~`".to_string()
            }
            CauseKind::Unknown => "its log has no cause that we know".to_string(),
        };
        let flag = |of: &Repair| match of.change {
            // The code can have line ends, thus the message does not have it.
            Change::Data(_) => format!("the `--data` of `{}`", of.package),
            Change::Library(_) | Change::Package(_) | Change::Script => format!("`--repair {of}`"),
        };
        // The project keeps no repair of a failed install, thus the next one must name these too.
        let mut had: Vec<String> = self.of_install().map(flag).collect();
        had.dedup();
        let candidates: Vec<String> = candidates.iter().map(flag).collect();
        let mut next = match &candidates[..] {
            _ if let Some(repair) = repair => {
                format!("The install plans again with the repair `{repair}`")
            }
            [] if had.is_empty() => self.way_out(failure),
            [] => format!(
                "This install had {}. {}",
                had.join(" and "),
                self.way_out(failure)
            ),
            [one] => format!(
                "To repair it, do the same install with {}",
                [&had[..], std::slice::from_ref(one)].concat().join(" and ")
            ),
            more => {
                let more = more.join(" or ");
                let had = had.iter().map(|of| format!("{of} and "));
                format!(
                    "To repair it, do the same install with {}one of these: {more}",
                    had.collect::<String>()
                )
            }
        };
        let is_stored = |of: &&Repair| of.package == *package && self.stored.contains(of);
        let kept = |of: &Repair| match of.change {
            Change::Data(_) => "the code of its `--data`".to_string(),
            Change::Library(_) | Change::Package(_) | Change::Script => {
                format!("the repair `{of}`")
            }
        };
        let mut stored: Vec<String> = self.repairs.iter().filter(is_stored).map(kept).collect();
        stored.dedup();
        if repair.is_none() && !stored.is_empty() {
            next.push_str(&format!(
                ". The project keeps {} of this package. To build without it, {}. Then install it again",
                stored.join(" and "),
                way_out(package)
            ));
        }
        format!("the build of `{package}` {version} failed: {why}. {next}. The log is above")
    }

    fn way_out(&self, failure: &BuildFailure) -> String {
        let other =
            "Try another version of the package from its source, with `--github <owner/repo@ref>`";
        match failure.cause.kind {
            CauseKind::Download => "Do the same install again later".to_string(),
            CauseKind::Memory => {
                "Give more memory to Docker, and do the same install again".to_string()
            }
            CauseKind::Compiler | CauseKind::RPackage => other.to_string(),
            CauseKind::DataError => {
                "Correct the code, and do the same install again".to_string()
            }
            CauseKind::DataTime | CauseKind::DataSize => {
                "Do the same install with code that gets less data".to_string()
            }
            CauseKind::DataNoFile => {
                "When the code works in a session without `--data`, the package does not need it. Else name a folder below `~` in the code, for example `~/data`, and name the same folder in the analysis".to_string()
            }
            CauseKind::NoOutput | CauseKind::Library | CauseKind::File | CauseKind::Unknown => {
                format!("{other}, or {REPORT}")
            }
        }
    }
}

impl NotBuilt {
    /// Whether one more build of the package with one job can give another result.
    pub(super) fn can_pass_with_one_job(&self) -> bool {
        // `not_built` puts the failure of this round at the end.
        let last = &self.failures[self.failures.len() - 1];
        let is_library = |of: &Repair| matches!(of.change, Change::Library(_));
        !self.candidates.iter().any(is_library)
            && !last.cause.kind.is_of_data()
            && builds_of(&self.failures, &last.package) < MAX_BUILDS
    }
}

/// The part of the result of a failed `build` that `plan --after` uses.
#[derive(Deserialize)]
struct NotBuiltResult {
    outcome: String,
    #[serde(default)]
    failures: Vec<BuildFailure>,
    repair: Option<Repair>,
    #[serde(default)]
    repairs: Vec<Repair>,
}

/// What a round takes from the failed one before it.
#[derive(Default)]
pub(super) struct After {
    /// The ones of all rounds before.
    pub(super) failures: Vec<BuildFailure>,
    /// The ones of the failed round, and the new one at the end.
    pub(super) repairs: Vec<Repair>,
}

impl After {
    /// A build script can forge the file.
    pub(super) fn read(path: &Path) -> Result<Self> {
        let NotBuiltResult {
            outcome,
            failures,
            repair,
            mut repairs,
        } = read_json(path)?;
        let is_plain = |of: &BuildFailure| {
            let name = of.cause.name.as_deref();
            [Some(of.package.as_str()), Some(&of.version), name]
                .into_iter()
                .flatten()
                .all(is_plain_name)
        };
        let is_failure = outcome == "not-built"
            && (1..MAX_ROUNDS).contains(&failures.len())
            && failures.iter().all(|of| is_plain(of) && of.builds > 0);
        let is_of_last = |of: &Repair| {
            let last = failures.last();
            is_failure && last.is_some_and(|last| last.package == of.package) && !of.is_data()
        };
        let Some(repair) = repair.filter(is_of_last) else {
            return Err(PkgError::Usage(format!(
                "`--after {}` is not the result of a failed `build` that a plan can repair",
                path.display()
            )));
        };
        repairs.retain(|of| !of.is_data());
        repairs.push(repair);
        Ok(Self { failures, repairs })
    }

    /// The error of the plan with the repair. The caller did not select the repair, thus the error
    /// alone can name a package that nobody asked for.
    pub(super) fn explain(&self, err: PkgError) -> PkgError {
        let (Some(failure), Some(repair)) = (self.failures.last(), self.repairs.last()) else {
            return err;
        };
        let BuildFailure {
            package,
            version,
            cause,
            ..
        } = failure;
        let absent = cause.name.as_ref();
        let absent = absent.map_or(String::new(), |name| format!(" (it did not find `{name}`)"));
        let context = format!(
            "the build of `{package}` {version} failed{absent}, and the plan with the repair `{repair}` failed too"
        );
        // The caller asks a person, who needs no history.
        if let PkgError::NeedsAttestation(_) = err {
            return err;
        }
        // The document of a conflict has its own fields.
        if let PkgError::Conflict(mut conflict) = err {
            conflict.reason = format!("{context}: {}", conflict.reason);
            return PkgError::Conflict(conflict);
        }
        PkgError::AfterRepair {
            context,
            source: Box::new(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test of `build` can wait for `SILENCE`.
    #[test]
    fn a_build_with_no_output_has_no_repair() {
        let recipe = OfRecipe {
            version: "1.0".to_string(),
            noarch: false,
            libraries: BTreeSet::new(),
            from_published: vec!["Makevars".to_string()],
            packages: BTreeSet::new(),
            unpacked: None,
        };
        let failure = Knowledge::default().not_built("r-demo", &recipe, None, 1);
        assert_eq!(failure.failures[0].cause.kind, CauseKind::NoOutput);
        assert!(failure.candidates.is_empty() && failure.repair.is_none());
        for part in [
            "`r-demo` 1.0",
            "nothing for 60 minutes",
            "`--github",
            REPORT,
        ] {
            assert!(failure.message.contains(part), "{}", failure.message);
        }
    }
}
