# Change: The result of each upload is explicit before the first production publication

## Why

- `curl --fail` accepts a redirect. `publish.sh` then compares the body of the redirect with the package, reports other bytes, and gives no advice to continue.
- After an object with other bytes, a worker gives `xargs` the exit code 255. When each upload of the list started before that, `xargs` does not wait for its other workers. `publish.sh` then ends and deletes its folder while uploads run.
- `channel-index.yml` and a publication can write the index at the same time.
- An install of a user takes images with `inflexa-pkg` 0.3.0, which links the scripts of `ld`. Code that compiles at run time then does not link.

## What Changes

- The comparison starts only after a complete download with HTTP 200. Each other answer is a failed download, and the run tells how to continue.
- A worker that finds other bytes writes a file. No other worker starts an upload after it, and `publish.sh` ends after its last upload.
- The jobs `publish` and `index` share one concurrency group with `queue: max`.
- `scripts/project-install/images.sh` pins the images with `inflexa-pkg` 0.4.0. 0.4.0 has no `install layer`, thus `project-install.sh` makes the complete environment for its last check.

## Out of Scope

- The pins of `scripts/dag-ci/common.sh`: a change of them builds all packages again.

## Impact

- Affected files: `scripts/dag-ci/publish.sh`, `scripts/dag-ci/test.sh`, `scripts/dag-ci/strict_s3_proxy.py`, `.github/workflows/channel-index.yml`, `.github/workflows/packages.yml`, `scripts/project-install/images.sh`, and `crates/inflexa-catalog/tests/catalog_integration.rs`.
- Affected specs: `dag-ci-r2-publish`, `public-channel-index`.
