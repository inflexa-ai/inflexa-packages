# Design

## Other bytes

The worker writes the file `other-bytes` into the private folder of the run and exits with 1, as after each other failure. A new worker stops when the file exists, and `upload_all` reads the file to decide on the advice. Thus `xargs` starts each worker and waits for each one. With the exit code 255, it waited only while it had workers to start. A signal that ends a worker has the same effect: `xargs` starts no other worker and can end before the ones that run. The run then fails, writes no index, and tells how to continue. The uploads that run at that time end before `publish.sh` does.

## The comparison

A download is complete when `curl` exits with 0 and the status is 200. The two are necessary: an HTTP 3xx or 4xx is no error of `curl` without `--fail`, and a transfer that stops in the middle has the status 200. As in the upload, the script uses the status 000 for an error of `curl`.

## One writer of the channel

A concurrency group of GitHub has one job that runs and, by default, one job that waits. A new job cancels the one that waits. With `index` in the group of `publish`, an index run could then cancel a publication that waits. `queue: max` keeps up to 100 jobs that wait. GitHub does not guarantee their order. The group of the workflow in `channel-index.yml` stays: there, a later index run can cancel an earlier one that waits, and it writes the same index. The two jobs have the same value.

## Responsibility map

It continues the map of `publish-retry`. A row that is not here did not change.

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P4 | A failed upload or a failed download for the comparison does not stop the others, and the run then fails, names it, and tells how to continue | `_upload`, `upload_all`, and `advice` in `publish.sh` | `test.sh`: `no-comparison.log` with HTTP 403, HTTP 302, and half of a body | 128-C5, 129-K2, 129-K3, 129-K8 |
| P5a | After an object with other bytes, no upload starts, and the run gives no advice to run it again | the file `other-bytes` in `_upload` and `upload_all` | `test.sh`: `conflict-new.log`, 100 packages | 128-K1 |
| P5b | `publish.sh` ends after each upload that it started, unless a signal ends a worker | `xargs` waits, because no worker exits with 255 | `test.sh`: a slow upload in `dup.jsonl` | 128-K13, 129-C1, 129-K4, 129-K9 |
| P12 | One job at a time writes the channel, and an index run cancels no publication | the group `packages-r2-publish` with `queue: max` in `packages.yml` and `channel-index.yml` | `catalog_integration.rs`: each job with the environment `r2-publish` | 128-K6, 129-K6, 129-K7 |
| P13 | The images of a user install have the `r-lock.json` of this commit and an `inflexa-pkg` that copies the scripts of `ld` | `scripts/project-install/images.sh` | `scripts/project-install/test.sh` puts the binaries of the commit into the pinned images. Only the acceptance suite uses the `inflexa-pkg` of the images | 129-C2, 129-K1 |

### Access

No caller, right, or credential changes.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `other-bytes` | the folder of one run of `publish.sh` | a worker, one time or more with the same meaning | the run deletes its folder at its end | none: only the workers of the run read it |
| The pins of `images.sh` | the digest | a person | a change of `r-lock.json`, or an install that needs a newer `inflexa-pkg` | until a person moves the pins |

### Concurrency

| Operations | Result |
| --- | --- |
| A worker writes `other-bytes`, and another one starts | It stops, or it started before the file and ends its upload |
| Two workers find other bytes | Each one writes the file and names its object |
| A publication and `channel-index.yml` | The second one waits |
| Two jobs wait for the channel | Each one runs. GitHub does not guarantee the order |

Questions for the user: none.
