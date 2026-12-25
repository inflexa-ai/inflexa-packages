# Design

## Context

- `publish.sh` has two phases: check all, then write. `rattler-build publish` uploads the packages and then indexes the channel by itself.
- The live channel has zero packages (2026-12-25), thus no published package needs a repair.
- The catalog has 747 recipes. 720 have one CRAN or Bioconductor archive with a `sha256`, and 27 have one pinned revision of a git repository. No recipe has a second source, and no source has another extension than `.tar.gz`.
- `build.sh` and `common.sh` are in the key of the kept outputs. A change of them builds all packages again (about 3 hours).
- A public R2 bucket gives no list of its objects.

## Goals / Non-Goals

**Goals:** a person finds the source of a package from its URL alone. No package is visible without its source, also after a crash.

**Non-Goals:** the images (`image-sources`), the clearance of an unclear license (#71), the SquashFS catalog, a source archive for a package that a user builds.

## Decisions

### 1. The source is next to the binary

The key of the source is the key of the package with `.source.tar.gz` in place of `.conda`. One rule, no index file that can become wrong. A compiled package has two copies of its source. This costs 0.53 GB, or 0.01 USD a month.

Alternative: one store by sha256. It keeps one copy, but a person must open the package to find the key.

`rattler-index` 0.34.12 ignores the source and the note (probe with a local channel, and `test.sh` shows it for S3).

### 2. A hosted job gets the sources beside the build

The build string of a package is known only after the build, thus `fetch-sources` writes `<name>-<version>.source.tar.gz`, and phase 1 of `publish.sh` connects a source to each package by its name and version. The job `sources` needs only the plan. It starts with the builds, and no build waits for it. A run that adds one package gets one source.

Alternative: the builders keep the sources that they used. The builders run code of others, and the tools of the host are not pinned. The `sha256` and the revision already make the content equal.

### 3. Our own writer makes the archive of a revision

The bytes of `git archive` can change with the version of `git`, and `git archive` obeys `export-ignore` of the repository, thus a file can be absent. `fetch-sources` reads the tree (`git ls-tree`) and the files (`git cat-file --batch`), and writes them with the `tar` crate and the `zlib-rs` backend of `flate2`. `Cargo.lock` pins them. Each entry has the time 0, the owner 0, and the mode of the tree. No attribute applies, because no checkout occurs. The first folder is `<package>-<revision>/`.

The bytes of `zlib-rs` change with the size of the parts that it gets, and a pipe gives parts of any size: a second run of the 27 real sources gave other bytes for 9 of them. Thus the tar goes to a temporary file, and the compression reads it in parts of 64 KiB.

`git` gets the revision by its hash, thus a moved branch or tag has no effect, and git makes sure that the content has this hash. A submodule is not in the repository, thus it stops the command. A link target of more than 100 bytes also stops it: the header of a tar entry has no space for it, and no source has one.

A recipe can name `https` URLs only. Without this rule, a recipe could publish a file of the runner, or start a command through the `ext::` protocol of `git`. The tests give `fetch_sources` more schemes and a small limit through `FetchSourcesOpts`. The command line has no flag for them.

### 4. A second run accepts equal bytes only

Each source has `If-None-Match: *`. A run that stops between the sources and the packages leaves sources with no package. The next run gets HTTP 412, reads the stored object, and compares the sha256. Other bytes can occur only between two different commits of this repository: a person changed the revision of a package and kept its version, or a new version of the `tar` or `zlib-rs` crate writes a git source in a different way. Then the run stops, and `README.md` tells what the person does.

`curl` also sends a request again after a lost connection or a transient HTTP status. Version 8.5.0 of `ubuntu-24.04` truncates the output before a second request, and this fails for `/dev/null`. Thus each answer goes to a file. If the store has the object already, the second request gets HTTP 412, and the comparison accepts it.

`curl` signs and sends the request, because the publish tools have no command for an object that is not a package. `ubuntu-24.04` has `curl`. The sha256 is in the signature, thus R2 refuses other bytes.

### 5. A dry run does phase 1

The bucket gets no write in a dry run, thus phase 1 with the real packages and the real sources is the proof. It prints each key. It needs no credentials and no upload tool. The job runs the script of the job `publish`, thus the dry run also examines the arguments of the publication. A run with a failed recipe also gets this proof for the packages that it built. The exception is a failed package that `pixi.lock` names: phase 1 refuses this run, as it refuses the publication.

## Measurements (2026-12-25)

| Part | Bytes |
| --- | --- |
| 720 archives | 3.25 GB |
| 27 git sources | 0.63 GB |
| Each source one time | 3.88 GB |
| Next to each binary (368 compiled packages have two) | 4.41 GB, 1115 objects |

At the prices of the cost guard, 4.41 GB cost 0.08 USD a month, and the upload costs less than 0.01 USD. If each month published the full catalog again, one year would add 53 GB, about 1 USD a month. `r2-cost-guard.yml` needs no change.

The job `publish` holds the packages and 3.88 GB of sources. After a crash, it also holds the stored copy of 8 sources at most (the largest source has 731 MB). The two publication jobs print the free disk space, and the common dry run gives the number.

`fetch-sources` took 1:38 for the full plan and 0.6 s for one package (`r-abind`), on a Mac with 8 downloads at a time.

The license table changes 11 recipes. With the packages that need them, 121 of 747 build again.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| S1 | Each uploaded package has the source of its name and version, and each source has the bytes of the manifest | `sources.rs:466` (`pair_sources`), called in phase 1 of `publish.sh` | `each_archive_gets_the_source_of_its_package`; `test.sh`: Phase 1 negative 7 | 63-2, K9 |
| S2 | The archive of CRAN or Bioconductor is the one of the lock, byte for byte | `sources.rs:192`, on `fetch_verified_archive` | `an_archive_has_the_sha256_of_the_recipe`, `an_archive_with_other_bytes_stops_the_command`, `packages_with_equal_archives_each_get_the_archive` | T3 |
| S3 | A git source is the archive of the pinned revision, and a second run gives the same bytes with each version of git | `sources.rs:265` (`write_commit_archive`) and `sources.rs:437` (`compress`) | `a_commit_gives_the_same_bytes_after_the_branch_moved`, `the_bytes_of_an_archive_do_not_depend_on_git_or_on_the_time` | K7 |
| S4 | A git archive has each file of the revision, with its path and its link target byte for byte | `sources.rs:265` reads the tree, and `sources.rs:343` refuses a submodule | `an_archive_of_a_commit_has_each_file_with_its_bytes_and_mode`, `a_source_that_cannot_be_complete_stops_the_command` | 63-4, K4 |
| S5 | Each source is up before the first package | `publish.sh:354`, before `rattler-build publish` | `test.sh`: the order of the `PUT` requests, a refused source and a refused note (HTTP 403), a run that stops before the packages | K9 |
| S6 | Nothing overwrites a source. The same bytes are not an error, other bytes are | `publish.sh:29` (`_upload-source`) | `test.sh`: `after-crash.log`, `other-bytes.log`, and `no-comparison.log` | 63-3, K9 |
| S7 | A recipe with no source, with more than one source, with a conditional source, or with a source that is not `.tar.gz` stops the run | `sources.rs:83` (`read_recipe_source`) | `a_source_that_cannot_be_complete_stops_the_command`, `two_sources_for_one_package_stop_the_command` | T4 |
| S8 | A dry run shows the source next to each built archive, and no build waits for the sources | `packages.yml`: the jobs `sources` and `publish-dry-run`; `publish.sh:283` | `a_dry_run_runs_the_script_of_the_publication_without_a_secret`; `test.sh`: `publish-dry-run.log`; the common dry run | K6, K8 |
| S9 | The note is at the channel root | `publish.sh:357`, from `channel-readme.txt` | `test.sh`: an anonymous `GET` of `README.txt` | |
| L1 | Each package with the LGPL-3 text also has the GPL-3 text | `builder.rs` (`R_LICENSE_FORMS`) | `an_lgplv3_package_has_the_text_of_the_gplv3`, on the full table | |
| L2 | The recipe stays in each package | `verify_built_conda` (`cache_prep.rs`), and a test on the scripts and the workflows | `dag_ci.rs`; `no_build_leaves_the_recipe_out_of_a_package` | |
| S10 | A run without new packages passes | `packages.yml` makes the folder of the sources, `publish.sh:273` | `a_dry_run_runs_the_script_of_the_publication_without_a_secret`; `test.sh`: KF19 with no sources | 63-1, K1 |
| S11 | A stalled transfer stops | `sources.rs:283` (`GIT_LOW_SPEED`), `build_http_client` for an archive, `publish.sh` (`speed-time`) for an upload | `the_bytes_of_an_archive_do_not_depend_on_git_or_on_the_time` reads the arguments of `git`. A probe with a stalled server stopped after 61 s | K2 |
| S12 | The URL of a source is `https`, also after a redirect, `git` uses no other protocol, and the environment does not change `git` | `sources.rs:136` (scheme), `sources.rs:179` (redirect), `sources.rs:282` (`GIT_ALLOW_PROTOCOL`), `sources.rs:237` (`GIT_*`) | `the_url_of_a_source_is_https`, `a_redirect_goes_to_a_permitted_scheme_only`, `the_bytes_of_an_archive_do_not_depend_on_git_or_on_the_time` | T1, T2, T5 |
| S13 | A lost connection or a transient HTTP status does not stop an upload | `publish.sh:346` (`retry-all-errors`) and `publish.sh:23` (the file of the answer) | `test.sh`: `note-403.log`, with the curl of the hosted runner. One source loses its answer, and one gets HTTP 503 | K5, K11 |
| S14 | The files of a commit and one record of its list have a limit, as an archive has | `sources.rs:370` and `sources.rs:317` | `the_files_of_a_commit_have_a_limit`, `a_source_that_cannot_be_complete_stops_the_command` | T6, 63-8 |

### External inputs

Each input that comes from outside the run, with its limits.

| Input | Who it can be | Size | Time | After a short fault |
| --- | --- | --- | --- | --- |
| Recipe | the generator of this repository. One parser reads the header, `parse_recipe_header` (K13) | `MAX_RECIPE_BYTES` | local | none |
| Archive of CRAN or Bioconductor | `https`, also after a redirect (S12). The sha256 of the lock gives the bytes | 1 GiB | 900 s | the next URL of the recipe. Then the job stops before any write, and a person runs it again |
| Git commit | `https` (S12). The hash of the commit gives the bytes | 1 GiB of files, and 8 KiB for one record of the list (S14). `git` has no limit for the pack that it gets before | below 1000 bytes a second for 60 s (S11) | the job stops before any write, and a person runs it again |
| Object store, `PUT` | the endpoint of the account. The signature holds the sha256 | the file | below 1000 bytes a second for 60 s | 3 more requests (S13) |
| Object store, `GET` for the comparison | the same | the stored source | the same | 3 more requests |

On 2026-12-25, none of the 1066 archive URLs of the 747 recipes gave a redirect, and each recipe had one URL with HTTP 200. The largest commit has 0.42 GB.

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| Anyone | GET a source or the note | yes, with no account |
| Job `sources` (hosted, no secret) | read the plan, get from CRAN, Bioconductor, GitHub, git.bioconductor.org | yes, and it runs no code of a package |
| Job of the dry run (hosted, no environment) | phase 1 of `publish.sh` | yes, with no credential |
| Job `publish` (`r2-publish`, `main` only) | PUT a source and the note | yes, after phase 1 |
| Self-hosted builders | make or upload a source | no |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| Source in the channel | subdir and stem of the package | `publish.sh` | never | none |
| Artifact of the job `sources` | the run, with the sha256 of the manifest as a job output | job `sources` | 1 day | none, phase 1 checks each sha256 |
| `README.txt` | channel root | `publish.sh` | each publication | until the next publication |

### Concurrency

| Pair | Result |
| --- | --- |
| Two `publish` jobs | the group `packages-r2-publish`: one after the other |
| `publish` and the index job of `channel-index.yml` | the index job can show a package early. Its source is up already (S5) |
| Crash after some sources | sources with no package, which no client sees. The next run accepts the same bytes (S6) |
| Crash between the packages and the index | a person runs the index job, as before. The sources are there |
| Crash, then a new revision with the same version and build number | the run stops and names the object (S6) |

### Questions for the user

None. The answers of 2026-12-25 are in the decisions above.
