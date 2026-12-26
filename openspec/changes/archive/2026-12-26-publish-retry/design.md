# Design

## One upload for the sources and the packages

The upload of the sources has each property that the packages need: `If-None-Match: *`, the signed sha256, attempts, and a comparison of the stored bytes after HTTP 412. Thus the packages take the same way, and `rattler-build publish` goes away. `rattler-index` does not read the metadata that this command adds to an object.

A loop around `rattler-build publish` with an index after each failure was the alternative. It makes a partial channel public after a fault, it depends on the cache of the public address, and it keeps two ways to upload.

`curl` sends a package in one part. R2 permits 5 GiB for one part, and the largest source of `r-lock.json` has 731 MB (`BSgenome.Hsapiens.UCSC.hg38`). A fault sends the complete package again.

After an object with other bytes, the run can never pass. Thus it starts no other upload, because the objects are write-once, and an index of the bucket would publish packages of two builds together. `xargs` does not wait for the uploads that already run, thus they can still end after `publish.sh`, and some objects of the second build can be there. An upload is complete or absent. The number of these objects depends on the time of the comparison.

## The time of a publication

The base is a hosted runner that sent 808 MiB to GHCR in 51 seconds in one stream, which is 16.6 MB/s. R2 is not measured.

| Part | Data | Time at 16.6 MB/s |
| --- | --- | --- |
| Download of the artifacts | 8.5 GB | 2 minutes (measured) |
| Upload of the sources | 3.9 GB | 4 minutes |
| Upload of the packages | 4.6 GB | 5 minutes |
| The index reads each new package | 4.6 GB | 5 minutes |
| **First run** | | **16 minutes** |
| Second run after a fault in the last package: it downloads each stored object for the comparison, and sends at most the 8.5 GB again | 8.5 to 17 GB | 16 to 25 minutes |

The limit of the job is 60 minutes. When it stops the job, "Re-run failed jobs" continues.

## The index at the end of each publication

`rattler-index` writes `repodata.json.zst`, `repodata.json`, each shard, and then the index of the shards. `verify-manifest` reads `repodata.json`. When the index of the last subdir stops before its shards, the next run has no new archive. pixi reads the shards, thus it does not see the packages. An index run always writes each of these files, also when no package is new. Thus each publication runs it.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | No byte of a stored source or package changes. The note and the index are written again | `If-None-Match: *` in `_upload` of `publish.sh` | `test.sh`: other bytes in `ci-smoke/run1`; the strict proxy refuses a `PUT` without the header | 128-K7 |
| P2 | The uploaded bytes are the bytes that `verify-manifest` compared | `--write-archives` gives the sha256, and `put_object` signs it | `test.sh`: the index has the sha256 of the manifest after the second run | 128-C1, 128-T1, 128-K3 |
| P3 | An object gets three attempts with a pause of 10 seconds, or of `Retry-After`. A failure after 30 minutes is the last one | `retry`, `retry-delay`, `retry-max-time` in `curl.conf` | `test.sh`: three `PUT` with HTTP 503. No test measures the pause | 128-K5 |
| P4 | A failed upload does not stop the others, and the run then fails and names it. Each stop after the first write tells how to continue | `upload_all`, `advice` | `test.sh`: `package-503.log`, `old-shards.log` | 128-K4, 128-K8 |
| P5a | Other bytes stop the list, and the run gives no advice to run it again | exit code 255 of `_upload` | `test.sh`: `conflict-new.log`, 100 packages | 128-K1 |
| P5 | The same publication continues after a fault | the comparison in `_upload` | `test.sh`: `after-crash.log` | F1 |
| P6 | No package goes up before each source of the run | the order of `upload_all` | `test.sh`: `assert_no_package_put`, and the order of the `PUT` in `ci-smoke/run1` | 128-C2 |
| P7 | The index of a run starts after each of its packages is up. An index run publishes each package of the bucket, also of a stopped run, and each one has its source | `upload_all` stops the run | `test.sh`: no request for repodata or a shard in `package-503.log` | 128-K6 |
| P8 | A publication repairs an index that stopped | the index loop runs for each publication | `test.sh`: `old-shards.log`, `new-shards.log` | F3, 128-C3, 128-K9 |
| P9 | Production and a test prefix take one way | only `key_root` and `target_s3_uri` differ | `test.sh`: `--publish-mode production`, and each test prefix | |
| P10 | A dry run writes nothing and needs no credentials | the exit before phase 2 | `test.sh`: `publish-dry-run.log` | |
| P11 | The credentials are only in `curl.conf` (0600) in a folder of mode 0700, which goes away at the exit, and in the environment of `rattler-index` | `chmod`, `install -m 0600`, `cleanup` | `test.sh`: `conflict-stopped.log` | 128-T2 |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| Job `publish` in the environment `r2-publish` | writes sources, packages, the note, and the index | yes |
| Job `publish-dry-run` | reads the artifacts | no credentials, no write |
| A person without credentials | reads the channel | yes, a write gives 401 or 403 |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The index of a subdir | the subdir | `rattler-index` in `publish.sh` and in `channel-index.yml` | each index run writes it again from the objects of the bucket | from the upload of a package to the end of its run. After a stopped run, to the next publication or index run |
| The list of the packages to upload | the run | `verify-manifest` | the run ends | a package that another run published after the check gives HTTP 412, and then the comparison decides |

### Concurrency

| Operations | Result |
| --- | --- |
| Two uploads of one object | The store takes one. The other one gets HTTP 412 and compares the bytes |
| A publication and `channel-index.yml` | The index can have a part of the packages of the run. Each of them has its source. The ETag check of `rattler-index` prevents a lost update |
| Two publications | The concurrency group of `packages.yml` runs one at a time |

Questions for the user: none.
