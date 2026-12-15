# Tasks

## 1. The output contract

- [x] 1.1 Add `schemars` (derive) to `inflexa-pkg` and `jsonschema` (no default features) as a dev-dependency. Verify that `cargo tree -p inflexa-pkg -e normal -i openssl-sys` finds nothing.
- [x] 1.2 Add `OutputArgs` (`--json`, `--json-schema`) to each subcommand, `Versioned<T>`, `ErrorReport`, and `CliOutput`, and move `main` to write both streams. Verify in `tests/cli_and_config.rs`: the schema case of each subcommand without the required arguments (J3), the usage error results (J5, J6), and the unchanged help and version tests.

## 2. The results of `materialize`, `sbom`, `load-check`, and `elf-audit`

- [x] 2.1 Derive the results of `materialize` and `sbom` and render their text reports from them. Verify with a `--json` success case of each, validated against its schema (J1, J2), and the unchanged text tests.
- [x] 2.2 Move the failures of `load-check` and `elf-audit` into their results, and keep the error text. Verify with a `--json` success case and a failure case of each (J5, J6), and the unchanged text tests.

## 3. The result of `solve`

- [x] 3.1 Write `explain` (decision 3) and `SolveConflict::new` (decision 4), with unit tests of `explain` on a fake solve closure: minimality, order, an empty set when `fixed` fails, and the derivation of the final set.
- [x] 3.2 Give each conflict producer its `root`, `chain`, `reason`, and `suggestion` (S5, S6). Verify with the Tier 4 PyPI, conda, Tier 3 environment, exact pin, `stale_lock`, network error with a credential in the R2 URL, and R ban cases with `--json` (S4, S8, J7), and zero wheel downloads (S7).
- [x] 3.3 Make the Tier 2 entries flat with `version`, `reason`, and `needed_by` (S1, S2, S3). Verify with the Tier 2 PyPI, conda, and overlap (`base.lock`) cases with `--json`, one case run twice (S9), and the unchanged text lines of the existing Tier 2 tests.

## 4. Documents

- [x] 4.1 Document `--json` and `--json-schema` in `README.md`. Verify that `openspec validate pkg-json-results --strict` passes.
