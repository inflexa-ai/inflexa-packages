# Design

## Context

Line numbers in this section are those of main `0559afb`.

In symlink mode, `link_conda_cross_fs` makes each `hardlink` entry without a prefix placeholder and without `no_link` an absolute symlink to `<pkg-cache>/<name>-<version>-<build>/<path>` (`src/materialize/conda.rs:803`). The other entries go through `link_entry_via_rattler` (`:787`): a placeholder file or a `no_link` file is a copy, and a softlink is a relative link in the prefix. A cached PyPI wheel goes one of two ways (`src/materialize/pypi.rs:1700`):

- When its metadata is writable, `uv_install_wheel::install_wheel` runs with `LinkMode::Symlink` on the cache directory (`:1722`). `uv` links each file of the wheel, also `.data/scripts/<x>`, and then renames `.data/scripts/<x>` into `bin/` when the file has the execute bits 0o111 (`uv-install-wheel 0.0.107`, `wheel.rs:687`). Thus `bin/<x>` is a symlink into the cache.
- Else `install_readonly_cached_wheel` copies the `.dist-info` and `.data` trees to a staging directory, installs them with `LinkMode::Clone`, and links each payload file with `link_wheel_payload_tree` (`:2069`, the symlink at `:2149`).

`ld.so` sets `$ORIGIN` of a program from its canonical path, and of a library from the path that loads it (the probe of #30). Thus only a program that is a symlink into the cache searches the wrong directory.

A probe of the real cache of #30 (docker volume `pc30`: python, pyyaml, and zstd for `linux-aarch64`) measures the copy rules on the files that `materialize` installs (`info/` excluded): 5277 files, 163.6 MB.

- The rule of the issue (an execute bit on `ET_DYN` counts): 187 files, 115.7 MB. Most conda-forge libraries have an execute bit.
- The rule of this change (option C, decided by the user, C267): 76 files, 40.1 MB, that is 59 scripts and 17 programs. Each program is a PIE with `PT_INTERP`. `bin/python3.12` (31.1 MB) has a prefix placeholder, thus `materialize` copies it on main already. The added copy is about 9 MB.

## Goals / Non-Goals

Goals:

- The done condition of #33: in symlink mode, each file that executes is a copy in the prefix, and each other file is a symlink. A fixture with a cross-package `$ORIGIN/../lib` dependency and a read-only cache on another mount passes `elf-audit` (no finding, no note) and `load-check` with the cache root, offline.
- The `#33` note of `elf-audit` is deleted, with its two tests.

Non-Goals:

- The cache root option of `load-check` and `elf-audit` (#30). The SquashFS image (#9).
- Same-filesystem mode, placeholder files, `no_link` files, softlinks, and custom archives (a custom archive is unpacked into the prefix, thus each of its files is already a file of the prefix).
- The `LoadIdentity` logic of `elf-audit` (M8 of #30). It stays, because a prefix that `materialize` did not make can still hold a program symlink into the cache.

## Decisions

### 1. One predicate, one rule function

`ElfHead::can_be_proc_self_exe` in `src/elf_audit.rs` is the one definition of "the kernel can run this file, thus it can be `/proc/self/exe`": `ET_EXEC`, or `PT_INTERP`. A dynamic PIE always has `PT_INTERP`. A static PIE has neither mark and needs no `$ORIGIN`. `libc.so.6` and `ld.so` have `PT_INTERP` and are small.

`read_elf_head` reads the ELF header and the program headers. It is the first part of `parse_elf_dynamic_info` (`:801-894` of main), moved into its own function, with the same bounds and messages. It keeps an I/O error apart from malformed data: a program header table out of the file is malformed.

`elf-audit` uses the predicate for the roots of its graph audit: `is_executable` is `can_be_proc_self_exe || DF_1_PIE`, where main wrote `ET_EXEC || PT_INTERP` at four sites.

The M6 role (`is_program`, which sets `$ORIGIN`) cannot use the predicate. M6 asks how `ld.so` loaded a file, and a library that has `PT_INTERP` and a `DT_SONAME`, such as `libc.so.6`, is a library there. A mutation that sets `is_program = can_be_proc_self_exe || DF_1_PIE` fails `scenario_a_shared_library_with_pt_interp_in_the_cache_searches_the_directory_of_its_symlink` and `an_old_linker_pie_with_a_soname_is_audited_as_a_library`. Thus M6 stays.

`executes(path)` in `src/materialize/conda.rs` is the copy rule of #33 (C267, option C):

- A file that starts with `#!` executes when it has an execute bit.
- An ELF file executes when `read_elf_head` gives a head and `can_be_proc_self_exe` is true. The execute bit of an `ET_DYN` file without `PT_INTERP` does not count.
- Each other file does not execute. A malformed ELF file does not execute: `ld.so` cannot load it, and `elf-audit` reports it. An `e_phentsize` that differs from the size of the struct is malformed for both tools, as on main for `elf-audit`. An I/O error fails `materialize` and names the cache path.

Accepted limit (C267, Theo S2): a static PIE has neither mark and stays a symlink. It needs no `$ORIGIN` for `DT_NEEDED`. A static PIE that calls `dlopen` with an `$ORIGIN` search path would search its cache package. Neither the issue nor the probe has such a file.

### 2. One placement function

`place_cache_file(source, destination)` in `src/materialize/conda.rs` places one unpatched regular cache file in symlink mode: a copy when the file executes, else a symlink. It opens the source one time, decides with `executes`, and copies from the same handle. It gives the conda path type of the result: `hardlink` for a copy, `softlink` for a symlink. An open or stat error of the source names the cache path. A copy error names the two paths.

The copy opens the destination with `create_new` and writes the content with `std::io::copy` (`copy_file_range` on Linux, which can reflink on one filesystem). It then sets the mode bits of the source, as the copies of `rattler` do for a placeholder file on main. The cache is our own build output, thus the set-id bits are not removed (Theo S1). It never writes through an existing path: an existing destination gives `AlreadyExists`, and `atomic_replace_path` then copies to a new temporary path and renames it (Codex C1). It is never a hardlink.

Three sites call `place_cache_file`: the `hardlink` arm of `link_conda_cross_fs`, the `LinkStrategy::Symlink` arm of `link_wheel_payload_tree`, and `copy_linked_wheel_programs` (decision 3). No other code makes a symlink to a regular cache file, apart from `uv`, whose links decision 3 passes through `place_cache_file`.

### 3. Wheels in symlink mode

A wheel with read-only metadata takes the staged-metadata path, as on main: `link_wheel_payload_tree` places each payload file, thus through `place_cache_file`.

A wheel with writable metadata takes `uv` with `LinkMode::Symlink`, as on main. `uv` links each file into the cache, and moves the links of `.data/` to their scheme roots, also `.data/scripts/<x>` into `bin/`. After `uv` returns, `copy_linked_wheel_programs` reads the installed `RECORD`. Each path of `RECORD` that is a symlink into the cached wheel goes through `place_cache_file`, which replaces it with a copy when the file executes. `RECORD` stays true, because a copy has the content of the cache file. The pass reads each path of the wheel one time. The pass sees only the files that `RECORD` lists. A valid wheel lists each file of its payload in `RECORD`, thus a file outside `RECORD` stays a symlink.

Alternative (rejected after review round 1, Ken F9): send each wheel in symlink mode to the staged-metadata path. The stage copies the full `.data` tree. The `jupyterlab` 4.4.3 wheel has 17.0 MB of `.data` in 403 files (37.5 MB in all), which main links. The user chose option C to keep the copies small, and the issue says "link each other file".

### 4. The conda prefix record

A copied file is recorded with the path type `hardlink`, as `link_entry_via_rattler` records a copy. A symlink is recorded with `softlink`, as on main. `sha256_in_prefix` stays empty, because the content is the content of the cache file.

### 5. The `#33` note goes

`ISSUE_33_NOTE`, `AuditNote`, the `notes` field of `ElfAuditFailure`, the `is_program` field of `ParsedElf` (only the note read it), and the `met_cache_program` value of `audit_single_prefix` are deleted. The tests `scenario_a_failed_run_that_met_a_program_in_the_cache_prints_the_issue_33_note_once` and `scenario_a_run_without_a_program_in_the_cache_or_without_findings_has_no_note` are deleted. The other tests that asserted the note assert the exact finding lines of stderr, thus a `note:` line fails them. One test asserts that the JSON result and the `--json-schema` of `elf-audit` have no `notes` (Codex W3).

## Risks / Trade-offs

- [A copy is not shared with the cache.] → Option C copies 40.1 MB of 163.6 MB in the probe, 31.1 MB of it already a placeholder copy on main. `mksquashfs` stores identical files one time, thus the image of #9 does not grow for `/base-env/`.
- [`place_cache_file` opens each unpatched regular file of the prefix one time.] → The work is one `open` and at most 64 bytes plus the program headers (bounded by `MAX_PHDRS_BYTES`) for each file. The pass of decision 3 reads one `RECORD` for each wheel.

## Responsibility map

The map is the contract of the reviews. Each row is one rule that the change must keep, the code that enforces it, the test that shows it, and the findings that it holds. Line numbers are those of the head of this change.

### Rules

| Id | Rule | Code | Test | Findings |
| --- | --- | --- | --- | --- |
| C1 | One function decides if a cache file executes, with the rule of C267: `#!` and an execute bit, or an ELF file that can be `/proc/self/exe`. The execute bit of an `ET_DYN` file without `PT_INTERP` does not count. A malformed ELF file does not execute. An I/O error fails the run and names the cache path. | `src/materialize/conda.rs:1183` `executes` | `scenario_symlink_mode_copies_each_file_that_executes_and_links_each_other_file` (`lib/bad.so`, `lib/bad-phdr`), `an_unreadable_cache_file_fails_the_placement_and_names_the_cache_path` | Codex W1, F5, F6, F12, S2 |
| C2 | One predicate for "can be `/proc/self/exe`" (`ET_EXEC` or `PT_INTERP`), and one ELF head reader with the bounds of `elf-audit`. `materialize` and the graph roots of `elf-audit` use them. M6 does not, for the reason of decision 1. | `src/elf_audit.rs:782` `can_be_proc_self_exe`, `:803` `read_elf_head`, `:1017` | the `elf-audit` suites, and the C1 test | |
| C3 | In symlink mode, one function places each unpatched regular cache file of a conda package or of a wheel: a copy when it executes, else a symlink to its canonical cache file. A link that `uv` makes into a cached wheel goes through it after `uv` returns. | `src/materialize/conda.rs:1139` `place_cache_file`, callers `:807`, `src/materialize/pypi.rs:2199`, `:1876` | C1 test (`mixwheel` with write bits, `rowheel` with a read-only `RECORD`) | F1, F9 |
| C4 | A copy is a new file with the content or a reflink, never a hardlink, never a write through an existing path, and keeps the mode bits of the cache file. Nothing is written in the cache. | `src/materialize/conda.rs:1168` `copy_to_new_file` | C1 test: one link, another `(dev, ino)`, the same content and mode; the cache is read-only | Codex C1, F10, F13, S1 |
| C5 | A wheel with writable metadata keeps `uv` with `LinkMode::Symlink`, and `copy_linked_wheel_programs` passes each link of its `RECORD` through `place_cache_file`. Thus `bin/<x>` of `.data/scripts` is a copy when it executes, and `.data/data` stays a symlink. A wheel with read-only metadata takes the staged-metadata path, as on main. | `src/materialize/pypi.rs:1747`, `:1839` `copy_linked_wheel_programs` | C1 test (`bin/mixtool`, `share/mixwheel/big.txt`), `scenario_cross_filesystem_readonly_cache_uses_symlinks_without_exdev` | Codex C2, F1, F3, F4, F8, F9 |
| C6 | The conda prefix record gives a copied file the path type `hardlink` and a symlink `softlink`. | `src/materialize/conda.rs:807` | C1 test, each conda file | F16 |
| C7 | Placeholder files, `no_link` files, softlinks, custom archives, and same-filesystem mode do not change. | `link_entry_via_rattler`, `link_cached_conda_package` | the existing suites of `tests/materialize.rs` | |
| C8 | The done condition: after `materialize` offline in symlink mode from a read-only cache on another mount, with a program that needs a library of another package through `$ORIGIN/../lib`, each symlink of the prefix resolves inside the prefix or the cache root, and `elf-audit` and `load-check` with `--pkg-cache` pass with no finding and no note. | `tests/materialize.rs:6483` `symlinks_outside`, `CrossFsReadOnlyCache` | `scenario_an_executable_with_a_cross_package_origin_dependency_passes_the_audits` | F15 |
| C9 | The `#33` note is deleted: no `note:` line, no `notes` field, no code that computes it, and its two tests are deleted. | `src/elf_audit.rs:84` | `scenario_an_executable_in_the_cache_searches_its_own_cache_directory` (exact finding lines, no `notes` in the JSON result and the parsed schema) | Codex W3, F7, F14 |
| C10 | The documents agree with the code: `README.md`, `ARCHITECTURE.md`, the specs, this design, and `tasks.md`. Each test of a rule has a spec scenario. | `openspec/changes/materialize-copy-executables/` | `openspec validate materialize-copy-executables --strict` | Codex W2, F4, F8, S3 |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| The image build or the operator | `materialize --pkg-cache <c> --prefix <p>` in symlink mode | `<c>` is our build output (ARCHITECTURE.md), `<p>` is new | Reads `<c>`, never writes it. Writes only below `<p>`. |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| Each copied executable in the prefix | Its prefix path | `materialize`, one time | None: the cache is immutable, and `materialize` makes only a new prefix (#20) | None |
| The staged `.dist-info` and `.data` of a cached wheel with read-only metadata (as on main) | The staging directory in the prefix | `materialize` | Deleted when the install of the wheel returns | None |

### Concurrency

| Pair | Result |
| --- | --- |
| Two `materialize` runs from one cache into two prefixes | Read-only reads of the cache. No shared mutable state. |
| One `materialize` run | Sequential, as on main. |

### Answers of the user

1. C267, 2026-12-15: option C. An ELF file is copied when it has `PT_INTERP` or is `ET_EXEC`. A script with `#!` and an execute bit is copied. The execute bit of an `ET_DYN` file without `PT_INTERP` does not count. Each other file is a link. One predicate in `src/elf_audit.rs` next to M6 (C2). A fixture test shows that a shared library with an execute bit and no `PT_INTERP` is a symlink, and that the copied bytes stay a small share (C1 test).
