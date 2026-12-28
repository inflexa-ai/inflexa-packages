# Proposal

## Why

`inflexa-pkg materialize --base` writes a layer only when `base-env/` was made for the prefix of the project (issue #132). It finds this out from the text of a file, and a base for `/opt/env/nested` has the text of `/opt/env` too. It cannot see at all which release of `inflexa-pkg` made `base-env/`. If two releases write different files for one package, the layer and `base-env/` together are not the complete environment, and nothing finds this. 0.4.0 (the link `lib/R/share/proj`) and 0.5.0 (the empty folders) are real cases.

## What Changes

- `manifest.json` of the base image names the version of `inflexa-pkg` that made its prefixes.
- `materialize --base` and `install layer` read the prefix, the SHA-256 of `base.lock`, and this version from `manifest.json`. If one is absent or does not match, the environment is complete, and the message and the JSON give the reason.
- The search for the prefix in the text files goes away.
- `inflexa-pkg` has one constant: the first release that writes the same files as this one. Thus only a release that changes the files needs a new base image.
- `scripts/project-install/unpack-base.sh`, which makes a base without the image, writes these fields too.
- `build.sh` tries a download of a wheel again after a dropped connection. The build of the real image for this change stopped at one.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-materialize`: what proves that a ready environment is the correct one for a layer.
- `squashfs-base-catalog`: `manifest.json` has one key more.

## Impact

- `crates/inflexa-pkg/src/materialize/`, `scripts/base-catalog/build.sh`, `scripts/base-catalog/check.sh`, `scripts/project-install/unpack-base.sh`, their tests, `README.md`, and `ARCHITECTURE.md`.
- A base without the key gives the complete environment: slower, never wrong. No base image is public yet.
