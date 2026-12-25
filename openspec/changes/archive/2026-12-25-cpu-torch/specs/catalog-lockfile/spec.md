## MODIFIED Requirements

### Requirement: Strict channel isolation between `default` and `tools` environments
`pixi.toml` MUST configure `[workspace]` with `channels = ["conda-forge"]` (plus `"https://packages.inflexa.dev"` once R packages join `pixi.toml` after cold bootstrap), attach `bioconda` exclusively to `[feature.tools]` (`channels = ["conda-forge", "bioconda"]`), and define `tools` with `no-default-feature = true` for `linux-64` and `linux-aarch64`. `inflexa-catalog check-lock` SHALL read `pixi.lock` with `rattler_lock` and enforce both the `tools` R-package ban (zero `r`, `r-*`, `_r-*`, or `bioconductor-*` conda packages on any platform) and a bounded HTTPS URL host and channel path allowlist on every locked package: `https://conda.anaconda.org/conda-forge/` in `default`, `build`, and `tools`; `https://packages.inflexa.dev/{noarch,linux-64,linux-aarch64}/<file>.conda` in `default` only (no port, userinfo, query, fragment, traversal, or percent-encoding); `https://conda.anaconda.org/bioconda/` in `tools` only; and, for PyPI, `https://files.pythonhosted.org/` and the CPU wheels of `torch`, `torchvision`, and `torchaudio`, `https://download-r2.pytorch.org/whl/cpu/<name>-<version>%2Bcpu-<...>.whl`, whose file name SHALL have no other percent escape. The index of a PyPI record SHALL be `https://download.pytorch.org/whl/cpu` for these wheels and `https://pypi.org/simple` for each other one, because `inflexa-pkg solve` gets the package of each user from the index of its record. Each environment with PyPI indexes SHALL have only `https://pypi.org/simple`: `inflexa-pkg solve` takes a package of an index in that list from the configured index.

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

## ADDED Requirements

### Requirement: The base catalog has no GPU package
`pixi.toml` SHALL take `torch`, `torchvision`, and `torchaudio` from the CPU index of PyTorch (`https://download.pytorch.org/whl/cpu`), and `xgboost` from the CPU builds of `conda-forge`. `pixi.lock` SHALL have no package with the name `cuda-*`, `nvidia-*`, or `triton` on any platform, except `nvidia-ml-py`, a small Python module without a binary of NVIDIA that `scglue` needs. `openblas` SHALL be the `pthreads` build: with the OpenMP build and the OpenMP library of LLVM, a call of BLAS in R makes each forked process of `parallel::mclapply` crash.

#### Scenario: The committed lock has no GPU package
- **WHEN** the tests of `inflexa-catalog` read the committed `pixi.lock`
- **THEN** no environment has a GPU package on any platform, `default` has on each platform `torch`, `torchvision`, and `torchaudio` with the local version `cpu` and the CPU index of PyTorch, and `libopenblas` has a `pthreads` build
