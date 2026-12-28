# Proposal

## Why

`pixi.lock` takes ten Python packages as source archives of PyPI, thus `scripts/base-catalog/lock-packages.py` refuses it and nobody can build the base catalog image (issue #48). The base also has none of our R packages. Since 2026-12-27 the channel `https://packages.inflexa.dev` has the ten packages and the 747 R packages of `r-lock.json` for the two platforms.

## What Changes

- `pixi.toml` takes each package of `r-lock.json` and of `python-recipes/` from our channel, in one generated block at its end. `inflexa-catalog channel-packages` writes the block.
- `pixi.lock` has these packages, and no source archive of PyPI on the two platforms. No package of the old lock changes its version.
- `pixi.toml` sets `no-build`, thus `pixi lock` stops at a Python package with no wheel.
- `pixi.toml` bounds `torch` to `<2.16`: `pyro-ppl <1.9.2` calls `torch.jit.script`, which `torch` 2.16.0 does not have.
- `check-lock` refuses a PyPI record that is not a wheel. Thus the build of source archives in `scripts/dag-ci/gate.sh catalog`, its options of `fetch-cache`, and `verify-built-wheel` go away.
- `check-exceptions.toml` loses the rows of `ncls` and `sorted-nearest`: they are our packages now, and our packages do not install the files of the rows. `gate-exceptions` was only for these rows, thus it goes away.
- `scripts/acceptance/base.sh` replaces the generated block with the packages of the channel under test.
- The job `build` of `base-catalog.yml` stops when the R versions of the block are not the ones of `r-lock.json`.
- `inflexa-pkg solve` names the conda package that holds the version of a PyPI request. More users get this conflict, because our ten Python packages are conda packages of the base now.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `catalog-manifest`: the generated block, its PyPI names, and the bound of `torch`.
- `catalog-lockfile`: no source archive, and our channel in `default` only.
- `dag-ci-r2-publish`: the catalog gate builds no source archive.
- `pkg-solve`: the reason of a conflict names the conda package that holds the version.
- `squashfs-base-catalog`: the comparison of the R versions before the build of the image.

## Impact

- `pixi.toml`, `pixi.lock`, `check-exceptions.toml`, `crates/inflexa-catalog/`, `crates/inflexa-pkg/src/solve/hint.rs`, `.github/workflows/base-catalog.yml`, `scripts/dag-ci/gate.sh`, `scripts/dag-ci/test.sh`, `scripts/acceptance/base.sh`, `ARCHITECTURE.md`, `README.md`.
- No publication, no bucket, no role, and no change of `images/Dockerfile`.
- A new version of one of our packages is in the base only after its publication, `channel-packages`, and `pixi lock`.
