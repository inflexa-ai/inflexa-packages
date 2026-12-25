## Why

After an install, `check` loads each new Python module and R package and starts each new program, also of the dependencies. One failure stops the install. `snakemake` works (it ran a workflow and gave the correct file), but the install stops, because three dependencies do not load alone: `gitpython` wants the program `git`, `slack-sdk` wants the optional `aiohttp`, and `pulptest`, the self-test of `pulp`, runs into the time limit. The user sees tracebacks of packages that nobody asked for, and has no way past the check. The user decided (2026-12-25): a failure in a dependency that nobody asked for is a warning.

## What Changes

- A failure of a dependency that comes from a public channel or from PyPI gives a warning, and the install goes on.
- A failure still stops the install when the package was requested, when we built it (in the project, or in the Inflexa channel), or when the base has a package of that name.
- A warning is one line: the environment, the package, what did not load, and the cause. It has no traceback.
- The JSON results of `check` and `activate` have the warnings in the field `warnings`.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pkg-install`: which failures of `check` stop the install, and the warnings in the results of `check` and `activate`.
- `pkg-json-results`: the field `warnings` of the results `passed` and `activated`.

## Impact

- `crates/inflexa-pkg`: `install/check.rs`, `install/table.rs`, `install/plan.rs`, `install/activate.rs`, `load_check.rs`, `error.rs`.
- No change in `scripts/project-install.sh`, in `solve/`, and in the exit codes. The new JSON fields are additions.
