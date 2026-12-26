//! The one rule for the identity of a wheel: a lock entry selects a wheel by its name, and then the
//! name, `METADATA`, `WHEEL`, and the environment must agree on this one wheel.

use std::str::FromStr;

use percent_encoding::percent_decode_str;
use rattler_conda_types::Subdir;
use rattler_lock::PackageHashes;
use uv_distribution_filename::WheelFilename;
use uv_normalize::PackageName as UvPackageName;
use uv_pep440::Version as UvVersion;
use uv_platform_tags::{AbiTag, CompressedTags, LanguageTag, PlatformTag};

use super::pypi::WheelFilenameTarget;

/// The limit of a filename on the filesystems of the targets. A compressed set of tags is a part of
/// a filename, and its check costs the product of its parts.
const MAX_FILENAME_BYTES: usize = 255;

/// The tag lines of `WHEEL` that an error shows.
const MAX_SHOWN_TAGS: usize = 3;

/// The name under which a wheel is stored.
#[derive(Debug, Clone)]
pub(crate) enum WheelName {
    File(WheelFilename),
    /// The directory `<name>-<version>`, which has no tag.
    Directory(UvPackageName, UvVersion),
}

impl WheelName {
    /// The name of a directory in `pkg-cache/`. It can be the raw last part of a URL.
    pub(crate) fn from_directory(directory: &str) -> Result<Self, String> {
        let decoded = percent_decode_str(directory)
            .decode_utf8()
            .map_err(|err| format!("`{directory}` is not UTF-8: {err}"))?;
        match WheelFilename::from_stem(&decoded) {
            Ok(filename) => Ok(Self::File(filename)),
            Err(err) => decoded
                .rsplit_once('-')
                .and_then(|(name, version)| {
                    Some(Self::Directory(
                        UvPackageName::from_str(name).ok()?,
                        UvVersion::from_str(version).ok()?,
                    ))
                })
                .ok_or_else(|| format!("`{directory}` is not the name of a wheel: {err}")),
        }
    }

    fn package(&self) -> (&UvPackageName, &UvVersion) {
        match self {
            Self::File(filename) => (&filename.name, &filename.version),
            Self::Directory(name, version) => (name, version),
        }
    }

    fn filename(&self) -> Option<&WheelFilename> {
        match self {
            Self::File(filename) => Some(filename),
            Self::Directory(..) => None,
        }
    }
}

/// What a lock entry wants.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Wanted<'a> {
    File {
        filename: &'a WheelFilename,
        /// The hash of this file alone. It fixes the content, thus another file never stands for
        /// this one, and `WHEEL` has nothing to add to the filename.
        hash: Option<&'a PackageHashes>,
    },
    Sdist(&'a UvPackageName, &'a UvVersion),
}

#[derive(PartialEq)]
enum Match {
    Exact,
    WithoutLocal,
}

impl Wanted<'_> {
    fn matches(&self, wheel: &WheelName) -> Option<Match> {
        let (name, version) = wheel.package();
        match (self, wheel) {
            (
                Self::File {
                    filename,
                    hash: Some(_),
                },
                _,
            ) => wheel
                .filename()
                .is_some_and(|wheel| is_same_file(wheel, filename))
                .then_some(Match::Exact),
            (Self::File { filename, .. }, WheelName::File(_)) => {
                ((name, version) == (&filename.name, &filename.version)).then_some(Match::Exact)
            }
            (Self::File { filename, .. }, WheelName::Directory(..)) => {
                names_wheel(filename, name, version).then_some(Match::Exact)
            }
            (Self::Sdist(wanted_name, _), _) if *wanted_name != name => None,
            (Self::Sdist(_, wanted), _) if *wanted == version => Some(Match::Exact),
            (Self::Sdist(_, wanted), _) => {
                is_version_of(wanted, version).then_some(Match::WithoutLocal)
            }
        }
    }

    /// Whether `wheel` has the version of the lock entry, thus no other wheel can win over it.
    pub(crate) fn is_exact(&self, wheel: &WheelName) -> bool {
        self.matches(wheel) == Some(Match::Exact)
    }

    /// The candidates that the lock entry selects. A wheel with a local version stands for a
    /// version without one only when no candidate has exactly the version of the lock entry.
    pub(crate) fn select<T>(&self, candidates: Vec<T>, name: impl Fn(&T) -> &WheelName) -> Vec<T> {
        let has_exact = candidates.iter().any(|item| self.is_exact(name(item)));
        candidates
            .into_iter()
            .filter(|item| match self.matches(name(item)) {
                Some(Match::Exact) => true,
                Some(Match::WithoutLocal) => !has_exact,
                None => false,
            })
            .collect()
    }

    pub(crate) fn filename(&self) -> Option<&WheelFilename> {
        match self {
            Self::File { filename, .. } => Some(filename),
            Self::Sdist(..) => None,
        }
    }

    pub(crate) fn hash(&self) -> Option<&PackageHashes> {
        match self {
            Self::File { hash, .. } => *hash,
            Self::Sdist(..) => None,
        }
    }
}

/// What `METADATA` and `WHEEL` of one wheel say.
#[derive(Debug, Clone)]
pub(crate) struct WheelContents {
    pub(crate) name: UvPackageName,
    pub(crate) version: UvVersion,
    /// The `Tag:` lines of `WHEEL`. One line can be a compressed set.
    pub(crate) tags: Vec<String>,
}

/// `==` compares the versions with PEP 440, thus the files of `1.0` and `1.0.0` are equal.
pub(crate) fn is_same_file(left: &WheelFilename, right: &WheelFilename) -> bool {
    left.to_string() == right.to_string()
}

/// Whether `version` is `full`, or `full` without its local part. `uv_install_wheel` accepts both
/// in `METADATA`, and a lockfile holds the version of the filename or the one of `METADATA`.
fn is_version_of(version: &UvVersion, full: &UvVersion) -> bool {
    version == full || *version == full.clone().without_local()
}

/// Whether two versions of one wheel agree, when each of them can leave out the local part.
pub(crate) fn is_same_release(left: &UvVersion, right: &UvVersion) -> bool {
    is_version_of(left, right) || is_version_of(right, left)
}

pub(crate) fn names_wheel(
    filename: &WheelFilename,
    name: &UvPackageName,
    version: &UvVersion,
) -> bool {
    *name == filename.name && is_version_of(version, &filename.version)
}

/// Check that the facts of one wheel agree, and return its filename. `wanted` is the lock entry
/// that selected the wheel.
pub(crate) fn check_wheel_identity(
    wheel: &WheelName,
    wanted: Option<&Wanted<'_>>,
    contents: Option<&WheelContents>,
    target: WheelFilenameTarget<'_>,
) -> Result<WheelFilename, String> {
    let locked = wanted.and_then(Wanted::filename);
    let filenames: Vec<&WheelFilename> = wheel.filename().into_iter().chain(locked).collect();
    if let Some(found) = contents {
        // `Version` keeps each `.0` at its end, thus a version that is equal to the one of the
        // filename has no limit. Each `Tag:` line is parsed together with it.
        let named = format!("{} {}", found.name, found.version);
        if named.len() > MAX_FILENAME_BYTES {
            return Err(format!(
                "`METADATA` has a name and a version of more than {MAX_FILENAME_BYTES} bytes"
            ));
        }
        let directory = match wheel {
            WheelName::File(_) => None,
            // The version of a directory without a filename comes from a lock entry or from
            // `METADATA`, and each of them can leave out the local part.
            WheelName::Directory(name, version) => {
                let agrees = found.name == *name && is_same_release(&found.version, version);
                (!agrees).then(|| format!("{name} {version}"))
            }
        };
        let filename = filenames
            .iter()
            .find(|filename| !names_wheel(filename, &found.name, &found.version))
            .map(ToString::to_string);
        if let Some(differs) = directory.or(filename) {
            return Err(format!("`METADATA` names `{named}`, not `{differs}`"));
        }
    }

    for filename in &filenames {
        let text = filename.to_string();
        if text.len() > MAX_FILENAME_BYTES {
            return Err(format!(
                "its filename is longer than {MAX_FILENAME_BYTES} bytes"
            ));
        }
        refuse_variant(filename)?;
    }
    let contents = contents.filter(|_| wanted.and_then(Wanted::hash).is_none());
    let lines = contents.map(tag_lines).transpose()?;
    let sets: Vec<&WheelFilename> = match &lines {
        Some(lines) => lines.iter().collect(),
        None => filenames.first().copied().into_iter().collect(),
    };
    let common: Vec<(&WheelFilename, TagSet)> = sets
        .into_iter()
        .filter_map(|set| Some((set, TagSet::common(set, &filenames)?)))
        .collect();
    let named = || {
        let files = filenames.iter().map(|file| format!("`{file}`"));
        let tags = contents.map(|found| format!("`WHEEL` ({})", shown_tags(&found.tags)));
        files.chain(tags).collect::<Vec<_>>().join(" and ")
    };
    if common.is_empty() {
        return Err(format!("{} have no tag in common", named()));
    }
    let Some((line, _)) = common.iter().find(|(_, set)| set.fits(target)) else {
        return Err(format!(
            "the tag of {} does not fit {}",
            named(),
            target.describe()
        ));
    };
    Ok(wheel.filename().unwrap_or(line).clone())
}

/// Refuse a tag of `WHEEL` that `filename` does not have. After the filename is lost, `WHEEL` alone
/// says where the wheel fits, thus it must not say more than the filename.
pub(crate) fn refuse_added_tags(
    filename: &WheelFilename,
    contents: &WheelContents,
) -> Result<(), String> {
    fn has_all<T: PartialEq>(all: &[T], parts: &[T]) -> bool {
        parts.iter().all(|part| all.contains(part))
    }
    for (line, tag) in tag_lines(contents)?.iter().zip(&contents.tags) {
        if !(has_all(filename.python_tags(), line.python_tags())
            && has_all(filename.abi_tags(), line.abi_tags())
            && has_all(filename.platform_tags(), line.platform_tags()))
        {
            return Err(format!(
                "`WHEEL` has the tag `{tag}`, which `{filename}` does not have"
            ));
        }
    }
    Ok(())
}

fn refuse_variant(filename: &WheelFilename) -> Result<(), String> {
    match filename.variant() {
        Some(variant) => Err(format!(
            "it is the variant `{variant}`, and no wheel variant is supported"
        )),
        None => Ok(()),
    }
}

/// The filename that each `Tag:` line gives. A line that is not a tag refuses the wheel, because a
/// line without an effect can hide what the wheel is.
fn tag_lines(contents: &WheelContents) -> Result<Vec<WheelFilename>, String> {
    let package = format!("{}-{}", contents.name.as_dist_info_name(), contents.version);
    contents
        .tags
        .iter()
        .map(|tag| {
            if tag.len() > MAX_FILENAME_BYTES {
                return Err(format!(
                    "a `Tag:` line of `WHEEL` is longer than {MAX_FILENAME_BYTES} bytes"
                ));
            }
            let line = WheelFilename::from_str(&format!("{package}-{tag}.whl"))
                .map_err(|err| format!("`WHEEL` has the wrong tag `{tag}`: {err}"))?;
            if line.build_tag().is_some() {
                return Err(format!("the tag `{tag}` of `WHEEL` has a build tag"));
            }
            refuse_variant(&line)?;
            Ok(line)
        })
        .collect()
}

fn shown_tags(tags: &[String]) -> String {
    let shown = tags
        .iter()
        .take(MAX_SHOWN_TAGS)
        .map(|tag| format!("`{tag}`"))
        .collect::<Vec<_>>()
        .join(", ");
    match tags.len().saturating_sub(MAX_SHOWN_TAGS) {
        0 => shown,
        more => format!("{shown}, and {more} more"),
    }
}

/// A compressed set of tags: each combination of the three parts. The common tags of two sets are
/// the combinations of the common parts, thus no step writes them out: a wheel controls their
/// count.
struct TagSet {
    python: Vec<LanguageTag>,
    abi: Vec<AbiTag>,
    platform: Vec<PlatformTag>,
}

impl TagSet {
    /// The tags of `set` that each of `filenames` has. `None` when there is no such tag.
    fn common(set: &WheelFilename, filenames: &[&WheelFilename]) -> Option<Self> {
        fn keep<'a, T: Clone + PartialEq + 'a>(
            parts: &[T],
            filenames: &[&'a WheelFilename],
            of: impl Fn(&'a WheelFilename) -> &'a [T],
        ) -> Option<Vec<T>> {
            let common: Vec<T> = parts
                .iter()
                .filter(|part| filenames.iter().all(|file| of(file).contains(part)))
                .cloned()
                .collect();
            (!common.is_empty()).then_some(common)
        }
        Some(Self {
            python: keep(set.python_tags(), filenames, WheelFilename::python_tags)?,
            abi: keep(set.abi_tags(), filenames, WheelFilename::abi_tags)?,
            platform: keep(set.platform_tags(), filenames, WheelFilename::platform_tags)?,
        })
    }

    fn fits(&self, target: WheelFilenameTarget<'_>) -> bool {
        match target {
            WheelFilenameTarget::Env(env) => env.tags.is_compatible(CompressedTags {
                python_tags: &self.python,
                abi_tags: &self.abi,
                platform_tags: &self.platform,
            }),
            WheelFilenameTarget::Platform(subdir) => self
                .platform
                .iter()
                .any(|tag| platform_tag_fits(tag, subdir)),
        }
    }
}

fn platform_tag_fits(tag: &PlatformTag, subdir: Subdir) -> bool {
    let tag = tag.to_string().to_ascii_lowercase();
    if tag == "any" {
        return true;
    }
    let ends_with = |arches: &[&str]| arches.iter().any(|arch| tag.ends_with(arch));
    let linux = tag.starts_with("linux_") || tag.starts_with("manylinux");
    let macos = tag.starts_with("macosx_");
    (subdir == Subdir::Linux64 && linux && ends_with(&["_x86_64"]))
        || (subdir == Subdir::LinuxAarch64 && linux && ends_with(&["_aarch64"]))
        || (subdir == Subdir::Osx64 && macos && ends_with(&["_x86_64", "_universal2"]))
        || (subdir == Subdir::OsxArm64 && macos && ends_with(&["_arm64", "_universal2"]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materialize::pypi::WheelEnvTarget;

    fn contents(tags: &[&str]) -> WheelContents {
        WheelContents {
            name: UvPackageName::from_str("demo").expect("a name"),
            version: UvVersion::from_str("1.0").expect("a version"),
            tags: tags.iter().map(ToString::to_string).collect(),
        }
    }

    fn file(filename: &str) -> WheelName {
        WheelName::File(WheelFilename::from_str(filename).expect("a wheel filename"))
    }

    #[test]
    fn one_tag_is_in_the_filename_and_in_wheel_and_fits_the_target() {
        const BOTH: &str = "demo-1.0-cp312-cp312-manylinux_2_17_x86_64.musllinux_1_2_x86_64.whl";
        const MUSL: &str = "cp312-cp312-musllinux_1_2_x86_64";
        const GLIBC: &str = "cp312-cp312-manylinux_2_17_x86_64";
        let env = WheelEnvTarget::from_versions(Subdir::Linux64, (3, 12), (2, 28)).expect("env");
        for (tags, fits) in [
            (&[MUSL, GLIBC][..], true),
            (
                &["cp312-cp312-manylinux_2_17_x86_64.musllinux_1_2_x86_64"],
                true,
            ),
            (&[MUSL], false),
            (&[MUSL, "py3-none-manylinux_2_17_x86_64"], false),
            (&[MUSL, "cp311-cp311-manylinux_2_17_x86_64"], false),
            (&[GLIBC, "1-cp312-cp312-manylinux_2_17_x86_64"], false),
            (&[GLIBC, "not a tag"], false),
        ] {
            for target in [
                WheelFilenameTarget::Env(&env),
                WheelFilenameTarget::Platform(Subdir::Linux64),
            ] {
                let result = check_wheel_identity(&file(BOTH), None, Some(&contents(tags)), target);
                assert_eq!(result.is_ok(), fits, "{tags:?} for {target:?}: {result:?}");
            }
        }
    }

    #[test]
    fn the_tag_set_of_uv_decides_alone_for_a_known_python_version() {
        let wheel = file("demo-1.0-py3-none-macosx_10_9_intel.whl");
        let env = WheelEnvTarget::from_versions(Subdir::Osx64, (3, 12), (2, 28)).expect("env");
        check_wheel_identity(&wheel, None, None, WheelFilenameTarget::Env(&env))
            .expect("uv accepts `intel` on x86_64");
    }

    #[test]
    fn a_directory_without_a_filename_gets_the_tag_that_fits() {
        let env = WheelEnvTarget::from_versions(Subdir::Linux64, (3, 12), (2, 28)).expect("env");
        let directory = WheelName::from_directory("demo-1.0").expect("a directory name");
        let found = contents(&["cp311-none-any", "py3-none-any"]);
        let filename = check_wheel_identity(
            &directory,
            None,
            Some(&found),
            WheelFilenameTarget::Env(&env),
        );
        assert_eq!(
            filename.expect("the second tag fits").to_string(),
            "demo-1.0-py3-none-any.whl"
        );
    }

    #[test]
    fn a_filename_that_no_filesystem_holds_is_refused() {
        let wheel = file(&format!("demo-1.0-py3-none-{}.whl", ["any"; 64].join(".")));
        let target = WheelFilenameTarget::Platform(Subdir::Linux64);
        let error = check_wheel_identity(&wheel, None, None, target).expect_err("too long");
        assert_eq!(error, "its filename is longer than 255 bytes");
    }

    #[test]
    fn a_version_of_metadata_that_no_filename_holds_is_refused() {
        let version = format!("1.0{}", ".0".repeat(100_000));
        let found = WheelContents {
            version: UvVersion::from_str(&version).expect("a version"),
            ..contents(&["py3-none-any"; 400])
        };
        let directory = WheelName::from_directory("demo-1.0").expect("a directory name");
        let target = WheelFilenameTarget::Platform(Subdir::Linux64);
        let error =
            check_wheel_identity(&directory, None, Some(&found), target).expect_err("too long");
        assert_eq!(
            error,
            "`METADATA` has a name and a version of more than 255 bytes"
        );
    }

    #[test]
    fn an_error_shows_a_limited_count_of_tags() {
        let tags = vec!["cp311-none-any"; 1000];
        let env = WheelEnvTarget::from_versions(Subdir::Linux64, (3, 12), (2, 28)).expect("env");
        let error = check_wheel_identity(
            &file("demo-1.0-py3-none-any.whl"),
            None,
            Some(&contents(&tags)),
            WheelFilenameTarget::Env(&env),
        )
        .expect_err("no common tag");
        assert!(error.contains("and 997 more"), "{error}");
        assert!(error.len() < 300, "{error}");
    }
}
