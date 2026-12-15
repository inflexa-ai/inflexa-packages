## ADDED Requirements

### Requirement: Regression of the scanpy, anndata, and numpy conflict
`inflexa-pkg solve` SHALL solve, or explain before any download, the request that the old package store refused: a base catalog with `pandas 2.3.3` and `numpy 2.5.5`, and a plan that adds `scanpy`, `anndata 0.13.2`, `h5py`, `contourpy`, and `matplotlib`, where `anndata 0.13.2` needs `numpy ==2.5.2`. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: The plan solves onto one numpy
- **WHEN** `project.toml` requests the plan with `anndata ==0.13.2`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `numpy` (`2.5.2`) and one `matplotlib`, and no archive is downloaded

#### Scenario: A pinned numpy gives the chain
- **WHEN** `project.toml` requests the plan and pins `numpy ==2.5.5`
- **THEN** `solve --json` exits `3`, writes no lockfile, downloads no archive, `conflict.chain` holds exactly `anndata` (`==0.13.2`) and `numpy` (`==2.5.5`) with the source `project`, and `suggestion` is `relax-pin`

#### Scenario: A re-solve keeps no state from the earlier lock
- **WHEN** a `project.lock` from a solve of `pandas ==2.3.3` and `matplotlib ==3.11.2`, with `numpy 2.5.5`, exists at the `--output` path, and `project.toml` then requests the plan and `pandas ==2.3.3`
- **THEN** `solve --json` exits `0`, the new `project.lock` holds `numpy 2.5.2` and `matplotlib 3.11.1`, and it is equal to the lock that the same request writes where no earlier lock exists
