## Why

An install can add a request to a project, or change its version. No command takes a request out, and a generation never changes, thus the only way out is a new project (issue #115). A person needs the way out when an old request blocks a new one, when a package must come from another source (`--conda X`, then `--pypi X`), and when a new release refuses an old request.

## What Changes

- `inflexa-pkg install plan` and `scripts/project-install.sh` take `--remove <name>`, alone or together with new requests, and with `--env <name>` for a named environment.
- When the project has no such request, or has it in more than one section, the install stops before the solve and lists the requests.
- A package that no request needs any more leaves the project. A package of the base comes back as the archive of the base, also when the project had another archive of the same version.
- A project keeps each archive that the base has only for another environment. Without this, a later install forgot the version of such a package, with and without `--remove`.
- The result of `activate` names each removed request, tells if its package stays and which request needs it, and names each other package that left or changed.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pkg-install`: the request `--remove`, its refusals, and what leaves, stays, and comes back.
- `pkg-fetch`: only the environment of the base that an environment starts from counts.
- `pkg-json-results`: the fields `removed`, `left`, and `changed` of the result `activated`.

## Impact

- `crates/inflexa-pkg`: `cli.rs`, `project.rs`, `fetch.rs`, `install/cli.rs`, `install/plan.rs`, `install/mod.rs`, `install/channels.rs`, `install/removed.rs`, `install/activate.rs`. In `solve/`, only the visibility of two helpers.
- `scripts/project-install.sh`, its test, and `README.md`.
- No change in the behavior of `solve/`, in the exit codes, and in the layout of a generation.
