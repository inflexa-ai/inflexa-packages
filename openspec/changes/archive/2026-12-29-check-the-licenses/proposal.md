# Check the license of each package that we publish

## Why

No script reads a license before a publication. An R package with `License: file LICENSE` gets the license `LicenseRef-<package>`, and our channel gets it with no question. Issue #167.

## What Changes

- `inflexa-catalog check-licenses` stops when a package of `pixi.lock` or a recipe has no open license and no review. `base-licenses.toml` has the reviews, and the names of open licenses that are not ids of SPDX.
- `ci.yml` runs it on each pull request. `packages.yml` runs it on the recipes before the plan, because a new R package goes into our channel before `pixi.lock` can name it.
- `inflexa_pkg::sbom` asks PyPI again after a lost answer. `inflexa-pkg sbom` gets this too.

## Impact

- Specs: `catalog-licenses` (new), `pkg-sbom`.
- A new version or a new build of a package with a review needs a new review in the same pull request.
- Not in this change: a check of the license texts, and the packages that a user installs (issue #168).
- Other work of issue #167: a person reads the notices and the data in each source, and the user of a service such as KEGG sees its limit.
