# Design

## Refuse, do not delete

The scripts could delete the index of the shards. They refuse the channel, because the object is there only one time for each old channel, and a publication needs no right to delete then. The question goes to the store and not to the public address, which has a cache. `publish.sh` asks before its first upload. Thus a refused run writes nothing, and "Re-run failed jobs" continues with the same packages after the deletion. It does not ask again before the index, because the two jobs that write the channel run one at a time.

## The configuration of rattler-index

`rattler-index` 0.34.12 has no flag for the shards. It reads `write-shards` only from `--config <file>`. `common.sh` puts only `index-channel.sh` into a container, and a change of `common.sh` builds all packages again. Thus the script gives the configuration through a process substitution. With `--config`, `rattler-index` indexes up to 50 packages at the same time, and without it as many as the machine has cores. `--max-parallel` keeps the number of the cores.

## When shards are useful

One record has about 105 bytes in `repodata.json.zst`. By a calculation, shards become faster for one solve at about 20,000 records in a subdir. A subdir had 379 at most in the second rehearsal.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| S1 | No index of the channel has shards | `index_subdirs` in `index-channel.sh`, the only caller of `rattler-index` | `test.sh`: `assert_index_only`, and the proxy refuses each `PUT` of a shard | 136-C2 |
| S2 | No publication and no index run writes into a channel with an index of the shards, in R2 and in a local folder | `refuse_shard_index` (`s3`, and `s3-check` of `publish.sh` before its first upload), and the `fs` mode in `index-channel.sh` | `test.sh`: `shard-index.log`. `catalog_integration.rs`: the status 200, and the folder `-chan` | 136-C1, 136-K2, 136-K3, 136-K7 |
| S3 | Only HTTP 404 means that the object is absent | the `case` in `refuse_shard_index` | `test.sh`: `no-answer.log`. `catalog_integration.rs`: the status 403 | |
| S4 | The same publication continues after the deletion | nothing is written before the refusal | `test.sh`: `old-index.log` uploads the package that the refused run had | 136-K6, 136-K9 |
| S5 | A person sees an index of the shards in the public channel | `smoke-channel.sh`, `smoke-install.sh` | `catalog_integration.rs`: the local channel. `test.sh`: `smoke-shards.err`, with HTTP and with a folder | 136-K4 |
| S6 | An index that stopped is complete after the next run | the index at the end of each publication | `test.sh`: `new-index.log` | 136-C3 |
| S7 | No message that `index-channel.sh` writes shows the name of the bucket, the account, or a credential. An error of `rattler-index` shows the address, which GitHub masks | `${object#*/}`, no `--show-error`, and `--config` of `curl` for the credentials | `catalog_integration.rs`: each negative case | 136-K1, 136-T2 |
| S8 | The modes `s3-check` and `s3-uri` get only values that `publish.sh` examined in its phase 1 | `publish.sh` is the only caller, and the usage line does not name the modes | `test.sh`: the inputs of phase 1 | 136-K8, 136-T1 |

### Access

| Caller | Action | Owner | Answer |
| --- | --- | --- | --- |
| `publish` and `index`, environment `r2-publish` | `HEAD` of `repodata_shards.msgpack.zst` | the bucket | with the credentials that the job has today, no new right |
| A person with access to the bucket | deletes the object | the bucket | only by hand, no script does it |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `repodata.json.zst` and `repodata.json` | the subdir | `index-channel.sh` | each index run writes the two | until the next publication, when a run stops between the two |
| The cache of the public address | the URL | Cloudflare | its age | about 60 seconds for a `GET` (measured), also for a deleted object. A `HEAD` of the smoke tests goes to the store. The installs of `smoke-install.sh` try again |

### Concurrency

| Operations | Result |
| --- | --- |
| A publication and an index run | One after the other (group `packages-r2-publish`) |
| A deletion by a person and a publication | Before the question: the run continues. After it: the run stopped, and starts again |
| An old run of a commit with shards after the deletion | It writes the object again. The next run refuses the channel and names it |

Questions for the user: none.
