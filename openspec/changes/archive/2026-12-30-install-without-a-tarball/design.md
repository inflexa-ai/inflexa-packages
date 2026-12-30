# Design

Issue: #196, the time of `ReactomePA`.

## Decision

One command for each script that the generator writes. An install and the catalog need the same thing, thus a second command has no reason.

**The published packages stay as they are.** The generator skips a package that the channel has with the same version and build number (`generate_package`), and `dag-plan` does the same (`is_published`). The text of a script is in neither comparison. It is only in the key of the outputs that a dry run keeps (`output_key.rs`).

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| C1 | Each script that the generator writes has `R CMD INSTALL .`, with no `--build`. | `BUILD_SCRIPT` (`builder.rs`) | `a_github_root_with_a_subdir_enters_it`, `the_seedmatchr_case_builds_v8_from_the_static_archive`, `another_source_tree_gives_only_the_requirements` |
| C2 | A package that the channel has is not built again. | `generate_package` (`generate.rs`), `is_published` (`dag_plan.rs`) | `the_channel_skips_the_packages_it_has`, `a_correction_builds_only_its_package_beside_the_published_one`, `the_command_compares_the_build_number_of_a_recipe_with_the_channel`, no change |
| C3 | A package that such a script builds has the same files, without `SHA256`. | R | the comparison below |
| C4 | A script of a published recipe stays as it is. | `published.rs` | `a_repair_takes_the_script_of_the_generator`, `a_published_script_brings_its_files_and_its_rpaths` |

**The comparison (linux-aarch64, 2026-12-30).** `hexbin` and `pbmcapply` have compiled code, `speedglm` and `spData` have none. Each one was built two times with `--build` and one time without.

The missing `SHA256` is only for the tarball, and `rattler` has the digest of each file (`info/paths.json`). R writes this file just before the tarball. In R 4.6.2, only an install from a tarball and `tools::checkSHA256sums` read it, and `library()` does not.

- The compiled libraries are equal.
- `DESCRIPTION` and `Meta/package.rds` differ only in the time of the build (`Built:`).
- `R/*.rdb` differs only in the path of the build folder in the namespace. `help/*` differs only in the path of each `.Rd` file, and the text of each page is equal. These files differ also between the two builds with `--build`.

**The time of `ReactomePA` (2026-12-30, hosted runners, the complete install).** The runs are 52747267822 (before) and 52773616860 (after). The survey test passes in each one.

| Platform | Before | After | The build alone, before | after |
| --- | --- | --- | --- | --- |
| linux-64 | 485.1 s | 175.0 s | 437.4 s | 127.8 s |
| linux-aarch64 | 471.1 s | 162.0 s | 425.4 s | 115.6 s |

**The check of the disk (#200) keeps its numbers.** They were measured with the tarball. Without it, `ReactomePA` used 8.56 GiB in place of 8.86 GiB on linux-64, and the check asks for 9.3 GiB. A source that does not compress saves one copy of its size. It needed more than the check asks for, thus the check is nearer to the measurement now.
