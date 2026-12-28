# Tasks

- [x] 1.1 Find the cause, and measure three candidates in the base image on the two platforms.
- [x] 1.2 Patch `preprocessCore`, and give each patch of an override its own file name and effect.
- [x] 1.3 Call the functions in `scripts/acceptance/tests/preprocessCore.R` and `WGCNA.R`. On linux-64, they fail with the published package.
- [x] 1.4 Take the build number from `corrections.toml` (#145).
- [x] 1.5 Run `preprocessCore.R` and `WGCNA.R` on the package that `build.sh` makes and `gate.sh packages` accepts, on the two platforms, before its publication (run 52405010871, GitHub-hosted runners).
