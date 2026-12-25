# Design

## Context

- `pixi` writes `index:` into the record of a wheel only when the index is not the one of the environment. `rattler_lock` gives each other record the first index of the environment.
- The record of the CPU wheel has the host `download-r2.pytorch.org`, `%2B` in the file name, and `version: 2.15.0+cpu`.
- `materialize` and `sbom` of `inflexa-pkg` take the raw last part of the URL as the name of the directory in `pkg-cache/wheels/`, also with `%2B`.

## Goals / Non-Goals

**Goals:** no GPU package in the catalog, and none in the project of a user who adds a package that needs `torch`.

**Non-Goals:** a GPU catalog (#105), a general allowlist of hosts, a mirror for the index of PyTorch.

## Decisions

### 1. The wheel of PyTorch, not `pytorch` of conda-forge

`pytorch 2.15.0` (`cpu_generic`) of conda-forge needs the OpenMP build of `openblas` and the OpenMP library of LLVM. With them, a forked R process crashes after a call of BLAS. The test is `crossprod`, then `parallel::mclapply` with 4 cores, on arm64, three runs each: the `pthreads` build gives 8 of 8 results, the OpenMP build gives 0 of 8 with a segmentation fault and exit code 0. With `openblas` pinned to `pthreads`, the solver goes back to `pytorch 2.5.1` and moves other libraries back. The MKL build exists for linux-64 only, and moves the BLAS of R to Intel MKL.

`xgboost` of conda-forge has CPU builds that do not need these. The wheel of `xgboost` on PyPI needs `nvidia-nccl-cu13`. `xgboost-cpu` of PyPI has the same files as `xgboost`, thus a user package that needs `xgboost` would install two owners of the same files.

### 2. The index is a constraint of uv

For each base package with its own index, the solver gets a constraint with the index and the specifier `>=0`, because `uv` ignores a constraint with no specifier. `uv` reads the index of a package from the requirements and the constraints of the manifest. A constraint is there in each tier, also when `torch` comes only from a request or from a dependency. The index on the root requirement of the base package does not cover these cases.

`torchvision` and `torchaudio` are in `pixi.toml` with the same index, thus the same rule covers them with no more code. Another package with a CUDA build on PyPI is not covered: `torchcodec` solves, its import fails (`libnvrtc.so.13`), and the `check` step of the install refuses it.

### 3. The rule compares with the indexes of the base lock

The configuration can name a mirror. Then no record of the base has an index of the configuration, and a comparison with the configuration would send each base package to PyPI. The base lock alone says which package has its own index.

A request for a version that the index of PyTorch does not have is a conflict. A silent CUDA build of 3 GB is the worse result.

### 4. One request to each index before the solve

`uv` takes HTTP 403 and 404, and also a login page with HTTP 200, for an index that does not have the package. Tier 2 then drops each base package of that index with exit code 0. This is so for the index of PyTorch and for PyPI: with a login page in place of PyPI, `inflexa-pkg` without this change and the project `[dependencies] polars = "*"` lose all the PyPI packages of the base.

The base says what each index has. Thus `solve` asks each index for the locked version of one base package that comes from it, before the solve, and nothing in the resolver decides this a second time. The configured indexes are one source, because `uv` takes a package from the first one that has it. The answer is in the cache of `uv`, thus the resolver does not ask again.

A mirror that does not have the locked version of that one package stops the solve too. The message names the index, the package, and the version.

## Responsibility map

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| T1. The committed lock has no GPU package, has the three packages of PyTorch for the CPU, and `openblas` is `pthreads` | `pixi.toml` | `scenario_committed_pixi_manifest_r_sources_and_lockfile_satisfy_contracts` | K1, K5 |
| T2. A base package of its own index comes only from that index, in each tier | `solve/pypi.rs` `own_index_requirements` | `scenario_pypi_base_package_of_its_own_index_comes_only_from_that_index` | K6 |
| T3. A mirror in the configuration keeps each other package | `solve/mod.rs` `base_indexes` | the same test: the base names an index that does not exist | |
| T4. A conda package whose name is the one of the wheel wins over the index. conda `pytorch` does not name `torch`, and is not covered | `CondaInstalledPackages`: a conda package is an installed package of `uv` | `scenario_pypi_base_package_of_its_own_index_comes_only_from_that_index`, the part with the conda package | N2 |
| T5. `check-lock` permits only the `+cpu` wheels of the three packages on the host of PyTorch | `lock.rs` `is_allowed_pypi_url` | `scenario_lock_accepts_only_the_cpu_wheels_of_torch_from_the_index_of_pytorch` | K1, T2 |
| T6. `lock-packages.py` and `inflexa-pkg` give one directory name | `NAME` and `wheel_cache_dir_name` | `wheel_cache_dir_name_matches_lock_packages_py_on_same_inputs` | |
| T7. Each failure of the CPU wheels in `elf-audit` has a row | `check-exceptions.toml` | `elf-audit` on an environment with the wheels, on the two platforms | |
| T8. An index that does not list a base package that comes from it stops `solve`, for the own index and for the configured indexes | `solve/pypi.rs` `require_package_lists` | `scenario_pypi_base_package_of_its_own_index_comes_only_from_that_index`, HTTP 403, 404, a page with HTTP 200, and a list without the locked version, for the two indexes | K2, D2, R3 |
| T9. A PyPI record of the lock names only the index of its host, and each environment has only the index of PyPI | `lock.rs` `verify_lock_str` | `scenario_lock_accepts_only_the_cpu_wheels_of_torch_from_the_index_of_pytorch` | D1, D3 |
| T10. The package gate takes a wheel from the index of its record | `lock.rs` `gate_requirements` | `the_package_gate_gets_the_wheels_that_a_built_package_names` | |
| T11. `fetch-cache` takes the `%2B` of a file name, and no other percent escape | `dag_common.rs` `url_filename` | `fetch_cache_takes_a_wheel_with_an_encoded_local_version` | |
| T12. The environment of the package gate has the `libGL.so.1` that `cell2location` needs through `opencv-python` | `python-recipes/cell2location/recipe.yaml` `run` | `gate.sh packages` with `cell2location`. A pull request skips this gate | R4 |

Access and concurrency: the change adds no caller and no operation that runs beside another. Copies: none.

Questions for the user: none.
