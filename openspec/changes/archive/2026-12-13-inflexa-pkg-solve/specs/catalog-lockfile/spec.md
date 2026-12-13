# Spec Delta

## MODIFIED Requirements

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
