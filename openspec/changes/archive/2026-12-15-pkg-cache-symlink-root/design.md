# Design

## Context

`materialize` in symlink mode makes each hardlink entry of a package without a prefix placeholder an absolute symlink to `<pkg-cache>/<name>-<version>-<build>/<path>` (`src/materialize/conda.rs:803`). Entries with a placeholder or `no_link` are copies, and package softlinks are relative links in the prefix. Thus a relative link such as `lib/libz.so.1 -> libz.so.1.3.2` also resolves canonically into the cache.

`elf-audit` and `load-check` permit a path only when its canonical form is in the prefix: `elf_audit.rs:248` (a file symlink), `:962` and `:974` (an `RPATH`/`RUNPATH` directory), `:519` (a `DT_NEEDED` with a slash), and `load_check.rs:455` (`PrefixReader::resolve`, each read and each run).

A probe of the real product path (docker `debian:trixie-slim`, arm64, python, pyyaml, and zstd, `pkg-cache/` on a read-only mount, `LD_DEBUG=libs`) shows how glibc `ld.so` sets `$ORIGIN` for a symlink into the cache:

- An executable gets the directory of its canonical path (`/proc/self/exe`). `bin/zstd -> /pkg-cache/zstd-1.6.0-hb4c5c4e_0/bin/zstd` with `RPATH` `$ORIGIN/../lib` searches `/pkg-cache/zstd-1.6.0-hb4c5c4e_0/lib`. It finds `libzstd.so.1` there, does not find `libz.so.1` (another package), and loads `libz.so.1` from the host `/lib/aarch64-linux-gnu`.
- A library gets the directory of the path that loads it, symlinks not resolved. `yaml/_yaml.cpython-312-aarch64-linux-gnu.so -> /pkg-cache/pyyaml-.../_yaml...so` with `RPATH` `$ORIGIN/../../..` finds `libyaml-0.so.2` in the prefix.

The spec of `elf-audit` expands `$ORIGIN` against the canonical directory of each ELF file. For a library that a cache symlink reaches, that rule gives a false finding (`libyaml-0.so.2` is not in the cache package of pyyaml). For an executable, it is correct, and it shows the host linkage of `bin/zstd`.

## Goals / Non-Goals

Goals:

- The done condition of #30: after `materialize` in symlink mode, `elf-audit` and `load-check` with `--pkg-cache` pass on a fixture prefix. A symlink that escapes the prefix and the cache root fails each command with a finding that names it.
- `elf-audit` stays equal to `ld.so` for an ELF file that a cache symlink reaches.

Non-Goals:

- The CLI pass rule of `load-check` on real packages (#7). The images (#5).
- A change of `materialize`. The host linkage of an executable in symlink mode is a defect of `materialize`: issue #33.

## Decisions

### 1. One option, one containment rule

`load-check` and `elf-audit` take `--pkg-cache <path>`: optional, one value, the same name and meaning as the `materialize` option. The path is made canonical one time at the entry, with the rule of `--prefix` (`resolve_prefix_dirs` becomes one function for each directory option). A missing path or a non-directory is an error before the run. A cache root that overlaps a prefix is a usage error (exit 2) before any read of a prefix. A root that holds a prefix permits the host. A root inside a prefix lets another prefix of the run resolve into it.

One function decides containment for both commands: a canonical path is permitted when it is in the prefix or in the cache root. Each site that today tests `starts_with(prefix)` calls it. `Roots::in_prefix` only routes a permitted path to the prefix or to the cache. Without `--pkg-cache`, the function is the old test, so the behavior and the messages do not change. The messages stay as they are ("escapes prefix"). The finding names the path and its canonical target.

### 2. `elf-audit`: an ELF file that a cache symlink reaches

The walk of the prefix stays the one index. A file symlink whose canonical target is in the cache root is indexed at its path in the prefix, as a regular file is: in `dir_entries`, and in `parsed_elfs` when it is an ELF file. The ELF file is read at its canonical path, the path that the containment check permitted.

`$ORIGIN` obeys `ld.so`. `parse_elf_dynamic_info` takes the load path and the canonical path. A program (`ET_EXEC`, `DF_1_PIE`, or `PT_INTERP` without `DT_SONAME`, because an older linker writes no `DF_1_PIE`) expands `$ORIGIN` against the directory of the canonical path. A shared library with `PT_INTERP` and `DT_SONAME`, such as `libc.so.6`, is a library here. `ld.so` sets the role by how a file is loaded, not by its flags, thus the flags are a guess. Two cases are accepted: a PIE from an older linker with a `DT_SONAME` is audited as a library, and a library with `PT_INTERP` and no `DT_SONAME` is audited as a program. The conda-forge output has neither case. A library expands it against the directory of the load path. For a regular file of the prefix, the two paths are the same, thus the old behavior stays. An in-prefix symlink keeps the rule of main: it is an alias of its target, which the walk indexes at its own path.

An `RPATH`/`RUNPATH` directory in the cache root is a search directory. A candidate in such a directory is not in the index of the walk. The first lookup of the candidate indexes it with the same function that the walk uses for one entry, and the lookup then reads the index. Each candidate that a lookup read, present or absent, is remembered. Thus each cache path is read at most one time, and the work is bounded by the `DT_NEEDED` graph that the prefix reaches, never by the size of the cache.

The roots of the graph audit and the count of the summary are the indexed paths in the prefix. A cache file that a lookup indexes is audited only as a dependency, and a finding on it names its absolute path.

One real file can have more than one load path: a symlink in the prefix and its target in a cache search directory. A visit marks the `LoadIdentity` of the file: its canonical path and its own search directories after `$ORIGIN`. A path whose identity a root already visited is not a root again. Else the symlink in the prefix becomes a standalone root without the inherited `DT_RPATH`, and gives a false finding. Two symlinks in two directories with an `$ORIGIN` search path have two identities, because a `dlopen` of each gets its own `$ORIGIN`.

The identity omits the inherited `DT_RPATH`. Thus a cache library with its own `$ORIGIN` search path, which a cache executable reaches, has a second identity at its prefix symlink, and that symlink is a standalone root. When the library finds a dependency only through the inherited `DT_RPATH` of the executable, the standalone root gives a false finding. The error fails closed. #33 removes the case: with each executable a copy in the prefix, the executable reaches the library at its prefix symlink, thus one identity.

Alternative B (rejected by the user, C251): keep `RPATH`/`RUNPATH` containment to the prefix only. Then each executable in the cache with `$ORIGIN/../lib` fails with "resolves outside prefix", also when it works (`tic` finds `libtinfo` in its own package). That is less code, but a real cloud prefix then fails on almost each executable until `materialize` changes.

### 3. `load-check`

`PrefixReader` holds the cache root and calls the containment function in `resolve`. Each read path, each interpreter, and each `bin/*` entry can resolve into the cache. A child process runs the path in the prefix, as today, thus `ld.so` sees the real layout.

## Risks / Trade-offs

- [A cache root that overlaps a prefix permits each path below it, for example `--pkg-cache /`, or lets another prefix resolve into it.] → A usage error before any read (M11).
- [A cache root that is a host directory, for example `/usr/lib`, permits host linkage.] → An operator error on our own CI. `README.md` states that the value must be the cache that `materialize` used (S2, K14).
- [A cache file that a lookup indexes is read on demand.] → Each path one time, bounded by the reached `DT_NEEDED` graph. The cache is our own build output (C211).

## Responsibility map

The map is the contract of the reviews. Each row is one rule that the change must keep, the code that enforces it, the test that shows it, and the findings that it holds. Line numbers in the context are those of main `a8ce8f0`. Line numbers in the rules are those of the head of this change.

### Rules

| Id | Rule | Code | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | `--pkg-cache` is one optional value on `load-check` and `elf-audit`, with the name and the meaning of the `materialize` option. It is made canonical one time at the entry. A missing path or a non-directory is an error before the run. | `src/cli.rs:119`, `:138`, `src/lib.rs:91`, `:96`, `src/elf_audit.rs:244` `resolve_pkg_cache`, `:265` `canonical_dir` | `scenario_an_invalid_cache_root_is_an_error_before_the_audit`, `scenario_load_check_invalid_or_overlapping_cache_root_is_an_error_before_the_checks` | |
| M2 | One function permits a path for both commands: `Roots::holding` gives the root that holds a path, the prefix or the cache root, and `Roots::contains` is its test. `Roots::in_prefix` only routes a permitted path to the prefix or to the cache. No other code of the two commands tests containment. | `src/elf_audit.rs:135` `Roots::holding`, `:124` `Roots::contains`, `:130` `Roots::in_prefix`. Callers: `:354` `index_entry`, `:1164` `collect_search_dirs`, `:1201`, `:704` (a slash `DT_NEEDED`), `src/load_check.rs:468` `PrefixReader::resolve`, `:433` `has_dangling_symlink` | covered by M3, M4, M6, M7 | K4 |
| M3 | Without `--pkg-cache`, the behavior and each message stay as on main. | `Roots::contains` with no cache is `starts_with(prefix)` | the existing suites of `tests/elf_audit.rs` and `tests/load_check.rs`, unchanged, and the negative half of M4 | |
| M4 | A path that escapes the prefix and the cache root fails each command with a finding that names the path and its canonical target: an ELF file symlink and an `RPATH`/`RUNPATH` directory (`elf-audit`), and each read, interpreter, and `bin/*` entry (`load-check`). A `DT_NEEDED` with a slash outside both roots stays an unresolved `DT_NEEDED` that names its path, as on main. A dangling symlink on a path that `load-check` reads is a finding, in the prefix and in the cache root. | `src/elf_audit.rs:354`, `:427`, `:1164`, `src/load_check.rs:433` `has_dangling_symlink`, `:465` | `scenario_a_symlink_that_escapes_the_prefix_and_the_cache_root_fails`, `scenario_a_cache_lookup_that_escapes_both_roots_fails_and_a_slash_dt_needed_into_the_cache_passes`, `scenario_load_check_symlink_that_escapes_the_prefix_and_the_cache_root_fails`, `scenario_load_check_passes_with_the_cache_root_and_fails_without_it`, `scenario_load_check_dangling_symlink_in_a_cache_directory_is_a_finding` | K9, K10, TN2 |
| M5 | `elf-audit` indexes a file symlink into the cache at its path in the prefix, and audits it as a prefix file. A directory symlink into the cache is not walked, as on main for each directory symlink: `materialize` makes no directory symlink (`src/materialize/conda.rs:803`). | `src/elf_audit.rs:354` `index_entry`, `:410` `index_file` | `scenario_a_library_in_the_cache_searches_the_directory_of_its_symlink`, `scenario_load_check_passes_with_the_cache_root_and_fails_without_it` | K15 |
| M6 | `$ORIGIN` obeys `ld.so` for an ELF file that a cache symlink reaches: a program (`ET_EXEC`, `DF_1_PIE`, or `PT_INTERP` without `DT_SONAME`) expands it against its canonical directory, and a library (also one with `PT_INTERP` and `DT_SONAME`) against the directory of its load path. An ELF file of the prefix, also one that an in-prefix symlink reaches, expands it against its own directory, as on main. The file is read at its canonical path. | `src/elf_audit.rs:1040`, `:785` | `scenario_an_executable_in_the_cache_searches_its_own_cache_directory`, `scenario_a_position_independent_executable_in_the_cache_searches_its_own_cache_directory`, `scenario_a_library_in_the_cache_searches_the_directory_of_its_symlink`, `scenario_a_shared_library_with_pt_interp_in_the_cache_searches_the_directory_of_its_symlink`, the unit tests `an_old_linker_pie_with_a_soname_is_audited_as_a_library` and `a_library_with_pt_interp_and_no_soname_is_audited_as_a_program` (the accepted guesses of decision 2) | K1, K3, N1, N2, TN1, TN3 |
| M7 | An `RPATH`/`RUNPATH` directory in the cache is a search directory. A candidate in it is indexed on its first lookup, by the function that indexes a walk entry. Each cache path is read at most one time. | `src/elf_audit.rs:427` `index_cache_candidate`, `:747` `lookup_candidate` | `scenario_an_executable_in_the_cache_searches_its_own_cache_directory` | |
| M8 | The roots of the graph audit and the count of the summary are the indexed paths in the prefix. A visit marks the `LoadIdentity`: the canonical file and its own search directories after `$ORIGIN`. Thus a prefix symlink whose cache file a root visited in the same directory context is not a root again, and two symlinks in two directories with an `$ORIGIN` search path are two visits. The identity omits the inherited `DT_RPATH`: a known false finding that fails closed until #33 (decision 2), and its detail ends with `may be the known #33 case (executable in cache; materialize copies executables after #33)` when the root is not a program, the path is the `materialize` link of the cache file, and a cache program resolves the same `DT_NEEDED` of the file. The finding can still be real. A finding on a cache file names its absolute path. | `src/elf_audit.rs:130` `Roots::in_prefix`, `:168` `LoadIdentity`, `:346` `is_visited`, `:441` `run_graph_audit`, `:547` `record_unresolved`, `:291` | `scenario_a_library_that_a_root_reaches_in_the_cache_is_not_a_root_again_through_its_symlink`, `scenario_cache_library_symlinks_in_two_directories_each_expand_their_own_origin`, `scenario_an_executable_in_the_cache_searches_its_own_cache_directory`, `scenario_a_cache_library_that_finds_a_dependency_only_through_the_rpath_of_a_cache_executable_names_issue_33`, `scenario_the_issue_33_note_is_absent_on_a_true_finding_and_in_the_two_directory_case` | Codex C1, S1, K13, N3, N4, TN4 |
| M9 | The done condition: after `materialize` in symlink mode from a read-only cache on another mount, `elf-audit` and `load-check` with `--pkg-cache` pass on a fixture without a cross-package `$ORIGIN` dependency (C251). A symlink to a path outside both roots fails each command, with a finding that names it. | `tests/materialize.rs` `CrossFsReadOnlyCache` | `scenario_symlink_mode_prefix_passes_elf_audit_and_load_check_with_the_cache_root` | K8 |
| M10 | The documents agree with the code: `README.md`, the specs, this design, and `tasks.md`. Each test of a rule has a spec scenario. | `openspec/changes/pkg-cache-symlink-root/` | `openspec validate pkg-cache-symlink-root --strict` | K5, K6, K7, K12, S3, N5 |
| M11 | A `--pkg-cache` that overlaps a prefix (it is the prefix, holds it, or is inside it, also for a later `--prefix`) is a usage error (exit 2) before any read of a prefix. | `src/elf_audit.rs:244` `resolve_pkg_cache` | `scenario_a_cache_root_that_overlaps_a_prefix_is_a_usage_error`, `scenario_load_check_invalid_or_overlapping_cache_root_is_an_error_before_the_checks` | K2 |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| The CI job or the operator | `elf-audit --prefix <p> --pkg-cache <c>` | `<p>` and `<c>` are the output of our build (C211) | Read-only. Reads in `<c>` only the files that a symlink of `<p>` or a reached search directory names. |
| The CI job or the operator | `load-check --prefix <p> --pkg-cache <c>` | Same | Reads and runs only paths of `<p>`. A path may resolve into `<c>`. |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The canonical cache root | One per run | The entry (M1) | None | None in one run. The cache is read-only. |
| `dir_entries`, `escaping_entries`, `parsed_elfs`, and `probed_cache_paths`, the set of each cache candidate that a lookup read (`src/elf_audit.rs:144-147`) | The load path | The walk of one prefix, and the first lookup of a cache candidate | None: one run reads a static prefix and a read-only cache | None in one run |

### Concurrency

| Pair | Result |
| --- | --- |
| Two prefixes of one `elf-audit` run | Sequential, as today. The index of cache candidates is per prefix. |
| `load-check` workers that read one cache file | Read-only reads. No shared mutable state. |

### Answers of the user (C251, 2026-12-15)

1. Model A. An executable that a symlink reaches gets the `$ORIGIN` of its canonical path (M6, M7).
2. A `--pkg-cache` that is a prefix, or that holds a prefix, is a usage error (exit 2), refused before any read (M11). Each symlink of the prefix resolves inside the prefix or inside the cache root (M4).
3. The `materialize` defect is issue #33. The full chain test with a cross-package `$ORIGIN` dependency is the done condition of #33. In #30, the fixture of M9 has no cross-package `$ORIGIN` dependency, and one test shows that `elf-audit` reports such a dependency (M6).
