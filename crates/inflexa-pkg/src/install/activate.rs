use std::fmt;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::data::{GetsData, SizeOfData};
use super::licenses::{LeftOut, NamedPackage, named, warnings_of};
use super::removed::Changes;
use super::{
    ChangedPackage, FromConda, InstallDir, LeftPackage, LoadWarning, Plan, RemovedRequest,
    active_generation, content_of, digest_of, generation_name, read_json,
};
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::lost_names::LostNames;
use crate::output::{Report, serialize_path};
use crate::repair::Repair;
use crate::solve::Older;

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ActivateSummary {
    pub generation: u64,
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub path: PathBuf,
    /// The repairs that the recipes of this install have.
    pub repairs: Vec<Repair>,
    /// The ones of the result of `plan`.
    pub lost_names: Vec<LostNames>,
    /// The ones of the result of `plan`.
    pub older: Vec<Older>,
    /// The ones of the result of `plan`.
    pub from_conda: Vec<FromConda>,
    /// The ones of the result of `check`.
    pub warnings: Vec<LoadWarning>,
    /// The packages with data that this install built.
    pub data: Vec<PackageData>,
    /// The ones of the result of `check`.
    pub gets_data: Vec<GetsData>,
    /// The requests that left with this install.
    pub removed: Vec<RemovedRequest>,
    /// The other packages of the last generation that this one does not have. For a new environment,
    /// the base is the last generation, here and in `changed`.
    pub left: Vec<LeftPackage>,
    /// The packages that have another version, archive, or source than in the last generation.
    pub changed: Vec<ChangedPackage>,
    /// The ones of the result of `lock`.
    pub open_not_stated: Vec<NamedPackage>,
    /// The ones of the result of `lock`.
    pub left_out: Vec<LeftOut>,
}

/// The code is in `repairs`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PackageData {
    #[serde(flatten)]
    pub size: SizeOfData,
    pub version: String,
    /// The address of the source of the package.
    pub source: String,
}

impl fmt::Display for PackageData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SizeOfData {
            package,
            files,
            bytes,
        } = &self.size;
        let mib = bytes.div_ceil(1024 * 1024);
        let text = format!(
            "`{package}` {} from {} has the data of its `--data`: {files} files, {mib} MiB. Each session copies them into its home folder at its start",
            self.version, self.source
        );
        f.write_str(&sanitize_single_line(&text))
    }
}

impl Report for ActivateSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for repair in &self.repairs {
            let repair = sanitize_single_line(&repair.to_string());
            out.push_str(&format!("repaired: {repair}\n"));
        }
        for data in &self.data {
            out.push_str(&format!("{data}\n"));
        }
        for gets_data in &self.gets_data {
            out.push_str(&format!("{gets_data}\n"));
        }
        for lost in &self.lost_names {
            out.push_str(&format!("{lost}\n"));
        }
        for older in &self.older {
            out.push_str(&format!("{older}\n"));
        }
        for from_conda in &self.from_conda {
            out.push_str(&format!("{from_conda}\n"));
        }
        for removed in &self.removed {
            out.push_str(&format!("{removed}\n"));
        }
        for left in self.left.chunk_by(|a, b| a.environment == b.environment) {
            let packages = left
                .iter()
                .map(|of| format!("`{}` {}", of.package.name, of.package.version));
            out.push_str(&format!(
                "not in `{}`: {}\n",
                left[0].environment,
                packages.collect::<Vec<_>>().join(", ")
            ));
        }
        for changed in self.changed.chunk_by(|a, b| a.environment == b.environment) {
            let packages: Vec<String> = changed.iter().map(ToString::to_string).collect();
            out.push_str(&format!(
                "changed in `{}`: {}\n",
                changed[0].environment,
                packages.join(", ")
            ));
        }
        out.push_str(&named(&self.open_not_stated));
        out.push_str(&warnings_of(&self.left_out));
        out.push_str(&format!(
            "activated generation {}: {}\n",
            self.generation,
            self.path.display()
        ));
        out
    }
}

/// The part of the result of `check` that decides.
#[derive(Deserialize)]
struct CheckResult {
    outcome: String,
    content: Option<String>,
    #[serde(default)]
    warnings: Vec<LoadWarning>,
    #[serde(default)]
    data: Vec<SizeOfData>,
    #[serde(default)]
    gets_data: Vec<GetsData>,
}

/// Make the new generation active with one rename. The rename also refuses a second install from
/// the same generation, because the first one already made a folder with that name.
pub fn activate(dir: &InstallDir, check_file: &Path) -> Result<ActivateSummary> {
    let plan = Plan::read(dir)?;
    if active_generation(&dir.project)? + 1 != plan.generation {
        return Err(PkgError::ProjectChanged);
    }
    let result: CheckResult = read_json(check_file)?;
    let generation = dir.generation();
    let content = content_of(&generation)?;
    if result.outcome != "passed" || result.content != Some(digest_of(&generation, &content.files)?)
    {
        return Err(PkgError::Install(format!(
            "`{}` is not a passed check of these files",
            check_file.display()
        )));
    }

    for file in &content.files {
        sync(&generation.join(file))?;
    }
    for folder in &content.folders {
        sync(folder)?;
    }
    let path = dir.project.join(generation_name(plan.generation));
    make_active(&generation, &path)?;
    // The generation is active from here on, thus no failure is a failure of the install.
    if let Err(err) = sync(&dir.project) {
        eprintln!("warning: a loss of power can remove the new generation: {err}");
    }
    // A rest of the folder is not read again.
    fs::remove_dir_all(dir.root()).ok();
    let data = result.data.into_iter().filter_map(|size| {
        let mut builds = plan.builds.iter();
        let build = builds.find(|build| build.name == size.package)?;
        Some(PackageData {
            version: build.version.clone(),
            source: build.source.clone(),
            size,
        })
    });
    let Changes {
        removed,
        left,
        changed,
    } = plan.changes;
    let gets_data = result.gets_data.into_iter();
    let gets_data = gets_data.filter_map(|of| of.confirmed_by(&plan.roots));
    Ok(ActivateSummary {
        generation: plan.generation,
        data: data.collect(),
        gets_data: gets_data.collect(),
        path,
        repairs: plan.repairs,
        lost_names: plan.lost_names,
        older: plan.older,
        from_conda: plan.from_conda,
        warnings: result.warnings,
        removed,
        left,
        changed,
        open_not_stated: plan.open_not_stated,
        left_out: plan.left_out,
    })
}

/// The rename fails when another install made `path`, because a generation is never empty.
fn make_active(generation: &Path, path: &Path) -> Result<()> {
    fs::rename(generation, path).map_err(|source| {
        if matches!(
            source.kind(),
            ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists
        ) {
            PkgError::ProjectChanged
        } else {
            PkgError::Io {
                path: path.display().to_string(),
                source,
            }
        }
    })
}

fn sync(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::output::{ErrorClass, ErrorReport};

    #[test]
    fn the_rename_refuses_a_generation_that_another_install_made() {
        let project = tempfile::tempdir().expect("tempdir");
        let of = |folder: &str, content: &str| {
            let folder = project.path().join(folder);
            fs::create_dir(&folder).expect("create folder");
            fs::write(folder.join("project.toml"), content).expect("write file");
            folder
        };
        let winner = of("gen-1", "winner");
        let second = of("second", "second");
        let err = make_active(&second, &winner).expect_err("the second install");
        assert_eq!(
            err.to_string(),
            "the project changed after `plan`: run this install again"
        );
        assert_eq!(ErrorReport::from(&err).class, ErrorClass::ProjectChanged);
        for (folder, content) in [(winner, "winner"), (second, "second")] {
            let found = fs::read_to_string(folder.join("project.toml")).expect("read file");
            assert_eq!(found, content);
        }
    }
}
