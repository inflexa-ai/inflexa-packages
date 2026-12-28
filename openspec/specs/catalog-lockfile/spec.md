# catalog-lockfile Specification

## Purpose
Defines multi-architecture (`linux-64` and `linux-aarch64`) `pixi.lock` generation and verification with strict `default`/`tools` channel isolation, the `tools` R-package ban, and pull-request CI gates.

## Requirements

### Requirement: Strict channel isolation between `default` and `tools` environments
`pixi.toml` MUST configure `[workspace]` with `channels = ["conda-forge"]`, attach `https://packages.inflexa.dev` exclusively to `[feature.inflexa]` of `default`, attach `bioconda` exclusively to `[feature.tools]` (`channels = ["conda-forge", "bioconda"]`), and define `tools` with `no-default-feature = true` for `linux-64` and `linux-aarch64`. `inflexa-catalog check-lock` SHALL read `pixi.lock` with `rattler_lock` and enforce both the `tools` R-package ban (zero `r`, `r-*`, `_r-*`, or `bioconductor-*` conda packages on any platform) and a bounded HTTPS URL host and channel path allowlist on every locked package: `https://conda.anaconda.org/conda-forge/` in `default`, `build`, and `tools`; `https://packages.inflexa.dev/{noarch,linux-64,linux-aarch64}/<file>.conda` in `default` only (no port, userinfo, query, fragment, traversal, or percent-encoding); `https://conda.anaconda.org/bioconda/` in `tools` only; and, for PyPI, `https://files.pythonhosted.org/` and the CPU wheels of `torch`, `torchvision`, and `torchaudio`, `https://download-r2.pytorch.org/whl/cpu/<name>-<version>%2Bcpu-<...>.whl`, whose file name SHALL have no other percent escape. The index of a PyPI record SHALL be `https://download.pytorch.org/whl/cpu` for these wheels and `https://pypi.org/simple` for each other one, because `inflexa-pkg solve` gets the package of each user from the index of its record. Each environment with PyPI indexes SHALL have only `https://pypi.org/simple`: `inflexa-pkg solve` takes a package of an index in that list from the configured index. Each PyPI record SHALL be a wheel, also one that no environment names, because the build of the image refuses each record that is not a wheel: a Python package with no wheel gets a recipe in `python-recipes/`.

#### Scenario: Committed `pixi.lock` satisfies the `tools` R-package ban
- **WHEN** `inflexa-catalog check-lock --path pixi.lock` runs on the committed lockfile
- **THEN** it succeeds with exit code 0, confirming the `tools` environment contains zero `r`, `r-*`, `_r-*`, or `bioconductor-*` packages on any platform and every conda and PyPI URL matches the allowlist

#### Scenario: Public R2 channel URLs are accepted in `default` and rejected in `tools`
- **WHEN** `check-lock` inspects a lockfile containing `https://packages.inflexa.dev/linux-64/r-jsonlite-2.0.0-r46h1234_0.conda` or `https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda` in `default`
- **THEN** `check-lock` accepts those URLs; AND when any `https://packages.inflexa.dev/...` URL appears in `tools`, or uses an unknown subdir, traversal, query, fragment, `http://`, or non-`.conda` extension in `default`, `check-lock` exits non-zero naming the environment, platform, and disallowed URL

#### Scenario: Any R package in `tools` or missing `tools` environment is rejected
- **WHEN** `check-lock` inspects a lockfile whose `tools` environment contains an `r`, `r-*`, `_r-*`, or `bioconductor-*` conda package on any platform, or omits the `default` or `tools` environment
- **THEN** `check-lock` fails with a non-zero exit code naming the offending package and platform or the missing environment

#### Scenario: Unallowlisted package URL host, channel, or non-HTTPS scheme is rejected
- **WHEN** `check-lock` inspects a lockfile with an edited conda host in `default`, an edited conda host in `tools`, a `bioconda` URL in `default`, an `http://` package URL, or an unallowlisted PyPI host
- **THEN** `check-lock` fails with a non-zero exit code naming the environment, platform, and disallowed URL

#### Scenario: Malformed lockfile is rejected cleanly
- **WHEN** `check-lock` inspects a file that `rattler_lock` cannot parse
- **THEN** `check-lock` fails with a non-zero exit code and escapes control characters in the parse error

#### Scenario: Only the CPU wheels of torch, torchvision, and torchaudio come from the index of PyTorch
- **WHEN** `check-lock` inspects a lockfile with `https://download-r2.pytorch.org/whl/cpu/torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl`, or with the CPU wheel of `torchvision` or `torchaudio`
- **THEN** it accepts the URL; AND it refuses a file name without `+cpu`, another package, another directory of that host (for example `whl/cu130`), a source archive, a query, a port, userinfo, and another percent escape, and names the URL

#### Scenario: A PyPI record with a different index is rejected
- **WHEN** a PyPI record names an index that is not the one of its host, or an environment has a different or a second PyPI index beside `https://pypi.org/simple`
- **THEN** `check-lock` fails with a non-zero exit code and names the environment, and also the platform, the package, and the index when a record is wrong

#### Scenario: A source archive of PyPI is rejected
- **WHEN** the lockfile has a `.tar.gz` or a `.zip` file of `https://files.pythonhosted.org/`, in an environment or in no environment
- **THEN** `check-lock` fails with a non-zero exit code and names the URL

### Requirement: Each row of `check-exceptions.toml` is for an upstream package of `pixi.lock`
The tests of `inflexa-catalog` SHALL read the committed `check-exceptions.toml` with the reader of `inflexa-pkg` and compare each row with the committed `pixi.lock`. A row SHALL be refused when its prefix is not `/opt/env` (the environment `default`) or `/opt/tools` (the environment `tools`), when that environment does not have the package at the platform of the row, or when a conda package of that name comes from `https://packages.inflexa.dev` (also when a PyPI package has the same name). We build such a package, thus its failure gets a fix.

#### Scenario: Each committed exception is for an upstream package of the lock
- **WHEN** the tests of `inflexa-catalog` read the committed `check-exceptions.toml` and `pixi.lock`
- **THEN** each row names a package that its environment has at its platform and that we do not build

#### Scenario: An exception needs an upstream package of the lock at its platform
- **WHEN** a row names a package that only another environment or another platform has, a prefix that is not one of the catalog, or a package of `https://packages.inflexa.dev`
- **THEN** the validation fails, and it names the file, the package, the platform, and the problem

### Requirement: Pull-request CI enforces `r-sources.toml` pins and `pixi.lock` freshness
GitHub Actions CI SHALL run `inflexa-catalog check-r-sources`, `pixi lock --check`, and `inflexa-catalog check-lock` on every pull request without committing lockfile changes back from CI. These checks SHALL need no access to our channel.

#### Scenario: PR with stale `pixi.lock` or invalid `r-sources.toml` fails CI
- **WHEN** a pull request modifies `pixi.toml` without updating `pixi.lock` or adds an unpinned entry to `r-sources.toml`
- **THEN** CI fails before merge and writes no bot commit

#### Scenario: PR with matching `pixi.toml`, `pixi.lock`, and valid `r-sources.toml` passes CI
- **WHEN** a pull request updates `pixi.toml`, `pixi.lock`, and `r-sources.toml` consistently
- **THEN** all CI validation, lockfile check, and Rust workspace jobs pass

### Requirement: The base catalog has no GPU package
`pixi.toml` SHALL take `torch`, `torchvision`, and `torchaudio` from the CPU index of PyTorch (`https://download.pytorch.org/whl/cpu`), and `xgboost` from the CPU builds of `conda-forge`. `pixi.lock` SHALL have no package with the name `cuda-*`, `nvidia-*`, or `triton` on any platform, except `nvidia-ml-py`, a small Python module without a binary of NVIDIA that `scglue` needs. `openblas` SHALL be the `pthreads` build: with the OpenMP build and the OpenMP library of LLVM, a call of BLAS in R makes each forked process of `parallel::mclapply` crash.

#### Scenario: The committed lock has no GPU package
- **WHEN** the tests of `inflexa-catalog` read the committed `pixi.lock`
- **THEN** no environment has a GPU package on any platform, `default` has on each platform `torch`, `torchvision`, and `torchaudio` with the local version `cpu` and the CPU index of PyTorch, and `libopenblas` has a `pthreads` build

### Requirement: The lock takes the packages of the generated block from our channel, and nothing else
On each platform, `default` of `pixi.lock` SHALL have each package of the generated block at the version of its row and from `https://packages.inflexa.dev`, and no other package of that channel. Each other `r-*` package SHALL be `r-base` of `conda-forge`. The PyPI names of these packages SHALL be the ones of the block, and no wheel of the lock SHALL have one of these names.

#### Scenario: The committed lock and the block agree
- **WHEN** the tests of `inflexa-catalog` compare the committed `pixi.toml` and `pixi.lock`
- **THEN** the packages of our channel in `default`, their versions, and their PyPI names are the ones of the block on `linux-64` and `linux-aarch64`
