# Mark a defective build

## Why

A correction goes beside the old build. A project that has the old build keeps it, because the solver prefers the build that the base or the lock has. No client can see that the old build is defective. The user decided (issue #145) that a defective build leaves a project at its next install, and that the report gives the reason.

## What Changes

- A row of `corrections.toml` can have `defective = true`.
- A publication names each older build of this version in `removed` of the index, and writes its reason beside the archive. No file goes away.
- Each index run keeps the marks that the channel has.
- `channel-manifest.sh` and `dag-plan` accept a marked file.
- `README.md` tells how to mark a build.

## Impact

- Specs: `dag-ci-r2-publish`, `public-channel-index`.
- Not in this change: the solver of `inflexa-pkg` that obeys the mark, and the check of a changed recipe with the same number.
