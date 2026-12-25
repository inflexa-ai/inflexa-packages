# Tasks

- [x] 1.1 Write the ten recipes. Verify: `build.sh` builds them on arm64.
- [x] 1.2 Permit module files in `site-packages`, and refuse start files and links there. Verify: the test of the places.
- [x] 1.3 Add `gate-requirements`, and call it in `gate.sh packages`. Verify: its test, and the gate on the packages in `runtime` on arm64.
- [x] 1.4 Add the recipes to the `plan` job. Verify: the workflow test, `dag-plan`, `fetch-sources`, and `precheck` on the ten recipes.
- [x] 1.5 `README.md` tells when a Python package gets a recipe and how to update one. `ARCHITECTURE.md` names the source of these packages and their place in the plan.
- [x] 1.6 Compare each `run_constraints` row with the versions of `pixi.lock`. Verify: the test of the recipes.
