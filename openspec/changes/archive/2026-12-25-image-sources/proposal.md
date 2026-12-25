# Proposal

## Why

The public images `runtime` and `provisioner` give copies of GPL and LGPL programs, for example `bash`, `glibc`, and `gcc`. These licenses ask for the license text and for the corresponding source from the same place. No image has a source today, some packages of `/opt/build` have no license text, and the label `org.opencontainers.image.licenses=Apache-2.0` is wrong for an image with these programs (issue #63).

## What Changes

- Each image digest has a source bundle in the same package of the registry: `@sha256:<hex>` becomes `:sha256-<hex>-source`. The rule applies to a platform image and to a manifest list. CI pushes the bundle before the image.
- The bundle has the source of each Debian package, and for `provisioner` also the recipe and each source archive of each conda package of `/opt/build`, for the two platforms.
- A run whose images have the packages of an earlier run gives the stored bundle the new tags and downloads nothing.
- Each image has the license texts of its packages, and `/usr/local/share/inflexa/SOURCES.txt` tells where the source is.
- The wrong label goes away.
- `fetch-sources` refuses a commit that is not safe to extract, and the spec has the redirect in a scenario of its own.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `container-images`: the license texts, the source bundle, and the label.
- `dag-ci-r2-publish`: a commit that is not safe to extract, and a redirect of a source archive.

## Impact

- `images/Dockerfile`, two new scripts in `images/`, the checks of the two images, and `.github/workflows/images.yml`.
- `crates/inflexa-catalog`: the command `fetch-recipe-sources`. No new dependency.
- `README.md` and `ARCHITECTURE.md`.
- `scripts/dag-ci/build.sh` and `common.sh` do not change, thus the kept outputs of the package builds stay valid.
- No runtime variable and no secret changes. The images that are public today stay as they are.
