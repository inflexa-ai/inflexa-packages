# Design

Issue: #196, `seurat-wrappers` and `SnapATAC`.

## Decisions

**The file, not the build log.** R stops at the first absent package, and a log is the output of code of a stranger. `NAMESPACE` has all imports at once, before the first build, and has the trust of `DESCRIPTION`.

**A reader of text.** R evaluates the condition of an `if` in a `NAMESPACE`, thus R cannot read it for us in the step `plan`, which starts no code of a stranger. Our reader knows the directives, strings, comments, brackets, blocks, and `if`. A text with another form gives nothing, and the install is as before. On the files of the 740 tools, it gives the same names as `parse()` of R 4.6.2 with a walk that evaluates nothing (740 of 740).

**The form of a repair.** A package that `NAMESPACE` adds and a package of `--repair` are the same change of a recipe, thus the result has one form for the two. The generator finds the first one in each run. Thus only the repairs that a person or a round selected go into `project.toml` and into the next command of a message.

**A row that only the lock has.** A user install that does not resolve with the lock takes each row out, and then puts back each row that the closure accepts. A package that no other source has could not come back, thus an import of `NAMESPACE` disappeared with a false note, and a package of `Imports` failed the run. Now the run puts back such a row first, then each row whose newest version needs a package that no source has, and each row that agrees only with a row that came back. In 6000 random worlds of 6 packages, compared with each possible selection of versions, no result is wrong (10 before), and 2 runs fail although a selection exists (97 before). The run does not look further than one step from the absent package, thus it can miss a selection (see Limits). The lock of today has none of these cases.

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| D1 | A GitHub package of an install needs each package that its `NAMESPACE` imports and that `Depends` and `Imports` do not name, when the lock, an explicit source, CRAN, or Bioconductor has it. A row that leaves the lock in the run still counts. | `read_imports`, `undeclared` (`generate.rs`) | `an_import_of_namespace_is_a_dependency`, `a_package_that_only_the_lock_has_comes_back` |
| D2 | An import below `if` adds nothing. | `Reader::statement` (`namespace.rs`) | `an_import_that_each_r_makes_gives_its_package`, `an_import_of_namespace_is_a_dependency` |
| D3 | A name that no source has adds nothing and stops nothing. A note gives at most 5 names of one package and the count of the others. | `undeclared`, `generate_package` (`generate.rs`) | `an_import_of_namespace_is_a_dependency` |
| D4 | The JSON report of the generator, `planned`, and `activated` name each added package in `repairs`. The text of `planned` has it as `repair <repair>`, and the text of `activated` as `repaired: <repair>`. | `generate_package`, `Repair` | `an_import_of_namespace_is_a_dependency`, `scenario_a_package_of_namespace_is_no_repair_of_the_project` |
| D5 | No file, or a text that is no `NAMESPACE`, adds nothing. A failure of the network stops the run with exit code 4. A file above 4 MiB stops the run, as `DESCRIPTION` does. | `read_imports`, `imports` | `a_text_that_is_no_namespace_gives_no_package`, `a_namespace_that_does_not_load_fails_the_run` |
| D6 | A build log still selects no package of CRAN. | `is_automatic` (`failure.rs`) | `scenario_an_r_package_that_the_package_does_not_declare`, no change |
| D7 | A run for the catalog and `lock` do not read the file. | `Constraints::OfLocked` in `resolve_with_remotes` (`generate.rs`) | `the_catalog_reads_no_namespace` |
| D8 | An added package has no version, and a locked one keeps its version. | `undeclared`, `Resolver` | `an_import_of_namespace_is_a_dependency` |
| D9 | The project, the result of a failed build, and its message do not have an added package. One that a person also gives with `--repair` is a repair of the person, and the project keeps it. | `Knowledge::repairs` (`install/plan.rs`) | `scenario_a_package_of_namespace_is_no_repair_of_the_project` |
| D10 | A package names at most 10 license files, because the run keeps each text. | `MAX_LICENSE_FILES` (`generate.rs`) | `a_license_field_that_names_many_files_is_refused` |
| D11 | A package imports from at most 100 packages that it does not declare, because the run keeps each name. | `MAX_UNDECLARED_IMPORTS` (`generate.rs`) | `a_namespace_that_imports_from_many_packages_is_refused` |
| D12 | When the rows leave the lock, a row that no other source has comes back. So does a row whose newest version needs a package that no source has, and each row that agrees only with a row that came back. When it disagrees with a package that has no other version, the run fails, and names the requirement and why the row came back. | `resolve_with_needed_rows`, `rows_with_another_version`, `rows_that_agree` (`generate.rs`) | `a_package_that_only_the_lock_has_comes_back`, `a_row_comes_back_when_its_new_version_needs_an_absent_package`, `the_rows_that_a_package_of_the_lock_needs_come_back_with_it` |

**Access.** The reader gets the text of a stranger. It evaluates nothing, and it has a limit for the depth of the blocks and of the brackets. A name reaches a recipe only as the name of a record that a source has. A name that no source has goes into a note, and the text output escapes it.

**Copies.** `Run::imported` holds the undeclared names, by package. Its writer is `read_imports`, one time for each package at its commit, and it goes with the run.

**Concurrency.** The change adds none.

## Limits

- A package name with an escape in its string (`"R\x2eutils"`) gives no package. No file of the 740 tools has one.
- `import(b1) -> x`, `"import"(b1)`, and `import(pkg = b1)` give nothing. No file of the 740 tools has one.
- A row that came back stays, also when the closure needs it no more. The run then fails and names the two requirements (one cause of the 2 runs above).
- A row does not come back when its newest version needs a second package, which has no row and needs a package that no source has. The run then fails and names the absent package (the other cause).
- When the rows leave the lock, the run asks the other sources for each `--cran` root that no index has, also when the root has a row. Thus it reads the CRAN archive for the root, and a failure of the network there stops the run. It reads the archive again in each turn only for a root that the archive does not have. When the archive does not have the root and a `Remotes:` field names it, the run stops because two sources give it. To keep the row in place of this stops an install that needs the version of the archive.
- The branch of an `if` that is no call, for example `if (x) NULL`, makes the file unreadable for us, and the install is as before. No file of the 740 tools has one.
- The reader does not find each syntax error, for example two directives on one line with no `;`. R refuses such a file at the build.
- An import with `pkg::name` in the code of the package is in no `NAMESPACE`.
- A package that only `Remotes:` gives is no source for an undeclared import (`swne` with `NNLM`, 1 of the 740). The note names it, and `--github` gives it.
- A package of CRAN or Bioconductor has no such fault, because the two compare the files. A `[[git]]` source and a package of the CRAN archive are not read.
- The number 100 of D11: the maximum of the 740 tools is 17.
- The number 10 of D10: no package of CRAN and Bioconductor names more than one license file (28721 packages, 2026-12-30).
