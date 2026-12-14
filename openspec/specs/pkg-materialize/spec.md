# pkg-materialize Specification

## Purpose
Defines `inflexa-pkg materialize`, which assembles one flat, self-consistent prefix offline from a solved lockfile in `pixi.lock` format, an immutable `pkg-cache/`, and optional `custom-pkgs/` archives without setting `PYTHONPATH` or `LD_LIBRARY_PATH`.

## Requirements

### Requirement: Offline lockfile reading and separate environment prefix assembly
`inflexa-pkg materialize` SHALL read the solved lockfile in `pixi.lock` format through the shared lockfile reader, select the requested environment and target platform, and assemble that environment into its own flat prefix (`/opt/env` by default for `default`, `/opt/tools` by default for `tools`, or the explicit `--prefix` path) with zero network access.

#### Scenario: Default and tools environments materialize into separate prefixes offline
- **WHEN** `inflexa-pkg materialize` runs with the network disabled on a lockfile containing `default` and `tools` environments
- **THEN** `--env default` materializes only `default` packages into its target prefix (default `/opt/env`) and `--env tools` materializes only `tools` packages into its separate target prefix (default `/opt/tools`), writing `conda-meta` prefix records for each installed conda package

#### Scenario: Named environment requires an explicit prefix path
- **WHEN** `inflexa-pkg materialize --env legacy` runs without `--prefix`
- **THEN** `inflexa-pkg` fails before touching the filesystem with exit code `2` and explains that `--prefix` is required for non-default environments

#### Scenario: Missing environment or platform in lockfile fails cleanly
- **WHEN** `inflexa-pkg materialize` requests an environment or platform absent from the lockfile
- **THEN** `inflexa-pkg` exits with code `2` naming the absent environment or platform and leaves the target prefix untouched

### Requirement: Strict offline cache validation fails before prefix mutation
`inflexa-pkg materialize` SHALL never download packages and SHALL validate that every locked package exists in `pkg-cache/` (or `custom-pkgs/`) before creating or modifying files in the target prefix.

#### Scenario: Absent cache package fails and names the package
- **WHEN** a conda package `<name>-<version>-<build>` or PyPI distribution in the lockfile is absent from both `pkg-cache/` and `custom-pkgs/`
- **THEN** `inflexa-pkg materialize` performs no network request, exits with code `1`, prints an error naming the absent package, and leaves the target prefix unmodified

#### Scenario: Corrupt or incomplete cache entry fails cleanly
- **WHEN** `pkg-cache/<name>-<version>-<build>/` lacks valid `info/index.json`, lacks valid `info/paths.json` (or `info/files`), or omits a payload file listed in `info/paths.json`
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the incomplete cached package before modifying the target prefix

#### Scenario: Package entry with a reserved Python script name fails before prefix mutation
- **WHEN** a conda package other than `python`, locked in the lockfile or present in `custom-pkgs/`, has a file entry that lands directly in `bin/` with a name from the reserved Python script set of `uv_install_wheel::reserved_script_name` (`python`, `pythonw`, `python3`, `python3.<minor>`, and their `.py`, `.exe`, and free-threaded forms, plus the PyPy and GraalPy launchers), including a `noarch: python` entry below `python-scripts/`
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the package and the script before modifying the target prefix

#### Scenario: A wheel and a conda package that write the same path fail before the prefix exists
- **WHEN** a resolved PyPI wheel (from `pkg-cache/` or `custom-pkgs/`) and a desired conda package (from `pkg-cache/`, a locked `custom-pkgs/*.conda`, or an unmatched `custom-pkgs/*.conda`) overlap: a conda path is at or below a wheel file, at or below the wheel `.dist-info` directory or the transient `site-packages/<stem>.data` directory, a conda file or softlink is above a wheel file, or a conda `__pycache__/` path is in a `site-packages` directory above a wheel file. The wheel paths are its files below `site-packages`, its `.data/{data,scripts,headers,purelib,platlib}` files at their scheme roots, and its console and gui scripts in `bin/` (with `bin/pip3.<minor>` for a `pip3` script). The conda paths are its `paths.json` entries after the `noarch: python` remap and its `noarch: python` entry points in `bin/`
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the wheel, the conda package, the conda path, and the wheel path, before it creates `--prefix` or changes an existing prefix

#### Scenario: Wheel .data categories land at their scheme roots
- **WHEN** a wheel has `.data/scripts/<x>`, `.data/data/<x>`, `.data/headers/<x>`, `.data/purelib/<x>`, `.data/platlib/<x>` files and a console script, and no conda package writes those paths
- **THEN** `inflexa-pkg materialize` exits with code `0` and installs them at `bin/<x>`, `<prefix>/<x>`, `include/python<major>.<minor>/<normalized name>/<x>`, `site-packages/<x>`, `site-packages/<x>`, and `bin/<script>`

#### Scenario: A reserved installer directory in another ASCII case fails before mutation
- **WHEN** a conda package entry, a wheel archive entry, or a cached wheel `RECORD` entry targets `conda-meta/` or `__clobbers__/` in any ASCII case (for example `Conda-Meta/x.json`), or an installed wheel `RECORD` entry names a shared prefix root in any ASCII case (for example `Bin`)
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the entry before it changes `--prefix`

#### Scenario: Reused prefix with a non-directory conda-meta fails before mutation
- **WHEN** `--prefix` exists and its `conda-meta` path is not a directory
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the path before it links any package file into `--prefix`

### Requirement: Single-filesystem linking uses hardlinks or reflinks
When a cached package directory and the target prefix reside on the same filesystem and support reflinks or hardlinks, `inflexa-pkg materialize` SHALL install unpatched regular package files from `pkg-cache/<name>-<version>-<build>/` using reflinks or hardlinks rather than symlinks, while copying and patching files with prefix placeholders and preserving intra-package softlinks.

#### Scenario: Same-filesystem materialization creates hardlinks or reflinks
- **WHEN** `pkg-cache/` and `--prefix` reside on the same filesystem
- **THEN** unpatched regular files linked from `pkg-cache/<name>-<version>-<build>/` into `--prefix` are regular files (not symlinks) created via reflink or hardlink, prefix-placeholder files are copied with the target prefix substituted, and intra-package softlinks stay relative links inside the prefix

#### Scenario: Same-filesystem PyPI wheel cache uses reflinks or hardlinks
- **WHEN** a lockfile includes a PyPI wheel or locked sdist whose prebuilt wheel is unpacked in `pkg-cache/` on the same filesystem as `--prefix`
- **THEN** `inflexa-pkg materialize` installs the wheel into `<prefix>/lib/python<major>.<minor>/site-packages/` using reflinks or hardlinks and writes its console script entry points into `<prefix>/bin/`

#### Scenario: Re-materializing an existing prefix removes obsolete conda packages and wheels
- **WHEN** `inflexa-pkg materialize` runs again against an already-populated `--prefix` with a lockfile that removes a previously installed conda package and PyPI wheel
- **THEN** `inflexa-pkg materialize` unlinks the obsolete conda package and uninstalls the obsolete `inflexa-pkg`-installed wheel and its console scripts before installing the new package set

#### Scenario: Conda-owned dist-info with the installer marker is never uninstalled
- **WHEN** a conda package in `--prefix` that stays in the lockfile ships a `.dist-info` whose `INSTALLER` carries the `inflexa-pkg` marker and `inflexa-pkg materialize` runs again on that prefix
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the `.dist-info` and the conda package, and leaves each conda-owned file in place

#### Scenario: Conda-owned dist-info of a removed conda package leaves with the package
- **WHEN** the lockfile removes the conda package that ships a `.dist-info` with the `inflexa-pkg` marker and `inflexa-pkg materialize` runs again on that prefix
- **THEN** `inflexa-pkg materialize` exits with code `0`, unlinks that package with its `.dist-info`, and leaves each file of the other packages in place

#### Scenario: Wheel RECORD entry owned by a staying conda package is never deleted
- **WHEN** a prefix that another tool made holds an `inflexa-pkg`-marked wheel whose `RECORD` lists a file that a conda package of the lockfile owns, and the lockfile does not have that wheel
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the `RECORD` entry and the conda package, and leaves the file in place

#### Scenario: Planted non-regular RECORD in a reused prefix fails before that wheel links
- **WHEN** `--prefix` holds a `.dist-info` whose `RECORD` path is not a regular file and the lockfile installs a wheel with that `.dist-info` name
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the path before it links a file of that wheel

### Requirement: Cross-filesystem and read-only cache linking uses symlinks without EXDEV
When `pkg-cache/` resides on a different filesystem or a read-only mount where hardlinks fail with `EXDEV` or `EROFS`, `inflexa-pkg materialize` SHALL never write to `pkg-cache/` and SHALL link unpatched regular files into the target prefix using symlinks pointing to the canonical cache paths, while copying and patching prefix-placeholder files, preserving intra-package softlinks, and generating `noarch: python` entry points.

#### Scenario: Cross-filesystem read-only cache produces symlinks without EXDEV
- **WHEN** `pkg-cache/` resides on a separate read-only filesystem from `--prefix` where `hard_link` fails with `EXDEV` or `EROFS`
- **THEN** `inflexa-pkg materialize` completes with exit code `0`, writes nothing inside `pkg-cache/`, creates symlinks in `--prefix` pointing to the canonical files inside `pkg-cache/` for unpatched regular files, copies and patches prefix-placeholder files into `--prefix`, preserves intra-package softlinks, and links unpacked cached PyPI wheels via symlinks

### Requirement: Unpacking per-project custom-pkgs archives into the prefix
When `--custom-pkgs` is provided, `inflexa-pkg materialize` SHALL unpack `custom-pkgs/*.conda` (and `custom-pkgs/*.whl`) archives into the target prefix so installed files are owned inside the prefix with no dangling temporary links.

#### Scenario: Custom conda archive unpacks into the prefix and records metadata
- **WHEN** `--custom-pkgs` contains a `.conda` archive (either satisfying a lockfile entry absent from `pkg-cache/` or adding a project-local package)
- **THEN** `inflexa-pkg materialize` unpacks the archive via a prefix-local staging directory, links its files into `--prefix` (with prefix placeholder patching and `noarch: python` remapping), writes its `conda-meta` prefix record, removes the staging directory, and leaves all installed files readable with no dangling symlinks

#### Scenario: Custom archive conflicting with a locked package version fails
- **WHEN** `--custom-pkgs` contains a `.conda` archive with the same package name as a locked package in `project.lock` but a different version or build string
- **THEN** `inflexa-pkg materialize` fails with exit code `1` naming the conflicting package before mutating `--prefix`

### Requirement: Native Python site-packages .pth registration without PYTHONPATH or LD_LIBRARY_PATH
`inflexa-pkg materialize` SHALL place Python package files and `.pth` files directly into the prefix's native `lib/python<major>.<minor>/site-packages/` directory (including remapped `noarch: python` packages, `custom-pkgs`, and PyPI wheels) so Python executes `.pth` files through `site.addsitedir` with no runtime interpreter needed during materialization and without setting `PYTHONPATH` or `LD_LIBRARY_PATH`.

#### Scenario: Python executes materialized .pth files through site.addsitedir without PYTHONPATH
- **WHEN** a materialized prefix contains a `.pth` file (from `pkg-cache/` via hardlink/reflink or cross-filesystem symlink, or unpacked from `custom-pkgs/`) containing both a relative path entry and an `import ...` statement, and Python loads the prefix `site-packages` through `site.addsitedir` with `PYTHONPATH` unset
- **THEN** Python appends the relative path from the `.pth` file to `sys.path`, executes the `import ...` line, and imports modules exposed by the `.pth` file

#### Scenario: Materialize does not set PYTHONPATH or LD_LIBRARY_PATH and protects tools isolation
- **WHEN** `inflexa-pkg materialize` runs for `default` or `tools`
- **THEN** it never sets `PYTHONPATH` or `LD_LIBRARY_PATH`, and for `--env tools` it rejects any lockfile entry that is a PyPI package or a forbidden R package (`r`, `r-*`, `_r-*`, `bioconductor-*`) with exit code `2`

#### Scenario: Lockfile python_site_packages_path away from the native directory fails before the prefix exists
- **WHEN** the lockfile `python` record sets `python_site_packages_path` to a path other than the native `lib/python<major>.<minor>/site-packages` for its version
- **THEN** `inflexa-pkg materialize` exits with code `2`, names the package, the locked path, and the expected path, and does not create `--prefix`

#### Scenario: Lockfile python_site_packages_path equal to the native directory installs normally
- **WHEN** the lockfile `python` record sets `python_site_packages_path` to the native `lib/python<major>.<minor>/site-packages` for its version
- **THEN** `inflexa-pkg materialize` exits with code `0` and places `noarch: python` package files and wheels into that directory
