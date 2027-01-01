## ADDED Requirements

### Requirement: A script of `tools` has the environment of its tool
In the environment `tools`, `materialize` SHALL write a new first line into each script of `bin/` with an execute bit, also behind a link that stays in the prefix, when its interpreter is not in the prefix: `#!/usr/bin/env -S CONDA_PREFIX=<prefix> PATH=<prefix>/bin:${PATH} <the interpreter and its arguments>`. Thus `#!/usr/bin/env python3` finds the Python of the tool, and the `PATH` of the session does not change. The rest of the file, its mode, its path, and the file of `pkg-cache` SHALL stay as they are. The first line SHALL stay when the new one has more than 255 bytes, which is the limit of Linux, or when the old one has a backslash, a quote, `$`, or `#`, to which `env -S` gives another meaning. A script with an interpreter of the prefix SHALL stay as it is, and so SHALL each script of another environment.

#### Scenario: A script of tools gets the environment of its tool
- **WHEN** a package of `tools` has the script `bin/a` with the first line `#!/usr/bin/env python3`, and a link `bin/b` to such a script in `share/`
- **THEN** the two scripts have the new first line, each link is still a link, and the files of `pkg-cache` have the same bytes as before

#### Scenario: The same package in default
- **WHEN** `default` has the same package
- **THEN** its scripts have the first line of the archive
