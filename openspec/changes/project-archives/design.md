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

`suggestion` is a closed list of words for a program. The way out needs a name and a section, thus it is a sentence in a new field, and `suggestion` does not change.

**A hint is never false, because `solve` ran it.** The chain and the reason help a person, and they carry no such promise. Each hint names a request and a section, and comes only from a complete solve with that request in that section, for each platform of the project (`solve/hint.rs`). A trial has the same input as the real run: the new request goes into the map of its section, and the parser of `project.toml` makes the list. The order of the list matters, because the solver gives the first request its newest version when two newest versions exclude each other. A trial that fails for any reason gives no hint, and the conflict stays. One conflict has one hint:

1. The chain of a conda conflict has one request: `tools` solves with it. A package that itself depends on Python gets no hint, because Python of `/opt/env` does not see a library of `/opt/tools`. Repodata does not tell a library from a command in Python, thus such a command gets no hint. A command that uses Python through another package gets it.
2. The chain of a PyPI conflict has one request, and the base has the package from conda: the environment solves with the request in its conda section, and conda still gives that Python package.
3. The chain has two or more requests: an environment that has only one of them solves. An exact pin comes first, then the order of the chain, and at most four requests are tried, because each trial is a complete solve. `tools` gets no such hint, because a named environment has the channels of `default`.

The hint is about the request that it names. The other requests of the project can still conflict.

The two questions "which requests conflict in this project" and "does this request solve in its own environment" need different records, because strict channel priority makes the visible records depend on the requests. Two reviews found false hints that came from the answer to the first question.

The gateway gives only the records of a requested package that its request permits. Thus a conda solve of one request alone failed on a version that another request excludes (`pandas ==1.5.3` with `numpy >=2.5`). The explanation of a conda conflict now queries each version of the requested packages, one time and on a conflict only. The requests of the project select the channel of each requested package one time: the first channel that has a permitted version. Each solve of the explanation sees the same records, thus the chain is minimal, and the reason can name a version that a request excludes.

If that query fails, the conflict stays with exit 3. The chain then has each request of the project, and the reason says that it is not minimal.

The solves that make a lock do not use this selection.

## Responsibility map

`pkg` is `crates/inflexa-pkg`, `cat` is `crates/inflexa-catalog`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| I10 | The sha256 of the lock decides each archive. Other bytes leave no file | `pkg/src/fetch.rs` `copy_verified` | `scenario_a_failed_download_leaves_no_file` | |
| I11 | `fetch` gets each archive that the environment has and that `default` and `tools` of the base do not have, and nothing else. A PyPI source archive is refused by name before a download | `pkg/src/fetch.rs` `archives_to_fetch` | `scenario_only_the_new_archives_are_downloaded`, `scenario_another_environment_does_not_add_its_archives`, `scenario_a_lock_entry_that_cannot_be_an_archive_of_the_directory_is_refused`, `scenario_materialize_takes_the_directory_that_fetch_writes` | |
| I27 | `materialize` takes a locked package from `--custom-pkgs` before `pkg-cache/`, and refuses an archive that has another digest than the lock. Limit: without that archive, `materialize` takes the package of `pkg-cache/`, which has no digest of its archive, and cannot see another digest in the lock | `pkg/src/materialize/mod.rs` `resolve_conda_packages`, `pkg/src/materialize/pypi.rs` `resolve_single_locked_pypi` | `scenario_an_archive_of_the_lock_comes_before_a_cached_package_with_other_bytes`, `a_lock_entry_selects_one_wheel` | C1 of the audit, K7 |
| I12 | `custom-pkgs/` can hold `.tar.bz2`. The same package in the two formats is an error | `pkg/src/materialize/conda.rs` `index_custom_conda_archives`, `pkg/src/archive.rs` `read_info_part` | `scenario_custom_tar_bz2_archive_unpacks_and_two_formats_of_a_package_are_refused` | |
| I22 | The hint `[tools.dependencies]` comes only from a solve of `tools` with the request. No hint for a package that depends on Python | `pkg/src/solve/hint.rs` `tools_hint` | `scenario_a_conflict_names_the_way_out`, which obeys each hint in a second solve | K2, K11, R6 |
| I23 | The hint of the conda section comes only from a solve of the environment with the request there, when conda still gives the Python package. The section is valid TOML | `pkg/src/solve/hint.rs` `conda_section_hint`, `pkg/src/solve/result.rs` `section` | `scenario_a_conflict_names_the_way_out`, which obeys each hint in a second solve | K4, C3, C21, C22, R5 |
| I24 | The hint of a named environment comes only from a solve of an environment with that one request. An exact pin comes first. No hint for `tools` | `pkg/src/solve/hint.rs` `hint` | `scenario_a_conflict_names_the_way_out`, which obeys each hint in a second solve | K3, R2, R7, C20 |
| I28 | Each solve of the explanation of a conda conflict sees the same records: for each requested package, each version of the first channel that has a permitted version. Thus the chain is minimal over these records | `pkg/src/solve/conda.rs` `with_each_version` | `scenario_a_conflict_names_the_way_out` | K1, R3, C20 |
| I32 | The trial of a hint has the same input as the real run, also the order of the requests | `pkg/src/solve/hint.rs` `with_request` | `scenario_a_conflict_names_the_way_out` | R10 |
| I30 | When the query for the other versions succeeds, the reason of a conda conflict between requests names each of them, and does not say that a version has no candidates when the channel has it | `pkg/src/solve/conda.rs` `with_each_version` | `scenario_a_conflict_names_the_way_out` | R1 |
| I29 | A failure of the query for the explanation keeps the conflict and exit 3. The chain then has each request of the project, and the reason says that it is not minimal | `pkg/src/solve/conda.rs` `conflict` | `scenario_a_failed_query_of_the_explanation_keeps_the_conflict` | K5, R4 |
| I31 | The solves that make a lock do not use the selection of the explanation: no lock of a project without a conflict changes | `pkg/src/solve/conda.rs` `CondaRoot::selected` is empty | The locks of `main` and of this change are equal, see the pull request | |
| I25 | A failure of `fetch` leaves `--out` as it was | `pkg/src/fetch.rs` `fetch_archives` | `scenario_a_failed_download_leaves_no_file`, `scenario_a_directory_with_files_is_refused` | |
| I26 | The name of a file in `--out` cannot leave the directory, and two archives cannot share it | `pkg/src/fetch.rs` `archive_file_name`, `archives_to_fetch` | `scenario_a_lock_entry_that_cannot_be_an_archive_of_the_directory_is_refused` | |

### Access

`fetch` reads the two locks and writes `--out` only. The lock is trusted input: `solve` of the same user wrote it, and its URLs come from the channels of the configuration. `fetch` sends a GET to each URL and obeys a redirect, and the sha256 decides only what it writes. It sends no credential: a lock has no user information in its URLs, and the client reads no `.netrc`.

### Copies

None. `--out` holds the archives, and their sha256 is in the lock.

### Concurrency

| Pair | Result |
| --- | --- |
| Two `fetch` into one `--out` | One rename wins. The other one fails, because `--out` is not empty, and removes its temporary directory. When one of them has no archive, both can succeed, because a rename replaces an empty directory: then `--out` has the result of the last one. A caller gives each run its own directory |
| `fetch` and `materialize` with the same directory | Each scan of `materialize` sees no directory, an empty one, or a complete one. The scan of the conda archives and the scan of the wheels can see different states, thus a caller runs the two commands one after the other |

## Risks / Trade-offs

- A transient failure of one download fails the run → the user runs it again, and downloads all archives again. A retry is a later decision, with a measurement.
- An archive of more than 1 GiB is refused → the limit is the one of the catalog, and the message names it.
