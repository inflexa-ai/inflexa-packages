## MODIFIED Requirements

### Requirement: Tests of the build, the check, and the publication on a fixture
The repository SHALL provide `scripts/base-catalog/test.sh`, which SHALL need root and docker, SHALL build the `runtime-base` (`runtime` without its license texts) and `base-catalog` images of `images/Dockerfile`, and SHALL run each scenario of the requirements above on the fixture `scripts/base-catalog/smoke/` (an environment `default` with a Python and PyPI wheels and an environment `tools`) on the architecture of the docker daemon. Each image defect SHALL come from an image that `unsquashfs` and `mksquashfs` make from a good image (unpacking the good image once and mutating per-case `overlayfs` views packed with `mksquashfs -comp zstd`), and the same image without the defect SHALL pass each check. Independent defect cases MAY run in parallel in isolated per-case directories up to a bounded worker count, with deterministic output and full unmount and cleanup on exit. The publication SHALL run in `test.sh` against a fake of the AWS CLI that keeps the bucket in a directory. The assertion of the snapshot source of the `base-catalog` stage SHALL have one case with a variant of `images/Dockerfile` that names a live mirror. The PATH of the stage in the build SHALL have one case with a builder image that has programs named `curl` and `inflexa-pkg` in `/opt/env/bin`. Each script of the directory SHALL print its usage and exit with code `2` without its arguments.

#### Scenario: The fixture tests pass
- **WHEN** `scripts/base-catalog/test.sh` runs
- **THEN** it prints `ok:` for each scenario and each defect and exits with code `0`

#### Scenario: Defect cases share one unpacked base tree and stay isolated
- **WHEN** `scripts/base-catalog/test.sh` runs defect cases in parallel over a shared read-only unpacked base tree via per-case `overlayfs` mounts
- **THEN** an unmutated repacked image passes every check of `check.sh` (including hardlink preservation), each case retains its expected exit status and output assertion, no mutation alters the shared base tree, and all overlay and loop mounts and temporary files are removed on exit
