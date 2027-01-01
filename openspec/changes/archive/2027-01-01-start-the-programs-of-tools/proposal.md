# The programs of a tool start

## Why

A tool can install with `activated`, and no program of it starts (#213, F10). A script with `#!/usr/bin/env python3` or `#!/usr/bin/env perl` finds the interpreter of `default`, which does not have the modules of the tool, because `/opt/tools/bin` is the last folder of `PATH`. Real cases are `orthofinder`, `prokka`, `mlst`, and `busco`. The check of an install accepts each of them: it accepts each exit code, and it starts the programs with `/opt/tools/bin` first and no `default`.

## What Changes

- `materialize` writes the interpreter of `tools` into the first line of each script whose package requires this interpreter. A shell script that names `CONDA_PREFIX` gets this variable and the `PATH` of its tool. Each other script keeps its first line. The `PATH` of the session does not change.
- The check of an install starts the programs of `tools` with the `PATH` of a session and with `default` at its place.
- A program of `tools` that does not find its interpreter or a part that it loads is a failure. The main program of a requested tool stops the install, and each other one gives a warning.
- `tools` of the base has `setuptools`. Python 3.12 has no `distutils`, and some tools of bioconda import it and do not name `setuptools`. `quast` started before only with the `setuptools` of `default`.
- `check.sh` of the base makes a plot with `plot-vcfstats`, and loads `distutils` with the Python of `tools`.

## Impact

- Specs: `pkg-materialize`, `pkg-install`, `catalog-manifest`, `squashfs-base-catalog`. Code: `crates/inflexa-pkg` (`materialize/`, `install/check.rs`, `install/layer.rs`, `load_check.rs`).
- `FILES_SINCE` is 0.7.0. Thus a base of an older release gets no layer after the next release, until there is a new base.
