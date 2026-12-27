## Why

The harness runs the installs of a project from a queue and reads the `--json` result of each step. Two facts are not there: which package a request became (`--github owner/repo` is `r-<name>`, and only the `DESCRIPTION` of the repository has the name), with the earlier request that it replaces, and whether an install stopped because another install changed the project (issue #121).

## What Changes

- The result of `install plan` has `requests`: one entry for each request of the command line.
- An error of `install activate` because the project changed has the class `project-changed`, in place of `io`. The exit code stays `1`.
- The report of `inflexa-r-recipes generate --json` has the text of the request next to `root`, because only the generator knows which repository gave which package.

No install selects another package.

## Capabilities

### Modified Capabilities

- `pkg-json-results`: `requests` of `planned`, and the class `project-changed`.
- `pkg-install`: the class of the second of two installs from one generation.
- `r-recipe-generator`: `request` in the report of `generate --json`.

## Impact

`crates/inflexa-pkg` (`install/plan.rs`, `install/activate.rs`, `project.rs`, `error.rs`, `output.rs`), `crates/inflexa-r-recipes` (`generate.rs`), and `README.md`. The two programs are in one image, thus they change together.
