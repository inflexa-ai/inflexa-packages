## Context

Read on the real artifacts, 2026-12-26:

| Program | Where it is | Crates | Without a text in their own archive |
| --- | --- | --- | --- |
| `inflexa-pkg` 0.4.0 | GitHub release, `runtime`, `provisioner` | 564 (musl), 542 (macOS) | for example each `uv-*` and `rattler*` |
| `inflexa-r-recipes` | `provisioner` | 583 | (see above) |
| `uv` 0.13.15 (conda-forge) | `provisioner` | 553 | 9 |
| `rattler-build` 0.81.0 (conda-forge) | `provisioner` | 654 | 61 |

Facts that decide the design:

- Four upstream repositories have no license file at all: `cache_control`, `priority-queue`, `r-description`, `http-serde`.
- conda-forge runs `cargo update` before it builds `rattler-build`. Thus `Cargo.lock` of its source is not the list of the binary. The two conda programs have their list in the ELF section `.dep-v0` (`cargo auditable`).
- A static binary also contains the Rust standard library with its own crates, and musl. `Cargo.lock` names neither.
- `Cargo.toml` of some crates offers a choice (`OR`). One text of the choice is sufficient.

## Goals / Non-Goals

**Goals:** a person who gets a binary from us gets each notice that its licenses ask for. A part without a text stops the release or the image.

**Non-Goals:** a new gate on pull requests. A change of an old release. The conda packages that carry their own texts.

## Decisions

**1. A subcommand of `inflexa-catalog`, not `cargo-about`.** Tried: `cargo-about` 0.9.3 with `--fail` on `inflexa-pkg` exits 0. It writes a standard text without a copyright line for 93 texts that it does not find, it has no `NOTICE` file, and it cannot read the list of a binary. `cargo-bundle-licenses` made the files of conda-forge with `NOT FOUND`. Both fail the condition "a crate without a text stops the command". The new code uses only crates that `inflexa-catalog` or `inflexa-pkg` already has.

**2. The list comes from the nearest source to the binary.** For a program with `.dep-v0`, the list in the binary. For our programs, `cargo tree --locked -e normal` for each target: the crates that the build links, and the procedural macros, which write code into the program. Crates that only a build script uses are not in the program. For a binary with `.dep-v0`, the file has each crate of the list, also these.

**3. Texts come from the archive on crates.io.** One path for all programs: the checksum from the index, then the archive (`fetch_verified_archive`). A file is a license text or a notice when its name says so, also in a folder of vendored code (`zstd/LICENSE`, `src/vendor/LICENSE`) and each file of a folder `LICENSES` or `.licenses` at the root, but not in the tests or examples of a crate. A license text has more than 200 bytes, as in `images/conda-info.sh`: a shorter one only points to another file. Only a text at the root of the crate, or in `LICENSES` there, is its own license. A text in another folder is for the vendored code there or from an earlier owner, and never replaces the own one.

**4. `crates/inflexa-catalog/license-texts/` has the texts that an archive does not have,** with the commit that each is from. The key is the `repository` and the `license` of `Cargo.toml`, thus a new version needs no change, and a new license stops the command. `notices` of an entry goes into the file and never counts as a license. When upstream has no license file, the text is the standard one, and no notice is made up.

A text under an `AND` expression can have only one of the licenses, and the command does not see that. Read for the four programs on 2026-12-26: the texts of each crate satisfy its complete expression.

**5. The texts of the program itself and its data come from its source tree.** The license files of the root and of the folder of each local crate. For `uv` and `rattler-build`, `fetch-recipe-sources` gets the source that the recipe in the conda package names, with its sha256. A local crate of the list that the tree does not have stops the command. Thus `conda_names/LICENSE` (parselmouth) is in the file of each program that has the crate `inflexa-pkg`, with no list to keep.

**6. The release makes the file in a job of its own** with a read-only token, before the job that publishes.

**7. The image makes the file of `inflexa-pkg` from the source of the pinned tag.** The release 0.4.0 has no such file, and the lock of `main` can differ from the pin. `check-runtime.sh` compares the version in the file with the pin. After the next release, the asset can take the place of this stage.

**8. A build tool does not get the license texts.** `base-catalog` and `toolchain` start from `runtime-base`, and the tests of the base catalog and the source bundle use `runtime-base` too. Thus the gate of the packages and these jobs need no compiler and no crates.io. Only `images.yml` builds `runtime` and `provisioner`, and `check-runtime.sh` proves that the image to publish has the file.

**9. One file for all targets of a program,** as the issue asks. It can name a crate that only another target has.

## Risks / Trade-offs

- A notice that is only in the header of a source file is not in the file, for example the one of virtualenv in the scripts of `uv`. That one is in the binary, because the scripts are.
- An entry of `index.toml` is for each crate of a repository with the same license. A later crate with another owner gets the same text.
- The license of the root is for each local crate, and the file does not name the local crates one by one. Today each local crate with other terms (`uv-netrc`, `uv-pep440`, `uv-pep508`) has its text in its own folder, and no local crate has MPL-2.0. A local crate that somebody adds later with its own terms passes under the license of the root. The person who adds such a crate adds its text to the folder of the crate.
- GitHub makes the archive of a tag when it is asked for. If its bytes change, the image build stops at the checksum.
- The texts of the Rust standard library come from the toolchain that makes the file. The image 0.4.0 comes from Rust 1.101.0 and conda's `uv` from 1.98.1. The crates of the library are the same in these versions, their versions differ. The file names the toolchain of its texts. The release makes the file with the toolchain channel of the build.
- A pull request that adds a crate without a text to `inflexa-pkg` stops the images on the same pull request, because `inflexa-r-recipes` contains all crates of `inflexa-pkg`. Only a crate that macOS alone uses stops the release and not the pull request. The release then publishes nothing.
- crates.io must answer when an image or a release is made. `cargo build` has the same condition.

## Responsibility map

`L` is `crates/inflexa-catalog/src/license_texts.rs`, `T` is `crates/inflexa-catalog/tests/license_texts.rs`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| 1 | Each crate of the binary is in the file, for each target | `L` `package_crates`, `binary_crates` | `T` `the_file_has_the_crates_of_each_target`, `the_file_has_the_crates_of_a_binary` | |
| 2 | A crate from another place than crates.io or the source tree stops the command | `L` `package_crates`, `binary_crates`, `source_texts` | `T` `a_crate_from_another_place_stops_the_command` | K-10 |
| 3 | Only an own text of a crate proves that it has a license | `L` `is_own_license` | `T` `a_vendored_license_does_not_replace_the_license_of_the_crate`, `a_crate_without_a_license_text_stops_the_command` | K-01, 127-01, K-17 |
| 4 | An entry of `index.toml` obeys rule 3 | `L` `add_missing_texts` | `T` `a_crate_without_a_license_text_stops_the_command` | K-06, 127-02, K-15 |
| 5 | Each vendored license and each notice is in the file | `L` `is_license_file` | `T` `the_file_has_notices_and_vendored_licenses` | K-07, K-08, K-16 |
| 6 | The data in our programs has its license, and no text is empty | `L` `source_texts`, `read_text` | `T` `an_empty_text_stops_the_command`, `images/check-runtime.sh`, `images/check-provisioner.sh` `check_licenses` | K-04, 127-03, 127-07, T-10 |
| 7 | The Rust library and musl have their notices | `L` `rust_texts`, `license_texts` | `T` `the_file_has_the_data_the_rust_library_and_musl` | |
| 8 | An error leaves no file, thus no release and no image | `main.rs` `license-texts`, `release.yml` `publish.needs` | `T` `a_failed_command_writes_no_file` | K-10 |
| 9 | The file in an image is for the version of the program in it | `images/Dockerfile` `inflexa-pkg-licenses`, `provisioner-licenses` | `check_licenses` of the two images, the complete title | K-05, 127-04, S2 |
| 10 | Each input that we do not control has a bound, and cannot add a line to the lists | `L` `read_bounded`, `get_index`, `read_crate`, `one_line` | `T` `a_crate_can_have_a_short_name_and_cannot_add_a_line` | S1, S3, K-09 |
| 11 | A build tool and a test of another part do not wait for the license texts | `images/Dockerfile` `runtime-base`, `base-catalog.yml`, `scripts/base-catalog/test.sh`, `images/source-bundle.sh` | by hand: the stages in the log of `docker build --target base-catalog` | K-02 |

There is no access rule, no cache, and no concurrent write: one command reads public data and writes one new file.

Questions for the user: none.
