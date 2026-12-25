# Design

## Facts from real builds

Each build ran in the pinned `provisioner` image on `linux-aarch64`, with the Docker flags of `install build`.

| Recipe of `heck` | Result |
| --- | --- |
| `compiler('rust')` alone | `tar (child): xz: Cannot exec` |
| `compiler('rust')` and `xz` | `ld: cannot find -lheck` |
| `compiler('rust')`, `xz`, `unset CARGO_BUILD_TARGET` | builds in 43 s |

`clarabel` with `compiler('rust')`, `xz`, and the unset fails with `ld: cannot find -lblas`. With `export LIBRARY_PATH="$PREFIX/lib"` it builds and solves.

`r-gifski` with its published recipe (`rust`, no `xz`) fails with `xz: Cannot exec`, and builds with `xz`.

## Decisions

1. **`compiler('rust')`, not the package `rust`.** The activation of `rust_<platform>` sets `CARGO_TARGET_<TRIPLE>_LINKER` to `$CC` of the recipe. The package `rust` alone has no activation, and Cargo then calls the first `cc` of `PATH`, which is the one of the `provisioner` image.
2. **`unset CARGO_BUILD_TARGET` in the script.** The build is always native, thus Cargo needs no target. An empty value is an error for Cargo.
3. **`xz` is a part of the rule `rust`.** The rule `xz` matches 30 of the 104 packages, but almost all of them unpack a `.tar.xz`. `xz` is not in the fixed build set, because that changes each compiled recipe of the catalog.
4. **No change of the build container.** It has a network connection. Cargo downloads the crates of `r-rust/hellorust` from crates.io, as for most packages of GitHub, and `ggsql` gets its crates from its GitHub release. The container test uses `hellorust`, because `ggsql` compiles DuckDB for about 40 minutes.
5. **A space inside the delimiter.** `rattler-build` has no escape in a plain string, and a `{% raw %}` block is itself a template that the text could close. With a space after each `{` that starts a delimiter, no delimiter stays, also in `{{{`. A real render shows `${{ env.get('HOME') }}` as `/tmp`, and the changed text as itself.
6. **No published recipe for a package with Rust code.** 5 of the 104 packages have one. The recipes of `eulerr`, `datefixR`, and `WebGestaltR` are older than the Rust code and have no compiler. The script of `b64` needs a patch that does not apply to the version of CRAN. The recipe of `salso`, as the one of `gifski`, does not name `xz`. None of them has a library that the rules do not give. One rule covers each case, and each recipe with Rust then has the same script. The recipe of `clarabel`, which is not one of the 104, is correct, and decision 8 gives what its script gives.
7. **A noarch package gets no build tool.** `rextendr` calls Cargo at run time only. A Rust compiler for its build is a download of 194 MB with no use. The report keeps the note.
8. **`LIBRARY_PATH` in the script.** Cargo links a `cdylib` itself. It takes the C compiler of the recipe, but not `LDFLAGS`, thus the linker does not look in `$PREFIX/lib`. GCC reads `LIBRARY_PATH` after each `-L`. `RUSTFLAGS` is not a general answer: the `Makevars` of `clarabel` sets it again. `rattler-build` starts the script with a clean environment, thus no value of the caller is there to keep (measured with `docker run -e LIBRARY_PATH=/caller`: the script sees no variable).

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| M1 | A compiled package that needs Rust gets the Rust compiler in `build`, and nothing in `host` or `run` | `sysreqs.rs`, `COUNTERPARTS` | `builder.rs`, unit; container case `rust`: no `rust` package in the lock of the project |
| M2 | Each recipe with a Rust compiler from the rules has `xz` in `build` | `sysreqs.rs`, `COUNTERPARTS` | `builder.rs`, unit |
| M3 | Cargo writes to `target/release`: the script unsets `CARGO_BUILD_TARGET` before `R CMD INSTALL` | `builder.rs`, `build_script` | `builder.rs`, unit; container case `rust` |
| M4 | Cargo links with the C compiler of the recipe | the activation of `compiler('rust')` | measured one time with `cargo rustc -- --print link-args`: `aarch64-conda-linux-gnu-cc`, and the `cc` of `PATH` is another one |
| M5 | A requirement with no counterpart still stops before the build | `install/sources.rs`, `refuse_unmapped` | `tests/install.rs` (exists) |
| M6 | A library in `host` alone has `run_exports` in each build | `sysreqs/run_exports.json` | `each_library_in_host_alone_has_run_exports_in_each_build` (exists) |
| M7 | No recipe of the catalog changes | no package of `r-lock.json` matches `rust`, `xz`, or `odbc`, and no noarch package of it matches a rule that gives only build tools | measured one time |
| M8 | No Jinja delimiter of `Title` or `Description` reaches the recipe | `dcf.rs`, `plain_text` | `dcf.rs`, unit, with each text of up to five characters; `tests/generate.rs` |
| M9 | Each other field with a delimiter fails the run | `dcf.rs`, `refuse_template` | `dcf.rs`, unit; `tests/generate.rs` (exists) |
| M10 | A package that needs Rust takes no published recipe | `generate.rs`, `takes_published` | `tests/published.rs` |
| M11 | A noarch package gets no build tool, and the report names the rule | `sysreqs.rs`, `map_system_requirements` | `sysreqs.rs`, unit |
| M12 | Cargo finds the libraries of `host`: the script sets `LIBRARY_PATH` before `R CMD INSTALL` | `builder.rs`, `build_script` | `builder.rs`, unit; container case `rust`: `clarabel` links BLAS and LAPACK |

Access, copies, and concurrency: the change adds no action of a caller, no copy of state, and no concurrent operation.

## Questions for the user

None.
