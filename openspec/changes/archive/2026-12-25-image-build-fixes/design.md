# Design

## The names `ar` and `ranlib`
Two links, not the package `binutils`. The package has 16 plain names, and `scripts/dag-ci/build.sh` puts `/opt/build/bin` in the `PATH` of each catalog build.

## The upload
`docker push` only asks the daemon to upload. A time limit stops the client, but the daemon keeps the stalled upload, and each later push of the same layer waits for it. With a registry that stalls one time, all three attempts of `docker push` stopped at the limit, and nothing became public.

`docker buildx imagetools create` uploads in its own process, thus the limit also ends the upload, and the next attempt starts a new one. It reads the image from a registry. Thus `source-bundle.sh push` gives the bundle to a registry on localhost first, as the jobs `push` and `manifest` already do with the images. All uploads to `ghcr.io` then have one way.

The normal upload of 808 MiB took 51 seconds, thus 300 seconds is about 6 times the normal time. The upload that stalled in the first publication ended after 28 minutes. With the limits, an upload that is only that slow fails after 16 minutes. This trade is accepted, because a new attempt is the usual repair. The three attempts of one upload take at most 3 × (300 + 10) + 2 × 10 = 950 seconds, about 16 minutes.

| Job | Uploads | Attempts | Limit of the job |
| --- | --- | --- | --- |
| `bundle` | 2 | 32 minutes | 45 minutes |
| `push` | 8 | 127 minutes | 140 minutes |
| `manifest` | 2 | 32 minutes | 45 minutes |

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | `ar` and `ranlib` work with no target prefix | `images/Dockerfile:81` | `check_archiver` | |
| M2 | No other name of `/opt/build/<triplet>/bin` is on `PATH` | `images/Dockerfile:81` | `check_archiver`, which reads the names from the image | A9, 104-T3 |
| M3 | Each upload to `ghcr.io` runs through `upload.sh`, which has the only copy of the upload and of the limit. The dry run in `images/publish.sh:20` has the same options, and the test compares the digests | `images/publish.sh:26-27`, `images/source-bundle.sh:121` | `test-publish.sh`: a docker whose first copy to each reference fails | A3, A10, B3 |
| M4 | An attempt that stops at its limit leaves no upload that a later attempt waits for | `images/upload.sh:20` | `test-publish.sh`: a registry whose first upload stalls, for a bundle and for an image | A1, A2 |
| M5 | The limit also ends a command that ignores it | `images/upload.sh:20` (`-k 10`) | `test-publish.sh`: a docker that ignores `TERM` | 104-T1 |
| M6 | The log gives the result of each failed attempt, and names the limit only for `timeout` codes | `images/upload.sh:21-26` | `test-publish.sh`: exit codes 1, 7, and 137, and a stall | A4, A7, 104-T1 |
| M7 | There are three attempts, with a pause of 10 seconds between them | `images/upload.sh:16-17` | `test-publish.sh`: the number of attempts and of pauses | A6 |
| M8 | The exit code is the one of the last attempt, and nothing after it runs | `images/upload.sh:28`, `set -e` in the callers | `test-publish.sh`: a docker that exits with 7 | A5 |
| M9 | A job lives longer than all attempts of its uploads | `.github/workflows/images.yml:179`, `:211`, `:380` | none, the table above has the arithmetic | A8, 104-C1, 104-T2 |
| M10 | No image is public before its bundle | `images/publish.sh:26-27` | `test-publish.sh`: `order:` | |
| M11 | `ARCHITECTURE.md` names each file of `/opt/build/bin` that no conda package owns | `ARCHITECTURE.md:11` | none | A11, B7 |
| M12 | The job `manifest` copies the platform images from `ghcr.io` to localhost with no limit of its own. This is accepted: nothing is public at that time, and the limit of the job ends it | `.github/workflows/images.yml:380` | none | B4 |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The bundle in the registry on localhost | `sources-<key>` | `source-bundle.sh push` | the runner of the job ends | none, the job reads it one time after it writes it |
| The images in the registry on localhost | the digest | the jobs `push` and `manifest` | the runner of the job ends | none |

### Concurrency

| Operations | Result |
| --- | --- |
| Two attempts of one upload | The limit ends the first process before the second one starts. An upload that has no end in the registry does not stop a new one |
| Two attempts that write one tag | The two write the same digest |
| Two runs on `main` | The concurrency group of `images.yml` runs them one after the other |

Questions for the user: none.
