# Proposal

## Why

The public channel gives copies of GPL and LGPL packages to each person who downloads them. GPLv2 section 3 and LGPLv2.1 section 4 ask for the corresponding source from the same place, and a URL to CRAN in the recipe is not that place. The first publication must not start before the channel gives the source (issue #63).

## What Changes

- Each published `.conda` archive has its source archive next to it: `<stem>.conda` and `<stem>.source.tar.gz`. A CRAN or Bioconductor source is the archive of `r-lock.json`, byte for byte. A git source is an archive of the pinned commit, and a second run gives the same bytes.
- `inflexa-catalog fetch-sources` gets the sources of the planned recipes. A new hosted job `sources` runs it beside the build, also in a dry run.
- `publish.sh` uploads each source and a note for the channel root before the first `.conda` archive, and phase 1 refuses an archive without a source.
- `publish.sh --publish-mode dry-run` does phase 1 with no credentials and prints each object that a publication writes. A new job runs it at the end of a dry run.
- A package with the `LGPL-3` text also has the `GPL-3` text, because the LGPLv3 adds permissions to the GPLv3. This changes 11 recipes.
- A test fails when a build uses `--no-include-recipe`, because the recipe in the package is a part of the corresponding source.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `dag-ci-r2-publish`: the sources of the packages, the note, the dry run of the publication, and the recipe in each package.
- `r-recipe-generator`: the license texts of an LGPL package.

## Impact

- `crates/inflexa-catalog`: a new module `sources.rs`, the command `fetch-sources`, and the source flags of `verify-manifest`. It uses `flate2`, `futures-util`, and `tar`, which the workspace has already.
- `crates/inflexa-r-recipes/src/builder.rs`: the license table.
- `scripts/dag-ci/publish.sh`, `scripts/dag-ci/channel-readme.txt`, `scripts/dag-ci/test.sh`, `scripts/dag-ci/strict_s3_proxy.py`, `.github/workflows/packages.yml`, `README.md`, `ARCHITECTURE.md`.
- `build.sh` and `common.sh` do not change, thus the kept outputs of other recipes stay valid. 121 of 747 packages build again.
- No runtime variable and no secret changes.
- The images are a different change (`image-sources`).
