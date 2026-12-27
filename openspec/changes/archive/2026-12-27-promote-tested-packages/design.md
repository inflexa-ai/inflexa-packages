# Design

## Two digests decide what goes out

A manifest has one line `<sha256>  <path>` for each file, sorted by the path. The digest of the manifest names the complete set. The person gives the digest of the packages and the digest of the sources. `channel-manifest.sh` makes the manifest of the packages from the public index, thus no artifact of the old run is necessary. A run that builds each package of the prefix computes the same two digests before its upload.

The digest of the packages is examined before the first download, and `publish.sh` compares each package with the manifest. The digest of the sources can be examined only after the download, because the index does not have them.

A later run into the prefix builds only the absent packages, thus its digests are not the ones of the complete prefix. The person then takes the digest of the packages from the index, and the digest of the sources from the error of `promote.sh`. The two show only a change after this moment. Thus README.md tells the person to make sure that no run published into the prefix after the one that the acceptance suite examined.

## The index is not trusted

A file name of the index becomes a path on the machine that later gets the credentials. A person can compute the digest from the same index, thus the digest does not protect this machine. `channel-manifest.sh` refuses each entry that is not the plain name of a `.conda` file in one of the three subdirs.

## `publish.sh` writes

`promote.sh` runs `publish.sh --publish-mode dry-run` on the files, with the index of the target. That run does each check of a publication and gives the effective manifest: the files that the target has after the publication. `publish.sh` keeps a published file that has other bytes, because a new build always has other bytes. For a promotion this is an error, because the tested file does not go out. Thus the effective manifest must be equal to the manifest of the test prefix. The check is before the step with the credentials.

The step with the credentials gives `publish.sh` no index. An index is a copy with an age, and `publish.sh` skips a package with other bytes that the index has. Without an index, each object goes to the store with `If-None-Match: *`. For an object that is there, `publish.sh` compares the stored bytes, also the ones of the sources, and stops when they differ.

Each promotion thus gets and compares the complete prefix. `publish.sh` wrote 9.0 GB in less than 5 minutes in the rehearsal. `promote.sh` got 5.4 GB in 5:08, with one source for each version. It now gets the source of each package, thus the 9.0 GB. This download, and a promotion whose objects are all there, are not measured. The limit of the job is 60 minutes.

## A test prefix is the only origin

The packages come from a test prefix and not from the artifacts of a run, because the artifacts are there for one day, and because the acceptance suite examined the files of the prefix.

After the first publication, a new test prefix is of no use: a run into it builds each package again, and the production channel has the names with other bytes. The next release goes into the same test prefix. `packages.yml` then builds only the packages that are absent there. Thus nobody deletes this prefix. README.md tells how to remove one package from it. `rattler-index` drops a deleted package at the next index (measured with 0.34.12). `dag-plan` reads the index and not the bucket. Thus the first run after the deletion does not build the package, and the second one does (measured).

## A person deletes only what no index names

The bucket owns the packages, and the two indexes of a subdir are copies. The public address adds a copy of each object: an index for about 60 seconds, a package or a source for hours. `rattler-index` writes `repodata.json.zst` before `repodata.json`, thus a run that stops between them leaves an old `repodata.json` beside a new `repodata.json.zst`, and clients read the new one. A deletion cannot be undone. Thus README.md permits it only when neither of the two names the package.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | The packages and the sources that the promotion writes are the files of the two digests, and no other. The only other objects are `README.txt` of the repository and the index | `promote.sh`: the two comparisons. `publish.sh`: each file against its manifest | `promote.rs`: each digest wrong, a changed package, an absent package, an absent source, two sources of one version | A1, 63-3, 142-K7, 142-K8, 142-K11 |
| P2 | A target whose `repodata.json` has a package with other bytes gets no write. When only `repodata.json.zst` has it, the target gets sources, `README.txt`, and some packages of the promotion, but no index. These packages are the tested files, and each one has its source | `promote.sh`: the effective manifest is equal to the manifest | `promote.rs`: `a_target_with_other_bytes_is_refused`, with production and with a prefix | A2, 142-K4 |
| P3 | Only the step of `publish.sh r2` has a credential. It gets only objects of the store, to compare them | `promote.yml`: only the step of `publish.sh` reads `secrets.*` | `promote.rs`: the workflow | |
| P4 | The promotion does not write beside another writer of the channel, and only from `main` | the environment `r2-publish`, the group `packages-r2-publish`, and the `if` of the job | `catalog_integration.rs`: the list of the writers | |
| P5 | Each package has its source before it is visible, also a package that the target has already | `publish.sh`: each source goes to the store first, and an object that is there has equal bytes | `test.sh`: the promotion into `ci-smoke/empty` | A3, 142-K13 |
| P6 | A new run of the same promotion continues after a stop. When the test prefix changed after the stop, it stops before its first write | `publish.sh`: an equal file is correct. The files come from the test prefix, not from an artifact | `promote.rs`: a target that has a part of the files, and a wrong digest | 63-4, 142-K9, 142-K17, 142-R2-5 |
| P7 | A person sees the result from outside: the public index is equal to the manifest, a package installs, and the acceptance suite passes on the target | the last two steps of the job, and `acceptance.yml` | `test.sh`: the promotion. `promote.rs`: the workflow | 63-2, 142-K6, 142-R2-3, 142-K16 |
| P8 | A file that a stopped run left in the target, without an index, keeps its bytes. With other bytes it stops the promotion before the index, and README.md gives the way out. An unknown one becomes visible with the index, and the job then fails, after the write | `publish.sh`, and the last step of the job | `test.sh`: `other-bytes.log`, `conflict-new.log`. `promote.rs`: the last step | A2, 63-1, 63-2, 142-K1, 142-K5, 142-R2-2, 142-R2-4 |
| P9 | No text of the index is a path outside the folders of `--out` | `channel-manifest.sh` | `promote.rs`: `an_index_with_an_entry_that_is_no_package_is_refused` | F1 |
| P10 | A download has a limit | `--max-filesize`: 64 MiB for an index, 1 GiB for a file | none, it is an option of `curl` | F2 |
| P11 | One value selects the target, thus the mode and the prefix cannot disagree | the outputs of the job `build` | `promote.rs`: the workflow | 142-K10 |
| P12 | The acceptance suite passed on the test prefix | the person, with step 3 of README.md. No code examines it | none | 142-K14 |
| P13 | A defective package of the test prefix does not go out | the person, with README.md | none | 142-K2, 142-T1, 142-R2-6 |
| P14 | Nobody deletes a package that `repodata.json` or `repodata.json.zst` names, except a defective one of a test prefix that production does not name | the person, with "Before you delete a package" in README.md | none, the two commands ran on the rehearsal channel | 142-K15, 142-R2-1 |

### Access

| Caller | Action | Owner | Answer |
| --- | --- | --- | --- |
| A person who can start a workflow on `main` | a promotion | the channel | the same right as a publication with `packages.yml` |
| A dispatch from another branch | a promotion | the channel | the job is skipped, and the environment permits only `main` |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The index of the test prefix at the public address | the URL | Cloudflare | its age | about 60 seconds (measured with `GET`, a `HEAD` always shows `DYNAMIC`). An old index has another digest, thus the promotion stops |
| `repodata.json` beside `repodata.json.zst` | the subdir | `rattler-index`, the second one first | the next complete index run | until this run. See P14 |
| The index of the target at the public address | the URL | Cloudflare | its age | about 60 seconds. The last step waits 90 seconds before it reads the index. An old one can hide a conflict from `promote.sh`. Then the store refuses the file, and `publish.sh` stops before the index |

### Concurrency

| Operations | Result |
| --- | --- |
| A promotion and a publication or an index run | One after the other (group `packages-r2-publish`) |
| Two equal promotions | The second one compares each object, and writes only the note and the index |

Questions for the user: none.
