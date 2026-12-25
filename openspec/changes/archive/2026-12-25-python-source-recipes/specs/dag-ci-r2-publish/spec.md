## ADDED Requirements

### Requirement: The channel holds Python packages that have no Linux wheel
`python-recipes/<name>/recipe.yaml` SHALL give each Python package that the catalog needs and that neither PyPI (as a wheel for each platform) nor `conda-forge` has. The `plan` job SHALL add these recipes to the generated recipes before `dag-plan`. Each recipe SHALL have one source, a `.tar.gz` archive of PyPI with a sha256, and SHALL NOT be `noarch`. A recipe SHALL name a requirement that `default` takes as a wheel in `run_constraints`, except when no other package of `default` needs that wheel and `conda-forge` has the requirement. A recipe SHALL name each license text of the code in the package in `license_file`.

#### Scenario: The recipe of a Python package
- **WHEN** a recipe is in `python-recipes/`
- **THEN** it is a platform package with a source of `files.pythonhosted.org`, and each name of its `run_constraints` is a wheel of `pixi.lock`, in a version that the constraint permits

#### Scenario: The plan of a run
- **WHEN** the channel does not have the version of a recipe of `python-recipes/`
- **THEN** `dag-plan` plans it for `linux-64` and `linux-aarch64`

### Requirement: A built package can hold module files of Python
`inflexa-catalog verify-built-conda` SHALL permit a file of a package that is not an R package in `lib/python3.12/site-packages/`. It SHALL refuse a file that Python runs or reads at its start (`.pth`, `sitecustomize`, `usercustomize`), a file directly in `site-packages` that is not `.py` or `.so`, and a link.

#### Scenario: A module file and a start file
- **WHEN** a built package has `lib/python3.12/site-packages/demo/core.py`
- **THEN** the check permits it
- **WHEN** it has `lib/python3.12/site-packages/demo.pth` or `lib/python3.12/site-packages/sitecustomize/__init__.py`
- **THEN** the check refuses the package and names the file

### Requirement: The package gate installs the wheels that a built package needs
`gate.sh packages` SHALL install each wheel of `pixi.lock` that `run_constraints` of a built package names, and each package of the lock that these wheels need, with the versions of the lock. `inflexa-catalog gate-requirements` SHALL give them.

#### Scenario: A Python package of the channel that needs wheels
- **WHEN** a built package has the constraint `scvi-tools >=1.3.0`, and the lock has scvi-tools and torch as wheels and numpy from `conda-forge`
- **THEN** the gate installs scvi-tools and torch from PyPI and numpy from `conda-forge`, each in the version of the lock

#### Scenario: A requirement that the lock has only as a source archive
- **WHEN** a wheel of the gate needs a package that the lock has only as a source archive
- **THEN** the package gate does not build the archive

#### Scenario: An accepted failure of a wheel that a built package replaces
- **WHEN** `check-exceptions.toml` has a row for the package `sorted-nearest`, the lock takes it from PyPI, and the run builds `sorted_nearest`
- **THEN** the package gate does not use the row, and the built package must pass with no row

#### Scenario: A row for a package that only the channel has
- **WHEN** `check-exceptions.toml` has a row for a package that the run builds, and the lock does not take it from PyPI
- **THEN** the package gate refuses the row and fails

#### Scenario: Only R packages
- **WHEN** no constraint of a built package names a wheel of the lock
- **THEN** the gate installs no wheel

## MODIFIED Requirements

### Requirement: Single-build noarch and per-arch parallel topological build with per-recipe container isolation, archive-only cache, and published-channel reproducibility rule
`scripts/dag-ci/build.sh` SHALL obey C288, C293, C294, and C295: read the build order of `--recipes-dir` from `build-order.json`, validate `--recipes-dir` against optional `--plan <plan.json>` via `inflexa-catalog check-plan-dir` (allowing an absent or empty directory when `plan.json` lists zero targets for `--target-platform` and failing closed if any planned recipe is missing or extra), clean prior build outputs in `--output-dir` before exiting on zero recipes, verify `--noarch-channel` handoffs via `inflexa-catalog verify-manifest` against `--noarch-manifest <sha256>:<path>` (verifying the manifest SHA-256, every `noarch/*.conda` 1-to-1, and `noarch/repodata.json` BEFORE invoking `rattler-build`), probe the target channel via `inflexa-catalog probe-channel` (treating `noarch` 404 as cold while allowing missing `<platform>/repodata.json` when `noarch` is 200), download and verify repo-anchored R source tarballs (recursively traversing `Conditional` `if`/`then`/`else` sources such as `V8`) via `inflexa-catalog prepare-recipes` into branch-scoped content-addressed `--cache-dir/r-sources/` (storing ONLY verified downloaded archives — never extracted trees and never persistent `built-conda/` build outputs, `C295` — and never trusting any sidecar as an anchor), and schedule absent recipes on the host in topological waves with a fixed-size worker pool (`--parallel-builds`). Each recipe SHALL run in its own ephemeral digest-pinned `provisioner` container (`--user caller_uid:gid`, `--cap-drop ALL`, `--security-opt no-new-privileges`, zero R2 credentials, `--cache-dir` mounted `:ro`, already-built intra-DAG `.conda` files mounted `:ro`, a private per-recipe fresh `/out:rw` writable only by that recipe, ephemeral `RATTLER_CACHE_DIR=/tmp/rattler-cache`, and `PATH` retaining `/opt/build/bin` so `rattler-build` finds `/opt/build/bin/git` for git-source recipes), invoking `rattler-build build --no-config` with `--target-platform <linux-64|linux-aarch64>`, `--noarch-build-platform linux-64`, `--package-format conda`, `--channel-priority strict`, `--error-overlapping-files`. After each recipe container exits, the host SHALL verify that its private `/out` emitted the exact expected `(name, version, subdir)` `.conda` archive via `inflexa-pkg extract --archive` and `inflexa-catalog verify-built-conda`, reconcile `(subdir, name, version, filename)` against live target channel repodata (if already published with a different `sha256`, NEVER overwrite it: report a reproducibility finding to stderr and `reproducibility-findings.json`, fetch and SHA-256-verify the published artifact for downstream intra-DAG waves, and omit it from new-upload `manifest.sha256`, `C295`), and index the per-run intra-DAG channel exclusively via existing `scripts/index-channel.sh fs` (`rattler-index`). No `conda-forge` mirror and no hand-made `repodata.json` SHALL be created; build containers fetch `conda-forge` directly and `rattler-build` verifies against repodata. Channel priority SHALL place the per-run intra-DAG channel first, then the optional `--noarch-channel` handoff directory, then the target R2 channel, then the lock channel, then `conda-forge`. If `--recipes-dir` contains zero recipes, `build.sh` SHALL exit `0` and write an empty `manifest.sha256`. On `linux-aarch64`, `build.sh` SHALL fail if any `noarch/*.conda` archive is emitted. Every planned recipe SHALL complete (either newly built or reconciled to its already-published channel artifact) or `build.sh` SHALL fail (`CF15`). After the build, `build.sh` SHALL write a deterministic `LC_ALL=C`-sorted `manifest.sha256` via `inflexa-catalog write-manifest` naming every newly built `.conda` archive (`<sha256>  <subdir>/<filename>.conda`), a deterministic sorted `manifest-reconciled.sha256` naming every reconciled `status=published` `.conda` archive (`CF55`), and (on `linux-64`) a separate `manifest-noarch.sha256` naming the newly built `noarch` archives for verified handoff to `build-arm64`. `inflexa-catalog` SHALL refuse a built `.conda` archive that has a file or a link outside the permitted places: `lib/R/library/<own package>/`, a shared library in `lib/`, `include/`, a program in `bin/` whose name does not start with a dot, `share/<package>/`, and, for a package that is not an R package, a module file in `lib/python3.12/site-packages/`. In each other place, an installer, a shell, R, or Python can run a file at the user. It SHALL compare the normalized path, and SHALL refuse a file that `info/paths.json` does not name.

#### Scenario: Multi-layer arch-noarch-arch DAG builds noarch once and verifies handoff on arm64
- **WHEN** `build.sh` builds a fixture Bioconductor-shaped DAG `dag-base (compiled) -> dag-mid (noarch) -> dag-top (compiled)` with `--noarch-build-platform` ownership on the first builder and hands `noarch` to the second builder via `--noarch-channel` and `--noarch-manifest <sha256>:<path>`
- **THEN** the first builder emits `<arch>/dag-base-*.conda`, `noarch/dag-mid-*.conda`, and `<arch>/dag-top-*.conda` in topological order with `--parallel-builds`, the second builder verifies the `noarch` manifest and archive SHA-256s (failing closed if a `noarch` archive is tampered) and emits ONLY `<arch>/dag-base-*.conda` and `<arch>/dag-top-*.conda` with zero `noarch` archives, and both emit exact `manifest.sha256` files

#### Scenario: Rebuild differing from already-published .conda reports a reproducibility finding without overwrite
- **WHEN** a rebuild produces a `.conda` archive with a different `sha256` for a `(name, version, file name)` already present in live channel repodata
- **THEN** neither `build.sh` nor `publish.sh --channel` overwrites the published object, both report a reproducibility finding (`reproducibility-findings.json` + stderr) naming the archive and both digests, downstream waves consume the verified published artifact, and the published bytes on the channel remain unchanged

#### Scenario: Archive-only builder cache persists verified downloaded sources and empty recipe dir is a no-op
- **WHEN** `build.sh` runs a second time with the same `--cache-dir` and an empty `--recipes-dir`
- **THEN** it exits `0` immediately, writes an empty `manifest.sha256`, and preserves only verified downloaded archives under `--cache-dir` (zero extracted trees and zero `built-conda/`/`built-wheels/` directories)

#### Scenario: A built package that runs code at the user is refused
- **WHEN** the build script of a recipe writes `etc/conda/activate.d/demo.sh`, `./etc/conda/activate.d/demo.sh`, `bin/.demo-post-link.sh`, `share/bash-completion/completions/demo`, or `lib/python3.12/site-packages/sitecustomize.so`, or makes `etc/conda` a link
- **OR** a package `r-demo` has a file outside `lib/R/library/demo/`, or a built package is `noarch: python`
- **THEN** the build of this recipe fails, and the error names the package and the file

#### Scenario: An archive that is larger than it declares is refused
- **WHEN** a `.conda` archive has data after the end marker of its tar stream, a large extension record, a very large number of empty files, or very deep paths, and the limit of an unpacked archive is passed
- **THEN** `inflexa-pkg extract` fails before it reads more than the limit
- **AND** `inflexa-pkg materialize --custom-pkgs` applies the same limits to its first read of the archive
