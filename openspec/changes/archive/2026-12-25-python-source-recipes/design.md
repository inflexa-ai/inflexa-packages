# Design

## Decisions

- **Our channel for all ten.** bioconda has six of them, but `default` must not have bioconda, and the lock must wait for the other four in each case.
- **One recipe file for each package, written by hand.** A generator for ten files is a cost with no use. `dag-plan` reads a directory of recipes and does not know who wrote them.
- **Platform packages, also for pure Python code.** `check_places` refuses `noarch: python`, because an installer then writes programs that `paths.json` does not name. A new `noarch` package also makes the build of `linux-aarch64` wait.
- **`run_constraints` names the requirements that are wheels.** `default` takes torch, scanpy, scvi-tools, cooler, and others from PyPI. A conda dependency on them would replace these wheels in the catalog. A constraint is true for a solver, and the index of the channel shows it. The gate reads it from there.
- **`macs3` takes `hmmlearn` from conda-forge.** The lock has a wheel of it on `linux-64`, but only `macs3` needs it, and PyPI has no wheel for `linux-aarch64`. When the lock takes `macs3` from the channel, the wheel leaves the lock.
- **A C extension must not disappear without an error.** `setup.py` of rpy2-rinterface leaves out its extensions when it cannot link against R. `RPY2_CFFI_MODE=API` makes this an error.
- **The gate takes the wheels from `pixi.lock`.** `gate-requirements` starts at the constraints and collects each package of the lock that these wheels need. It takes the requirements of an extra only when a requirement asks for the extra. With all extras, the nine packages other than cell2location brought 193 wheels and torch, and without them 33. The gate forbids the build of a source archive. No wheel that the ten recipes reach needs a package that the lock has only as a source archive. `load-check` imports only the top module of a package, thus the gate does not find each absent requirement. The test of the recipes refuses a constraint that has no wheel in the lock.

## Responsibility map

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| M1. Each recipe has one source: a `.tar.gz` of PyPI with a sha256 | `sources.rs` `read_recipe_source`, `cache_prep.rs` `fetch_verified_archive` | `each_python_recipe_has_one_pypi_archive_and_agrees_with_the_lock` | |
| M2. A published version is not built again | `dag_plan.rs` `compute_plan` | existing tests of `dag-plan` | |
| M3. No file of a built package runs by itself at the start of Python | `cache_prep.rs` `is_python_module_file` | `a_built_package_that_runs_code_at_the_user_is_refused` | |
| M4. No package writes through a link of another package in `site-packages` | `cache_prep.rs` `check_places` | the same test | |
| M5. The gate imports each built package with its requirements | `lock.rs` `gate_requirements`, `gate.sh packages` | `the_package_gate_gets_the_wheels_that_a_built_package_names`, and the local gate on arm64 (PR text). No run on linux-64 yet: the dry run before the publication does it | K9, K14 |
| M6. Two packages of the ten do not install the same file | the build scripts of the recipes. `materialize` refuses only a wheel that has a file of a conda package | the list of the files of the ten local packages | F1 |
| M8. A built package passes the gate with no row of `check-exceptions.toml`. The gate drops the rows of a PyPI package of the lock that it replaces, and refuses each other row | `lock.rs` `gate_exceptions`, `exceptions.rs` `refusal` | `the_package_gate_gets_the_wheels_that_a_built_package_names`, and the broken packages of `test.sh` | CI1 |
| M9. The lock obeys each bound of `run_constraints`: `pixi` does not read the bounds of a conda package on a wheel | the test, in CI | `each_python_recipe_has_one_pypi_archive_and_agrees_with_the_lock` | W2 |
| M10. A package has the license texts of the code in it | `license_file` of the recipe | the test of the recipes | K4, K6 |
| M11. `pip` writes no path of the build machine into a package. A comment in a generated C file of `ncls` still has one, and nothing reads it | the recipe installs the wheel by name, thus `pip` writes no `direct_url.json` | the list of the files of the ten local packages | K7 |
| M7. An R package run does not change | `gate_requirements` gives no line when no constraint is a wheel of the lock | the second assertion of the test of M5 | |

Copies and concurrency: the change adds no state. Access: the change adds no caller.

Questions for the user: none.
