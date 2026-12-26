# Change: One network fault does not stop a publication for good

## Why

- `rattler-build publish` sends each package one time. A publication has more than 1000 packages, thus one lost connection stops it.
- The next run then stops with `already exists`, because the packages of the first run are in the bucket and not in the index. No later run can end this state.
- `rattler-index` writes `repodata.json` before the shards. A run that stops between them leaves old shards. The next run finds no new package and wrote no index.

## What Changes

- `publish.sh` sends the packages with the upload of the sources: write-once, three attempts, and a comparison when the object exists.
- Each publication runs the index at its end, also without a new package.
- `rattler-build publish`, its credentials file, and `inflexa-catalog write-s3-auth` go away.

## Out of Scope

- A new build after a stopped publication. It has other bytes, and README.md tells the steps.

## Impact

- Affected files: `scripts/dag-ci/publish.sh`, `scripts/dag-ci/test.sh`, `scripts/dag-ci/tools/`, `scripts/dag-ci/install-publish-tools.sh`, `.github/workflows/packages.yml`, `crates/inflexa-catalog/`, `README.md`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/dag-ci-r2-publish/spec.md`.
- `build.sh`, `common.sh`, and `gate.sh` do not change, thus the kept outputs stay valid.
