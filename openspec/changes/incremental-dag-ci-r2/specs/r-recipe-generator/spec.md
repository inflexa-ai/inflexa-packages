## ADDED Requirements

### Requirement: A file that a published script leaves in the prefix stays out of the package
rattler-build packs each new file of the host environment. When the text of a copied `build.sh` shows that the script leaves files that are not files of the package, the generator SHALL write their globs into `build.files.exclude` of the recipe. One table SHALL hold each such text with its globs, without the name of a package:

- `sed -i.bak`: `**/*.bak`.
- `TBB_LIB=`: `**/library/*/lib/libtbbbind*` and `**/library/*/lib/libtbbmalloc_proxy*`. `RcppParallel` links each TBB library of `TBB_LIB` into its own folder, and the loader does not find the libraries that these two need from there. The links to `libtbb` and `libtbbmalloc` SHALL stay, because they load, and `StanHeaders` gives their folder to the compiler.

For each other recipe, the generator SHALL write no `files` rule. The rule that refuses a file outside of the library of the package SHALL stay as it is.

#### Scenario: A backup file of a published script stays out of the package
- **WHEN** the published `build.sh` of a package runs `sed -i.bak` on a header in `$PREFIX/include`, as the script of `r-symengine` does
- **THEN** the recipe has `files: {exclude: ["**/*.bak"]}` in `build`, and the package has no `.bak` file

#### Scenario: A link to TBB that cannot load stays out of the package
- **WHEN** the published `build.sh` of a package sets `TBB_LIB=`, as the script of `r-rcppparallel` does
- **THEN** the recipe excludes the links to `libtbbbind` and `libtbbmalloc_proxy`, and `elf-audit` passes for the package

#### Scenario: A script without one of the texts keeps each file
- **WHEN** the published `build.sh` of a package has none of the texts of the table
- **THEN** the recipe has no `files` rule
