# Design

## Context

- `run_args` returns `Result<Option<String>>`. `main` prints the `Ok` text to stdout, and the `Err` text to stderr with the exit code of the error. A Tier 4 conflict with `--json` needs a result on stdout and exit `3` at the same time, thus the return shape of `run_args` changes.
- `PkgError::Conflict { environment, platform, detail }` holds only text. Its producers are the conda Tier 4 check and the conda final solve (`solve/conda.rs`), the PyPI Tier 4 check and `map_resolve_error` (`solve/pypi.rs`), and the R ban of `tools` (`solve/mod.rs`).
- `DroppedReport` holds the names of the dropped packages of one environment, platform, and ecosystem. It holds no version and no reason.
- `load-check` and `elf-audit` return their failures only as the text of `PkgError::LoadCheck` and `PkgError::ElfAudit`.
- Probe of the solvers at the pinned versions:
  - `uv-resolver` 0.0.107 keeps the PubGrub derivation tree private (the field `NoSolutionError.error`, and the type `PubGrubPackage` is `pub(crate)`). The public surface is the report text (`Display`) and `NoSolutionError::packages()`, the names in the derivation.
  - `rattler_solve` 15.0.0 flattens the resolvo conflict to one string (`SolveError::Unsolvable(Vec<String>)`). The `resolvo` 0.13 `ConflictGraph` is public, but the code that `rattler_solve` uses to build the resolvo problem from match specs is private.
  - The texts, from the Tier 4 fixtures of `tests/solve_local.rs`:

    ```text
    Because all versions of legacy-pkg depend on numpy>=2.0,<2.2 and you require legacy-pkg==1.0.0, we can conclude that you require numpy>=2.0,<2.2.
    And because you require numpy>=2.3, we can conclude that your requirements are unsatisfiable.
    ```

    ```text
    The following packages are incompatible because they require conflicting versions of core
    ├─ (A) core >=2.0 can be installed with any of the following options:
    │  └─ core 2.0.0
    └─ old-only >=1.0 cannot be installed because there are no viable options:
       └─ old-only 1.0.0 would require
          └─ core <2.0.0, which cannot be installed because there are no viable options:
             └─ core 1.0.0, which conflicts with core >=2.0 (A)
    The conflict comes from these requested packages:
    └─ old-only >=1.0 conflicts with core >=2.0
    ```

## Goals / Non-Goals

**Goals:**

- One owner for each result: the Rust result type. The JSON, the JSON Schema, and the text report come from it.
- The chain and `needed_by` as data from public solver APIs only (answer 1).

**Non-Goals:**

- The transitive links of the derivation as data (answer 1). `reason` holds them as the solver gives them.
- A change to the text output without `--json`.

## Decisions

### 1. The result types own the JSON and the schema

Each subcommand has one result enum, internally tagged by `outcome`, that derives `serde::Serialize` and `schemars::JsonSchema`. Each enum has an `error` variant with one shared `ErrorReport`. `--json` serializes the enum. `--json-schema` prints `schemars::schema_for!` of the same enum. The text report is a method of the success type. Thus the JSON and its schema cannot drift, and a test validates each real output against the printed schema.

The field `"schema": 1` comes from a wrapper `Versioned<T>` with `#[serde(flatten)]`. Its field is a unit type that serializes as `1` and has the schema `const: 1`.

Alternative: schemas written by hand as JSON files. Then two owners describe one shape, and only the tests find a drift.

`schemars` 1.2.3 is in `Cargo.lock` already (through `rattler`). The change adds the `derive` feature (`schemars_derive`). The tests use `jsonschema` with `default-features = false` as a dev-dependency, so that the release binary gets no new network or TLS code.

### 2. The CLI returns stdout, stderr, and the exit code

`run_args` returns `CliOutput { stdout, stderr, code }`. `main` writes both streams and exits with `code`. Each subcommand returns `Result<Summary, PkgError>`, and one function per subcommand maps it to the result enum:

- `Ok` gives the success outcome.
- `PkgError::Conflict` (solve), `PkgError::LoadCheck`, and `PkgError::ElfAudit` give the outcomes `conflict` and `failed`. These variants hold their data, and their `Display` renders the same text as today.
- Each other `PkgError` gives the outcome `error`.

| Case | stdout | stderr | code |
| --- | --- | --- | --- |
| success, text | the report | empty | 0 |
| success, `--json` | the JSON result | the report | 0 |
| failure, text | empty | the error text | `PkgError::code` |
| failure, `--json` | the JSON result | the error text | `PkgError::code` |

`PkgError::code` is the one owner of the exit code, and `main` exits with it. The error class comes from it: `usage` for `2` and `5`, `network` for `4`, `io` for the others (`1`). `message` is the `Display` text of the error, the text of stderr. A configuration error names the position of an entry (`default.pypi_indexes[0]`) and the reason, and it does not quote the entry. It does not append the text of a third-party error that quotes its input (rattler `ParseChannelError`), and it does not print the scheme, because the scheme of `alice:pw@host` is the user name. A TOML error of the channel configuration gives only its line and column, because the parser quotes values and source lines, and the channel configuration holds URLs with credentials. A TOML error of `project.toml` keeps the parser message: the manifest accepts no URL (`project.rs` rejects a URL spec). The `Display` of each `PkgError` also applies one best-effort rule to the text of a third party (an HTTP client, a child process, a solver): after each `://`, the text up to the next whitespace or control character is one URL, and the text before its last `@` becomes `********`. The JSON fields of third-party text (`detail`, `target`, `file`, `reason`) get the same rule. The rule does not find a credential in text without `://` or in a query. Before this change, a configuration error printed a URL with its credentials (`config.rs` `parse_pypi_index_url`). `target` is the path of `PkgError::Io` and the target of `PkgError::Network`. The R2 target becomes `Channel::canonical_name()`, the channel URL with the credentials redacted, also in the text.

A usage error comes from `clap` before the flags exist. Thus `run_args` looks for the token `--json` in the raw arguments, and gives the error result when it finds it. The error result has the same shape for each subcommand, thus it validates against each schema.

`--json` and `--json-schema` are flags of each subcommand (one flattened `OutputArgs`). A required argument gets `required_unless_present = "json_schema"`. `MaterializeArgs::pkg_cache` becomes an `Option`, and `execute_materialize` gives a usage error when it is absent.

A conflict result names `--output` as `stale_lock` when a file exists at that path (answer 4). `solve` writes no file on a conflict, thus that file is the lock of an earlier solve.

### 3. The minimal requirement set (`chain` and `needed_by`)

The direct requirements of a solve are the project requirements of the environment and ecosystem (source `project`) and, in Tier 1 and Tier 2, the unused catalog packages as name-only requirements (source `base.lock`). Answer 1 asks for a set of these, as the solver saw them.

QuickXplain (Junker, 2004) finds a minimal subset `C` of the candidates such that `fixed + C` cannot solve:

```text
explain(fixed, candidates):
    if solve(fixed) fails: return []
    return qx(fixed, false, candidates)

qx(base, added, candidates):
    if added and solve(base) fails: return []
    if len(candidates) == 1: return candidates
    split candidates into c1 (first half) and c2
    d2 = qx(base + c1, c1 not empty, c2)
    d1 = qx(base + d2, d2 not empty, c1)
    return d1 + d2
```

The result is minimal because one more requirement never makes a failed solve succeed (monotone). It needs O(k log(n/k)) solves for a set of size k from n candidates. A linear deletion filter needs n solves, and the base catalog has hundreds of packages. Then one more solve of `fixed + C` gives `reason`, the derivation of that set. The result keeps the order of the candidates. The project requirements are in the order of `ProjectManifest`, which reads each section into a sorted map: thus the order is by name.

| Use | `fixed` | candidates |
| --- | --- | --- |
| Tier 4 | none | the project requirements |
| Tier 2, the dropped package `x` | `x` | the project requirements, then the kept catalog packages |
| A final solve that fails after Tier 2 | none | the project requirements, then the kept catalog packages |

The final solve uses a set that a Tier 2 trial already solved, and the solvers are deterministic, thus that row is not expected. It uses the same function, so that each `Conflict` has a chain.

One generic function holds the algorithm. It takes an async solve closure that returns `Ok(None)` on success, `Ok(Some(derivation))` when the requirements cannot solve, and `Err(PkgError)` on an operational failure (network, metadata). An `Err` stops the algorithm and becomes the error of the run, as today. Thus conda (resolvo, sync) and PyPI (uv, async) use the same code.

The conda layer of a PyPI solve is not a direct requirement of the PyPI root. When it causes a drop or a conflict, the set can be empty, and `reason` names the conda package.

### 4. The suggestion

- `relax-pin`: a requirement of the chain pins one exact version: a conda `==<version>` alone or in an AND group, an OR group whose branches each pin, or a PEP 440 clause `==` without a wildcard or `===`. A URL requirement is not a pin: the manifest does not accept one.
- `replace-or-remove`: else, exactly one requirement of the chain has the source `project`, alone or with `base.lock` requirements. A named environment cannot separate a project package from the base catalog. For a PyPI chain, the conda layer is fixed and not a candidate, thus a conflict with it also gives this value.
- `named-environment`: else, the chain holds two or more requirements. By minimality, each of them solves alone, thus Tier 3 can separate them.
- null: else.

`SolveConflict::new` computes `solver` (from the ecosystem) and `suggestion` (from the chain), so that each has one owner. The two fields are private, thus no other code can set them.

### 5. Tier 2 drops are flat entries

`DroppedReport` becomes one entry for each package: `name`, `version` (the base lockfile version), `ecosystem`, `environment`, `platform`, `reason`, `needed_by`. The order is the order of the solve. The text report groups consecutive entries by environment, platform, and ecosystem and prints the same line as today.

### 6. The R ban of `tools`

The R ban is a policy check on the solved records, not a solver failure. Its conflict has the R package and its version in `reason`, an empty `chain`, and the suggestion null.

## Risks / Trade-offs

- [The extra solves make a conflict and a drop slower] → O(k log(n/k)) solves for each. The conda solves use the repodata that the run fetched before the first solve. A PyPI solve of a subset can select a version that the first solve did not read, and then it fetches that metadata from the same indexes with the same credentials. #36 asks for a Tier 4 exit within seconds, and its test measures it. The Tier 2 explanation also runs without `--json`, because one solve path serves both outputs. Measurement on the base catalog of this repository (`pixi.lock`, about 500 PyPI packages) with the request `python = "3.13.*"`, release build: 7 PyPI drops, 4.9 s with a cold cache and 1.2 s with a warm cache, for the complete run. A warm run that drops nothing takes 0.45 s. With `numpy = "<2"` (a conda request): 11 PyPI drops, 22.9 s cold and 3.9 s warm. Thus the Tier 2 search and the explanation together cost at most about 0.1 s to 0.3 s for each PyPI drop, and a separate path for `--json` is not necessary for PyPI. The requests that this measurement tried made no conda drop: the conda solver selects other versions of the catalog packages. A conda explanation runs resolvo again on the repodata in memory, and its cost is not measured on the base catalog. A unit test counts its solves on a test catalog (`tier2_drop_explanation_costs_a_known_count_of_solves`).
- [A network error during the explanation of a conflict] → The run exits `4` with the outcome `error`, as each other network error of a solve. A conflict result without its chain is not a result that the caller can act on. Thus, for one input, the exit code can differ from the code before this change only when the network fails during the run.
- [`reason` is solver text, and its wording can change with a solver version] → The versions are exact pins in `Cargo.toml`. The tests assert on `chain` and `needed_by`, not on the wording of `reason`.
- [The chain has no transitive links] → `reason` has them (answer 1).
- [A path that is not UTF-8 is not a JSON string] → The result types hold each path as the text of `Path::display`, as the text report does. A byte that is not UTF-8 becomes U+FFFD in both, and the exit code does not change (J4).
- [A nested `NoSolution` inside `ResolveError::Dependencies`] → uv wraps only the errors of a metadata fetch in `Dependencies` (`enrich_dependency_error`), never a `NoSolution`. `map_resolve_error` maps a nested `NoSolution` to `PkgError::Solve`, because it has no requirement set to explain and a conflict needs its root requirements (S4).

## Responsibility map

Each row is one rule that the change keeps, the code that enforces it, and its test. The paths are relative to `crates/inflexa-pkg/`.

### Rules of the output contract

| Rule | Code | Test | Findings |
| --- | --- | --- | --- |
| J1. With `--json`, stdout holds exactly one JSON document and one newline, and the report or the error text goes to stderr. `--help` and `--version` are not a run and print text. Without `--json`, stdout does not change, and stderr changes only as the proposal lists (Tier 4 derivation, R ban version, redaction). The order of the failures in a text report does not change. | `src/output.rs:142` `emit`, `src/main.rs:6`, `src/lib.rs:38`, `src/load_check.rs:168` `CheckCategory` (order `cli`, `python`, `r`) | `tests/json/mod.rs` `run_json` (one document, one newline) in each `--json` case. The report on stderr: `solve_local.rs` `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts`, `materialize.rs` `scenario_separate_default_and_tools_prefixes_offline`, `sbom.rs` `scenario_real_pixi_lock_tools_environment_emits_valid_deterministic_sbom`. The order of categories: `load_check.rs` `scenario_symlink_loop_in_prefix_directory_is_a_finding_per_category`. The existing text assertions stay unchanged. | K-F2, K-F3, K-F4 |
| J2. Each result has `"schema": 1` and validates against the schema that `--json-schema` of the same subcommand prints. The result enum owns both. The schema refuses an unknown top-level field, and each field that a result always holds is required. | `src/output.rs:69` `Versioned` (`unevaluatedProperties: false`), `:113` `render_json`, `:125` `render_schema`, `src/solve/result.rs:139` `nullable_suggestion` | `tests/json/mod.rs` `assert_valid` in each `--json` case, `cli_and_config.rs` `scenario_schema_without_the_required_arguments` (the `error` branch, an extra `lock`, a missing `suggestion`) | K-F13, K-F14 |
| J3. `--json-schema` prints the schema and exits `0` with no other argument and no file read. | `src/cli.rs:35` `OutputArgs`, `required_unless_present` at `src/cli.rs:111`, `:137`, `:155`, `src/lib.rs:125` `schema_output` | `cli_and_config.rs` `scenario_schema_without_the_required_arguments` | |
| J4. The exit code is the same with and without `--json`. `PkgError::code` is its one owner, and the error class comes from it. A network error during the explanation of a conflict exits `4` (Risks). A path is text (`Path::display`), so serialization cannot fail. | `src/error.rs:86` `code`, `src/output.rs:77` `ErrorClass`, `:91` `From<&PkgError>`, `:24` `serialize_path` | each `--json` case asserts the code of the text case | Codex W1, K-F5, K-F11 |
| J5. Each failure with `--json` gives a result on stdout: `conflict`, `failed`, or `error`. | `src/output.rs:142` `emit`, the `from_run` of each result | conflict: `solve_local.rs` `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity`. failed: `load_check.rs` `scenario_broken_cli_soname_long_traceback_signal_stdout_exit3_and_escaping_symlink`, `elf_audit.rs` `scenario_shared_library_linking_absent_soname_rejected_with_file_and_soname`. usage and io: `cli_and_config.rs` `scenario_usage_error_as_a_result`, `scenario_io_error_as_a_result`. network: `solve_local.rs` `scenario_r2_channel_404_partial_and_network_error_handling` | |
| J6. A usage error that `clap` gives is an `error` result when the raw arguments hold `--json`. `--json` is the only spelling: `clap` refuses `--json=<value>`. | `src/lib.rs:38` | `cli_and_config.rs` `scenario_usage_error_as_a_result` | T-S3, K-F16 |
| J7. `message` equals the stderr text. A configuration error names the position of an entry and does not quote it, also through a third-party error text (J7a). A TOML error of the channel configuration gives only its line and column (J7b). A `project.toml` error keeps the parser message, because the manifest accepts no URL. In third-party text, after each `://`, the text before the last `@` of the token up to whitespace is redacted, as a best effort (J7c). The JSON fields of third-party text (`detail`, `target`, `file`, `reason`) get J7c (J7d). Limit: J7c does not find a credential in text without `://` or in a query or a path. A new finding of that kind is out of the scope of #35 (decision of Linus, Path B of the step back). The R2 target is the redacted channel URL. | J7a `src/config.rs` `parse_conda_channel`, `parse_pypi_index_url`, the bioconda ban in `from_raw`. J7b `src/config.rs` `toml_error`. J7c `src/error.rs` `redact_url_userinfo`, `Sanitized`, `target`. J7d `src/output.rs:40` `serialize_redacted` | `cli_and_config.rs` `scenario_credentials_stay_out_of_an_error_result` (each config field, no scheme, a value of a wrong type, a syntax error), `scenario_invalid_cli_usage_and_escaped_diagnostics` (TOML position), `load_check.rs` `scenario_broken_cli_soname_long_traceback_signal_stdout_exit3_and_escaping_symlink`, `solve_local.rs` `scenario_r2_channel_404_partial_and_network_error_handling`, unit test `error.rs` `redact_url_userinfo_replaces_credentials_only` | Codex C1, T-S1, T-S2, T-S5, T-S6, T-S7, T-S8, T-S9, K-F1, K-F15, K-R1, K-R2, K-R3, K-R4 |
| J8. `load-check` and `elf-audit`: `failed` holds a non-empty `failures`, and the text error lists the same failures as today. | `src/load_check.rs:193` `LoadCheckFailure`, `:366`, `src/elf_audit.rs:80` `ElfAuditFailure`, `:203` | `load_check.rs` `scenario_broken_cli_soname_long_traceback_signal_stdout_exit3_and_escaping_symlink`, `elf_audit.rs` `scenario_shared_library_linking_absent_soname_rejected_with_file_and_soname` | |

### Rules of `solve`

All tests of this table are in `tests/solve_local.rs`, except the unit tests.

| Rule | Code | Test | Findings |
| --- | --- | --- | --- |
| S1. Each dropped package is one entry with its base version, `reason` (the solver derivation of `x` with `needed_by`), and `needed_by`, in the order of the solve. | `src/solve/result.rs:169` `Dropped`, `src/solve/conda.rs:161`, `src/solve/pypi.rs:289` | `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` | K-F9 |
| S2. `chain` and `needed_by` are minimal sets from `explain` (decision 3): the test request holds an unrelated requirement that the result must not name. An operational error during `explain` is the error of the run. A drop that only the conda layer forces has an empty `needed_by`. | `src/solve/explain.rs:26` `explain`, `:50` `explain_conflict` | unit tests of `src/solve/explain.rs` (also an `Err`), `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` (no `polars`), `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity` (no `good-pkg`, no `stable`), `regression_conda_python_pkg_change_resolves_pypi_without_name_overlap` (conda layer) | Codex C2, K-F24 |
| S3. Each requirement has `name`, `specifier` (the requirement as the solver saw it without the name, or `*`), and `source` (`project` or `base.lock`). | `src/solve/result.rs:42` `Requirement`, `:51` `conda`, `:62` `pypi`, `:84` `base_lock` | `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts`: the kept catalog package `alpha` appears with `base.lock` and `*` | |
| S4. `root` gives the environment, platform, ecosystem, and all project requirements of that environment and ecosystem. | `src/solve/result.rs:119` `ConflictRoot` | `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity`: `root.requested`, and `root.environment` = `broken` | |
| S5. `suggestion` obeys decision 4, and `solver` follows the ecosystem. Only `SolveConflict::new` sets them. | `src/solve/result.rs:145` `SolveConflict::new` (private fields), `:96` `pins_exact_version` | unit tests `suggestion_follows_the_chain`, `exact_pins_are_detected` (a conda group), `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity`: ranges give `named-environment`, an exact pin gives `relax-pin`, one project requirement gives `replace-or-remove`, conda gives `resolvo` | K-F10, K-F17, K-F18, K-R7, K-D1 |
| S6. Each producer of `PkgError::Conflict` goes through `SolveConflict::new`: the conda and PyPI Tier 4 checks, the final solves, and the R ban (decision 6). | `src/solve/explain.rs:50` `explain_conflict` (from `src/solve/conda.rs:129`, `:186`, `src/solve/pypi.rs:205`, `:310`), `src/solve/mod.rs:274` | `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity` (conda and PyPI), `scenario_isolation_guards_channel_relations_tools_r_ban_and_hashes` (R ban). A test cannot make the final solve fail after Tier 2 (decision 3). | K-F19, K-F20 |
| S7. A conflict writes no lockfile and downloads no archive, also with the extra solves. | `src/solve/mod.rs:174` (the write comes after each solve) | `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity` asserts no lockfile and zero wheel downloads | |
| S8. `stale_lock` is present exactly when a file exists at `--output` on a conflict. | `src/lib.rs:76`, `src/solve/result.rs:228` `from_run` | `scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity`: absent without a file, the path with a file | |
| S9. The same inputs give the same JSON. | ordered `Vec`s and `BTreeMap` in `src/solve/result.rs` | `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` runs twice and compares the results | |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The JSON result, the JSON Schema, and the text report | The result type | One `Serialize`, one `JsonSchema`, one report method of the same type. The name of an enum value in the text comes from serde (`src/output.rs:30` `variant_name`) | A change of the type changes all three in one build | None |
| The metadata of the extra solves | The run | The repodata that the conda solve fetches before its first solve. The shared `InMemoryIndex` of the PyPI solve, which an extra solve can fill with the metadata of a version that the first solve did not read | The process ends | One run |
| `stale_lock` | The `--output` path | An earlier `solve` | The next successful `solve` replaces the file | Until the next successful `solve` |

### Access and concurrency

`inflexa-pkg` is a local CLI that reads its own inputs and writes only its outputs. The change adds no caller, no file write, and no concurrent operation: the extra solves run one after the other in the run that needs them.

### Answers of the user (C255, 2026-12-15)

1. A: the project side of the chain as data, the derivation as the solver gives it in `reason`, and `solver` (`pubgrub` or `resolvo`). Each requirement is `{name, specifier, source: project | base.lock}`, as the solver saw it. No fork. The transitive links as data are out of scope (decision 3, S2, S3, S5).
2. `root` is the environment, platform, and ecosystem, and `requested`, the project requirements of that root (S4).
3. One envelope for each result, with the outcome `error` and `{class: usage | io | network, message, target?}`, also for a usage error. `network` and `io` stay different. The redaction is the redaction of the CLI, with a channel by its label (decision 2, J5, J6, J7).
4. A conflict result holds only `conflict`, and `stale_lock` when an older lock exists at `--output` (S8).
