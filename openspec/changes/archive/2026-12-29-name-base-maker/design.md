# Design

## Context

- `build.sh` runs the released `inflexa-pkg` of `images/Dockerfile`. The `inflexa-pkg` that reads the base can be another release.
- `materialize` wrote other files in 0.4.0 (`lib/R/share/proj`) and in 0.5.0 (the empty folders of a package). No change after 0.5.0 gives other files.
- `manifest.json` has the prefix of each environment and the SHA-256 of `base.lock` already.

## Goals / Non-Goals

**Goals:** one comparison with `manifest.json` decides if `base-env/` is for this prefix, this `base.lock`, and these files.

**Non-Goals:**

- Damage of `base-env/` after the build. The comparison of `conda-meta/` with `base.lock` stays as it is.
- The times of files. The spec of a layer compares paths, bytes, modes, and link targets. Issue #169 changes the times, and its design decides if the constant moves.

## Decisions

### 1. The manifest names a version, and `inflexa-pkg` knows since when its files are the same

`FILES_SINCE` is the first release that writes the same files as this one. A base is correct when its maker is this version, or a release from `FILES_SINCE` up to this one.

- A number for the layout needs a command that prints it. `build.sh` can call a new command only after a release and new pins of the builder image. `inflexa-pkg --version` is in each release.
- To ask for the same version makes a new base image necessary for each release.
- An older `inflexa-pkg` cannot know the files of a newer one. Thus a base that is newer than its reader gives the complete environment. The runtime image and the base ship together, thus this is rare, and it is slow, not wrong.
- "This version" is a rule of its own for the time before a release: a change sets `FILES_SINCE` to the next version, and the binary of the branch still has the last one. It must read the base that it made. In this time the version is not a proof in the two directions: the binary of the branch takes a base of the last release, and the last release takes a base of the binary of the branch. `build.sh` runs only a released binary, thus no base image has this fault. A new version in the same commit is not possible, because a version change on `main` starts the release.
- A release is three numbers and has one spelling. The order of conda versions takes `0.5` as `0.5.0`, and no release has this name.

### 2. A test holds the digest of the files

The version cannot show that a change gives other files. Thus a test makes one prefix with the kinds of files that `materialize` writes, and compares its digest and `FILES_SINCE` with one literal. When the files change, the test fails and its message says to move the constant. The digest has the paths, the modes, the bytes, and the link targets. The path of the prefix, its length in the zero bytes after it in a binary file, and the digest and the size of a file with this path do not count, because they differ on each machine. Of a record of `conda-meta/`, only `paths_data` counts. The test does not cover a layer that has copies of files of `pkg-cache/` on another file system (`scenario_a_layer_has_copies_of_the_packages_of_pkg_cache` does), and a script whose first line is too long for the kernel.

### 3. Each writer of a base writes the fields itself

The key is `inflexa_pkg_version`, a string such as `0.5.0`. `build.sh` adds it to the manifest of the image. `unpack-base.sh` writes a manifest with only the fields that `materialize` reads. Both take the version from the binary that made the prefixes, in the same container.

### 4. The reason is in the JSON

The result of `materialize` gets `complete_because`, the name that the result of `install layer` has. It is null for a layer and for a run without `--base`.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | Only `manifest.json` says for which prefix, which `base.lock`, and by which `inflexa-pkg` a ready environment was made | `check_manifest` in `materialize/layer.rs` | `scenario_the_manifest_of_the_base_decides` | C2 |
| M2 | A field that is different, absent, or not readable gives the complete environment, never an error and never a layer | `OnReady::split` | the same test, one case for each field | C1, C2 |
| M3 | A base of a release that writes other files gives the complete environment, and so does a base that is newer than the reader | `writes_our_files` | its unit test at each limit | K1, K5, T1 |
| M4 | `FILES_SINCE` moves when the files change | `scenario_the_files_of_a_prefix_name_their_first_release` | itself, with a mutant of `materialize` | C3, K2, K3 |
| M5 | The message and the JSON give the reason, in one line | `materialize_prefix`, `install::layer` | `assert_complete` in `tests/materialize.rs` | |
| M6 | The manifest names the version of the binary that made the prefixes | `build.sh`, `unpack-base.sh` | `check.sh` against the builder image; `project-install/test.sh`: `same_environment` needs a layer | |
| M7 | A manifest without the key, or with another version, fails the check of the image | `check_manifest` in `check.sh` | the defect cases of `base-catalog/test.sh` | |
| M8 | The bytes of `base.lock` that match the manifest are the bytes that `materialize` parses, and their count has a limit | `OnReady::split` reads the file one time | by construction | T2 |
| M9 | A dropped connection does not stop the build of the image | `curl --retry-all-errors` in `build.sh` | the server that drops each connection in `base-catalog/test.sh` | K8, K9 |

Copies of state: `manifest.json` is a copy of facts of the build. The build writes it one time after the prefixes, and the image is read-only. Nothing makes it old.

Concurrency: many runs of `materialize` read one base at the same time, and none writes to it.

Questions for the user: none. Linus decided for the version and against the number.
