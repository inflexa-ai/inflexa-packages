# Change: Publish the packages that passed the tests

## Why

- A run of `packages.yml` that publishes always builds the packages again, and no build gives the same bytes two times. Thus the files that the acceptance suite examined in a test prefix are not the files that a production run publishes. The suite examines those only after they are public.
- A complete run takes more than 6 hours on two builders (measured). A copy of its files needs no builder.

## What Changes

- A new workflow, `promote.yml`, publishes the packages of a test prefix into production, or into another test prefix. It builds no package.
- `scripts/dag-ci/promote.sh` gets the packages and their sources from the public address, without credentials. It compares them with two sha256 values that the person gives. It refuses a target that has one of the files with other bytes.
- `publish.sh` then writes them. Only the text of its advice changes.
- `scripts/dag-ci/channel-manifest.sh` prints the packages of a public index. The promotion compares the index with it before and after.

## Out of Scope

- The publication itself. A person starts it after a decision of the user.
- A correction of a public package with the same version (a higher build number).

## Impact

- Affected files: `.github/workflows/promote.yml`, `scripts/dag-ci/promote.sh`, `scripts/dag-ci/channel-manifest.sh`, `scripts/dag-ci/publish.sh`, `scripts/dag-ci/test.sh`, the tests of `inflexa-catalog`, `README.md`, and `ARCHITECTURE.md`.
- Affected specs: `dag-ci-r2-publish`.
- No package builds again, and no image changes.
