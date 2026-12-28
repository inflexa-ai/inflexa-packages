# A defective build leaves a project at its next install

## Why

We can publish a correction of a package with the same version and a higher build number. But `solve` prefers the build of `project.lock` and of the base, also when the channel does not list it any more. The base has each package of our channel, thus no user of the platform gets a correction before a new base image. The user decided on 2026-12-28 that a defective build leaves a project at its next install. Issue #145.

## What Changes

- When the index of our channel names an archive in `removed`, `solve` does not prefer this archive any more. The project gets the correction from the channel.
- The report names the package, the two archives, and the reason of the defect.
- When the correction cannot install with the other packages of the base, the install stops, and the message names the defect.
- A project without a marked package has the same result as before, and `solve` sends no new request for it.

## Impact

- Spec: `pkg-solve`. Code: `crates/inflexa-pkg/src/solve/conda.rs`, `solve/result.rs`, `solve/mod.rs`, and the report of `install/lock.rs`.
- The JSON of `solve` and `lock` has a new list, `corrected`.
- The mark and the text of the reason come from the publication (the other part of #145).
