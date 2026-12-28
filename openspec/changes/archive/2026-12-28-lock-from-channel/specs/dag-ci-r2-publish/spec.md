## ADDED Requirements

### Requirement: The catalog gate installs the lock and checks the links, the libraries, and the imports
`scripts/dag-ci/gate.sh catalog` SHALL obey C288, C293, C294, and C295: parse `pixi.lock` via `inflexa-catalog fetch-cache` (`rattler_lock`), accept verified built `.conda` artifacts from `build-*` so unpublished `planned_locked_archives` resolve without hitting live R2 (`CF16`), download and verify every locked conda archive and PyPI wheel on the host against `pixi.lock` SHA-256 into branch-scoped content-addressed `--cache-dir/{conda,pypi}/` (compressed downloaded archives only; zero extracted trees, `C295`), extract every verified conda archive and wheel per run into `<tmp_work>/pkg-cache/<env>/` solely through `inflexa-pkg extract` (zero `yaml`, `ctypes`, `tarfile`, `zipfile`, or symlink policy in `scripts/dag-ci/`; isolated per-env staging so cross-env wheel stems never collide), mount that `pkg-cache/` read-only into digest-pinned `ghcr.io/inflexa-ai/runtime` (hardened stage `PATH`, zero `chmod 0777`, literal `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, `--read-only`, zero `/gate-out:rw` mount, capturing every verdict's stdout and exit code on the host), and run:
1. `inflexa-pkg materialize --json` into empty `/opt/env` (`default`) and `/opt/tools` (`tools`) prefixes on separate writable mounts, asserting `mode == "symlink"` via `inflexa-catalog check-gate-json` strictly from the JSON document (never from human text).
2. The `#33` copied-share check on each materialized prefix, asserted strictly from the unsigned integer `copied_executable_bytes` and `prefix_bytes` fields (`u64`, rejecting booleans and `prefix_bytes == 0`) of the `materialize --json` output (never from human text): fail when `copied_executable_bytes * 10 > prefix_bytes` (strictly more than `10%`), where `copied_executable_bytes` counts only programs and scripts copied by the `#33` rule and excludes prefix-placeholder copies.
3. `scripts/dag-ci/check-links.py` on `/opt/env` and `/opt/tools` (with `/pkg-cache` mounted `:ro` at its contract path in the offline read-only `base-catalog` stage, `--user 1000:1000`) to enforce all prefix symlink containment (including multi-hop relative chains, dangling links, symlink loops, and special/setuid files) directly against the Linux kernel (`C293` Rule 4, `KF33`). If `check-links.py` fails, `gate.sh catalog` SHALL exit non-zero immediately before opening or executing any prefix files in subsequent phases (`KF48`).
4. `inflexa-pkg elf-audit --json --prefix /opt/env --prefix /opt/tools --pkg-cache /pkg-cache` in a `--user 1000:1000 --read-only` container invocation, which owns all ELF walking and header parsing on `goblin` and emits `prefixes[].elf_files` (`C301` Point 4, `KF48`).
5. `inflexa-pkg load-check --json --prefix /opt/env --prefix /opt/tools --pkg-cache /pkg-cache` in a separate read-only container invocation.
6. `ldd` (with `LD_LIBRARY_PATH` and `LD_PRELOAD` unset, byte-framed stdout captured on the host and parsed by `compare-ldd.py parse-stream`) inside the exact same pinned `runtime` image as `elf-audit` (`--user 1000:1000 --read-only`, with the prefix and `--pkg-cache` as the only extra roots) on every dynamic ELF shared library and executable listed in `elf-audit --json`'s `prefixes[].elf_files` (`compare-ldd.py targets` reads `elf-audit.json` and parses zero ELF headers, `C301` Point 4), compared against the `elf-audit --json` output by `scripts/dag-ci/compare-ldd.py` (resolving symlink aliases strictly within the same parent directory to preserve `$ORIGIN` scoping, treating `"not a dynamic executable"` on `PT_DYNAMIC` ELFs and glibc symbol-version failures (`version '...' not found`, regardless of exit status, `CF50`) as `ldd` errors that are never masked by non-fatal `rpath-hygiene` findings):
   - Every difference is reported.
   - `ldd` does not know that `python` loads a library of `lib/pythonX.Y/site-packages`, thus it does not use the `DT_RPATH` of `python`, and `elf-audit` does. When `ldd` reports `not found` for such a library, the loader SHALL trace `<prefix>/bin/pythonX.Y` with the library as its only preload (`LD_TRACE_LOADED_OBJECTS=1`, no code runs), and this output SHALL replace the output of `ldd`. `cannot be preloaded` SHALL be an `ldd` error.
   - A finding of `elf-audit` is an entry of `failures` or of `prefixes[].accepted`. A finding SHALL cover one library of one file: `ldd` reports `<library> => not found` for the same file. It SHALL NOT cover another `ldd` error of that file, or an error of another file that links it. A row for a corrupt library thus cannot pass this comparison, because `ldd` reports an error and not `not found`.
   - `elf-audit` does not list a file that it cannot read, thus `ldd` does not examine it. A finding, failed or accepted, on a file without a record of `ldd` SHALL be a divergence.
   - A SONAME refused by `elf-audit` under the glibc floor that `ldd` resolves in a system directory outside `--prefix` and `--pkg-cache` is reported as a `system-dir-floor` difference and does NOT fail the comparison step (`elf-audit` itself remains the gate).
   - An `unsafe DT_RPATH` / `DT_RUNPATH` finding from `elf-audit` on a library or executable whose `DT_NEEDED` entries all resolve in `ldd` is reported as an `rpath-hygiene` difference and does NOT fail the comparison step (`elf-audit` itself remains the gate).
   - A shared library whose `DT_NEEDED` fails standalone `ldd` with `not found` ONLY because it relies on the inherited `DT_RPATH` of a distinct executable (or loader) in the same prefix (confirmed by `ldd` on that loader resolving both the library/alias and the SONAME inside `--prefix` or `--pkg-cache`) is reported as `inherited-rpath` and SHALL NOT count as an `elf-audit` miss.
   - Any other difference (`elf-audit` passing a library or executable where `ldd` fails with an error, or where `ldd` reports `not found` with no finding of `elf-audit` for the same file and library and, for libraries, no distinct executable/loader in the same prefix resolving it via inherited `DT_RPATH`, or `elf-audit` reporting an unresolved SONAME that `ldd` resolves inside `--prefix` or `--pkg-cache` or omits from missing) SHALL fail the gate.

The real-catalog job SHALL be a required `needs:` gate before `publish`.

#### Scenario: Fixture catalog with conda packages and PyPI wheels passes all checks
- **WHEN** `gate.sh catalog` runs on a fixture `pixi.lock` containing conda packages, a pure PyPI wheel, and a native PyPI wheel in symlink mode with `#33` copied share `<= 10%`
- **THEN** `materialize` reports `mode == "symlink"` and `copied_executable_bytes * 10 <= prefix_bytes`, `elf-audit`, `compare-ldd.py`, and `load-check` all pass, `--cache-dir` holds only verified downloaded archives (zero extracted trees), and `gate.sh` exits `0`

#### Scenario: The gate refuses a source archive of PyPI
- **WHEN** the lock has a PyPI record that is not a wheel
- **THEN** `inflexa-catalog fetch-cache` fails before a download and names the URL

#### Scenario: Copied share over 10% fails while placeholder copies over 10% pass
- **WHEN** a symlink-mode prefix has `copied_executable_bytes > 10%` of `prefix_bytes`
- **THEN** the copied-share check fails and exits non-zero; AND when a prefix has placeholder copies `> 10%` of `prefix_bytes` while `copied_executable_bytes <= 10%` of `prefix_bytes`, the copied-share check passes

#### Scenario: A library of site-packages that only python resolves agrees with the audit
- **WHEN** a Python extension without a search path needs a library of `<prefix>/lib`, `elf-audit` passes it through the `DT_RPATH` of `python`, and `ldd` of the file alone reports `not found`
- **THEN** the comparison has no divergence for the file, and `load-check` imports the module

#### Scenario: ldd comparison classifies agreement, inherited-rpath, system-dir floor, rpath hygiene, and divergences
- **WHEN** `compare-ldd.py` compares `elf-audit --json` output against `ldd` output across: (a) matching clean libraries, (b) a broken library that `elf-audit` and `ldd` report, (c) library resolving a `DT_NEEDED` only through the inherited `DT_RPATH` of an executable in the same prefix (standalone `ldd` on the library says `not found`, while `ldd` on the executable resolves both the library and the SONAME inside `--prefix`), (d) non-floor system library (`libz.so.1`) refused by `elf-audit` and resolved by `ldd` in `/usr/lib`, (e) unsafe existing outside `DT_RPATH` refused by `elf-audit` with clean `ldd`, (f) `elf-audit` pass with `ldd` `not found` and no resolving executable, (g) `elf-audit` unresolved with `ldd` resolving inside `--prefix`, and (h) a file without a finding that links the broken library of (b)
- **THEN** cases (a)-(b) produce zero divergences, cases (c)-(e) are reported as non-failing differences (`inherited-rpath`, `system-dir-floor`, `rpath-hygiene`), and cases (f)-(h) fail `compare-ldd.py` with non-zero exit code naming the library and SONAME

### Requirement: The package gate installs the wheels of the lock that a built package needs
`gate.sh packages` SHALL install each wheel of `pixi.lock` that `run_constraints` of a built package names, and each package of the lock that these wheels need. It SHALL take a wheel and a package of `conda-forge` with the version of the lock, and a wheel from the index of its record when that is not PyPI. The lock SHALL NOT decide the version of a package of ours, because a build can replace it. The solver takes it with the channel order of the gate. `inflexa-catalog gate-requirements` SHALL give them. `inflexa-catalog fetch-cache` SHALL take a wheel whose URL writes the `+` of a local version as `%2B`.

#### Scenario: A Python package of the channel that needs wheels
- **WHEN** a built package has the constraint `scvi-tools >=1.3.0`, and the lock has scvi-tools and torch as wheels and numpy from `conda-forge`
- **THEN** the gate installs scvi-tools and torch, each from the index of its record, and numpy from `conda-forge`, each in the version of the lock
- **WHEN** scvi-tools also needs a package that the lock takes from our channel
- **THEN** the gate requires it with no version

#### Scenario: A row for a package that the run builds
- **WHEN** `check-exceptions.toml` has a row for a file of a package that the run builds
- **THEN** the package gate refuses the row and fails

#### Scenario: Only R packages
- **WHEN** no constraint of a built package names a wheel of the lock
- **THEN** the gate installs no wheel

#### Scenario: A wheel of a different index
- **WHEN** a built package has the constraint `torch >=1.9.0`, and the lock has `torch 2.15.0+cpu` from the CPU index of PyTorch
- **THEN** `gate-requirements` names that index and that version for `torch`

#### Scenario: A wheel with a local version
- **WHEN** `fetch-cache` reads a record with the file `torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl`
- **THEN** it takes the wheel by its sha256, and it refuses a file name with a different percent escape

## MODIFIED Requirements

### Requirement: A container that compiles permits a compiler stack of 64 MiB
GCC raises its own stack limit to 64 MiB, but not past the hard limit of the container. With a hard limit of 8 MiB, the compiler crashes on a large initializer. `scripts/dag-ci/build.sh` SHALL start its containers with a soft limit of 8 MiB and a hard limit of 64 MiB, and SHALL NOT depend on the default of the Docker daemon.

#### Scenario: Each container that compiles has the hard limit
- **WHEN** the fixture recipe `dag-base` reads the hard limit of the stack during its build
- **THEN** it reads 64 MiB, and with another value the build fails

## REMOVED Requirements

### Requirement: Real-catalog gate runs materialize, <= 10% copied-share check, link policy, elf-audit, ldd comparison, and load-check
**Reason**: The gate builds no source archive of PyPI any more, because `check-lock` refuses such a record.
**Migration**: `The catalog gate installs the lock and checks the links, the libraries, and the imports` has each other rule.

### Requirement: The package gate installs the wheels that a built package needs
**Reason**: The lock has no source archive of PyPI, and it takes no package that we build from PyPI. Thus the scenario of a source archive, and the one of a row for a wheel that a built package replaces, go away.
**Migration**: `The package gate installs the wheels of the lock that a built package needs` has each other rule.
