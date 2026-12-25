# Change: Repair two defects of the images

## Why

- `s2` calls `ar` without the target prefix, and the image `provisioner` has only the prefixed name. Thus `sf` does not install.
- The first publication of the source bundles waited 28 minutes for one upload that stalled, below a job limit of 30 minutes.

## What Changes

- `provisioner` has the links `ar` and `ranlib`.
- Each upload to GHCR has a time limit and three attempts. The bundle goes through a registry on localhost, because a limit does not end an upload of `docker push`.

## Out of Scope

- The coordinate reference systems of `sf` in `runtime`. A change of `inflexa-pkg materialize` repairs them.

## Impact

- Affected files: `images/`, `.github/workflows/images.yml`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/container-images/spec.md`.
