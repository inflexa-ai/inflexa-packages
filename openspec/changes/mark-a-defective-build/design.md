# Design

## The channel owns the marks, and a row only adds one

`corrections.toml` loses a row when the package gets a new version. If the marks came only from the rows, the next publication would delete the mark, and an old project would keep the defect with no message. Thus the marks of a publication are the `removed` of the index in the store, and the ones that the rows add. A mark does not go away. This is the rule of each other object of the channel. The way out of a false mark is one more correction.

A row with `defective = true` marks each archive of its package and version that has a lower build number, in each subdir where the channel has the number of the row. The condition is necessary: `promote.yml` and `channel-index.yml` run with the `corrections.toml` of `main`, which can have a row whose correction is not in the production channel. Without it, a project has no build to go to.

`publish.sh` knows the files of the channel from `repodata.json` in the store, not from the public address, because Cloudflare can give an old one. It adds the archives of this publication. The jobs that write the channel run one at a time.

## The order

1. the sources and the packages
2. `<stem>.defective.txt` for each file that a row marks
3. `noarch/patches/inflexa.conda`, the patch with the complete list
4. the index, with `--repodata-patch`

A client that sees `removed` thus always finds the correction and the reason. After a stop between two steps, the same publication continues.

`index-channel.sh` is the one place that gives `--repodata-patch`. It looks for the patch in the channel, because an index run without the patch deletes each mark (measured, `rattler-index` 0.34.12). When the index of the channel has a mark and the patch is absent, the run stops before it writes.

## Measured limits

- `rattler-index` 0.34.12 writes the file into `removed` and leaves its record in `packages.conda`. rattler clients hide it, and conda and mamba do not. conda/rattler#3327 corrects this, in 0.34.14. conda-forge does not have that version. `channel-manifest.sh` takes the files of `removed` out, thus it gives the same result for the two versions.
- The first index run with a patch for a subdir reads each archive of the subdir again, 4.6 GB for the three subdirs of production. The patch names only a subdir with a mark, thus the other ones keep their index.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | Only a build with a public correction of the same version, in the same subdir, gets a mark | missing | missing | |
| M2 | A mark does not go away: not with its row, not in a run of `channel-index.yml`, not in a publication without packages | missing | missing | |
| M10 | An index run without the patch stops when the index has a mark, thus no run loses a mark in silence (condition of the contract) | missing | missing | |
| M3 | A marked archive stays, with the same bytes. An old lock installs it | missing | missing | |
| M4 | The reason is in the channel before the index that has the mark | missing | missing | |
| M5 | A solve from the channel does not take a marked build, also when the correction conflicts | the reader of `removed` in rattler | missing | |
| M6 | A promotion takes no marked build, and production gets the mark from the same row | missing | missing | |
| M7 | A `pixi.lock` that names a marked build does not stop `dag-plan` | missing | missing | |
| M8 | The reason has one line and 500 characters at most, without control characters | missing | missing | |
| M9 | A project with a marked build takes the correction at its next install, and the report gives the reason | lane solver, a different change | none | |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `noarch/patches/inflexa.conda` | the channel | `publish.sh`, from `removed` in the store and the rows | each publication | none, only the index run reads it |
| `removed` in the public index | the subdir | `index-channel.sh` | the cache of Cloudflare | about 60 seconds |
| `<stem>.defective.txt` | the archive | `publish.sh` | a publication with a changed `reason` | the cache of Cloudflare. The text decides nothing |

### Concurrency

| Operations | Result |
| --- | --- |
| Two publications, or a publication and `channel-index.yml` | One after the other (group `packages-r2-publish`) |
| A solve during a publication | The old index, thus the old build. The next install takes the correction |

Questions for the user: none.
