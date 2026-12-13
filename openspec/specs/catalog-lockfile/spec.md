# catalog-lockfile Specification

## Purpose
Defines multi-architecture (`linux-64` and `linux-aarch64`) `pixi.lock` generation and verification with strict `default`/`tools` channel isolation, the `tools` R-package ban, and pull-request CI gates.

## Requirements

### Requirement: Strict channel isolation between `default` and `tools` environments
`pixi.toml` MUST configure `[workspace]` with `channels = ["conda-forge"]` only, attach `bioconda` exclusively to `[feature.tools]` (`channels = ["conda-forge", "bioconda"]`), and define `tools` with `no-default-feature = true` for `linux-64` and `linux-aarch64`. `inflexa-catalog check-lock` SHALL read `pixi.lock` with `rattler_lock` and enforce both the `tools` R-package ban (zero `r`, `r-*`, `_r-*`, or `bioconductor-*` conda packages on any platform) and a bounded HTTPS URL host and channel path allowlist on every locked package (`https://conda.anaconda.org/conda-forge/` in `default` and `tools`, `https://conda.anaconda.org/bioconda/` in `tools` only, and `https://files.pythonhosted.org/` for PyPI; `https://packages.inflexa.dev` is defined as an inactive constant until #7 activates it).

#### Scenario: Committed `pixi.lock` satisfies the `tools` R-package ban
- **WHEN** `inflexa-catalog check-lock --path pixi.lock` runs on the committed lockfile
- **THEN** it succeeds with exit code 0, confirming the `tools` environment contains zero `r`, `r-*`, `_r-*`, or `bioconductor-*` packages on any platform and every conda and PyPI URL matches the allowlist

#### Scenario: Any R package in `tools` or missing `tools` environment is rejected
- **WHEN** `check-lock` inspects a lockfile whose `tools` environment contains an `r`, `r-*`, `_r-*`, or `bioconductor-*` conda package on any platform, or omits the `default` or `tools` environment
- **THEN** `check-lock` fails with a non-zero exit code naming the offending package and platform or the missing environment

#### Scenario: Unallowlisted package URL host, channel, or non-HTTPS scheme is rejected
- **WHEN** `check-lock` inspects a lockfile with an edited conda host in `default`, an edited conda host in `tools`, a `bioconda` URL in `default`, an `http://` package URL, or an unallowlisted PyPI host
- **THEN** `check-lock` fails with a non-zero exit code naming the environment, platform, and disallowed URL

#### Scenario: Malformed lockfile is rejected cleanly
- **WHEN** `check-lock` inspects a file that `rattler_lock` cannot parse
- **THEN** `check-lock` fails with a non-zero exit code and escapes control characters in the parse error

### Requirement: Pull-request CI enforces `r-sources.toml` pins and `pixi.lock` freshness
GitHub Actions CI SHALL run `inflexa-catalog check-r-sources`, `pixi lock --check`, and `inflexa-catalog check-lock` on every pull request without committing lockfile changes back from CI. R packages join `pixi.toml` and `pixi.lock` once the R2 channel exists (#7).

#### Scenario: PR with stale `pixi.lock` or invalid `r-sources.toml` fails CI
- **WHEN** a pull request modifies `pixi.toml` without updating `pixi.lock` or adds an unpinned entry to `r-sources.toml`
- **THEN** CI fails before merge and writes no bot commit

#### Scenario: PR with matching `pixi.toml`, `pixi.lock`, and valid `r-sources.toml` passes CI
- **WHEN** a pull request updates `pixi.toml`, `pixi.lock`, and `r-sources.toml` consistently
- **THEN** all CI validation, lockfile check, and Rust workspace jobs pass
