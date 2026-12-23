## MODIFIED Requirements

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
