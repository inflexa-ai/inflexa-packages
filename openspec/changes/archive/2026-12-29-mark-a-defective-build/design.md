# Design

## The channel owns the marks, and a row only adds one

`corrections.toml` loses a row when the package gets a new version. If the marks came only from the rows, the next publication would delete the mark, and an old project would keep the defect with no message. Thus the marks of a publication are the `removed` of the index in the store, and the ones that the rows add. A mark does not go away. This is the rule of each other object of the channel. The way out of a false mark is one more correction.

A row with `defective = true` marks each archive of its package and version that has a lower build number, when the channel has the number of the row or a higher one for each platform of the archive. A correction can change a package from `noarch` to compiled, and back. The condition is necessary: `promote.yml` and `channel-index.yml` run with the `corrections.toml` of `main`, which can have a row whose correction is not in the production channel. Without it, a project has no build to go to.

`publish.sh` knows the files of the channel from `repodata.json` in the store, not from the public address, because Cloudflare can give an old one. It reads this index after the index run of the publication, thus the index has the correction. The jobs that write the channel run one at a time.

## The order

1. the sources and the packages
2. the index, with the marks that it has already
3. `<stem>.defective.txt` for each new mark
4. `noarch/patches/inflexa.conda`, the patch with the complete list
5. the index again, with the new marks

Steps 3 to 5 run only for a new mark. A client that sees a mark thus always finds the correction and the reason. After a stop between two steps, the same publication continues, because the index does not have the marks yet.

`index-channel.sh` is the one place that gives `--repodata-patch`. It looks for the patch in the channel, because an index run without the patch deletes each mark (measured, `rattler-index` 0.34.12). When the index of the channel has a mark and the patch is absent, the run stops before it writes. `mark-defects` with no row makes the lost patch again from the index.

## A row that goes away before the promotion

A new version of the package deletes the row. If this occurs before the promotion, production gets the correction without the mark. The last step of `promote.yml` then stops, because the test prefix has the mark and production does not. `README.md` tells to promote first, and gives the way out.

## A correction that leaves the test prefix

A person can remove a correction from a test prefix before its promotion. The mark of the older build stays, because the index owns it. The same correction must then go into the prefix again, else the prefix has no usable build of this version, and the last step of each later promotion stops. `README.md` gives the steps.

## The patch is a copy

`index-channel.sh` gives the patch of the channel to `rattler-index` without a comparison with the index. `publish.sh` writes the patch from the index in the store, thus it is complete. The only other writer is the person who makes a lost patch again from the public index, and `README.md` tells to wait until this index is current. A run that stopped between `repodata.json.zst` and `repodata.json` can leave a new mark in only one of them. The same publication gives the mark again from its row, also when the patch is lost.

## Measured limits

- `rattler-index` 0.34.12 writes the file into `removed` and leaves its record in `packages.conda`. rattler clients hide it, and conda and mamba do not. conda/rattler#3327 corrects this, in 0.34.14. conda-forge does not have that version. `channel-manifest.sh` takes the files of `removed` out, and `dag-plan` accepts a locked file of `removed`, thus the two versions give the same result.
- 0.34.12 marked a compiled package of `linux-64` with the patch in `noarch/patches/` (a local channel, one package with two builds).
- The first index run with a patch for a subdir reads each archive of the subdir again, 4.6 GB for the three subdirs of production. The patch names only a subdir with a mark, thus the other ones keep their index.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | Only a build with a public correction of the same version, for each of its platforms, gets a mark | `defects.rs` `write_marks` | `a_row_marks_each_older_build_where_the_channel_has_the_correction` | K1, K2 |
| M2 | A mark does not go away: not with its row, not in a run of `channel-index.yml`, not in a publication without packages | `write_marks` (`removed` of the store), `index-channel.sh` `use_patch` | the same test, and `scripts/dag-ci/test.sh` (a publication without the row) | A-W3, R1, K4, A-W4 |
| M10 | An index run without the patch stops when the index has a mark, thus no run loses a mark in silence (condition of the contract) | `index-channel.sh` `use_patch` | `scenario_current_repository_files_use_packages_inflexa_dev_and_keep_preconditions`, and `test.sh` (a deleted patch, zero writes) | R4, K8, K19 |
| M3 | A marked archive stays, with the same bytes. An old lock installs it | `publish.sh` deletes no object | `test.sh` (the stored bytes, and an install from the old lock) | |
| M4 | The reason is in the channel before the index that has the mark | the order of `publish.sh` | `test.sh` (the order of the `PUT` requests) | K9 |
| M5 | A solve from the channel does not take a marked build, also when the correction conflicts | the reader of `removed` in rattler | `test.sh` (a solve that permits only the marked build fails) | K10 |
| M6 | A promotion takes no marked build, and production gets the mark from the same row | `channel-manifest.sh`, and `--corrections` of `promote.yml` | `test.sh` (`is_marked`), and the case `missing corrections rejected` | R5, A-W5, K18 |
| M7 | A `pixi.lock` that names a marked build does not stop `dag-plan` | `dag_plan.rs` `verify_lockfile_channel_records` | `a_correction_does_not_build_the_absent_build_of_the_lock` | |
| M8 | The reason has one line and 500 characters at most, without a control or format character | `corrections.rs` `Corrections::read` | `each_row_fits_the_catalog` | R6, A-W6, K11 |
| M11 | A mark in a test prefix has its correction before the next promotion | the steps in `README.md`, and the last step of `promote.yml` stops | none, a person does it | K1 |
| M9 | A project with a marked build takes the correction at its next install, and the report gives the reason | lane solver, a different change | none | |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `noarch/patches/inflexa.conda` | the channel | `publish.sh`, from `removed` in the store and the rows | a publication with a new mark | none, only the index run reads it |
| `removed` in the public index | the subdir | `index-channel.sh` | the cache of Cloudflare | about 60 seconds |
| `<stem>.defective.txt` | the archive | `publish.sh` | none after the mark. Before it, a new publication with another `reason` writes it again | none |
| `<subdir>/repodata_from_packages.json` | a subdir with a mark | `rattler-index`, the index before the patch, with the marked builds as usual records | each index run | none. Only `rattler-index` reads it, and pixi, rattler, conda, and mamba do not ask for it |

### Concurrency

| Operations | Result |
| --- | --- |
| Two publications, or a publication and `channel-index.yml` | One after the other (group `packages-r2-publish`) |
| A solve during a publication | The old index, thus the old build. The next install takes the correction |

Questions for the user: none.
