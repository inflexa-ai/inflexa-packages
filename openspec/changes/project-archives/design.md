# Design

## Context

This is the first of three changes for #83. The next one adds `inflexa-pkg install`, which calls the code of this change.

Facts that shape the design:

- `materialize` installs each archive of `--custom-pkgs`, also one that the lock does not have. Its contract is one directory for one environment.
- `base.lock` is a copy of `pixi.lock`. It also has the environment `build`, whose packages are not in `pkg-cache/` of the base image.
- `solve` never selects a PyPI source archive that the base does not have.
- `OpenArchive` already unpacks `.tar.bz2`. The scan of `--custom-pkgs`, the read of its `info/` files, and the name in its `conda-meta` record know `.conda` only.
- `materialize` takes a package of `pkg-cache/` before an archive of `--custom-pkgs` with the same name, version, and build. An unpacked package has no digest of its archive, thus a lock that names other bytes gets the bytes of the base, with no message.
- `fetch_verified_archive` of `inflexa-catalog` downloads an archive, bounds its size, and compares its sha256. `inflexa-catalog` depends on `inflexa-pkg`.

## Goals / Non-Goals

**Goals:** a lock is enough to get the archives of a project, and one function verifies a download.

**Non-Goals:** a retry of a failed download, a login for a private index, a PyPI package with a source archive only, a change of what `materialize` installs.

## Decisions

### 1. `fetch` works on one environment, as `materialize`

`fetch --lock <lock> --base-lock <lock> --env <name> --platform <subdir> --out <dir>`. The directory is the `--custom-pkgs` of `materialize` for the same lock and the same environment. One directory for all environments puts a tool of `tools` into `/opt/env`, and stops `default` when a named environment has another version of a package. The alternative, `materialize` ignores each archive that the lock does not have, changes a tested contract and hides a wrong archive.

### 2. The sha256 decides what the base has

An archive is in the base when its sha256 is in `default` or `tools` of `--base-lock`. The URL does not decide, because the same archive has another URL on a mirror. The environment `build` does not count.

`materialize` must then use what `fetch` wrote. Thus an archive of `--custom-pkgs` that has the name of a locked package comes before `pkg-cache/`, and its digest must be the one of the lock.

### 3. `--out` is all or nothing

`fetch` writes into a temporary directory beside `--out` and renames it at the end. `--out` must be absent or empty. Thus the directory holds exactly the archives of the environment, and a failure leaves nothing that `materialize` could install.

### 4. The download code moves to `inflexa-pkg`

`inflexa-pkg::fetch::copy_verified` reads a URL or a local file as a stream, stops at 1 GiB, and gives a temporary file only when the sha256 is correct. `fetch_verified_archive` keeps its store, its list of URLs, and its client, and calls this function for each try.

### 5. A hint beside `suggestion`

`suggestion` is a closed list of words for a program. The way out needs a name and a section, thus it is a sentence in a new field, and `suggestion` does not change. One conflict has one hint. The first of these that is true gives it:

1. A conda request has no record in the channels of `default`, but the channels of `tools` have a record that it permits, and the package is not an R package.
2. A PyPI request names a package that conda gives in another version.
3. The chain has two or more requests of the project, and one of them solves alone. An exact pin comes first, then the order of the chain.

A failed query for a hint gives no hint, and does not replace the conflict. The third case costs one solve for each request that does not solve alone.

## Responsibility map

`pkg` is `crates/inflexa-pkg`, `cat` is `crates/inflexa-catalog`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| I10 | The sha256 of the lock decides each archive. Other bytes leave no file | missing | missing | |
| I11 | `fetch` gets each archive that the environment has and that `default` and `tools` of the base do not have, and nothing else. A PyPI source archive is refused by name before a download | missing | missing | |
| I27 | `materialize` takes a locked package from `--custom-pkgs` before `pkg-cache/`, and refuses an archive that has another digest than the lock | `pkg/src/materialize/mod.rs` `resolve_conda_packages`, `pkg/src/materialize/pypi.rs` `resolve_single_locked_pypi` | `scenario_an_archive_of_the_lock_comes_before_a_cached_package_with_other_bytes`, `a_lock_entry_selects_one_wheel` | C1 |
| I12 | `custom-pkgs/` can hold `.tar.bz2`. The same package in the two formats is an error | missing | missing | |
| I22 | A conda request that only the channels of `tools` have: the hint names `[tools.dependencies]` | missing | missing | |
| I23 | A PyPI request against a conda package of another version: the hint names the conda section | missing | missing | |
| I24 | A request that solves alone: the hint names a named environment. A request that does not solve alone gets no hint | missing | missing | |
| I25 | A failure of `fetch` leaves `--out` as it was | missing | missing | |
| I26 | The name of a file in `--out` cannot leave the directory, and two archives cannot share it | missing | missing | |

### Access

`fetch` reads the two locks and writes `--out` only. It sends no credential: a lock has no user information in its URLs, and the client reads no `.netrc`.

### Copies

None. `--out` holds the archives, and their sha256 is in the lock.

### Concurrency

| Pair | Result |
| --- | --- |
| Two `fetch` into one `--out` | One rename wins. The other one fails, because `--out` is not empty, and removes its temporary directory. When the two have no archive, both succeed with the same empty directory |
| `fetch` and `materialize` with the same directory | `materialize` sees no directory, an empty one, or a complete one |

## Risks / Trade-offs

- A transient failure of one download fails the run → the user runs it again, and downloads all archives again. A retry is a later decision, with a measurement.
- An archive of more than 1 GiB is refused → the limit is the one of the catalog, and the message names it.
