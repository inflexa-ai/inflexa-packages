## ADDED Requirements

### Requirement: A script of `tools` has the interpreter of its tool
In the environment `tools`, `materialize` SHALL write the interpreter of the tool, `<prefix>/bin/<name>`, into the first line of each script of `bin/` with an execute bit, also behind a link that stays in the prefix, when the package of the script requires the package that has `bin/<name>`, directly or through other packages, or is this package. The name SHALL be the one that `env` looks for, also after `env -S`, else the file name of the path. The arguments SHALL stay, and the line SHALL have `/usr/bin/env` only with `-S`. Thus `#!/usr/bin/env python3` of such a package is `#!<prefix>/bin/python3`. A script whose package does not require the interpreter SHALL keep its first line, and finds the interpreter of the session: its author expects the one of the person. So SHALL a script with an interpreter of the prefix, a script whose new first line has more than 255 bytes, which is the limit of Linux, and each script of another environment. With a layer, the interpreter can be in the ready environment. A script whose interpreter is `sh`, `bash`, `csh`, or `tcsh`, and that names `CONDA_PREFIX` in its first 1 MiB, means the folder of its tool: its first line SHALL be `#!/usr/bin/env -S CONDA_PREFIX=<prefix> PATH=<prefix>/bin:${PATH} <the interpreter and its arguments>`, whatever its package requires, except when the old line has a backslash, a quote, `$`, or `#`, to which `env -S` gives another meaning. `materialize` SHALL look for no other variable, and SHALL change the `PATH` of no other script. With such a line, `env` starts also when the shell is absent, and ends with `127`. The rest of the file, its mode, its path, and the file of `pkg-cache` SHALL stay as they are. The record of the package in `conda-meta/` SHALL give each changed script its new sha256 as `sha256_in_prefix`, and its new size.

#### Scenario: A script of tools gets the interpreter that its package brings
- **WHEN** a package of `tools` requires a library that requires `python`, and has the script `bin/a` with the first line `#!/usr/bin/env python3`, and a link `bin/b` to such a script in `share/`
- **THEN** the two scripts have the first line `#!<prefix>/bin/python3`, also in a layer on a ready environment that has the Python, each link is still a link, the files of `pkg-cache` have the same bytes as before, and the record of the package has the sha256 and the size of each script as it is in the prefix

#### Scenario: The package does not require the interpreter
- **WHEN** `bcftools` requires `perl` and no `python`, another package brings a Python into `tools`, and `bcftools` has a script with the first line `#!/usr/bin/env python3`
- **THEN** the script keeps its first line, and starts with the Python of the session

#### Scenario: A shell script names CONDA_PREFIX
- **WHEN** `orthofinder` has the `bash` script `python $CONDA_PREFIX/bin/tools/list_tools.py`, and a session sets no `CONDA_PREFIX`
- **THEN** the script runs the file of `/opt/tools` with the Python of `/opt/tools`; AND so does a `tcsh` script of `psipred`; AND a `bash` script that does not name `CONDA_PREFIX`, and a Python script that names it, get no variable

#### Scenario: The same package in default
- **WHEN** `default` has the same package
- **THEN** its scripts have the first line of the archive
