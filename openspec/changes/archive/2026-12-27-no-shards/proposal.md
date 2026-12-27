# Change: The channel has no shards

## Why

- A normal client gets HTTP 429 from the channel. The index has one shard for each package name (CEP-16), and a client sends one request for each shard. A solve of the catalog needs more than 750 requests in a few seconds. The channel permits 300 requests in 10 seconds for one address.
- Without shards, a client gets the complete index of a subdir in one file. `repodata.json.zst` had less than 50 KB in each subdir of the second rehearsal, which had 757 package names in total.

## What Changes

- `scripts/index-channel.sh` writes each index with `write-shards = false`. `publish.sh` calls this script in place of `rattler-index`.
- `rattler-index` does not delete old shards, and a client takes `repodata_shards.msgpack.zst` when it is there. It then sees no newer package. Thus a publication and an index run refuse such a channel before their first write, and name the object. README.md tells the person what to delete.
- The two smoke tests fail when the object is in the channel.

## Out of Scope

- The limit of the channel, and a retry in `inflexa-pkg`. The archives still need one request each.
- The deletion of the objects that are in the bucket today. A person does it before the merge.

## Impact

- Affected files: `scripts/index-channel.sh`, `scripts/smoke-channel.sh`, `scripts/dag-ci/publish.sh`, `scripts/dag-ci/smoke-install.sh`, `scripts/dag-ci/strict_s3_proxy.py`, their tests, `README.md`, and `ARCHITECTURE.md`.
- Affected specs: `dag-ci-r2-publish`, `public-channel-index`.
- No package builds again, and no image changes.
