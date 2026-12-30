//! The answer of `rattler-build` 0.81.0 to "does this patch apply to our
//! source": `apply_patch_custom` of its `source/patch.rs` with the same
//! patcher (`flickzeug`) and the same settings. It keeps the result in memory
//! and writes nothing.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek};
use std::path::{Path, PathBuf};

use flickzeug::{
    ApplyConfig, ApplyOutcome, FuzzyConfig, HunkRangeStrategy, LineEndHandling, ParserConfig,
    apply_bytes_reporting, apply_bytes_with_config, patch_from_bytes_with_config,
};

use inflexa_pkg::bounded::{PastLimit, unpacks_past};

use super::is_inside;
use crate::fetch::expanded;

type Result<T> = std::result::Result<T, String>;

/// The unpacked size of a source that a patch changes. An install has this tree in memory
/// (`--tmpfs /tmp`), thus the limit is lower than the one of a source that no patch changes.
const MAX_TREE_BYTES: usize = 1 << 30;

/// The two sides of one diff. `None` is `/dev/null`.
type Sides = (Option<PathBuf>, Option<PathBuf>);

/// A source archive with the patches that applied so far.
pub struct SourceTree {
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// The files that a patch wrote, and the ones that it removed (`None`).
    changed: BTreeMap<PathBuf, Option<Vec<u8>>>,
}

fn config() -> ApplyConfig {
    ApplyConfig {
        line_end_strategy: LineEndHandling::KeepOriginal,
        fuzzy_config: FuzzyConfig {
            max_fuzz: 2,
            ignore_whitespace: true,
            ignore_case: false,
            similarity_threshold: 0.8,
        },
    }
}

fn side(path: Option<&[u8]>) -> Result<Option<PathBuf>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let path = PathBuf::from(String::from_utf8_lossy(path).into_owned());
    if !is_inside(&path) {
        return Err(format!("{} is outside of the source", path.display()));
    }
    Ok(Some(path))
}

fn stripped(path: &Path, level: usize) -> Option<PathBuf> {
    let path: PathBuf = path.components().skip(level).collect();
    (!path.as_os_str().is_empty()).then_some(path)
}

impl SourceTree {
    /// Unpack an R source archive, whose root is the directory `package`.
    pub fn unpack(archive: &Path, package: &str) -> Result<Self> {
        let failed = |err: io::Error| match PastLimit::of(&err) {
            Some(past) => format!("the source archive: {}", unpacks_past(past.max_bytes)),
            None => format!("the source archive: {err}"),
        };
        let mut file = File::open(archive).map_err(failed)?;
        // The error of `tar` does not name the limit, and it comes when the tree is in memory.
        io::copy(&mut expanded(&file, MAX_TREE_BYTES), &mut io::sink()).map_err(failed)?;
        file.rewind().map_err(failed)?;
        let dir = tempfile::tempdir().map_err(failed)?;
        tar::Archive::new(expanded(&file, MAX_TREE_BYTES))
            .unpack(dir.path())
            .map_err(failed)?;
        Ok(Self {
            root: dir.path().canonicalize().map_err(failed)?.join(package),
            _dir: dir,
            changed: BTreeMap::new(),
        })
    }

    /// Apply one patch, or change nothing and tell why it does not apply.
    pub fn apply(&mut self, patch: &[u8]) -> Result<()> {
        let before = self.changed.clone();
        let result = self.apply_each_diff(patch);
        if result.is_err() {
            self.changed = before;
        }
        result
    }

    /// The file behind `path`. A link of the archive that leads outside of the
    /// source names no file, so that the answer does not depend on this host.
    fn locate(&self, path: &Path) -> Option<PathBuf> {
        let file = self.root.join(path).canonicalize().ok()?;
        file.starts_with(&self.root).then_some(file)
    }

    fn exists(&self, path: &Path) -> bool {
        match self.changed.get(path) {
            Some(content) => content.is_some(),
            None => self.locate(path).is_some(),
        }
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        match self.changed.get(path) {
            Some(Some(content)) => Ok(content.clone()),
            Some(None) => Err(format!("{} is removed", path.display())),
            None => {
                let file = self
                    .locate(path)
                    .ok_or_else(|| format!("{} is not in the source", path.display()))?;
                std::fs::read(file).map_err(|err| format!("{}: {err}", path.display()))
            }
        }
    }

    fn strip_level(&self, sides: &[Sides]) -> usize {
        let existing: Vec<&PathBuf> = sides
            .iter()
            .filter(|(original, _)| original.is_some())
            .flat_map(|(original, modified)| [original, modified])
            .flatten()
            .collect();
        let deepest = existing.iter().map(|path| path.components().count()).max();
        (0..deepest.unwrap_or(0))
            .find(|level| {
                existing
                    .iter()
                    .any(|path| stripped(path, *level).is_some_and(|path| self.exists(&path)))
            })
            .unwrap_or_else(|| {
                let git_style = sides
                    .iter()
                    .flat_map(|(original, modified)| [original, modified])
                    .flatten()
                    .any(|path| path.starts_with("a") || path.starts_with("b"));
                usize::from(git_style)
            })
    }

    /// `foo.orig` of a diff names `foo` when the source has `foo`.
    fn without_backup(&self, original: PathBuf, modified: &Path) -> PathBuf {
        let is_backup = original
            .extension()
            .is_some_and(|extension| extension == "orig" || extension == "bak")
            && original.file_stem() == modified.file_name();
        if is_backup && self.exists(modified) {
            modified.to_path_buf()
        } else {
            original
        }
    }

    fn apply_each_diff(&mut self, patch: &[u8]) -> Result<()> {
        let patch = patch_from_bytes_with_config(
            patch,
            ParserConfig {
                hunk_strategy: HunkRangeStrategy::Recount,
                skip_order_check: true,
                strip_ab_prefix: true,
            },
        )
        .map_err(|err| err.to_string())?;
        let sides = (&patch)
            .into_iter()
            .map(|diff| Ok((side(diff.original())?, side(diff.modified())?)))
            .collect::<Result<Vec<Sides>>>()?;
        let level = self.strip_level(&sides);
        let strip = |path: Option<PathBuf>| path.and_then(|path| stripped(&path, level));
        for (diff, (original, modified)) in patch.into_iter().zip(sides) {
            let made = |path: &Path| {
                apply_bytes_with_config(&[], &diff, &config())
                    .map(|(content, _)| content)
                    .map_err(|err| format!("{}: {err}", path.display()))
            };
            match (strip(original), strip(modified)) {
                (None, None) => {}
                (None, Some(modified)) => {
                    let content = made(&modified)?;
                    self.changed.insert(modified, Some(content));
                }
                (Some(original), None) => {
                    self.changed.insert(original, None);
                }
                (Some(original), Some(modified)) => {
                    let original = self.without_backup(original, &modified);
                    if !self.exists(&original) {
                        if original == modified || !self.exists(&modified) {
                            let content = made(&modified)?;
                            self.changed.insert(modified, Some(content));
                        }
                        continue;
                    }
                    let content = self.read(&original)?;
                    match apply_bytes_reporting(&content, &diff, &config()) {
                        ApplyOutcome::AlreadyApplied(_) => {}
                        ApplyOutcome::Applied(content, _) => {
                            self.changed.insert(original, None);
                            self.changed.insert(modified, Some(content));
                        }
                        ApplyOutcome::Failed(err) => {
                            // The other lines of the message hold the hunk.
                            let err = err.to_string();
                            let reason = err.lines().next().unwrap_or_default();
                            return Err(format!("{}: {reason}", original.display()));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Another version of `rattler-build` or of `flickzeug` can apply a patch
    /// in another way: compare the `apply_patch_custom` of `rattler-build` and
    /// the version of `flickzeug` in its `Cargo.lock` with this file, then
    /// change the versions here.
    #[test]
    fn the_patcher_is_the_one_of_the_locked_rattler_build() {
        let read = |name: &str| {
            let path = format!("{}/../../{name}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read_to_string(path).expect(name)
        };
        let ours = read("Cargo.lock");
        let ours: Vec<&str> = ours
            .split("[[package]]")
            .filter_map(|package| package.trim().strip_prefix("name = \"flickzeug\"\n"))
            .filter_map(|package| package.lines().next())
            .collect();
        assert_eq!(ours, ["version = \"0.6.0\""]);

        let lock = read("pixi.lock");
        let mut versions: Vec<&str> = lock
            .lines()
            .filter_map(|line| line.split_once("/rattler-build-"))
            .filter_map(|(_, rest)| rest.split('-').next())
            .collect();
        versions.sort_unstable();
        versions.dedup();
        assert_eq!(versions, ["0.81.0"]);
    }
}
