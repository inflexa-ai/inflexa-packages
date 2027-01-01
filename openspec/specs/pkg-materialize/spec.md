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

### Requirement: Cross-filesystem and read-only cache linking uses symlinks without EXDEV
When `pkg-cache/` resides on a different filesystem or a read-only mount where hardlinks fail with `EXDEV` or `EROFS`, `inflexa-pkg materialize` SHALL never write to `pkg-cache/` and SHALL link unpatched regular files into the target prefix using symlinks pointing to the canonical cache paths, while copying and patching prefix-placeholder files, preserving intra-package softlinks, and generating `noarch: python` entry points. In this mode, `inflexa-pkg materialize` SHALL copy each unpatched regular file of a conda package or of the payload of a cached PyPI wheel whose meaning depends on its real path: an ELF file with `PT_INTERP` or of the type `ET_EXEC`, a file that starts with `#!` and has an execute bit, and a script of `ld`, which is a file with the suffix `.so` or `.a` that is not empty and is neither an ELF file nor an archive. The execute bit of an `ET_DYN` ELF file without `PT_INTERP` SHALL not count. A copy SHALL be a new file with the content of the cache file or a reflink, never a hardlink, and SHALL keep the mode bits of the cache file. Each other unpatched regular file SHALL be a symlink. The conda prefix record SHALL give a copied file the path type `hardlink`. The rule SHALL also apply to each file that `uv` links into `--prefix` for a cached PyPI wheel, also a file that it moves from `.data/` into its scheme root. The `.dist-info` and `.data` trees of a cached PyPI wheel with read-only metadata SHALL be staged copies.

#### Scenario: Cross-filesystem read-only cache produces symlinks without EXDEV
- **WHEN** `pkg-cache/` resides on a separate read-only filesystem from `--prefix` where `hard_link` fails with `EXDEV` or `EROFS`
- **THEN** `inflexa-pkg materialize` completes with exit code `0`, writes nothing inside `pkg-cache/`, creates symlinks in `--prefix` pointing to the canonical files inside `pkg-cache/` for unpatched regular files whose meaning does not depend on their real path, copies and patches prefix-placeholder files into `--prefix`, preserves intra-package softlinks, and links the payload files of unpacked cached PyPI wheels with the same rule via symlinks

#### Scenario: Symlink mode copies each file that executes and links each other file
- **WHEN** `inflexa-pkg materialize` runs in symlink mode, a conda package holds an `ET_EXEC` ELF file without `PT_INTERP` and without an execute bit, an `ET_DYN` ELF file with `PT_INTERP` and without an execute bit, a script with `#!` and an execute bit, an `ET_DYN` ELF file of 256 KiB with an execute bit and without `PT_INTERP`, an `ET_DYN` ELF file without an execute bit, an `ET_REL` ELF file with an execute bit, a truncated ELF file with an execute bit, a script with `#!` and without an execute bit, a header-only `ET_EXEC` ELF file whose program headers are past the end of the file, and a text file with an execute bit, a cached PyPI wheel with write bits holds an `ET_EXEC` payload file, an `ET_DYN` payload file with an execute bit, a Python module, an `ET_EXEC` file in `.data/scripts`, and a 64 KiB file in `.data/data`, and a cached PyPI wheel with a read-only `RECORD` holds an `ET_EXEC` payload file, an `ET_DYN` payload file with an execute bit, and a Python module
- **THEN** each file that executes is a new regular file in `--prefix` with the content and the mode bits of its cache file and one link, the file of `.data/scripts` is a regular file in `bin/`, each other file is a symlink (also the file of `.data/data` at its scheme root) to its canonical cache file, the conda prefix record gives the copied conda files the path type `hardlink` and the linked conda files the path type `softlink`, the copies are the only regular files of the payload in `--prefix`, and the regular files of the payload in `--prefix` hold less than one tenth of the payload bytes

#### Scenario: An executable with a cross-package `$ORIGIN` dependency passes the audits
- **WHEN** `inflexa-pkg materialize` runs offline in symlink mode from a read-only `pkg-cache/` on another mount, and an `ET_EXEC` file of one package with `DT_RPATH` `$ORIGIN/../lib` needs a library of another package
- **THEN** each symlink of `--prefix` resolves inside `--prefix` or inside `pkg-cache/`, and `inflexa-pkg elf-audit` and `inflexa-pkg load-check` with `--pkg-cache` exit with code `0`, with no finding

#### Scenario: The linker finds the libraries of a sysroot in symlink mode
- **WHEN** a conda package holds `sysroot/usr/lib64/libdemo.so`, a text file with `GROUP ( /lib64/libdemo.so.6 )`, and `sysroot/lib64/libdemo.so.6`, `inflexa-pkg materialize` runs in symlink mode, and `ld --sysroot=<prefix>/sysroot` links with `-ldemo`
- **THEN** the text file is a regular file in `--prefix`, and `ld` exits with code `0`

### Requirement: Unpacking per-project custom-pkgs archives into the prefix
When `--custom-pkgs` is provided, `inflexa-pkg materialize` SHALL unpack the `*.conda`, `*.tar.bz2`, and `*.whl` archives of the directory into the target prefix so installed files are owned inside the prefix with no dangling temporary links. The directory SHALL hold a package in one conda format only. An archive of the directory that is a locked package (the same name, version, and build of a conda package, or the filename of a locked wheel) SHALL come before a package of `pkg-cache/`, and its digest SHALL be the one of the lock entry.

#### Scenario: Custom conda archive unpacks into the prefix and records metadata
- **WHEN** `--custom-pkgs` contains a `.conda` or `.tar.bz2` archive (either satisfying a lockfile entry absent from `pkg-cache/` or adding a project-local package)
- **THEN** `inflexa-pkg materialize` unpacks the archive via a prefix-local staging directory, links its files into `--prefix` (with prefix placeholder patching and `noarch: python` remapping), writes its `conda-meta` prefix record with the file name of its format, removes the staging directory, and leaves all installed files readable with no dangling symlinks

#### Scenario: Custom archive conflicting with a locked package version fails
- **WHEN** `--custom-pkgs` contains a conda archive with the same package name as a locked package in `project.lock` but a different version or build string
- **THEN** `inflexa-pkg materialize` fails with exit code `1` naming the conflicting package before mutating `--prefix`

#### Scenario: A package in two conda formats is refused
- **WHEN** `--custom-pkgs` contains `demo-1.0-0.conda` and `demo-1.0-0.tar.bz2`
- **THEN** `inflexa-pkg materialize` fails with exit code `1`, names the package, and does not make the prefix

#### Scenario: An archive of the lock comes before a cached package with other bytes
- **WHEN** `pkg-cache/` has a package, and `--custom-pkgs` has an archive with the same name, version, and build, and other content
- **THEN** `inflexa-pkg materialize` installs the content of the archive when the lock has the sha256 of the archive, and exits with code `1` and names the package before it makes the prefix when the lock has another sha256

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
- **WHEN** a resolved PyPI wheel (from `pkg-cache/` or `custom-pkgs/`) and a desired conda package (from `pkg-cache/`, a locked conda archive of `custom-pkgs/`, or an unmatched one) overlap: a conda path is at or below a wheel file, at or below the wheel `.dist-info` directory or the transient `site-packages/<stem>.data` directory, or a conda file or softlink is above a wheel file. The wheel paths are its files below `site-packages`, its `.data/{data,scripts,headers,purelib,platlib}` files at their scheme roots, and its console and gui scripts in `bin/` (with `bin/pip3.<minor>` for a `pip3` script). The conda paths are its `paths.json` entries after the `noarch: python` remap and its `noarch: python` entry points in `bin/`
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the wheel, the conda package, the conda path, and the wheel path, before it creates `--prefix`

#### Scenario: Wheel .data categories land at their scheme roots
- **WHEN** a wheel has `.data/scripts/<x>`, `.data/data/<x>`, `.data/headers/<x>`, `.data/purelib/<x>`, `.data/platlib/<x>` files and a console script, and no conda package writes those paths
- **THEN** `inflexa-pkg materialize` exits with code `0` and installs them at `bin/<x>`, `<prefix>/<x>`, `include/python<major>.<minor>/<normalized name>/<x>`, `site-packages/<x>`, `site-packages/<x>`, and `bin/<script>`

#### Scenario: A reserved installer directory in another ASCII case fails before mutation
- **WHEN** a conda package entry, a wheel archive entry, or a cached wheel `RECORD` entry targets `conda-meta/` or `__clobbers__/` in any ASCII case (for example `Conda-Meta/x.json`)
- **THEN** `inflexa-pkg materialize` exits with code `1` naming the entry before it creates `--prefix`

### Requirement: One rule decides which wheel a set of facts names
The filename of a wheel SHALL be its identity. `inflexa-pkg materialize` and `inflexa-pkg extract` SHALL parse each fact that names a wheel one time and refuse a fact that does not parse, select the wheel by what the lock entry names, and then check this one wheel.

- **Select:** A lock entry with a file and a hash SHALL select only a wheel with the same filename, the build tag and the spelling of the version included: `1.0` and `1.0.0` are different files. For a locked sdist, a wheel with exactly the version of the lock entry SHALL win, and a wheel with a local version SHALL stand for the version without it only when no exact one exists. A wheel in `custom-pkgs/` for a locked package that is not the selected wheel SHALL be an error, except a build of the same version for another target.
- **Version:** The lock entry and `METADATA` SHALL each have the name of the filename, and the version of the filename or that version without its local part. This applies to the filename of the wheel and to the locked filename. A name and version in `METADATA` of more than 255 bytes SHALL refuse the wheel. A directory `<name>-<version>` has no filename: its version and the version of `METADATA` SHALL be equal, or one SHALL be the other without its local part.
- **Tag:** The tag of the filename SHALL fit the environment. When the Python version is known, the tag set of `uv` SHALL decide alone if a tag fits. The hash of a lock entry fixes the content of its file, thus `WHEEL` SHALL not be compared with the filename of a file that this hash covers. For each other wheel (built from a sdist, in `custom-pkgs/` without a hash in the lockfile, from `extract --archive`, or of a lock entry without a hash), one tag SHALL be in one `Tag:` line of `WHEEL`, in the filename, and in the locked filename, and that tag SHALL fit the environment. A `Tag:` line that is not a tag, has a build tag, or is longer than 255 bytes SHALL refuse the wheel.
- **Variant:** A wheel variant SHALL be refused.
- **Place:** `inflexa-pkg extract` SHALL write a locked wheel to the directory name that `inflexa-pkg sbom` and `inflexa-pkg materialize` look for, the last part of its URL without `.whl`, only after the archive has the hash of the lock entry. It SHALL write each other wheel to `wheels/<name>-<version>/`, which is not a wheel filename, thus such a wheel never takes the place of a locked file. This directory loses the filename, thus `inflexa-pkg extract` SHALL refuse such a wheel when `WHEEL` has a tag that the filename does not have. `inflexa-pkg materialize` SHALL never read the directory of a conda package as a wheel.

The error SHALL name the fact that differs.

#### Scenario: The version of a wheel can leave out the local part
- **WHEN** a wheel has the filename `demo-1.0+local-py3-none-any.whl`, and the lock entry, `METADATA`, or both have the version `1.0`
- **THEN** `inflexa-pkg materialize` installs the wheel from its cache directory, and from `custom-pkgs/`

#### Scenario: Facts of different wheels are refused
- **WHEN** `METADATA` of a wheel in `pkg-cache/` or in `custom-pkgs/` has another version, or a wheel that no hash of the lockfile covers has the filename tag `py3-none-any` and the `WHEEL` tag `cp312-none-any`, or a `Tag:` line with a variant label
- **THEN** `inflexa-pkg materialize` exits with code `1` and names the fact that differs, before it creates `--prefix`

#### Scenario: A lock entry that does not name its file is an error of the lockfile
- **WHEN** a lock entry has the version `2.0` and the file `demo-1.0-py3-none-any.whl`
- **THEN** `inflexa-pkg materialize` exits with code `2` and names the lock entry and the file

#### Scenario: A lock entry selects one wheel
- **WHEN** the lockfile has the file `demo-1.0-2-py3-none-any.whl` with its hash, and `pkg-cache/` has only `demo-1.0-1-py3-none-any/`
- **THEN** `inflexa-pkg materialize` exits with code `1` and says that the package is absent
- **WHEN** the lockfile has the file `demo-1.0-py3-none-any.whl` with its hash, and `pkg-cache/` has only `demo-1.0.0-py3-none-any/`
- **THEN** `inflexa-pkg materialize` exits with code `1` and says that the package is absent
- **WHEN** the lockfile has the sdist of `demo 1.0`, and `pkg-cache/` has a wheel of `1.0` and a wheel of `1.0+local`
- **THEN** `inflexa-pkg materialize` installs the wheel of `1.0`
- **WHEN** the lockfile selects `demo-1.0-py3-none-any.whl`, and `custom-pkgs/` has `demo-1.0+local-py3-none-any.whl`
- **THEN** `inflexa-pkg materialize` exits with code `1` and names the two wheels

#### Scenario: A wheel that loses its filename has no other tag in `WHEEL`
- **WHEN** `inflexa-pkg extract --archive` reads `demo-1.0-cp311-none-any.whl`, and its `WHEEL` has the tags `cp311-none-any` and `py3-none-any`
- **THEN** it exits with code `1` and names the tag `py3-none-any`

#### Scenario: Only a file with the hash of its lock entry takes the place of a locked file
- **WHEN** `inflexa-pkg extract` gets a wheel with the filename of a locked file through `--archive`, or through `--wheel` for a locked sdist, or a conda package whose directory has the name of a locked file, and `inflexa-pkg materialize` reads the result for a lock entry with this file and its hash
- **THEN** `inflexa-pkg materialize` exits with code `1` and says that the package is absent
- **WHEN** the archive of a locked file does not have the hash of the lock entry
- **THEN** `inflexa-pkg extract` exits with code `1` and does not write the directory of the file

#### Scenario: The hash of the lock entry stands for the tags of WHEEL
- **WHEN** the lockfile has the file `nvidia_cusparselt_cu13-0.8.1-py3-none-manylinux2014_aarch64.whl` with its hash, and its `WHEEL` has the tag `py3-none-manylinux2014_sbsa`
- **THEN** `inflexa-pkg extract` and `inflexa-pkg materialize` use the wheel on `linux-aarch64`
- **WHEN** a wheel with the same two facts is built from a sdist, or comes from `extract --archive`
- **THEN** `inflexa-pkg extract` exits with code `1` and names the filename and the tag of `WHEEL`

#### Scenario: extract writes the directory that the other commands read
- **WHEN** the URL of a locked wheel ends with `Purepkg-1.0.0%2Blocal-py3-none-any.whl`
- **THEN** `inflexa-pkg extract` writes `wheels/Purepkg-1.0.0%2Blocal-py3-none-any/`

### Requirement: Same-filesystem linking uses hardlinks or reflinks
When a cached package directory and the target prefix reside on the same filesystem and support reflinks or hardlinks, `inflexa-pkg materialize` SHALL install unpatched regular package files from `pkg-cache/<name>-<version>-<build>/` using reflinks or hardlinks rather than symlinks, while copying and patching files with prefix placeholders and preserving intra-package softlinks.

#### Scenario: Same-filesystem materialization creates hardlinks or reflinks
- **WHEN** `pkg-cache/` and `--prefix` reside on the same filesystem
- **THEN** unpatched regular files linked from `pkg-cache/<name>-<version>-<build>/` into `--prefix` are regular files (not symlinks) created via reflink or hardlink, prefix-placeholder files are copied with the target prefix substituted, and intra-package softlinks stay relative links inside the prefix

#### Scenario: Same-filesystem PyPI wheel cache uses reflinks or hardlinks
- **WHEN** a lockfile includes a PyPI wheel or locked sdist whose prebuilt wheel is unpacked in `pkg-cache/` on the same filesystem as `--prefix`
- **THEN** `inflexa-pkg materialize` installs the wheel into `<prefix>/lib/python<major>.<minor>/site-packages/` using reflinks or hardlinks and writes its console script entry points into `<prefix>/bin/`

### Requirement: Materialize reports symlink-mode executable copy bytes and total prefix bytes
`inflexa-pkg materialize` SHALL measure and report in `MaterializeSummary`:
- `copied_executable_bytes`: the exact sum in bytes of files copied strictly by the symlink-mode executable/script copy rule (`place_cache_file` for unpatched regular cache files of conda packages and cached PyPI wheels that match `PT_INTERP`, `ET_EXEC`, `#!` with an execute bit, or the rule for a script of `ld`). Prefix-placeholder copies, `no_link` copies, generated entry points, `.dist-info` metadata, custom archives, and non-symlink modes SHALL contribute `0` to `copied_executable_bytes`.
- `prefix_bytes`: the total logical size in bytes of the unique regular files reachable in the materialized prefix (counting each regular file and each cache-symlink target once per unique `(dev, ino)` so intra-prefix alias symlinks do not double-count).

#### Scenario: Symlink mode reports only executable-rule copies in copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in symlink mode on a cache containing a large prefix-placeholder file, a symlinked shared library, and an executable copied by the `#33` rule
- **THEN** `copied_executable_bytes` equals the byte size of the `#33`-copied executable alone (excluding the prefix-placeholder file and the symlinked library), and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix

#### Scenario: Same-filesystem mode reports zero copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in same-filesystem hardlink/reflink mode
- **THEN** `copied_executable_bytes` is `0` and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix

### Requirement: R finds the data of PROJ
When the assembled prefix has the directories `share/proj` and `lib/R/share`, `inflexa-pkg materialize` SHALL make the symlink `lib/R/share/proj` with the target `../../../share/proj`, unless a package has that path. If a symbolic link leads `lib/R/share` to another directory, `materialize` SHALL fail and name it. PROJ looks there when R loads it through the RPATH of a package. `materialize` SHALL make no such link in another prefix.

#### Scenario: A prefix with R and PROJ
- **WHEN** `inflexa-pkg materialize` assembles an environment with `r-base` and `proj`
- **THEN** `lib/R/share/proj/proj.db` is the database in `share/proj`

#### Scenario: The share folder of R is a link
- **WHEN** a package makes `lib/R/share` a symlink to another directory, and the environment has `proj`
- **THEN** `materialize` fails, and the error names `lib/R/share`

#### Scenario: A prefix without one of them
- **WHEN** the environment has only `r-base`, or only `proj`
- **THEN** the prefix has no `lib/R/share/proj`, and `materialize` makes no folder for it

#### Scenario: A package has its own data
- **WHEN** a package of the environment has a file below `lib/R/share/proj`
- **THEN** that file stays, and `materialize` makes no link

#### Scenario: sf measures a distance in metres
- **WHEN** a user installs `sf` into a project, and measures the distance between (0, 0) and (1, 0) with `crs = 4326` with `Rscript --vanilla` in `runtime`
- **THEN** the coordinate reference system is `EPSG:4326`, and the distance is 111195 metres

### Requirement: A script of `tools` has the interpreter of its tool
In the environment `tools`, `materialize` SHALL write the interpreter of the tool, `<prefix>/bin/<name>`, into the first line of each script of `bin/` with an execute bit, also behind a link that stays in the prefix, when the package of the script requires the package that has `bin/<name>`, directly or through other packages, or is this package. The name SHALL be the one that `env` looks for, also after `env -S`, else the file name of the path. The arguments SHALL stay, and the line SHALL have `/usr/bin/env` only with `-S`. Thus `#!/usr/bin/env python3` of such a package is `#!<prefix>/bin/python3`. A script whose package does not require the interpreter SHALL keep its first line, and finds the interpreter of the session: its author expects the one of the person. So SHALL a script with an interpreter of the prefix, a script whose new first line has more than 255 bytes, which is the limit of Linux, and each script of another environment. With a layer, the interpreter can be in the ready environment. A script whose interpreter is `sh`, `bash`, `csh`, or `tcsh`, and that names `CONDA_PREFIX` in its first 1 MiB, means the folder of its tool: its first line SHALL be `#!/usr/bin/env -S CONDA_PREFIX=<prefix> PATH=<prefix>/bin:${PATH} <the interpreter and its arguments>`, whatever its package requires, except when the old line has a backslash, a quote, `$`, or `#`, to which `env -S` gives another meaning. `materialize` SHALL look for no other variable, and SHALL change the `PATH` of no other script. With such a line, `env` starts also when the shell is absent, and ends with `127`. The rest of the file, its mode, its path, and the file of `pkg-cache` SHALL stay as they are. The record of the package in `conda-meta/` SHALL give each changed script its new sha256 as `sha256_in_prefix`, and its new size.

#### Scenario: A script of tools gets the interpreter that its package brings
- **WHEN** a package of `tools` requires a library that requires `python`, and has the script `bin/a` with the first line `#!/usr/bin/env python3`, and a link `bin/b` to such a script in `share/`
- **THEN** the two scripts have the first line `#!<prefix>/bin/python3`, also in a layer on a ready environment that has the Python, each link is still a link, the files of `pkg-cache` have the same bytes as before, and the record of the package has the sha256 and the size of each script as it is in the prefix

#### Scenario: The package does not require the interpreter
- **WHEN** `bcftools` requires `perl` and no `python`, another package brings a Python into `tools`, and `bcftools` has a script with the first line `#!/usr/bin/env python3`
- **THEN** the script keeps its first line, and starts with the Python of the session

#### Scenario: A shell script names CONDA_PREFIX
- **WHEN** `orthofinder` has the `bash` script `python $CONDA_PREFIX/bin/tools/list_tools.py`, and a session sets no `CONDA_PREFIX`
- **THEN** the script runs the file of `/opt/tools` with the Python of `/opt/tools`; AND so does a `tcsh` script of `psipred`; AND a `bash` script that does not name `CONDA_PREFIX`, and a Python script that names it, get no variable

#### Scenario: The same package in default
- **WHEN** `default` has the same package
- **THEN** its scripts have the first line of the archive

### Requirement: A layer on the ready environment of the base
With `--base <dir>`, `inflexa-pkg materialize` SHALL write a layer into `--prefix` when the complete environment is the ready environment of the base with new packages and with other archives of its conda packages, and SHALL else write the complete environment. The ready environment SHALL be `<dir>/base-env` for `default` and `<dir>/base-tools` for `tools`, and `<dir>/base.lock` SHALL be its lockfile. A named environment SHALL have none. The layer SHALL hold exactly the paths of the complete environment that the ready one does not have, the folders above them, and `CACHEDIR.TAG` and `conda-meta/history`, which are the same in each prefix. A conda package moves when the project has its name with another SHA-256. Its paths in the ready environment, its record, and each folder that has nothing else are gone: the layer SHALL have the new path in the place of a path that is gone, or else a whiteout of overlayfs (a character device 0/0) at the highest one of them that no new path is below. The two together SHALL have the paths, the bytes, the modes, and the link targets of the complete environment, except for a package that comes from `pkg-cache/`: the layer SHALL have a copy or a hardlink in place of a link into `pkg-cache/`, so that the layer needs no other mount, and the record in `conda-meta/` of such a package SHALL name this way of the link. The record of a package of the base SHALL be the one of the ready environment, thus the metadata of its channel, such as its URL, can differ. No step reads this metadata from the prefix.

`materialize` SHALL decide before it writes the first file. It SHALL write a layer only when each of these is true:

- The ready environment and `base.lock` exist, `materialize` can read them, and `base.lock` has the environment for the platform.
- Each wheel of the base environment is in the lockfile of the project with the same SHA-256, and each conda package with its name. A package without a SHA-256 SHALL not count as the same.
- `python` does not move, and no package that moves has a path of another package of the base, or a file above or below one.
- When a package moves, `--prefix` takes a whiteout. It needs no capability on Linux, and a folder of macOS refuses it.
- When `share/proj` or `lib/R/share` is gone, a new package has a path below it, because no record names the link of PROJ.
- The project has no two conda packages and no two wheels of one name.
- The records of `conda-meta/` in the ready environment are exactly the conda packages of `base.lock`, by SHA-256, each one time. The `.dist-info` folders that no conda package has are exactly its PyPI packages, by name and version.
- `<dir>/manifest.json` names `--prefix` as the prefix of the ready environment (`environments.<name>.prefix`), the SHA-256 of `<dir>/base.lock` (`base_lock.sha256`), and a release of `inflexa-pkg` that writes the same files as this one (`inflexa_pkg_version`, a string such as `0.5.0`). It is the only proof of these three. The release writes the same files when it is this version, or when it is not older than the first release with the files of this one and not newer than this one.
- Packages of the base that have one path, or a file above a path of another one, have the same order without and with the new packages, because this order decides which file stays.
- The wheels of the base have the same order in the two lockfiles, because the last wheel wins a path that two wheels have.
- `--custom-pkgs` has no archive for a package that is not a new package of the lockfile.
- No new package is a wheel of `pkg-cache/`.
- `lib/R/share` of the ready environment is a folder or is absent, because `materialize` writes the link of PROJ there.
- No new path is a path of the ready environment that is not gone, no folder above a new path is a file or a link there, and no two new packages have one path. No new path is in the `.dist-info` or the `.data` folder of a wheel of the base, because the complete environment refuses such a path. The folder of an entry in `paths.json` SHALL count as such a path, and a folder above a file SHALL not.

The result SHALL say if the prefix is a layer. When `--base` is present and the prefix is complete, `materialize` SHALL write the reason to stderr as one line, without a control character of a path, and the JSON result SHALL have the same reason in `complete_because`. For a layer, and without `--base`, `complete_because` SHALL be null. The checks of the packages before the first write SHALL be the same for a new package of a layer as for a package of a complete environment.

#### Scenario: An install that only adds packages
- **WHEN** the lockfile has each package of the base, a conda package, a `noarch: python` package with an entry point, and a wheel with a script
- **THEN** the prefix has only their files, and the ready environment with the layer on top has the paths, the bytes, the modes, and the link targets of the complete environment

#### Scenario: A package of the base leaves
- **WHEN** the lockfile does not have a conda package or a wheel of the base, or has another archive of the wheel
- **THEN** the prefix has the complete environment, and stderr names the package

#### Scenario: A package of the base moves
- **WHEN** the lockfile has another version of a conda package of the base, or another archive with the same version and build
- **THEN** the ready environment with the layer on top has the paths, the bytes, the modes, and the link targets of the complete environment: no file of the old archive, and no folder that only the old archive had

#### Scenario: A package that moves has other kinds of paths
- **WHEN** the new archive has a file in the place of a folder of the old one, or a folder in the place of a file or a link
- **THEN** the ready environment with the layer on top is the complete environment

#### Scenario: A move changes another package
- **WHEN** `python` moves, or a package moves that has a path of another package of the base, or a link above one
- **THEN** the prefix has the complete environment, and the reason names the package

#### Scenario: The place takes no whiteout
- **WHEN** a package of the base moves, and `--prefix` is in a folder of macOS
- **THEN** the prefix has the complete environment, and the reason names the prefix

#### Scenario: A package of the base has no digest
- **WHEN** a package of `base.lock` has no SHA-256
- **THEN** the prefix has the complete environment

#### Scenario: A new package has a path of the base
- **WHEN** a new package has a file that a package of the base also has
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: A new path is in a folder of a wheel of the base
- **WHEN** a new conda package has a file in the `.dist-info` or the `.data` folder of a wheel of the base
- **THEN** `materialize` gives the answer that it gives without `--base`

#### Scenario: Two packages of one name
- **WHEN** the lockfile of the project has a second conda package or a second wheel with the name of a package of the base
- **THEN** `materialize` gives the answer that it gives without `--base`

#### Scenario: A new path is below a link of the base
- **WHEN** the base has the link `lib64` to `lib`, and a new package has `lib64/new.txt`
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: Two new packages have one path
- **WHEN** two new packages have the same file
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: The ready environment is not the one of base.lock
- **WHEN** the ready environment has one record too many, one too few, or one of another version, from conda or from PyPI, or a conda package with the same version and build and another SHA-256, or two records of one package
- **THEN** the prefix has the complete environment

#### Scenario: A damaged base
- **WHEN** `materialize` cannot read `base.lock`, `manifest.json`, or a record of the ready environment
- **THEN** the prefix has the complete environment, and stderr names the file

#### Scenario: A base without a ready environment
- **WHEN** `<dir>/base-env` does not exist
- **THEN** the prefix has the complete environment

#### Scenario: A new package comes from pkg-cache
- **WHEN** a new package of `tools` is only in `pkg-cache/`, because `default` of the base has it, and `pkg-cache/` is on another file system
- **THEN** the layer has its files as copies, and no link of the layer leads out of the prefix

#### Scenario: The ready environment has no PROJ link for R
- **WHEN** the ready environment has only one of `share/proj` and `lib/R/share`, and a new package brings the other one
- **THEN** the layer has the link `lib/R/share/proj` with the target `../../../share/proj`

#### Scenario: Another prefix
- **WHEN** `manifest.json` names another prefix than `--prefix` for the environment, also when one of the two paths starts or ends with the other one
- **THEN** the prefix has the complete environment, and the reason names the two prefixes

#### Scenario: A new package changes which file of the base stays
- **WHEN** two packages of the base have one path, or one has a file above a path of the other one, and with a new package the complete environment keeps the file of the other one
- **THEN** the prefix has the complete environment

#### Scenario: The wheels of the base have another order
- **WHEN** two wheels of the base have one path, and the lockfile of the project has them in another order than `base.lock`
- **THEN** the prefix has the complete environment

#### Scenario: Another base.lock
- **WHEN** the SHA-256 of `base.lock` is not the one in `manifest.json`
- **THEN** the prefix has the complete environment, and the reason names `base.lock`

#### Scenario: Another release made the ready environment
- **WHEN** `manifest.json` names a release of `inflexa-pkg` that is older than the first one with the files of this one, or that is newer than this one
- **THEN** the prefix has the complete environment, and the reason names this version and the one of `manifest.json`

#### Scenario: A release with the same files made the ready environment
- **WHEN** `manifest.json` names this version, or a release from the first one with the files of this one up to this one
- **THEN** the prefix has a layer

#### Scenario: A manifest without one of the fields
- **WHEN** the base has no `manifest.json`, or `manifest.json` does not have the prefix of the environment, the SHA-256 of `base.lock`, or the version of `inflexa-pkg`, or it has a value of another type there, or a text that is no release
- **THEN** the prefix has the complete environment, and the reason names `manifest.json` and what is absent

#### Scenario: A change of materialize gives other files
- **WHEN** a change of `materialize` gives a package another path, mode, content, or link target, and the first release with these files does not change with it
- **THEN** a test of the repository fails and names the constant to change

### Requirement: The empty folders of a package
`inflexa-pkg materialize` SHALL make each folder that `paths.json` of a conda package names with the type `directory`, at the path of a `noarch: python` package for such a package, and SHALL name it in the record of the package. Two packages SHALL be permitted to have the same one.

#### Scenario: A package with an empty folder
- **WHEN** a package of `pkg-cache/` and a package of `custom-pkgs/` have an empty folder, each one its own and one that they share, and a `noarch: python` package has one below `site-packages/`
- **THEN** the prefix has each of these folders
