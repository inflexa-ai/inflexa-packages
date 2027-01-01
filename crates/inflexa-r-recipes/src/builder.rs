use std::collections::BTreeSet;

use inflexa_catalog::r_lock::conda_name;

use crate::dcf::{Dependency, is_base_package};
use crate::error::{RecipeError, Result};
use crate::fetch::{BIOCONDUCTOR_URL, CRAN_URL};
use crate::published::{Copied, SCRIPT, Taken};
use crate::recipe::{
    About, Build, DynamicLinking, GitSource, PackageFiles, PackageHeader, R_BASE_SPEC, Recipe,
    Requirements, Script, Source, Test, UrlSource,
};
use crate::resolve::{Origin, Package, bioc_path};
use crate::sysreqs::{Mapped, override_for};

const BUILD_SCRIPT: &str = "R CMD INSTALL .";
/// The copy that `r-base` ships of each standard license, under this prefix.
pub(crate) const R_LICENSE_DIR: &str = "${{ PREFIX }}/lib/R/share/licenses/";

/// The build requirements of each compiled package. The generator does not
/// predict the languages, the BLAS link, or the libraries of a package from
/// its files, because `configure` writes files at build time
/// (`src/Makevars`). `r-base` brings `libblas` and `liblapack` into the host
/// and run environments, so they are no requirement of their own. A published
/// recipe does not name `patch`: the build environment of conda-forge has it,
/// and the `provisioner` image does not (`r-hdf5r`).
const COMPILED_BUILD: [&str; 6] = [
    "${{ compiler('c') }}",
    "${{ compiler('cxx') }}",
    "${{ compiler('fortran') }}",
    "make",
    "pkg-config",
    "patch",
];

/// The host requirements of each compiled package without a published recipe.
/// `r-base` brings only the runtime `libzlib`, and packages include `zlib.h` or link `-lz` with no
/// `SystemRequirements` entry.
pub(crate) const COMPILED_HOST: [&str; 1] = ["zlib"];

/// What the generator knows about one package of the closure when it writes
/// the recipe.
pub struct PackageFacts<'a> {
    pub package: &'a Package,
    /// The sha256 of the source archive, when the source is an archive.
    pub sha256: Option<&'a str>,
    /// Whether the package directory has a `src` entry, of any type.
    pub has_src: bool,
    pub needs_compilation: Option<bool>,
    /// The conda packages of `SystemRequirements`, for a package with no
    /// published recipe.
    pub mapped: &'a Mapped,
    pub published: Option<&'a Taken>,
    /// The patches of the package source, in the order to apply.
    pub patches: Vec<String>,
    pub license: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub url: Option<&'a str>,
}

pub struct BuildContext {
    /// The Bioconductor version of the catalog, as `r-sources.toml` names it.
    pub bioc_version: String,
    /// A license that `map_license` does not know becomes `LicenseRef-<Package>`: an install asks a
    /// person about it, and the catalog must not have it.
    pub takes_unknown_license: bool,
}

/// Drop each spec that adds nothing: a second copy, and a bare name next to a
/// constraint of the same package. Two constraints of one package both stay.
fn dedup(items: Vec<String>) -> Vec<String> {
    let constrained: BTreeSet<String> = items
        .iter()
        .filter_map(|item| Some(item.split_once(' ')?.0.to_string()))
        .collect();
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| !constrained.contains(item) && seen.insert(item.clone()))
        .collect()
}

fn archive_name(package: &Package) -> String {
    format!("{}_{}.tar.gz", package.name, package.r_version)
}

/// The package and the R version of `<Package>_<R version>.tar.gz`.
pub(crate) fn parse_archive_name(file: &str) -> Option<(&str, r_description::Version)> {
    let (name, version) = file.strip_suffix(".tar.gz")?.split_once('_')?;
    Some((name, version.parse().ok()?))
}

fn sources(facts: &PackageFacts<'_>, ctx: &BuildContext) -> Vec<Source> {
    let package = facts.package;
    let patches = &facts.patches;
    let mut sources = Vec::new();
    match &package.origin {
        Origin::Cran => {
            let file = archive_name(package);
            sources.push(
                UrlSource {
                    url: vec![
                        format!("{CRAN_URL}/src/contrib/{file}"),
                        format!("{CRAN_URL}/src/contrib/Archive/{}/{file}", package.name),
                    ],
                    sha256: facts.sha256.map(str::to_string),
                    target_directory: None,
                    patches: patches.clone(),
                }
                .into(),
            );
        }
        Origin::Bioc(repo) => {
            let file = archive_name(package);
            sources.push(
                UrlSource {
                    url: vec![format!(
                        "{BIOCONDUCTOR_URL}/{}/{}/src/contrib/{file}",
                        ctx.bioc_version,
                        bioc_path(*repo)
                    )],
                    sha256: facts.sha256.map(str::to_string),
                    target_directory: None,
                    patches: patches.clone(),
                }
                .into(),
            );
        }
        Origin::CranArchive { file } => {
            sources.push(
                UrlSource {
                    url: vec![format!(
                        "{CRAN_URL}/src/contrib/Archive/{}/{file}",
                        package.name
                    )],
                    sha256: facts.sha256.map(str::to_string),
                    target_directory: None,
                    patches: patches.clone(),
                }
                .into(),
            );
        }
        Origin::GitHub { repo, commit, .. } => {
            sources.push(
                GitSource {
                    git: format!("https://github.com/{repo}"),
                    rev: commit.clone(),
                    patches: patches.clone(),
                }
                .into(),
            );
        }
        Origin::Git { url, commit, .. } => {
            sources.push(
                GitSource {
                    git: url.clone(),
                    rev: commit.clone(),
                    patches: patches.clone(),
                }
                .into(),
            );
        }
    }
    if let Some(override_) = override_for(&package.name) {
        sources.extend(override_.sources);
    }
    sources
}

/// The files that a published script leaves in the prefix and that are not
/// files of the package, by the text of the script that makes them.
/// rattler-build packs each new file of the prefix.
const LEFT_BY_SCRIPT: [(&str, &[&str]); 2] = [
    // A copy of a header of the host environment.
    ("sed -i.bak", &["**/*.bak"]),
    // RcppParallel links each TBB library of `TBB_LIB` into its own folder. From there, the loader
    // does not find the libraries that these two need. `StanHeaders` needs the folder.
    (
        "TBB_LIB=",
        &[
            "**/library/*/lib/libtbbbind*",
            "**/library/*/lib/libtbbmalloc_proxy*",
        ],
    ),
];

fn package_files(copied: &Copied) -> Option<PackageFiles> {
    let script = String::from_utf8_lossy(copied.files.get(SCRIPT)?);
    let exclude: Vec<String> = LEFT_BY_SCRIPT
        .iter()
        .filter(|(text, _)| script.contains(text))
        .flat_map(|(_, globs)| globs.iter().map(ToString::to_string))
        .collect();
    (!exclude.is_empty()).then_some(PackageFiles { exclude })
}

fn copied<'a>(facts: &PackageFacts<'a>) -> Option<&'a Copied> {
    facts.published.and_then(|taken| taken.copied.as_ref())
}

fn subdir_of(origin: &Origin) -> Option<&str> {
    match origin {
        Origin::GitHub { subdir, .. } | Origin::Git { subdir, .. } => subdir.as_deref(),
        Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => None,
    }
}

/// The commands of the build: the environment first, then the install of the
/// package directory. Each value is quoted: a space in a value ends an
/// `export` assignment.
fn build_script(origin: &Origin, env: &[(&str, &str)], rust: bool, has_src: bool) -> Vec<String> {
    let mut script = Vec::new();
    if rust {
        // The compiler package sets it, and Cargo then writes to `target/<triple>/release`. The
        // packages link from `target/release`. An empty value is an error for Cargo.
        script.push("unset CARGO_BUILD_TARGET".to_string());
        // Cargo does not read `LDFLAGS`, which has the path of the libraries of `host`. The C
        // compiler that links for Cargo reads this variable.
        script.push("export LIBRARY_PATH=\"$PREFIX/lib\"".to_string());
    }
    script.extend(
        env.iter()
            .map(|(name, value)| format!("export {name}=\"{value}\"")),
    );
    let is_git = matches!(origin, Origin::GitHub { .. } | Origin::Git { .. });
    let install = if is_git && has_src {
        // `make` takes a compiled file of the repository, which is of another machine. An archive of
        // CRAN has none, because `R CMD build` deletes them.
        format!("rm -f src/*.o src/*.so && {BUILD_SCRIPT}")
    } else {
        BUILD_SCRIPT.to_string()
    };
    script.push(match subdir_of(origin) {
        Some(subdir) => format!("cd {subdir} && {install}"),
        None => install,
    });
    script
}

fn home(facts: &PackageFacts<'_>) -> String {
    let package = facts.package;
    if let Some(urls) = facts.url
        && let Some(first) = urls
            .split(|c: char| c == ',' || c.is_whitespace())
            .find(|url| {
                url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            })
    {
        return first.to_string();
    }
    match &package.origin {
        Origin::Cran | Origin::CranArchive { .. } => {
            format!("https://CRAN.R-project.org/package={}", package.name)
        }
        Origin::Bioc(repo) => format!("{BIOCONDUCTOR_URL}/{}/{}", bioc_path(*repo), package.name),
        Origin::GitHub { repo, .. } => format!("https://github.com/{repo}"),
        Origin::Git { url, .. } => url.clone(),
    }
}

/// A file name with no directory part and no glob character:
/// `rattler-build` copies each `about.license_file` from the build host into
/// the package, so `../` or `*` must not reach it.
pub(crate) fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The R license forms that `map_license` knows: the form, its SPDX
/// expression, and the license texts that `r-base` ships for it in
/// `lib/R/share/licenses/`. The SPDX id is the one of R
/// `share/licenses/license.db`, except where a row says otherwise. A text that
/// is the SPDX expression of a row is that license too.
const R_LICENSE_FORMS: &[(&str, &str, &[&str])] = &[
    ("GPL-2", "GPL-2.0-only", &["GPL-2"]),
    ("GPL-3", "GPL-3.0-only", &["GPL-3"]),
    ("GPL (>= 2)", "GPL-2.0-or-later", &["GPL-2"]),
    ("GPL (>= 2.0)", "GPL-2.0-or-later", &["GPL-2"]),
    ("GPL (>= 3)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (>= 3.0)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (== 2)", "GPL-2.0-only", &["GPL-2"]),
    ("GPL (== 3)", "GPL-3.0-only", &["GPL-3"]),
    ("GPL (> 2)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (== 3.0)", "GPL-3.0-only", &["GPL-3"]),
    ("GPL (<= 2)", "GPL-2.0-only", &["GPL-2"]),
    ("GPL (<= 2.0)", "GPL-2.0-only", &["GPL-2"]),
    ("GPL 2", "GPL-2.0-only", &["GPL-2"]),
    ("GPL version 2", "GPL-2.0-only", &["GPL-2"]),
    ("GPL (>= 2.0.0)", "GPL-2.0-or-later", &["GPL-2"]),
    ("GPL >= 2.0", "GPL-2.0-or-later", &["GPL-2"]),
    ("GPL Version 2 or later", "GPL-2.0-or-later", &["GPL-2"]),
    (
        "GNU General Public License (>= 2)",
        "GPL-2.0-or-later",
        &["GPL-2"],
    ),
    ("GPL 3", "GPL-3.0-only", &["GPL-3"]),
    ("GPL 3.0", "GPL-3.0-only", &["GPL-3"]),
    ("GPL-3.0", "GPL-3.0-only", &["GPL-3"]),
    ("GPL v3", "GPL-3.0-only", &["GPL-3"]),
    ("GPL version 3", "GPL-3.0-only", &["GPL-3"]),
    ("GNU GPLv3", "GPL-3.0-only", &["GPL-3"]),
    // No GPL is between 2 and 3, thus each of these versions starts at 3.
    ("GPL (>= 2.1)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (>= 2.10)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (>= 2.15.1)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL (>= 3.0.0)", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL >= 3", "GPL-3.0-or-later", &["GPL-3"]),
    ("GPL >= 3.0", "GPL-3.0-or-later", &["GPL-3"]),
    (
        "GNU General Public License (>= 3)",
        "GPL-3.0-or-later",
        &["GPL-3"],
    ),
    (
        "GNU General Public License version 3",
        "GPL-3.0-only",
        &["GPL-3"],
    ),
    (
        "GNU General Public License v3.0.",
        "GPL-3.0-only",
        &["GPL-3"],
    ),
    ("LGPL-2", "LGPL-2.0-only", &["LGPL-2"]),
    ("LGPL-2.1", "LGPL-2.1-only", &["LGPL-2.1"]),
    ("LGPL (== 2.1)", "LGPL-2.1-only", &["LGPL-2.1"]),
    (
        "LGPL (>= 2.0, < 3)",
        "LGPL-2.0-only OR LGPL-2.1-only",
        &["LGPL-2", "LGPL-2.1"],
    ),
    // The LGPL 3 is a list of permissions that adds to the GPL 3, thus its
    // text is not complete without the GPL 3 text.
    ("LGPL-3", "LGPL-3.0-only", &["LGPL-3", "GPL-3"]),
    ("LGPL (>= 2)", "LGPL-2.0-or-later", &["LGPL-2"]),
    ("LGPL (>= 2.0)", "LGPL-2.0-or-later", &["LGPL-2"]),
    ("LGPL (>= 2.1)", "LGPL-2.1-or-later", &["LGPL-2.1"]),
    ("LGPL (>= 3)", "LGPL-3.0-or-later", &["LGPL-3", "GPL-3"]),
    ("LGPL (>= 3.0)", "LGPL-3.0-or-later", &["LGPL-3", "GPL-3"]),
    ("AGPL-3", "AGPL-3.0-only", &["AGPL-3"]),
    ("AGPL (>= 3)", "AGPL-3.0-or-later", &["AGPL-3"]),
    ("AGPL (>= 3.0)", "AGPL-3.0-or-later", &["AGPL-3"]),
    ("MIT License", "MIT", &["MIT"]),
    ("Apache License (>= 2.0)", "Apache-2.0", &["Apache-2.0"]),
    ("Apache License (>= 2)", "Apache-2.0", &["Apache-2.0"]),
    ("Apache License (== 2.0)", "Apache-2.0", &["Apache-2.0"]),
    ("Apache License (== 2)", "Apache-2.0", &["Apache-2.0"]),
    ("Apache License 2.0", "Apache-2.0", &["Apache-2.0"]),
    ("Apache License Version 2.0", "Apache-2.0", &["Apache-2.0"]),
    (
        "Apache-2.0 or MIT",
        "Apache-2.0 OR MIT",
        &["Apache-2.0", "MIT"],
    ),
    ("BSD_2_clause", "BSD-2-Clause", &["BSD_2_clause"]),
    ("BSD 2-clause License", "BSD-2-Clause", &["BSD_2_clause"]),
    ("BSD_3_clause", "BSD-3-Clause", &["BSD_3_clause"]),
    ("BSD 3-clause License", "BSD-3-Clause", &["BSD_3_clause"]),
    ("Artistic License 2.0", "Artistic-2.0", &["Artistic-2.0"]),
    ("Artistic 2.0", "Artistic-2.0", &["Artistic-2.0"]),
    (
        "The Artistic License, Version 2.0",
        "Artistic-2.0",
        &["Artistic-2.0"],
    ),
    ("CC0", "CC0-1.0", &["CC0-1.0"]),
    // `r-base` ships no copy of the Mozilla Public License: the package
    // `LICENSE` file holds it, as the `r-data.table` feedstock does.
    ("MPL (>= 2)", "MPL-2.0", &[]),
    ("MPL (>= 2.0)", "MPL-2.0", &[]),
    ("Mozilla Public License 2.0", "MPL-2.0", &[]),
    ("Mozilla Public License Version 2.0", "MPL-2.0", &[]),
    // `r-base` ships no copy of these licenses. SPDX deprecates the
    // `license.db` id `BSD-2-Clause-FreeBSD` for `BSD-2-Clause-Views`, and
    // `rattler-build` refuses the deprecated id.
    ("Boost Software License 1.0", "BSL-1.0", &[]),
    ("Artistic-1.0", "Artistic-1.0", &[]),
    ("CC BY 4.0", "CC-BY-4.0", &[]),
    ("CCBY-4.0", "CC-BY-4.0", &[]),
    (
        "Creative Commons Attribution 4.0 International License",
        "CC-BY-4.0",
        &[],
    ),
    ("CC BY-SA 4.0", "CC-BY-SA-4.0", &[]),
    (
        "Creative Commons Attribution-ShareAlike 4.0 International License",
        "CC-BY-SA-4.0",
        &[],
    ),
    ("CeCILL-2", "CECILL-2.0", &[]),
    ("CeCILL-2.1", "CECILL-2.1", &[]),
    ("CeCILL (>= 2)", "CECILL-2.0 OR CECILL-2.1", &[]),
    // `license.db` has only version 1.0. The author permits each later version,
    // and version 2.0 exists.
    ("EPL (>= 1.0)", "EPL-1.0 OR EPL-2.0", &[]),
    ("EUPL-1.1", "EUPL-1.1", &[]),
    ("EUPL (>= 1.1)", "EUPL-1.1 OR EUPL-1.2", &[]),
    ("EUPL (== 1.2)", "EUPL-1.2", &[]),
    ("EUPL (>= 1.2)", "EUPL-1.2", &[]),
    ("Mozilla Public License 1.1", "MPL-1.1", &[]),
    ("Common Public License Version 1.0", "CPL-1.0", &[]),
    ("FreeBSD", "BSD-2-Clause-Views", &[]),
    ("FreeBSD License", "BSD-2-Clause-Views", &[]),
    ("zlib License", "Zlib", &[]),
    // `license.db` does not have these licenses.
    ("CC-BY 2.0", "CC-BY-2.0", &[]),
    ("CC BY-SA 3.0", "CC-BY-SA-3.0", &[]),
    ("Unlicense", "Unlicense", &[]),
    // R defines `Unlimited`, and SPDX has no id for it.
    ("Unlimited", "LicenseRef-Unlimited", &[]),
];

/// The license names of R with no version, in the form of `R_LICENSE_FORMS`.
/// The source is `share/licenses/license.db` of the R of `R_BASE_SPEC`: such a
/// name means each version that this file has. The GNU licenses are the
/// exception, because their text lets the user select each version that the FSF
/// published. The GPL starts at version 1, for which `r-base` ships no text,
/// the LGPL at version 2.0, the name "Lesser" at version 2.1, and the AGPL at
/// version 3. The Apache License is only version 2.0, although R also names
/// version 1.1.
const R_VERSIONLESS_FORMS: &[(&str, &str, &[&str])] = &[
    ("GPL", "GPL-1.0-or-later", &["GPL-2", "GPL-3"]),
    (
        "GNU General Public License",
        "GPL-1.0-or-later",
        &["GPL-2", "GPL-3"],
    ),
    (
        "GPL (http://www.gnu.org/copyleft/gpl.html)",
        "GPL-1.0-or-later",
        &["GPL-2", "GPL-3"],
    ),
    (
        "LGPL",
        "LGPL-2.0-or-later",
        &["LGPL-2", "LGPL-2.1", "LGPL-3", "GPL-3"],
    ),
    (
        "GNU Lesser General Public License",
        "LGPL-2.1-or-later",
        &["LGPL-2.1", "LGPL-3", "GPL-3"],
    ),
    (
        "GNU Library General Public License",
        "LGPL-2.0-or-later",
        &["LGPL-2", "LGPL-2.1", "LGPL-3", "GPL-3"],
    ),
    ("AGPL", "AGPL-3.0-or-later", &["AGPL-3"]),
    (
        "GNU Affero General Public License",
        "AGPL-3.0-or-later",
        &["AGPL-3"],
    ),
    ("Apache License", "Apache-2.0", &["Apache-2.0"]),
    (
        "Artistic License",
        "Artistic-1.0 OR Artistic-2.0",
        &["Artistic-2.0"],
    ),
    ("BSL", "BSL-1.0", &[]),
    ("Boost Software License", "BSL-1.0", &[]),
    ("CeCILL", "CECILL-2.0 OR CECILL-2.1", &[]),
    ("CPL", "CPL-1.0", &[]),
    ("Common Public License", "CPL-1.0", &[]),
    ("EPL", "EPL-1.0", &[]),
    ("Eclipse Public License", "EPL-1.0", &[]),
    ("EUPL", "EUPL-1.1 OR EUPL-1.2", &[]),
    ("European Union Public License", "EUPL-1.1 OR EUPL-1.2", &[]),
    ("Lucent Public License", "LPL-1.02", &[]),
    ("MPL", "MPL-1.0 OR MPL-1.1 OR MPL-2.0", &[]),
    (
        "Mozilla Public License",
        "MPL-1.0 OR MPL-1.1 OR MPL-2.0",
        &[],
    ),
];

/// Each license form with its SPDX expression and its texts.
fn license_forms()
-> impl Iterator<Item = &'static (&'static str, &'static str, &'static [&'static str])> {
    R_LICENSE_FORMS.iter().chain(R_VERSIONLESS_FORMS)
}

/// Map an R `License` field to an SPDX expression and the license files to
/// ship, as conda-forge does: a standard license takes the copy that `r-base`
/// ships in `lib/R/share/licenses/`, and `file X` adds `X` from the package.
///
/// Writing R Extensions: `|` separates alternatives, and `+ file X` after a
/// license adds the terms of `X`. A template license (MIT, BSD) takes the year
/// and the holder from `X`, thus it stays as it is. Any other license gets `AND
/// LicenseRef-<Package>`, because `X` restricts it. An alternative that names a
/// file alone adds no term, and a field with no term gives
/// `LicenseRef-<Package>`. A `+` with nothing after it fails the run, because
/// an author can write `GPL-3+` for version 3 or later. A form matches without
/// regard to white space, as R reads `GPL (>=2)` as `GPL (>= 2)`. A form that
/// the table does not know fails the run, because `rattler-build` refuses a
/// license that is not SPDX.
pub fn map_license(license: &str, package: &str) -> Result<(String, Vec<String>)> {
    fn ship(files: &mut Vec<String>, file: String) {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    let same_form = |form: &str, part: &str| {
        form.chars()
            .filter(|c| !c.is_whitespace())
            .eq(part.chars().filter(|c| !c.is_whitespace()))
    };
    let no_mapping = |part: &str| {
        RecipeError::source(format!(
            "{package}: License {license:?}: {part:?} has no SPDX mapping"
        ))
    };
    let mut terms: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for alternative in license.split('|').map(str::trim) {
        let mut base: Option<&str> = None;
        let mut has_file = false;
        if alternative.is_empty() {
            continue;
        }
        for part in alternative.split('+').map(str::trim) {
            if part.is_empty() {
                return Err(no_mapping(alternative));
            }
            if let ["file", file] = part.split_whitespace().collect::<Vec<_>>()[..] {
                if !is_plain_file_name(file) {
                    return Err(RecipeError::source(format!(
                        "{package}: License {license:?}: {file:?} is not a plain file name"
                    )));
                }
                ship(&mut files, file.to_string());
                has_file = true;
                continue;
            }
            let (_, spdx, texts) = license_forms()
                .find(|(form, spdx, _)| same_form(form, part) || same_form(spdx, part))
                .ok_or_else(|| no_mapping(part))?;
            if base.replace(spdx).is_some() {
                return Err(no_mapping(alternative));
            }
            for text in *texts {
                ship(&mut files, format!("{R_LICENSE_DIR}{text}"));
            }
        }
        match base {
            Some(spdx) if has_file && !matches!(spdx, "MIT" | "BSD-2-Clause" | "BSD-3-Clause") => {
                // `AND` binds before `OR` in SPDX.
                let spdx = if spdx.contains(" OR ") {
                    format!("({spdx})")
                } else {
                    spdx.to_string()
                };
                terms.push(format!("{spdx} AND LicenseRef-{package}"));
            }
            Some(spdx) => terms.push(spdx.to_string()),
            None => {}
        }
    }
    if terms.is_empty() {
        terms.push(format!("LicenseRef-{package}"));
    }
    Ok((terms.join(" OR "), files))
}

fn dependency_specs(package: &Package, include_linking_to: bool) -> Vec<String> {
    let spec = |dependency: &Dependency| {
        (!is_base_package(&dependency.name)).then(|| dependency.conda_spec())
    };
    let mut specs: Vec<String> = package
        .depends
        .iter()
        .chain(&package.imports)
        .chain(&package.undeclared)
        .filter_map(spec)
        .collect();
    if include_linking_to {
        specs.extend(package.linking_to.iter().filter_map(spec));
    }
    specs
}

/// A `src` entry of any type makes a package compiled: `configure` can write
/// the sources.
pub fn is_compiled(package: &Package, needs_compilation: Option<bool>, has_src: bool) -> bool {
    needs_compilation == Some(true) || !package.linking_to.is_empty() || has_src
}

pub fn build_recipe(facts: &PackageFacts<'_>, ctx: &BuildContext) -> Result<Recipe> {
    let package = facts.package;
    let mapped = facts.published.map_or(facts.mapped, |taken| &taken.system);
    let env = override_for(&package.name).map_or_else(Vec::new, |override_| override_.script_env);

    let compiled = is_compiled(package, facts.needs_compilation, facts.has_src);

    let mut host = vec![R_BASE_SPEC.to_string()];
    host.extend(dependency_specs(package, true));
    host.extend(mapped.host.iter().cloned());
    if compiled && facts.published.is_none() {
        host.extend(COMPILED_HOST.map(String::from));
    }
    let host = dedup(host);

    let mut run = vec![R_BASE_SPEC.to_string()];
    run.extend(dependency_specs(package, false));
    run.extend(mapped.run.iter().cloned());
    let run = dedup(run);

    let mut build = Vec::new();
    let mut dynamic_linking = None;
    let noarch = (!compiled).then(|| "generic".to_string());
    if compiled {
        build.extend(COMPILED_BUILD.map(String::from));
        dynamic_linking = Some(DynamicLinking {
            rpaths: match facts.published {
                Some(taken) => taken.rpaths.clone(),
                None => vec!["lib/R/lib/".to_string(), "lib/".to_string()],
            },
        });
    }
    build.extend(mapped.build.iter().cloned());
    let build = dedup(build);

    let (license, license_file) = match map_license(facts.license, &package.name) {
        Err(_) if ctx.takes_unknown_license => (format!("LicenseRef-{}", package.name), Vec::new()),
        mapped => mapped?,
    };

    Ok(Recipe {
        package: PackageHeader {
            name: conda_name(&package.name),
            version: package.version.clone(),
        },
        source: sources(facts, ctx),
        build: Build {
            number: 0,
            noarch,
            script: match copied(facts) {
                Some(_) => Script::File {
                    file: SCRIPT.to_string(),
                    env: env
                        .into_iter()
                        .map(|(name, value)| (name.to_string(), value.to_string()))
                        .collect(),
                },
                None => Script::Commands(build_script(
                    &package.origin,
                    &env,
                    mapped.needs_rust(),
                    facts.has_src,
                )),
            },
            dynamic_linking,
            files: copied(facts).and_then(package_files),
        },
        requirements: Requirements { build, host, run },
        tests: vec![Test {
            script: vec![format!("R -e \"library('{}')\"", package.name)],
        }],
        about: About {
            homepage: home(facts),
            license,
            license_file,
            summary: facts.title.to_string(),
            description: facts.description.to_string(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dcf::{Dependency, Description};
    use crate::resolve::{BiocRepo, ExplicitPackage};
    use crate::sysreqs::map_system_requirements;
    use std::collections::{BTreeMap, BTreeSet};

    fn context() -> BuildContext {
        BuildContext {
            bioc_version: "3.24".to_string(),
            takes_unknown_license: false,
        }
    }

    fn dep(name: &str, constraint: Option<&str>) -> Dependency {
        Dependency {
            name: name.to_string(),
            constraint: constraint.map(str::to_string),
        }
    }

    fn package(name: &str, r_version: &str, origin: Origin) -> Package {
        Package {
            name: name.to_string(),
            version: r_version.replace('-', "_"),
            r_version: r_version.to_string(),
            origin,
            md5sum: None,
            depends: Vec::new(),
            imports: Vec::new(),
            linking_to: Vec::new(),
            undeclared: Vec::new(),
            needed_by: BTreeSet::new(),
        }
    }

    #[test]
    fn a_pure_r_package_gets_a_noarch_recipe() {
        let package = Package {
            imports: vec![dep("methods", None), dep("R6", Some(">=2.0"))],
            ..package("glue", "1.8.1", Origin::Cran)
        };
        let facts = PackageFacts {
            package: &package,
            sha256: Some("abc123"),
            has_src: false,
            needs_compilation: Some(false),
            mapped: &Mapped::default(),
            published: None,
            patches: Vec::new(),
            license: "MIT + file LICENSE",
            title: "Implementation of a gluing operator",
            description: "An implementation of glue.\n",
            url: Some("https://glue.tidyverse.org/, https://github.com/tidyverse/glue"),
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        let yaml = recipe.to_string();
        assert!(yaml.contains("  noarch: generic\n"), "{yaml}");
        assert!(yaml.contains("  sha256: abc123\n"), "{yaml}");
        assert!(
            yaml.contains("  - https://cran.r-project.org/src/contrib/glue_1.8.1.tar.gz\n"),
            "{yaml}"
        );
        assert!(
            yaml.contains(
                "  - https://cran.r-project.org/src/contrib/Archive/glue/glue_1.8.1.tar.gz\n"
            ),
            "{yaml}"
        );
        assert!(!yaml.contains("compiler"), "{yaml}");
        assert!(!yaml.contains("rpaths"), "{yaml}");
        assert_eq!(recipe.requirements.host, ["r-base ==4.6.2", "r-r6 >=2.0"]);
        assert_eq!(recipe.requirements.run, recipe.requirements.host);
        assert_eq!(recipe.about.license, "MIT");
        assert_eq!(
            recipe.about.license_file,
            ["${{ PREFIX }}/lib/R/share/licenses/MIT", "LICENSE"]
        );
        assert_eq!(recipe.about.homepage, "https://glue.tidyverse.org/");
        assert_eq!(recipe.tests.len(), 1);
        assert_eq!(recipe.tests[0].script, ["R -e \"library('glue')\""]);
    }

    /// `rattler-build` refuses a recipe whose `homepage` is not an absolute
    /// URL. BayesSpace 1.24.0 writes `URL: edward130603.github.io/BayesSpace`.
    #[test]
    fn the_homepage_is_the_first_http_url_of_the_url_field() {
        let package = package("BayesSpace", "1.24.0", Origin::Bioc(BiocRepo::Software));
        for (url, homepage) in [
            (
                "edward130603.github.io/BayesSpace",
                "https://bioconductor.org/packages/bioc/BayesSpace",
            ),
            (
                "edward130603.github.io/BayesSpace, ftp://x.org/y, http://x.org/BayesSpace",
                "http://x.org/BayesSpace",
            ),
        ] {
            let facts = PackageFacts {
                package: &package,
                sha256: Some("sha"),
                has_src: false,
                needs_compilation: Some(false),
                mapped: &Mapped::default(),
                published: None,
                patches: Vec::new(),
                license: "MIT + file LICENSE",
                title: "T",
                description: "D.",
                url: Some(url),
            };
            let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
            assert_eq!(recipe.about.homepage, homepage, "URL: {url}");
        }
    }

    #[test]
    fn a_compiled_package_gets_compilers_rpaths_and_linkingto_in_host_only() {
        let mut package = Package {
            imports: vec![dep("Rcpp", Some(">=0.11.0"))],
            linking_to: vec![dep("RcppArmadillo", None)],
            ..package("DESeq2", "1.54.1", Origin::Bioc(BiocRepo::Software))
        };
        package.depends = vec![dep("SummarizedExperiment", None)];
        let facts = PackageFacts {
            package: &package,
            sha256: Some("sha"),
            has_src: true,
            needs_compilation: Some(true),
            mapped: &map_system_requirements("GNU make, C++17", true),
            published: None,
            patches: Vec::new(),
            license: "LGPL (>= 3)",
            title: "Differential gene expression analysis",
            description: "Estimate variance-mean dependence.",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        let yaml = recipe.to_string();
        assert!(!yaml.contains("noarch"), "{yaml}");
        assert_eq!(
            recipe.requirements.build,
            [
                "${{ compiler('c') }}",
                "${{ compiler('cxx') }}",
                "${{ compiler('fortran') }}",
                "make",
                "pkg-config",
                "patch",
            ]
        );
        assert_eq!(
            recipe.requirements.host,
            [
                "r-base ==4.6.2",
                "r-summarizedexperiment",
                "r-rcpp >=0.11.0",
                "r-rcpparmadillo",
                "zlib",
            ],
            "r-base brings libblas and liblapack, and only the runtime libzlib"
        );
        assert_eq!(
            recipe.requirements.run,
            [
                "r-base ==4.6.2",
                "r-summarizedexperiment",
                "r-rcpp >=0.11.0"
            ],
            "LinkingTo is build-time only"
        );
        assert_eq!(
            recipe.build.dynamic_linking,
            Some(DynamicLinking {
                rpaths: vec!["lib/R/lib/".to_string(), "lib/".to_string()]
            })
        );
        assert_eq!(recipe.about.license, "LGPL-3.0-or-later");
        assert_eq!(
            recipe.about.homepage,
            "https://bioconductor.org/packages/bioc/DESeq2"
        );
        assert!(
            yaml.contains(
                "  - https://bioconductor.org/packages/3.24/bioc/src/contrib/DESeq2_1.54.1.tar.gz\n"
            ),
            "{yaml}"
        );
    }

    #[test]
    fn a_dash_of_the_version_stays_in_the_archive_name() {
        let package = package("RcppArmadillo", "14.4.2-1", Origin::Cran);
        let facts = PackageFacts {
            package: &package,
            sha256: None,
            has_src: true,
            needs_compilation: Some(true),
            mapped: &Mapped::default(),
            published: None,
            patches: Vec::new(),
            license: "GPL (>= 2)",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        assert!(recipe.to_string().contains("RcppArmadillo_14.4.2-1.tar.gz"));
        assert_eq!(recipe.package.version, "14.4.2_1");
    }

    #[test]
    fn system_requirements_add_host_libraries_and_build_tools() {
        let package = package("nloptr", "2.1.1", Origin::Cran);
        let facts = PackageFacts {
            package: &package,
            sha256: None,
            has_src: false,
            needs_compilation: Some(true),
            mapped: &map_system_requirements(
                "cmake (>= 3.2.0) which is used only on Linux, nlopt (>= 2.7.0), pandoc",
                true,
            ),
            published: None,
            patches: Vec::new(),
            license: "LGPL-3",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        assert_eq!(
            recipe.requirements.build,
            [
                "${{ compiler('c') }}",
                "${{ compiler('cxx') }}",
                "${{ compiler('fortran') }}",
                "make",
                "pkg-config",
                "patch",
                "cmake",
            ],
            "make of the fixed set is listed once"
        );
        assert_eq!(
            recipe.requirements.host,
            ["r-base ==4.6.2", "nlopt", "zlib"]
        );
        assert_eq!(
            recipe.requirements.run,
            ["r-base ==4.6.2", "nlopt", "pandoc"]
        );
    }

    #[test]
    fn a_package_with_rust_gets_the_compiler_and_xz_and_builds_for_no_target() {
        let origin = Origin::GitHub {
            repo: "example/rusty".to_string(),
            subdir: Some("r".to_string()),
            commit: "19052052a6f30833b27e2148294459b0ba2f923e".to_string(),
        };
        let package = package("rusty", "1.0", origin);
        for text in [
            "Cargo (Rust's package manager), rustc",
            "Cargo (Rust's package manager), rustc >= 1.70, xz",
        ] {
            let facts = PackageFacts {
                package: &package,
                sha256: None,
                has_src: true,
                needs_compilation: Some(true),
                mapped: &map_system_requirements(text, true),
                published: None,
                patches: Vec::new(),
                license: "MIT",
                title: "t",
                description: "d",
                url: None,
            };
            let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
            assert_eq!(
                recipe.requirements.build[COMPILED_BUILD.len()..],
                ["${{ compiler('rust') }}", "xz"],
                "{text}"
            );
            assert_eq!(recipe.requirements.host, ["r-base ==4.6.2", "zlib"]);
            assert_eq!(recipe.requirements.run, ["r-base ==4.6.2"]);
            assert_eq!(
                recipe.build.script,
                Script::Commands(vec![
                    "unset CARGO_BUILD_TARGET".to_string(),
                    "export LIBRARY_PATH=\"$PREFIX/lib\"".to_string(),
                    "cd r && rm -f src/*.o src/*.so && R CMD INSTALL .".to_string(),
                ])
            );
        }
    }

    #[test]
    fn a_github_source_pins_the_commit_and_enters_the_subdir() {
        let package = package(
            "BayesPrism",
            "2.2.3",
            Origin::GitHub {
                repo: "Danko-Lab/BayesPrism".to_string(),
                subdir: Some("BayesPrism".to_string()),
                commit: "19052052a6f30833b27e2148294459b0ba2f923e".to_string(),
            },
        );
        let mapped = Mapped::default();
        let facts = |has_src| PackageFacts {
            package: &package,
            sha256: None,
            has_src,
            needs_compilation: None,
            mapped: &mapped,
            published: None,
            patches: Vec::new(),
            license: "GPL-2 | GPL-3",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts(false), &context()).expect("the recipe builds");
        assert_eq!(
            recipe.source,
            [Source::Git(GitSource {
                git: "https://github.com/Danko-Lab/BayesPrism".to_string(),
                rev: "19052052a6f30833b27e2148294459b0ba2f923e".to_string(),
                patches: Vec::new(),
            })]
        );
        assert_eq!(
            recipe.build.script,
            Script::Commands(vec!["cd BayesPrism && R CMD INSTALL .".to_string()])
        );
        let compiled = build_recipe(&facts(true), &context()).expect("the recipe builds");
        assert_eq!(
            compiled.build.script,
            Script::Commands(vec![
                "cd BayesPrism && rm -f src/*.o src/*.so && R CMD INSTALL .".to_string()
            ])
        );
        let at_root = super::tests::package(
            "MERINGUE",
            "1.0",
            Origin::GitHub {
                repo: "JEFworks-Lab/MERINGUE".to_string(),
                subdir: None,
                commit: "19052052a6f30833b27e2148294459b0ba2f923e".to_string(),
            },
        );
        let at_root = PackageFacts {
            package: &at_root,
            ..facts(true)
        };
        let at_root = build_recipe(&at_root, &context()).expect("the recipe builds");
        assert_eq!(
            at_root.build.script,
            Script::Commands(vec![
                "rm -f src/*.o src/*.so && R CMD INSTALL .".to_string()
            ])
        );
        let v8 = build_recipe(
            &PackageFacts {
                package: &super::tests::package("V8", "8.3.0", Origin::Cran),
                sha256: None,
                has_src: true,
                needs_compilation: Some(true),
                mapped: &Mapped::default(),
                published: None,
                patches: Vec::new(),
                license: "MIT",
                title: "t",
                description: "d",
                url: None,
            },
            &context(),
        )
        .expect("the recipe builds");
        assert_eq!(
            v8.build.script,
            Script::Commands(vec![
                "export V8_PKG_CFLAGS=\"-I$PWD/.deps/include\"".to_string(),
                "export V8_PKG_LIBS=\"-L$PWD/.deps/lib -lv8_monolith\"".to_string(),
                "R CMD INSTALL .".to_string(),
            ])
        );
        assert!(recipe.build.noarch.as_deref() == Some("generic"));
        assert_eq!(
            recipe.about.homepage,
            "https://github.com/Danko-Lab/BayesPrism"
        );
        assert_eq!(recipe.about.license, "GPL-2.0-only OR GPL-3.0-only");
    }

    #[test]
    fn linkingto_without_compiled_sources_still_builds_an_arch_recipe() {
        let package = Package {
            linking_to: vec![dep("RcppEigen", None)],
            ..package("edgeR", "4.4.1", Origin::Bioc(BiocRepo::Software))
        };
        let facts = PackageFacts {
            package: &package,
            sha256: None,
            has_src: false,
            needs_compilation: Some(false),
            mapped: &Mapped::default(),
            published: None,
            patches: Vec::new(),
            license: "GPL (>= 3)",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        assert!(recipe.build.noarch.is_none());
        assert_eq!(
            recipe.requirements.host,
            ["r-base ==4.6.2", "r-rcppeigen", "zlib"]
        );
        assert_eq!(recipe.requirements.run, ["r-base ==4.6.2"]);
    }

    #[test]
    fn a_dependency_of_imports_and_linkingto_is_listed_once() {
        let package = Package {
            imports: vec![dep("Rcpp", Some(">=0.12.12"))],
            linking_to: vec![dep("Rcpp", None), dep("BH", None)],
            ..package("V8", "8.3.0", Origin::Cran)
        };
        let facts = PackageFacts {
            package: &package,
            sha256: None,
            has_src: true,
            needs_compilation: Some(true),
            mapped: &map_system_requirements("libv8-dev (Debian) or v8-devel (Fedora)", true),
            published: None,
            patches: Vec::new(),
            license: "MIT",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        assert_eq!(
            recipe.requirements.host,
            ["r-base ==4.6.2", "r-rcpp >=0.12.12", "r-bh", "zlib"]
        );
        assert_eq!(
            recipe.requirements.run,
            ["r-base ==4.6.2", "r-rcpp >=0.12.12"]
        );
    }

    #[test]
    fn base_packages_need_no_requirement() {
        let package = Package {
            imports: vec![dep("grDevices", None), dep("stats", None), dep("cli", None)],
            ..package("crayon", "1.5.3", Origin::Cran)
        };
        let facts = PackageFacts {
            package: &package,
            sha256: None,
            has_src: false,
            needs_compilation: Some(false),
            mapped: &Mapped::default(),
            published: None,
            patches: Vec::new(),
            license: "MIT",
            title: "t",
            description: "d",
            url: None,
        };
        let recipe = build_recipe(&facts, &context()).expect("the recipe builds");
        assert_eq!(recipe.requirements.host, ["r-base ==4.6.2", "r-cli"]);
    }

    fn mapped(license: &str, package: &str) -> (String, Vec<String>) {
        map_license(license, package).expect("the license field maps")
    }

    #[test]
    fn license_mapping() {
        assert_eq!(
            mapped("GPL-3", "pkg"),
            (
                "GPL-3.0-only".to_string(),
                vec![format!("{R_LICENSE_DIR}GPL-3")]
            )
        );
        assert_eq!(
            mapped("Unlimited", "pkg"),
            ("LicenseRef-Unlimited".to_string(), vec![])
        );
        assert_eq!(
            mapped("GPL (>= 2) | BSD_3_clause + file LICENSE", "pkg").0,
            "GPL-2.0-or-later OR BSD-3-Clause"
        );
        assert_eq!(
            mapped("Artistic-2.0", "pkg").1,
            [format!("{R_LICENSE_DIR}Artistic-2.0")]
        );
        assert_eq!(
            mapped("Apache License (== 2.0) | file LICENSE", "foreach"),
            (
                "Apache-2.0".to_string(),
                vec![format!("{R_LICENSE_DIR}Apache-2.0"), "LICENSE".to_string()]
            )
        );
        assert_eq!(
            mapped("Apache License", "stars"),
            mapped("Apache License 2.0", "stars"),
            "a versionless form lets the user select version 2.0"
        );
        assert_eq!(
            mapped("MPL-2.0 | file LICENSE", "data.table"),
            ("MPL-2.0".to_string(), vec!["LICENSE".to_string()]),
            "r-base ships no MPL-2.0 file"
        );
        assert_eq!(mapped("CC0", "pkg").1, [format!("{R_LICENSE_DIR}CC0-1.0")]);
        assert_eq!(
            mapped("file LICENSE", "stringi"),
            (
                "LicenseRef-stringi".to_string(),
                vec!["LICENSE".to_string()]
            ),
            "a file alone names the terms: no empty license"
        );
        for (license, file) in [
            ("MIT + file ../../.git/config", "../../.git/config"),
            ("MIT + file /etc/passwd", "/etc/passwd"),
            ("MIT + file LICENSE*", "LICENSE*"),
        ] {
            let err = map_license(license, "pkg").expect_err("not a plain file name");
            assert!(
                err.to_string().contains(&format!(
                    "pkg: License {license:?}: {file:?} is not a plain file name"
                )),
                "{err}"
            );
        }
        assert_eq!(
            mapped("MIT + file LICENSE.md", "pkg").1,
            [format!("{R_LICENSE_DIR}MIT"), "LICENSE.md".to_string()]
        );
        for empty in ["", "   ", " | "] {
            assert_eq!(
                mapped(empty, "pkg"),
                ("LicenseRef-pkg".to_string(), Vec::new()),
                "an empty field {empty:?} gives a named license: {:?}",
                mapped(empty, "pkg")
            );
        }
        assert_eq!(
            mapped(" | MIT", "pkg").0,
            "MIT",
            "a leading separator leaves no empty part"
        );
    }

    /// Debian and SPDX write `GPL-3+` for version 3 or later.
    #[test]
    fn a_plus_with_nothing_after_it_is_refused() {
        for (license, part) in [
            ("GPL-3+", "GPL-3+"),
            ("GPL-3.0+", "GPL-3.0+"),
            ("GPL-2+ | file LICENSE", "GPL-2+"),
            ("MIT | LGPL-2.1 +", "LGPL-2.1 +"),
            ("GPL-2 + + file LICENSE", "GPL-2 + + file LICENSE"),
            ("+ file LICENSE", "+ file LICENSE"),
            ("+", "+"),
        ] {
            let err = map_license(license, "pkg").expect_err(license);
            assert_eq!(
                err.to_string(),
                format!("pkg: License {license:?}: {part:?} has no SPDX mapping")
            );
        }
    }

    /// The forms of the R catalog that the table did not know. Each SPDX id is
    /// the `SPDX` field of R `share/licenses/license.db`, except where noted.
    #[test]
    fn each_r_form_of_the_catalog_maps_to_spdx() {
        for (license, spdx) in [
            ("GPL (>=2)", "GPL-2.0-or-later"),
            ("GPL (>=3)", "GPL-3.0-or-later"),
            ("LGPL (>=2)", "LGPL-2.0-or-later"),
            ("GPL version 2", "GPL-2.0-only"),
            ("GNU General Public License v3.0.", "GPL-3.0-only"),
            ("BSL-1.0", "BSL-1.0"),
            ("BSL- 1.0", "BSL-1.0"),
            ("AGPL-3.0-only", "AGPL-3.0-only"),
            ("CeCILL-2", "CECILL-2.0"),
            ("Common Public License Version 1.0", "CPL-1.0"),
            // license.db gives `BSD-2-Clause-FreeBSD`, which SPDX deprecates
            // for `BSD-2-Clause-Views` and rattler-build 0.81.0 refuses.
            (
                "FreeBSD | GPL-2 | file LICENSE",
                "BSD-2-Clause-Views OR GPL-2.0-only",
            ),
            // R defines `Unlimited`, and SPDX has no id for it.
            (
                "MIT + file LICENSE | Unlimited",
                "MIT OR LicenseRef-Unlimited",
            ),
        ] {
            assert_eq!(mapped(license, "pkg").0, spdx, "License: {license}");
        }
        assert_eq!(
            mapped("GPL (>=2)", "pkg").1,
            [format!("{R_LICENSE_DIR}GPL-2")]
        );
        assert_eq!(
            mapped("AGPL-3.0-only", "cytolib").1,
            [format!("{R_LICENSE_DIR}AGPL-3")]
        );
    }

    #[test]
    fn an_lgplv3_package_has_the_text_of_the_gplv3() {
        let without_gpl: Vec<&str> = license_forms()
            .filter(|(_, _, texts)| texts.contains(&"LGPL-3") && !texts.contains(&"GPL-3"))
            .map(|(form, _, _)| *form)
            .collect();
        assert!(without_gpl.is_empty(), "no GPL-3 text: {without_gpl:?}");
        assert_eq!(
            mapped("LGPL (>= 3)", "pkg").1,
            [
                format!("{R_LICENSE_DIR}LGPL-3"),
                format!("{R_LICENSE_DIR}GPL-3"),
            ]
        );
    }

    /// Writing R Extensions: `+ file LICENSE` completes a template license
    /// (MIT, BSD), and after another license the file holds terms that
    /// restrict it. `| file LICENSE` is an alternative that adds no term.
    #[test]
    fn a_license_file_completes_a_template_and_restricts_another_license() {
        for (license, package, expression, files) in [
            (
                "GPL-3 + file LICENSE",
                "ergm",
                "GPL-3.0-only AND LicenseRef-ergm",
                vec![format!("{R_LICENSE_DIR}GPL-3"), "LICENSE".to_string()],
            ),
            (
                "Artistic-2.0 + file LICENSE",
                "pkg",
                "Artistic-2.0 AND LicenseRef-pkg",
                vec![
                    format!("{R_LICENSE_DIR}Artistic-2.0"),
                    "LICENSE".to_string(),
                ],
            ),
            (
                "file LICENSE + GPL (>= 2)",
                "pkg",
                "GPL-2.0-or-later AND LicenseRef-pkg",
                vec!["LICENSE".to_string(), format!("{R_LICENSE_DIR}GPL-2")],
            ),
            (
                "MIT + file LICENCE",
                "pkg",
                "MIT",
                vec![format!("{R_LICENSE_DIR}MIT"), "LICENCE".to_string()],
            ),
            (
                "BSD 2-clause License + file LICENSE",
                "pkg",
                "BSD-2-Clause",
                vec![
                    format!("{R_LICENSE_DIR}BSD_2_clause"),
                    "LICENSE".to_string(),
                ],
            ),
            (
                "GPL-3 | file LICENSE",
                "pkg",
                "GPL-3.0-only",
                vec![format!("{R_LICENSE_DIR}GPL-3"), "LICENSE".to_string()],
            ),
            (
                "GPL-2 + file LICENSE | BSD_3_clause + file LICENSE",
                "pkg",
                "GPL-2.0-only AND LicenseRef-pkg OR BSD-3-Clause",
                vec![
                    format!("{R_LICENSE_DIR}GPL-2"),
                    "LICENSE".to_string(),
                    format!("{R_LICENSE_DIR}BSD_3_clause"),
                ],
            ),
        ] {
            assert_eq!(
                mapped(license, package),
                (expression.to_string(), files),
                "License: {license}"
            );
        }
    }

    /// rattler-build 0.81.0 parses `about.license` with the `spdx` crate in
    /// strict mode, which refuses a deprecated id such as `BSD-2-Clause-FreeBSD`.
    #[test]
    fn each_spdx_value_of_the_table_parses_in_strict_mode() {
        for (form, spdx, _) in license_forms() {
            for license in [
                (*form).to_string(),
                (*spdx).to_string(),
                format!("{form} + file LICENSE | MIT"),
            ] {
                let expression = mapped(&license, "data.table").0;
                if let Err(err) = spdx::Expression::parse(&expression) {
                    panic!("{license:?} gives {expression:?}, which strict SPDX refuses: {err}");
                }
            }
        }
    }

    /// Each text is in a `DESCRIPTION` of CRAN, Bioconductor, or GitHub of
    /// 2026-12-28.
    #[test]
    fn each_clear_license_text_maps_to_spdx() {
        for (license, spdx, texts) in [
            ("GPL2", "GPL-2.0-only", &["GPL-2"][..]),
            ("GPL (<= 2)", "GPL-2.0-only", &["GPL-2"]),
            ("GPL (<= 2.0)", "GPL-2.0-only", &["GPL-2"]),
            ("GPL (>= 2.0.0)", "GPL-2.0-or-later", &["GPL-2"]),
            ("GPL >= 2.0", "GPL-2.0-or-later", &["GPL-2"]),
            ("GPL>=2.0", "GPL-2.0-or-later", &["GPL-2"]),
            ("GPL Version 2 or later", "GPL-2.0-or-later", &["GPL-2"]),
            (
                "GNU General Public License (>= 2)",
                "GPL-2.0-or-later",
                &["GPL-2"],
            ),
            ("GPL3", "GPL-3.0-only", &["GPL-3"]),
            ("GPL 3", "GPL-3.0-only", &["GPL-3"]),
            ("GPL 3.0", "GPL-3.0-only", &["GPL-3"]),
            ("GPL-3.0", "GPL-3.0-only", &["GPL-3"]),
            ("GPL v3", "GPL-3.0-only", &["GPL-3"]),
            ("GPL version 3", "GPL-3.0-only", &["GPL-3"]),
            ("GNU GPLv3", "GPL-3.0-only", &["GPL-3"]),
            ("GPL (>= 2.1)", "GPL-3.0-or-later", &["GPL-3"]),
            ("GPL (>= 2.10)", "GPL-3.0-or-later", &["GPL-3"]),
            ("GPL (>= 2.15.1)", "GPL-3.0-or-later", &["GPL-3"]),
            ("GPL (>= 3.0.0)", "GPL-3.0-or-later", &["GPL-3"]),
            ("GPL >= 3", "GPL-3.0-or-later", &["GPL-3"]),
            ("GPL >= 3.0", "GPL-3.0-or-later", &["GPL-3"]),
            (
                "GPL (http://www.gnu.org/copyleft/gpl.html)",
                "GPL-1.0-or-later",
                &["GPL-2", "GPL-3"],
            ),
            ("LGPL (== 2.1)", "LGPL-2.1-only", &["LGPL-2.1"]),
            (
                "LGPL (>= 2.0, < 3)",
                "LGPL-2.0-only OR LGPL-2.1-only",
                &["LGPL-2", "LGPL-2.1"],
            ),
            ("LGPL (>= 3.0)", "LGPL-3.0-or-later", &["LGPL-3", "GPL-3"]),
            ("AGPL (>= 3.0)", "AGPL-3.0-or-later", &["AGPL-3"]),
            ("Apache License Version 2.0", "Apache-2.0", &["Apache-2.0"]),
            ("Apache-2.0", "Apache-2.0", &["Apache-2.0"]),
            (
                "Apache-2.0 or MIT",
                "Apache-2.0 OR MIT",
                &["Apache-2.0", "MIT"],
            ),
            ("BSD 3-clause License", "BSD-3-Clause", &["BSD_3_clause"]),
            ("Artistic 2.0", "Artistic-2.0", &["Artistic-2.0"]),
            (
                "The Artistic License, Version 2.0",
                "Artistic-2.0",
                &["Artistic-2.0"],
            ),
            ("Artistic-1.0", "Artistic-1.0", &[]),
            ("CC0-1.0", "CC0-1.0", &["CC0-1.0"]),
            ("CC BY 4.0", "CC-BY-4.0", &[]),
            ("CCBY-4.0", "CC-BY-4.0", &[]),
            (
                "Creative Commons Attribution 4.0 International License",
                "CC-BY-4.0",
                &[],
            ),
            ("CC-BY 2.0", "CC-BY-2.0", &[]),
            ("CC BY-SA 4.0", "CC-BY-SA-4.0", &[]),
            ("CC BY-SA 3.0", "CC-BY-SA-3.0", &[]),
            ("MPL-1.1", "MPL-1.1", &[]),
            ("Mozilla Public License 1.1", "MPL-1.1", &[]),
            ("MPL (>= 2.0)", "MPL-2.0", &[]),
            ("Mozilla Public License Version 2.0", "MPL-2.0", &[]),
            ("CPL-1.0", "CPL-1.0", &[]),
            ("EPL-1.0", "EPL-1.0", &[]),
            ("EPL (>= 1.0)", "EPL-1.0 OR EPL-2.0", &[]),
            ("CeCILL-2.1", "CECILL-2.1", &[]),
            ("CECILL-2.1", "CECILL-2.1", &[]),
            ("CeCILL (>= 2)", "CECILL-2.0 OR CECILL-2.1", &[]),
            ("EUPL-1.1", "EUPL-1.1", &[]),
            ("EUPL (>= 1.1)", "EUPL-1.1 OR EUPL-1.2", &[]),
            ("EUPL-1.2", "EUPL-1.2", &[]),
            ("EUPL (== 1.2)", "EUPL-1.2", &[]),
            ("EUPL (>= 1.2)", "EUPL-1.2", &[]),
            ("Boost Software License 1.0", "BSL-1.0", &[]),
            ("Unlicense", "Unlicense", &[]),
            ("FreeBSD License", "BSD-2-Clause-Views", &[]),
            ("zlib License", "Zlib", &[]),
            ("Zlib", "Zlib", &[]),
            (
                "Creative Commons Attribution-ShareAlike 4.0 International License",
                "CC-BY-SA-4.0",
                &[],
            ),
            ("EUPL-1.1 OR  EUPL-1.2", "EUPL-1.1 OR EUPL-1.2", &[]),
        ] {
            let texts: Vec<String> = texts
                .iter()
                .map(|text| format!("{R_LICENSE_DIR}{text}"))
                .collect();
            assert_eq!(
                map_license(license, "pkg").map_err(|err| err.to_string()),
                Ok((spdx.to_string(), texts)),
                "License: {license}"
            );
        }
    }

    /// The names are each `Name` and `Abbrev` of `license.db` with a `Version`.
    #[test]
    fn a_license_without_a_version_maps_to_each_version_that_r_names() {
        for (names, spdx, texts) in [
            (
                &["GPL", "GNU General Public License"][..],
                "GPL-1.0-or-later",
                &["GPL-2", "GPL-3"][..],
            ),
            (
                &["LGPL", "GNU Library General Public License"],
                "LGPL-2.0-or-later",
                &["LGPL-2", "LGPL-2.1", "LGPL-3", "GPL-3"],
            ),
            (
                &["AGPL", "GNU Affero General Public License"],
                "AGPL-3.0-or-later",
                &["AGPL-3"],
            ),
            (&["Apache License"], "Apache-2.0", &["Apache-2.0"]),
            (
                &["Artistic License"],
                "Artistic-1.0 OR Artistic-2.0",
                &["Artistic-2.0"],
            ),
            (
                &["GNU Lesser General Public License"],
                "LGPL-2.1-or-later",
                &["LGPL-2.1", "LGPL-3", "GPL-3"],
            ),
            (&["BSL", "Boost Software License"], "BSL-1.0", &[]),
            (&["CeCILL"], "CECILL-2.0 OR CECILL-2.1", &[]),
            (&["CPL", "Common Public License"], "CPL-1.0", &[]),
            (&["EPL", "Eclipse Public License"], "EPL-1.0", &[]),
            (
                &["EUPL", "European Union Public License"],
                "EUPL-1.1 OR EUPL-1.2",
                &[],
            ),
            (&["Lucent Public License"], "LPL-1.02", &[]),
            (
                &["MPL", "Mozilla Public License"],
                "MPL-1.0 OR MPL-1.1 OR MPL-2.0",
                &[],
            ),
        ] {
            let texts: Vec<String> = texts
                .iter()
                .map(|text| format!("{R_LICENSE_DIR}{text}"))
                .collect();
            for name in names {
                assert_eq!(
                    map_license(name, "pkg").map_err(|err| err.to_string()),
                    Ok((spdx.to_string(), texts.clone())),
                    "License: {name}"
                );
            }
        }
        assert_eq!(
            mapped("CeCILL + file LICENSE", "pkg").0,
            "(CECILL-2.0 OR CECILL-2.1) AND LicenseRef-pkg"
        );
    }

    /// When this fails, compare the versions of `share/licenses/license.db` of the
    /// new R with `R_VERSIONLESS_FORMS`, and with each `>=` row of
    /// `R_LICENSE_FORMS` that names its versions, for example `EUPL (>= 1.1)`. A
    /// person decides on each new version.
    #[test]
    fn a_new_r_needs_a_look_at_the_licenses_without_a_version() {
        assert_eq!(crate::recipe::R_BASE_SPEC, "r-base ==4.6.2");
    }

    /// `AND` binds before `OR` in SPDX, thus without the parentheses the terms
    /// of the file restrict only the last version.
    #[test]
    fn a_license_file_restricts_each_version_of_a_license() {
        assert_eq!(
            mapped("LGPL (>= 2.0, < 3) + file LICENSE", "pkg").0,
            "(LGPL-2.0-only OR LGPL-2.1-only) AND LicenseRef-pkg"
        );
        assert_eq!(
            mapped("EUPL (>= 1.1) | GPL-2 + file LICENSE", "pkg").0,
            "EUPL-1.1 OR EUPL-1.2 OR GPL-2.0-only AND LicenseRef-pkg"
        );
    }

    #[test]
    fn a_text_that_is_almost_a_known_license_is_refused() {
        for license in [
            "GPL (>= 4)",
            "GPL (>= 2.2)",
            "GNU GPLv4",
            "gpl3",
            "LGPL (>= 2.0, < 4)",
            "Apache-2.0 and MIT",
            "Apache-2.1",
            "BSD 4-clause License",
            "BSD_3_clause Clear",
            "CC BY",
            "CC BY 5.0",
            "CC BY-NC 4.0",
            "CC BY-NC-SA 4.0",
            "CC BY-NC-ND 4.0",
            "CC BY-ND 4.0",
            "CeCILL-B",
            "CeCILL-C",
            "EPL-3.0",
            "EUPL (>= 1.3)",
            "Mozilla Public License 1.2",
        ] {
            let err = map_license(license, "pkg").expect_err(license);
            assert_eq!(
                err.to_string(),
                format!("pkg: License {license:?}: {license:?} has no SPDX mapping")
            );
        }
    }

    #[test]
    fn a_license_form_without_a_spdx_mapping_is_refused() {
        for (license, part) in [
            ("ACM", "ACM"),
            ("ACM | file LICENSE", "ACM"),
            ("ACM + file LICENSE", "ACM"),
            (
                "MIT + file LICENSE | Free for academic use",
                "Free for academic use",
            ),
            ("GPL-2 + GPL-3", "GPL-2 + GPL-3"),
            ("MIT + file", "file"),
            ("MIT + file LICENSE NOTICE", "file LICENSE NOTICE"),
            ("see the file LICENSE", "see the file LICENSE"),
        ] {
            let err = map_license(license, "knitr").expect_err("no SPDX mapping");
            assert!(matches!(err, RecipeError::Source(_)), "{err:?}");
            assert_eq!(
                err.to_string(),
                format!("knitr: License {license:?}: {part:?} has no SPDX mapping")
            );
        }
    }

    #[test]
    fn explicit_package_facts_come_from_its_description() {
        let description = Description::parse(
            "Package: numbat\nTitle: T\nVersion: 1.5.2\nDescription: D.\nLicense: MIT\nSystemRequirements: GNU make\nNeedsCompilation: yes\n",
            "DESCRIPTION",
        )
        .expect("parses");
        let explicit = ExplicitPackage {
            origin: Origin::GitHub {
                repo: "kharchenkolab/numbat".to_string(),
                subdir: None,
                commit: "b444f3c51f1ed38f400b2b8bc435cd40fabe6f4e".to_string(),
            },
            description,
            has_src: true,
        };
        let resolver_package = crate::resolve::Resolver {
            locked: &BTreeMap::new(),
            cran: &BTreeMap::new(),
            bioc: &BTreeMap::new(),
            explicit: &BTreeMap::from([("numbat".to_string(), explicit)]),
            undeclared: &BTreeMap::new(),
        }
        .resolve(&[crate::resolve::Root::Explicit("numbat".to_string())])
        .expect("resolves")
        .packages
        .remove("numbat")
        .expect("in closure");
        assert_eq!(resolver_package.name, "numbat");
    }
}
