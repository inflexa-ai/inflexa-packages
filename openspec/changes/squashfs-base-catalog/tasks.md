# Tasks

## 1. Builder stage

- [x] 1.1 Add the `base-catalog` stage to `images/Dockerfile` (B7).
- [x] 1.2 Run `images/check-pins.sh images/Dockerfile` and `images/test-check-tools.sh` (B7).

## 2. Build

- [x] 2.1 Write `scripts/base-catalog/lock-packages.py`: the packages of environments on a platform with the version and the sha256 of the lock, and the PyPI names that no conda package has (B2).
- [x] 2.2 Write `scripts/base-catalog/build.sh`: one run of the builder, pixi for the conda packages, curl and unzip for the wheels, `base.lock`, `sbom.cdx.json`, `materialize` at `/opt/env` and `/opt/tools`, `warm-cache/`, `manifest.json`, `mksquashfs`, the SHA-256 file (B1 to B4).

## 3. Check, publication, and tests

- [x] 3.1 Write `scripts/base-catalog/check.sh` and `scripts/base-catalog/host-run.sh` (B5).
- [x] 3.2 Write `scripts/base-catalog/publish.sh` (B8).
- [x] 3.3 Write the fixture `scripts/base-catalog/smoke/pixi.toml` and lock it with pixi 0.86.0 for the two platforms.
- [x] 3.4 Write `scripts/base-catalog/test.sh`: two builds, another version, each refusal of the build, each check, one defect per check through a repack with a control, the snapshot assertion of the builder stage, and the publication against a fake of the AWS CLI (B6, B8).
- [x] 3.5 Run `test.sh` three times (B6).
- [x] 3.6 Fix the findings of the review rounds by class: the SHA-256 file bound to its image (`sha256-file.sh`), the PATH of the stage and of the host, the links with `..`, the rights of the containers, the packages and the hardlinks of the prefixes against the lockfile, the pair and the limit of `put-object` in the publication, the rows of the run summary, the room under the workspace, and the tests of each path (B1 to B9).

## 4. Workflow and documents

- [x] 4.1 Write `.github/workflows/base-catalog.yml`: `test` on each pull request and on each push to `main` on GitHub-hosted runners; `build` on a weekly schedule and on `workflow_dispatch` on the self-hosted builders; `publish` from a dispatch on `main` (B8, decision 8).
- [x] 4.2 Card C273 (user: yes, 2026-12-16): the `test` job and the weekly `build` are in 4.1.
- [ ] 4.3 After the merge: a maintainer dispatches the workflow by hand (Linus, decision 2); the first run on the real catalog is the weekly run or that dispatch. The lane cannot run it: a dispatch needs the workflow on the default branch, and the lane never publishes.
- [x] 4.4 Update `README.md` and `ARCHITECTURE.md` (B9).
- [x] 4.5 Run `openspec validate squashfs-base-catalog --strict` (B9).
