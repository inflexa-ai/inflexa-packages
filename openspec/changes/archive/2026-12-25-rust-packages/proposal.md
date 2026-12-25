# Change: Install R packages with Rust code

## Why

`inflexa-r-recipes` has no `conda-forge` counterpart for the rule `rust`, thus `install plan` stops for each compiled R package with Rust code. No other rule stops so many packages: 104 of the 184 compiled CRAN packages that the stop refuses (`linux-aarch64`, 2026-12-25).

The free text of `whisker` stops more packages than Rust: its title has `{{mustache}}`, and the generator refuses each `DESCRIPTION` with a Jinja delimiter. `whisker` is in the hard dependencies of 327 CRAN packages.

## What Changes

- A Jinja delimiter in `Title` or `Description` becomes plain text in the recipe. Each other field keeps the refusal.
- The rules `rust`, `xz`, and `odbc` get a counterpart: `${{ compiler('rust') }}` and `xz` in `build`, and `unixodbc` in `host`.
- The rule `rust` also gives `xz`. Most Rust packages have their crates in `vendor.tar.xz`, but few of them name `xz`.
- A package that needs Rust takes no published recipe, because some of these recipes are older than the Rust code.
- A noarch package gets no build tool, and the report names the requirement.
- The script of such a recipe unsets `CARGO_BUILD_TARGET`. The Rust compiler package of `conda-forge` sets it, and Cargo then writes to `target/<triple>/release`, where the `Makevars` of the packages do not look. The script then sets `LIBRARY_PATH` to `$PREFIX/lib`, because Cargo does not read `LDFLAGS` and `clarabel` links BLAS and LAPACK of `host`.
- The container test of the project install gets a case with a Rust package.

`odbc` is in this change because `ggsql`, a CRAN package that downloads its crates, needs `odbc` too.

## Out of Scope

- Rust packages in the base catalog.
- A cache of crates between two installs.
- `libclang`, which only `roxigraph` needs together with `rust`.
- A license `MPL` with no version, which stops `gadjid`.

## Impact

- Affected files: `crates/inflexa-r-recipes` (`dcf.rs`, `sysreqs.rs`, `run_exports.json`, `builder.rs`, `generate.rs`, tests), `scripts/project-install/test.sh`, `README.md`.
- Affected spec: `r-recipe-generator`.
- No recipe of `r-lock.json` changes, because no package of the lock matches one of the three rules.
