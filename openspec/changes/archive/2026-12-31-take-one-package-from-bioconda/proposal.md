# Take the one requested package from bioconda

## Why

`--pypi mappy` stops on each platform, and `--pypi edlib` stops on linux-aarch64 (#196). PyPI has only their source archives, and no package of conda-forge solves. bioconda has the two (`mappy`, and `edlib` as `python-edlib`). `ARCHITECTURE.md` says to take no Python package from bioconda. The reason of this rule is its old R packages, which must never reach an analysis. One requested Python package brings none of them.

## What Changes

- When PyPI and the channels of `default` give no solution for a new `--pypi` request, `install plan` offers the archives of this one package from bioconda to the solver. No channel of an environment changes, thus each dependency still comes from the channels of `default`, from PyPI, or from the project.
- An R package, a package that needs R, and an archive with no Python package are never offered.
- bioconda can have the package under another name. Then only the SHA-256 of a file of PyPI is a proof.
- The results of `plan` and `activate` name the channel of each package that comes from conda.
- `ARCHITECTURE.md` has the new limit of the rule.

## Impact

- Spec: `pkg-install`. Code: `crates/inflexa-pkg/src/install/` (`plan.rs`, `from_conda.rs`, `channels.rs`), `project.rs`, `config.rs`, `solve/pypi.rs`, and `crates/inflexa-catalog/src/conda_names.rs`.
- The value in `from-pypi` of `project.toml` is now the complete PyPI request. No release has this table.
- `--conda <name>` never takes a package of bioconda.
