# Proposal

## Why

`inflexa-pkg sbom` (`crates/inflexa-pkg/src/sbom/pypi.rs`) fetches PEP 658 `.metadata` objects or PyPI JSON API responses over the network at build time. `pixi.lock` hashes the wheel archive and not the external `.metadata` object, so an upstream metadata change alters `sbom.cdx.json` and breaks byte-identical SquashFS reproducibility across time (`scripts/base-catalog/build.sh`).

## What Changes

- Add an optional `--pkg-cache <dir>` flag to `inflexa-pkg sbom`.
- When `--pkg-cache` is set, read `*.dist-info/METADATA` from each unpacked wheel in `pkg-cache/` (`<pkg-cache>/<wheel-stem>/` or `<pkg-cache>/wheels/<wheel-stem>/`), verify its `Name` and `Version` against the locked package, and make zero network requests.
- Without `--pkg-cache`, existing online resolution (PEP 658 `.metadata` with PyPI JSON API fallback) is unchanged.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pkg-sbom`: offline PyPI wheel license resolution from `--pkg-cache <dir>` with zero network requests.

## Impact

- `crates/inflexa-pkg/src/{cli.rs,lib.rs,error.rs,elf_audit.rs,lockfile.rs,materialize/pypi.rs,sbom/mod.rs,sbom/pypi.rs}`.
- `crates/inflexa-pkg/tests/{sbom.rs,cli_and_config.rs,materialize.rs}`.
- `README.md`.
- Out of scope: releasing `inflexa-pkg`, updating `images/Dockerfile`, and passing `--pkg-cache /pkg-cache` in `scripts/base-catalog/build.sh` (moved to #50 so the builder image carries the released binary); changes to `check.sh`, `publish.sh`, or workflows.
- No new dependency.
