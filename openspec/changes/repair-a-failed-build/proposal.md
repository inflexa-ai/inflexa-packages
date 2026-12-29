# Proposal

## Why

A person asks for `rstanarm`, and the compiler stops. The last line is "`rattler-build` failed for `r-rstanarm` (exit status: 1): its log is above". It gives no cause and no next step, and the person gives up.

`rstanarm` fails because its published recipe replaces `src/Makevars` with a copy for an older `rstan`. Other packages fail because they use a library that they do not declare and that no `#include` shows (`Rhpc` links `-llzma`).

## What Changes

- `install build` finds the cause of a failed build in its log. The result has the package, the cause, the possible repairs, and a message with the next step. It has no text of the log.
- A repair is one of three: one library of our own table, one R package that the package uses and does not declare, or our own build script in place of the one of the published recipe.
- An R package comes in on its own only when the project has it already. Else the caller selects it.
- With exactly one possible repair, the install plans and builds again on its own. It does a maximum of 3 builds of a package, and it stops when the same cause comes back.
- With more than one, the install stops. The caller selects one with `--repair`.
- `project.toml` of the new generation keeps the repairs, and the next install uses them.
- A build with no output for 60 minutes stops.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-install`: the cause of a failed build, the repair, and its store.
- `pkg-json-results`: the outcome `not-built`, and the repairs in `planned` and `activated`.
- `r-recipe-generator`: `--repair`, and its report.

## Impact

- `crates/inflexa-r-recipes`: `generate.rs`, `cli.rs`, `sysreqs.rs`, and a table of the names that a linker and `pkg-config` use.
- `crates/inflexa-pkg`: `error.rs` (one list of the exit codes), `project.rs`, `install/plan.rs`, `install/build.rs`, `install/activate.rs`, `cli.rs`, and a new exit code 7.
- `scripts/project-install.sh`: the rounds of `plan` and `build`.
