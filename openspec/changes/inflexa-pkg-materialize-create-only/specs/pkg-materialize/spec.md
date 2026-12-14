## ADDED Requirements

### Requirement: Materialize only creates a new prefix
`inflexa-pkg materialize` SHALL write only into a `--prefix` that is absent or an empty real directory. It SHALL never read, update, or remove the files of an earlier run. When `--prefix` exists and is a file, a symlink, or a directory with an entry, `inflexa-pkg materialize` SHALL exit with code `2` before it reads the lockfile or writes a file.

#### Scenario: An existing non-empty prefix is refused before any write
- **WHEN** `--prefix` is a directory with an entry, a regular file, or a symlink (also a symlink to an empty directory)
- **THEN** `inflexa-pkg materialize` exits with code `2`, names the prefix, says that it already exists and is not an empty directory, and leaves the path and its content as they were

#### Scenario: An empty existing directory is materialized
- **WHEN** `--prefix` is an empty real directory
- **THEN** `inflexa-pkg materialize` exits with code `0` and the directory holds the environment of the lockfile, with its `conda-meta` records

### Requirement: Strict offline cache validation fails before the prefix exists
`inflexa-pkg materialize` SHALL never download packages and SHALL validate that every locked package exists in `pkg-cache/` (or `custom-pkgs/`) before it creates the target prefix or writes a file in it.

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
- **WHEN** a resolved PyPI wheel (from `pkg-cache/` or `custom-pkgs/`) and a desired conda package (from `pkg-cache/`, a locked `custom-pkgs/*.conda`, or an unmatched `custom-pkgs/*.conda`) overlap: a conda path is at or below a wheel file, at or below the wheel `.dist-info` directory or the transient `site-packages/<stem>.data` directory, or a conda file or softlink is above a wheel file. The wheel paths are its files below `site-packages`, its `.data/{data,scripts,headers,purelib,platlib}` files at their scheme roots, and its console and gui scripts in `bin/` (with `bin/pip3.<minor>` for a `pip3` script). The conda paths are its `paths.json` entries after the `noarch: python` remap and its `noarch: python` entry points in `bin/`
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the wheel, the conda package, the conda path, and the wheel path, before it creates `--prefix`

#### Scenario: Wheel .data categories land at their scheme roots
- **WHEN** a wheel has `.data/scripts/<x>`, `.data/data/<x>`, `.data/headers/<x>`, `.data/purelib/<x>`, `.data/platlib/<x>` files and a console script, and no conda package writes those paths
- **THEN** `inflexa-pkg materialize` exits with code `0` and installs them at `bin/<x>`, `<prefix>/<x>`, `include/python<major>.<minor>/<normalized name>/<x>`, `site-packages/<x>`, `site-packages/<x>`, and `bin/<script>`

#### Scenario: A reserved installer directory in another ASCII case fails before mutation
- **WHEN** a conda package entry, a wheel archive entry, or a cached wheel `RECORD` entry targets `conda-meta/` or `__clobbers__/` in any ASCII case (for example `Conda-Meta/x.json`)
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the entry before it creates `--prefix`

### Requirement: Same-filesystem linking uses hardlinks or reflinks
When a cached package directory and the target prefix reside on the same filesystem and support reflinks or hardlinks, `inflexa-pkg materialize` SHALL install unpatched regular package files from `pkg-cache/<name>-<version>-<build>/` using reflinks or hardlinks rather than symlinks, while copying and patching files with prefix placeholders and preserving intra-package softlinks.

#### Scenario: Same-filesystem materialization creates hardlinks or reflinks
- **WHEN** `pkg-cache/` and `--prefix` reside on the same filesystem
- **THEN** unpatched regular files linked from `pkg-cache/<name>-<version>-<build>/` into `--prefix` are regular files (not symlinks) created via reflink or hardlink, prefix-placeholder files are copied with the target prefix substituted, and intra-package softlinks stay relative links inside the prefix

#### Scenario: Same-filesystem PyPI wheel cache uses reflinks or hardlinks
- **WHEN** a lockfile includes a PyPI wheel or locked sdist whose prebuilt wheel is unpacked in `pkg-cache/` on the same filesystem as `--prefix`
- **THEN** `inflexa-pkg materialize` installs the wheel into `<prefix>/lib/python<major>.<minor>/site-packages/` using reflinks or hardlinks and writes its console script entry points into `<prefix>/bin/`

## REMOVED Requirements

### Requirement: Strict offline cache validation fails before prefix mutation
**Reason**: Its scenario "Reused prefix with a non-directory conda-meta fails before mutation" describes a reused prefix. `materialize` only creates a new prefix.
**Migration**: The requirement "Strict offline cache validation fails before the prefix exists" keeps each other scenario. The requirement "Materialize only creates a new prefix" refuses a reused prefix.

### Requirement: Single-filesystem linking uses hardlinks or reflinks
**Reason**: Its scenarios of a re-materialized prefix (obsolete packages, conda-owned `.dist-info`, `RECORD` entries of a staying conda package, a planted `RECORD`) describe the reconcile path, which this change deletes.
**Migration**: The requirement "Same-filesystem linking uses hardlinks or reflinks" keeps the linking scenarios. To change a prefix, materialize a new prefix.
