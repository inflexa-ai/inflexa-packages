# Tasks

## 1. Dependencies, parsing, and the recipe types

- [x] 1.1 Add the dependencies of `crates/inflexa-r-recipes` to the root `Cargo.toml` and the crate, and make sure that `cargo tree --target all -i openssl-sys` stays empty.
- [x] 1.2 Parse `PACKAGES` and `DESCRIPTION` with `deb822-fast` and `r-description`: the index records, the dependency relations, `NeedsCompilation`, `MD5sum`, `Remotes`, and the validation errors (exit code `2`).
- [x] 1.3 Write the serde types of `recipe.yaml` and serialize them with `serde-saphyr`, with the tests of the noarch recipe, the architecture recipe, the version mapping, and the conditional sources.

## 2. Resolution, SystemRequirements, and the overrides

- [x] 2.1 Resolve the closure over `Depends`, `Imports`, and `LinkingTo`, with the explicit sources first, the duplicate-name refusal, the unresolved-dependency error, and `Remotes`.
- [x] 2.2 Vendor each rule file of `rstudio/r-system-requirements`, match the `patterns` without regard to case, map a rule with a counterpart to `host`, `run`, and `build`, and report each matched rule without a counterpart.
- [x] 2.3 Add the overrides `V8`, `arrow`, and `systemfonts`, with the test of the SeedMatchR case.

## 3. The fetch layer, the channel, and the command

- [x] 3.1 Implement the `reqwest` and `git` fetch layer: the indexes, the tarballs (sha256, MD5 check, archive scan), the GitHub `DESCRIPTION`, the git `DESCRIPTION`, the GitHub commit and tag resolution, the CRAN `Archive` fallback, and the `src` entry of each source, which selects the fixed build set of a compiled package.
- [x] 3.2 Skip the packages that the channel has through the `repodata.json` of each subdir, with HTTP 404 as an empty subdir.
- [x] 3.3 Write the command `inflexa-r-recipes generate` with the exit codes `0`, `1`, `2`, and `4`, and the tests of the command (`--help`, usage errors, an invalid `r-sources.toml`).

## 4. Verification

- [x] 4.1 Run the tests with the recorded fixtures and the fake fetch layer through `bell-labs permit -- cargo test -p inflexa-r-recipes`, three times. Run the live tests by hand with `--ignored` and record their output. Not covered offline: `HttpFetch::github_file` and `HttpFetch::has_src`, the production readers of the GitHub `DESCRIPTION` and of the `src` entry, because their URLs are fixed to `https://api.github.com`; the fake serves the tests, and the live test `a_github_root_comes_from_the_contents_api` runs the production reader by hand.
- [x] 4.2 Run the generator on the real catalog and record that it ends with the `RPMM` error that names the packages that need it. Run it on `--github tacazares/SeedMatchR@2fc0c4fba31e7306377488ac8b4c81d6445df5e2`, and build the generated `r-v8` recipe with `rattler-build` on `linux-aarch64`.
- [x] 4.3 Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, and `openspec validate r-recipe-generator --strict`. Update `README.md`.
