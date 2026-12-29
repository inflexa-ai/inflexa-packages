# Proposal

## Why

An install reads almost no license. A package with only `file LICENSE` installs with no message, also when its text forbids the use. An R package with `CC BY-NC` stops, and the person has no way out. No license of a conda or a Python package is read at all (#168).

## What Changes

- `install plan` reads the license of each package that the install adds, also of each dependency, for R, conda, and PyPI.
- A license of the list of the open licenses is clear. A license file with the text of an open license is clear too. `reviewed-licenses.toml` clears single texts that a review of this repository read.
- A file beside an open license with terms that we do not know gives a warning.
- For each other package, `plan` stops before a build, changes nothing, and names all of these packages in one result, `needs-attestation`, with exit code `6`.
- `--attestations <file>` gives the claims of a person. Then the same install continues.
- The new generation keeps the claims in `attestations.json`, and `inflexa-pkg sbom --attestations` names them.
- An R license text that the generator does not know is no error in a user install any more. It is a package that needs an attestation. In the catalog, it is still an error.

## Capabilities

### New Capabilities

- `pkg-license-attestation`: which license is clear, the result, the file of the claims, and what the project keeps.

### Modified Capabilities

- `pkg-install`: `plan` and `lock` stop at a license that is not clear, and a generation has `attestations.json`.
- `pkg-json-results`: the outcome `needs-attestation` of `install plan` and `install lock`.
- `pkg-sbom`: the claims in the SBOM.
- `pkg-cli-frame`: exit code `6`.
- `r-recipe-generator`: the license of each recipe in the report, and an unknown license text in an ad hoc run.

## Impact

`crates/inflexa-pkg` (`licenses.rs`, `install/`, `sbom/`, `output.rs`, `error.rs`), `crates/inflexa-r-recipes` (`builder.rs`, `generate.rs`), `scripts/project-install.sh`, `README.md`, `ARCHITECTURE.md`. One feature of the crate `spdx`, which the program already has.
