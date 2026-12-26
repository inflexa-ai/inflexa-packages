# Proposal

## Why

`inflexa-pkg` and `inflexa-r-recipes` contain some hundreds of crates, and data of other projects. No release and no image has the license texts of these parts (`#127`). The image `provisioner` also has `uv` and `rattler-build`. conda-forge gives a list of their crates, but 21 crates of `uv` and 74 of `rattler-build` have the text `NOT FOUND` in it, and no `NOTICE` file is in it.

## What Changes

- `inflexa-catalog license-texts` makes one text file for one program: each crate, its version, its license, the URL of its source, and its license texts and notices. It also has the texts of the data in the program, of the Rust standard library, and of musl. A crate without a license text stops the command.
- `release.yml` makes the file of `inflexa-pkg` for all targets, and publishes it as `inflexa-pkg-licenses.txt` with the binaries.
- The images have one file for each static binary: `/usr/local/share/licenses/<program>-licenses.txt`.
- `README.md` and `SOURCES.txt` tell where the files are.

## Capabilities

### New Capabilities

- `license-texts`: the command that makes the file of one program.

### Modified Capabilities

- `pkg-release`: the release has the file.
- `container-images`: the images have a file for each static binary.
- `squashfs-base-catalog`: its tests use the image without the license texts.

## Impact

- Code: `crates/inflexa-catalog` (one subcommand, and the texts that some crates do not have), `images/Dockerfile`, `images/check-*.sh`, `.github/workflows/release.yml`.
- No new crate in `Cargo.lock`. No change of a program that we ship.
- The build of the image `runtime` compiles `inflexa-catalog` in a stage of its own. `base-catalog.yml`, `scripts/base-catalog/test.sh`, and `images/source-bundle.sh` use the stage `runtime-base`, which does not.
- `images/source-bundle.sh` is a part of the key of the source bundle, thus the next publication makes the bundle again one time.
