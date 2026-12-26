# Change: Correct the inputs of the base catalog image and of the publication

## Why

Three defects stop the way to the first real base catalog image:

- `inflexa-pkg sbom` stops on `celltypist`, `kneed`, `mofax`, `rsrc`, and `sparsecca`. Their metadata names no license, but each wheel has its license file. Three of them have no `License-File` header.
- uid 1000 cannot read the wheels `palantir` and `mellon` in the image, thus each install of a user stops. `unzip` keeps the modes of a wheel.
- One lost connection to `ftp.gnu.org` stopped a job of the images. A download asks each URL one time, and the publication uses the same function.

## What Changes

- `inflexa-pkg sbom --pkg-cache` takes the license files of a wheel when its metadata names no license. Without `--pkg-cache`, the error names the option.
- `scripts/base-catalog/build.sh` makes each wheel readable. The fixture gets the wheel `patool`, version 5.0.0, whose files have the mode `0640`.
- `fetch_verified_archive` makes three attempts at most after a network error, and a request to a silent server stops after 60 seconds.

## Out of Scope

- The SPDX identifier of a license file. The name of the license is the first line of its text.
- License files in a deeper directory of `licenses/`. No wheel of the catalog without license metadata has one.
- A license file that a `License-File` header declares with another name. The command then stops and names the package.
- The release of `inflexa-pkg` and its pin in `images/Dockerfile`. The image needs both for the license files.

## Impact

- Affected files: `crates/inflexa-pkg/src/sbom/`, `crates/inflexa-catalog/src/cache_prep.rs`, `scripts/base-catalog/build.sh`, `scripts/base-catalog/smoke/`, `README.md`.
- Affected specs: `pkg-sbom`, `squashfs-base-catalog`, `dag-ci-r2-publish`.
