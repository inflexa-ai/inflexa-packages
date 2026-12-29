# Design

## Context

`plan` solves the complete project before a build, and it deletes its folder when it stops. Thus a stop at the end of `plan` is before each build and changes nothing.

What `plan` has at this point:

| Package | The stated license | The license file |
| --- | --- | --- |
| R package that this install builds | `License` of `DESCRIPTION`, read by `inflexa-r-recipes` | In the source that the generator reads |
| conda package, also an R package of a channel | `license` of the record in the lock | `info/licenses/` in the archive. In a `.conda`, it can be in the `info-` part and in the `pkg-` part |
| Wheel | `License-Expression`, `License`, and the classifiers in `<wheel>.metadata` | `*.dist-info/` in the wheel |

### The numbers

Counted on 2026-12-29 with the product code on the current indexes. For each package whose metadata is not clear, the license files of the archive that a solve takes were read, in both parts of a `.conda` (2,229 of 2,231 archives of conda, 2 were not there any more). "Asks" has the rows of `reviewed-licenses.toml`.

| Source | Packages | Asks without the rows | Asks | Of these, nothing stated | Named in `open_not_stated` |
| --- | --- | --- | --- | --- | --- |
| CRAN | 26,206 | 51 | 48 | 0 | 2 |
| Bioconductor 3.24 | 3,880 | 54 | 54 | 3 | 105 |
| PyPI, the most frequent ones | 4,999 | 206 | 198 | 50 | 365 |
| PyPI, bioinformatics | 2,330 | 172 | 171 | 101 | 295 |
| conda-forge | 35,187 | 725 | 712 | 24 | 67 |
| bioconda | 13,169 | 840 | 753 | 72 | 137 |
| All | 85,771 | 2,048 | 1,936 | 250 | 971 |

An install also asks for a dependency. Each package one time as the request, with the dependencies that the base does not have:

| Request | Installs that ask without the rows | Installs that ask |
| --- | --- | --- |
| CRAN | 0.8 % | 0.4 % |
| Bioconductor | 2.8 % | 2.5 % |
| PyPI, the most frequent ones | 5.8 % | 4.8 % |
| PyPI, bioinformatics | 29.4 % | 9.1 % |
| conda-forge | 7.3 % | 4.1 % |
| bioconda | 33.2 % | 15.4 % |

The row of `matplotlib` makes most of the difference for PyPI: its wheel has the terms of each bundled font and library in one text. A new text of such a package asks again until the review reads it.

An install that moves a package of the base to another version, or takes it into a named environment, can also ask for this package. The table does not count these installs.

The conda numbers take the newest build of each dependency and not a solve, thus they are estimates.

## Goals / Non-Goals

**Goals:** a person decides about each license that is not clear, before a build, one time for each text. An open license gives no question.

**Non-Goals:**

- The dialog, and the proof that a person made the claim. `inflexa-pkg` cannot prove it. The contract says who gives the file, and the caller enforces it.
- The base catalog. Its packages are reviewed in this repository.
- A package whose stated license is open and whose source has a different file that limits the use. An install does not read the files of such a package.
- A project or a generation from before this change. Nothing handles one in a special way.
- A legal judgment. The result says what the check found, and not if a use is permitted.

## Decisions

### 1. One module decides, for all sources

`inflexa_pkg::licenses` is the only place that says if the license of a package that an install adds is clear. It takes what a package states and its license files, and gives `Open`, `OpenNotStated`, or the reason and the text. R, conda, and PyPI go through it.

The list of the open licenses is a file beside it, `open-licenses.txt`, with one SPDX id in each line. It started from the licenses that OSI or FSF approves, plus ids such as `CC-BY-3.0`, `PSF-2.0`, and `HDF5`. Each line is an id of SPDX. An id whose text gives no right to distribute an unmodified copy is not in it, for example `EPICS` and `python-ldap`. `LicenseRef-Unlimited` is not in the list, although the generator writes it for the `Unlimited` of R. The check reads the name in a `LicenseRef-` as words, thus `LicenseRef-Unlimited` and `LicenseRef-Public-Domain` are open: about 85 packages of conda-forge would ask without this. One name is no license: the generator writes `LicenseRef-<Package>` for the license file of a package, thus the check does not read the name of the package itself. An old id such as `GPL-2.0+` is not in the list, thus the caller gives `GPL-2.0-or-later`. `CC-BY-NC-*`, `CC-BY-ND-*`, `BUSL-1.1`, `Elastic-2.0`, and the like are not in it. The flags of the crate `spdx` do not decide, thus an update of the crate changes no answer in silence.

A second list, `reviewed-licenses.toml`, has the texts that a review in this repository cleared: the package, the SHA-256 of the text, the proof, a link, and the reason. A row clears this text of this package and no other one. The digest is the one of decision 4. A changed text needs a new review. The catalog has its own reviews in `base-licenses.toml`, for the archives of `pixi.lock` (`catalog-licenses`). The two share only the list of the open licenses.

A digest shows a change only when the text comes from a license file. A package with no license file has an empty text, or only the name that it states, and this text stays equal when the license of a new version changes. The same is true for a file with only the holder of the copyright. Thus a row for such a text also names the `version` that its proof is for, and it clears no other version.

The link of a row is a file of a CPAN release, or of a commit or a tag with a version on GitHub or GitLab. A test refuses each other link, because a branch such as `main` can have other words tomorrow. A branch can also have the form of a version, for example `3.12`. No pattern sees this, thus the person who reviews the row looks at it. The checks of the rows are in the test and not in the program, because the file is a part of the program.

A row says what its proof is:

- `text`: the words permit the use and the distribution for each person. The row clears an install.
- `permission`: the authors gave a permission to us. An install still asks, because the person who installs does not have it.

The file has the rows of the packages that cause most of the questions and that have a proof, for example the Perl modules with no license field. A package without a proof has no row. A row names one package: no row has a prefix or a pattern.

`R_LICENSE_FORMS` stays in the generator. It gives the SPDX id for a recipe, and it does not decide if a license is clear.

### 2. What is clear

The rule is small, and what it does not know asks:

1. **The stated license is open.** It is an SPDX expression that is true with only open licenses, or each of its words is a name of `license-names.txt`, a number, or a word of `license-words.txt`. One other word, for example `non-commercial`, `Modified`, or `like`, and it is not open. No archive is read. This decides 83,085 of the 85,771 packages.
2. **A word of a limit** (`commercial`, `academic`, `only`, ...) in a stated license that is not open, or a license of SPDX that is not in the list, always asks. No file clears it. An addition after `WITH` that is not of SPDX does not hide it. Of the exceptions of SPDX, only `freertos-exception-2.0` limits the use, and it always asks. No such word is in the two lists of rule 1. `-only` directly after a digit, as in `GPL-3-only`, is a part of the name, and `GPL-3 only` asks: 11 open packages, for example `bowtie`, would ask without this.
3. **Else each license file must be, as a whole, the text of one open license.** The text detection of `spdx` has a score of 0.9 or more for the complete text, and no word of a limit is in the file more often than in the text of that license. One other file, and the package asks. The short notice of a license is not its text, because the count of the words has no measure for it.
4. **A row of `reviewed-licenses.toml`** has the text.

`MIT + file LICENSE` and `BSD_3_clause + file LICENSE` of R are open by their name: R defines this file as the year and the holder of the copyright. Of 700 such files that the count read, none has a limit. For each other `<license> + file X`, `X` must be open.

A wheel has three fields. A limit in one of them wins. A license text in `License` is a license file, and no other field clears a text that the check does not know. Else `License-Expression` decides alone. Without it, an open `License` or an open classifier is sufficient, because fields such as `BSD, see the file` with an open classifier are frequent. The metadata of the index decides first. When it is absent, when its request fails, or when it is not clear, the metadata and the files in the wheel decide. The JSON API of PyPI is not used: a private package could get the license of another package with its name.

Some build tools write a space in place of each line end into `License`. The detection removes the lines of the title and of the holder, thus it would see nothing of such a text. The check makes the lines again from the double spaces, before the detection only.

More than 4 MiB of license files in one archive ask, and are no error. The text for the person then names the package and the version. In the source of an R package, one license file with more than 4 MiB is an error of the generator. The largest one of the count has 36 KB.

**What still passes.** The check does not explain each word. One short line without a word of the list, beside a complete open text, passes: `No resale.`, `You need a license from Acme.`, a condition in a script that the list does not have. Five short texts of SPDX that are not open pass behind an MIT text in one file: `Gutmann`, `Linux-man-pages-1-para`, `diffmark`, `Aspell-RU`, and `Zeeff`. **This limit is accepted** by the owner of the project and the maintainer on 2026-12-29. Six rounds of a review could not close it: each rule that explains the words needs a list of what a line of the holder can be, and this list always has a hole. In place of such a rule, the results of `plan`, `lock`, and `activate` name each package that only its files cleared, or that one field cleared against another one or beside a license text (`open_not_stated`), thus it is not silent. `activate` has the list because a script can print only the last result. Another text of this form is not a defect of the change.

| Alternative | Why not |
| --- | --- |
| Explain each word of a file, and warn for each other word | 1,427 lines of code, and each review found a line that passes in silence |
| Only the stated license, and no file | 22 % of the PyPI installs in bioinformatics ask |
| `spdx::imprecise_license_id` | It compares a prefix, and it maps `gnu gpl v2` to `GPL-3.0` |
| No classifier clears an unknown `License` field | More wheels ask, each with an open license |

### 3. What an install adds

An archive that is in the new lock, and not in `default` or `tools` of the base and not in the active generation. The SHA-256 of the archive decides, as for `fetch`. Without the comparison with the active generation, each later install of a project asks again for the same package.

### 4. The text and its digest

`text` in the result is what the person reads and signs, and `license_sha256` is the SHA-256 of exactly these UTF-8 bytes. It has these parts: the stated license when it is not open, or when no file is left, and then each license file that is not open, in the order of the names. Two forms that are not open stay out, because they only say where the text is. The first one is the `file X` of R, alone or after an open license. The second one is an expression in which each term is open or is only a `LicenseRef-` with no limit and no addition. A term has no other part than a license and an addition. Thus an R package has the same digest from its source (`file LICENSE`) and from a channel. The license text in the metadata of a wheel is a part with the name `License text`, before the files. For a wheel, the stated license has each field and classifier, also an open one, because the person must see that they do not agree. One part is the text as it is. With more than one, each part is a line `==> <name> <==`, the text, and a line end if the text has none. For a package that states nothing and has no file, the text is empty.

The digest is over the text and not over the archive. Thus a new version with the same text gives no question, and a changed text gives one. A byte that is not UTF-8 becomes U+FFFD.

### 5. The result

Outcome `needs-attestation`, exit code `6`, from `plan` and `lock`:

```json
{
  "schema": 1,
  "outcome": "needs-attestation",
  "packages": [
    {
      "ecosystem": "conda",
      "name": "bioconductor-example",
      "version": "1.2.0",
      "license": "file LICENSE",
      "reason": "limited",
      "detail": "`LICENSE` adds \"commercial\" to `MIT`",
      "text": "Free for non-commercial use",
      "license_sha256": "6f0c..."
    }
  ]
}
```

- `reason` is `limited` (a word limits the use, or a known license is not open, in one of the files or fields), `unknown` (we do not know the text), or `not-stated`.
- `license` is `null` when the package states none.
- The result has all packages of all environments, sorted, with one entry for each text of a version. A person decides one time.

It is not the outcome `error`: a caller can act on it, as on `conflict`. The exit code tells a script the same. After a repair, `plan --after` gives the same result, because a person needs no history of the build.

### 6. The file of the claims

```json
{
  "schema": 1,
  "attestations": [
    {
      "ecosystem": "conda",
      "name": "bioconductor-example",
      "license_sha256": "6f0c...",
      "claim": "license-permits-use",
      "person": "u-7f3a",
      "date": "2026-12-29"
    }
  ]
}
```

- `claim` is `owner` (I own the package), `organization` (my organization owns it, or has a permission), or `license-permits-use`.
- `person` is an opaque id of 1 to 128 ASCII letters, digits, `-`, `_`, or `.`. An email address does not fit, because the SBOM can go to other people.
- `date` is the date of the claim.
- An unknown field, claim, or schema is a usage error. An entry that no package needs has no effect on an install.

**Who gives the file.** Only a person makes a claim. The caller writes the file from the answer of a person to the shown text. An agent must not write the file and must not select `--attestations`. `inflexa-pkg` cannot see the difference, thus README and `--help` say it, and the caller enforces it. No step that runs the code of a package gets the file: `build` does not mount the project, and `check` has no write access.

### 7. The project keeps the claims

`gen-<N>/attestations.json` has the entries of the active generation, and the given entries, in the format of the given file. `plan` keeps each given entry: `lock` can ask for a dependency that only a built archive has, and a `plan` that drops the claim for it would leave the install with no way out. `plan` is the only writer, as for `project.toml`. For two entries about one text, the one of the active generation stays. A generation with no entry has no file. The written file has the same limit of 16 MiB as the given one, thus `plan` stops before a build and `lock` can always read it. An install that stopped keeps no claim. After a stop of `lock`, the caller thus gives the earlier claims together with the new ones. README and the message say it. The digest of `check` covers the file, because it covers each file of the generation, thus nothing can change it before `activate`.

An entry stays when its package leaves. It is a claim about a text and not a list of the packages, and the SBOM names only the entries of its components.

### 8. `lock` asks the same question again

`lock` solves again, and a channel can change after `plan`. Thus `lock` calls the same function on its own locks, with the file that `plan` wrote. The packages of the build are not asked again: `plan` had their license, and `take_built` refuses each other name and version. `lock` takes the archives that the check read from `.install-<id>/checked/`, thus it does not download them again.

### 9. The SBOM

`inflexa-pkg sbom --attestations <file>` takes the file of a generation. The SBOM does not have the text of the check, thus an entry for an older text of the package is there too. A component with the ecosystem and the name of an entry gets one property `inflexa:attestation` for each entry, with the JSON of the entry. Separate properties would lose which value goes with which one when a package has two entries. A package that states no license stops the SBOM today. With an entry it does not. It still does for a package that only a row or a license file cleared, as before this change: the SBOM has no text for it. `--pkg-cache` gives the license files of a wheel.

### 10. The generator

`generate --json` gives the stated license and the texts of the license files of each recipe of a user install: the files of `file X`, or `LICENSE`, `LICENSE.md`, `LICENSE.txt`, and `COPYING` when the field names none. In such a run, a text that the tables do not know gives the recipe `LicenseRef-<Package>`. With `--sources` it is an error as before, because this run is for the public channel, and no license file is read.

A package that needs an attestation is in `custom-pkgs/` of its project only. No step of an install writes to a channel, and this change adds none.

## Risks

- **A wrong stop** breaks "please install this". The numbers above are the measurement, the reviewed list is the correction with no change of the code, and the person can always continue.
- **A wrong pass.** See "What still passes" in decision 2. Also, a private package with the name, the version, and the empty text of a row is clear.
- **Equal scores.** The detection of `spdx` takes one of two licenses with the same score at random. Three runs of the count gave the same answers, but `lock` asks the same question again and can thus, in theory, stop an install that `plan` passed.
- **`spdx` changes its texts.** `open-licenses.txt` is ours, and `Cargo.lock` has one version. A test compares the text of each license of SPDX with the list, thus an update that changes an answer fails.
- **Time.** `plan` makes one more request for each new wheel (8 at a time) and downloads the archive of a package that is not clear, which `lock` then does not. The text detection loads in 75 ms, one time, when the first file is read.
- **Size.** The texts of `spdx` would add 4.3 MB to the binary, which has a limit of 60 MB. Thus `license-limits.json` has only the words of a limit in each open license, and a test compares it with the texts. The store of the detection, 2.1 MB, is in the binary.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| B1 | One function decides, with the simple rule, for R, conda, and PyPI. What it does not know asks. | `licenses/check.rs` `decide`, `Stated` | `each_open_license_of_spdx_passes_and_no_other_one`, `the_stated_license_of_a_conda_or_an_r_package`, `the_fields_of_a_wheel_have_one_order`, `each_license_file_must_be_open_when_the_stated_license_is_not`, `the_notice_of_a_license_is_not_its_text`, `a_word_of_a_limit_is_in_no_list_of_open_words`, `the_file_has_the_words_of_a_limit_of_each_open_license` | X2, X4, K1 to K4, K13, K19, R3, T27 |
| B11 | Each license file of an archive goes through B1. The folder `licenses/`, the name, or `License-File` makes a file a license file, and no fourth way exists. No such file is ignored in silence but a list of authors. The names count for the limit of 4 MiB. | `archive.rs` `conda_licenses`, `wheel_licenses` | `the_license_files_of_a_conda_archive_are_in_each_part`, `an_old_archive_and_a_link_give_a_license_file`, `the_license_files_of_a_wheel_are_in_its_metadata_folder`, `the_names_of_license_files_have_the_limit_too` | K5, K8, K17, R1, T28 |
| B2 | Each archive that the new locks have, and the base and the active generation do not have, goes through B1, in each environment, also a dependency. So does each R package of the build. | `install/licenses.rs` `new_archives`, `run` | `scenario_an_install_asks_for_each_license_that_is_not_clear`, `a_wheel_decides_when_the_index_gives_no_metadata` | |
| B3 | A stop is before the build and changes nothing. One result with exit code 6 has all packages with license, reason, text, and digest. | `plan.rs` `check_licenses`, `failure.rs` `explain` | `scenario_an_install_asks_for_each_license_that_is_not_clear`, `a_license_that_is_not_clear_after_a_repair_asks_a_person` | |
| B4 | `license_sha256` is the digest of the shown `text`, which has each file and field that is not clear. Only a reference to a file stays out. An entry clears only this text of this package. A wrong field, claim, digest, date, or person id refuses the file. | `check.rs` `text_of`, `attestation.rs` `read`, `of` | `a_person_reads_what_the_digest_is_for`, `files_that_nobody_read_are_never_clear`, `a_file_with_a_wrong_entry_is_refused`, `scenario_a_new_text_asks_again` | X3, X7, K6, K9, K15, K16, R2, R6, X25, X26 |
| B5 | `attestations.json` has the entries of the generation before it, and the given entries, and the limit of its reader. `plan` is the only writer. | `plan.rs` `check_licenses` | `scenario_an_install_asks_for_each_license_that_is_not_clear`, `scenario_a_dependency_that_only_the_built_archive_has_asks_one_time`, `a_generation_gets_no_file_that_the_next_step_refuses` | X1, X27, R5 |
| B6 | `lock` solves again, thus it calls B2 too, with the file of B5. | `lock.rs` | `scenario_a_new_text_asks_again`, `scenario_a_dependency_that_only_the_built_archive_has_asks_one_time` | X1 |
| B7 | The SBOM names the entries of a package, and an attested package without a license does not stop it. | `sbom/mod.rs` `claims_of` | `scenario_the_sbom_names_the_claims_of_a_person`, `scenario_the_sbom_names_the_claim_for_a_wheel` | K10, K22, R7 |
| B8 | `--help`, README, and the message say that only a person attests. Only `plan` gets the file. | `cli.rs`, `NeedsAttestation`, `project-install.sh` | the message in `scenario_an_install_asks_for_each_license_that_is_not_clear`, the case `licenses` of `scripts/project-install/test.sh` | |
| B9 | `generate --json` gives the stated license and the license files. Without `--sources`, an unknown license is no error. With it, it stays one. | `generate.rs` `license_files`, `builder.rs` | `an_unknown_license_fails_the_catalog_and_not_the_install_of_a_user` | |
| B10 | A package that only its files cleared, or one field against another one or beside a license text, is named in the results of `plan`, `lock`, and `activate`. `lock` has the last word on the packages of its locks. | `Plan.open_not_stated`, written by `plan.rs` and `lock.rs` | `scenario_an_open_license_does_not_stop_an_install`, `a_package_of_two_environments_is_named_one_time`, `a_wheel_with_the_name_of_a_build_is_named_one_time`, `scenario_a_dependency_that_only_the_built_archive_has_asks_one_time` | X5, X6, T1, K7, K11, K18, R4, O2, X28, T26 |
| A16 | A row of `reviewed-licenses.toml` clears one text of one package. Without a license file with terms, it clears only the version that it names. The proof `permission` does not clear an install. | `licenses.rs` `is_reviewed` | the tests of `licenses.rs`, `a_reviewed_text_is_clear` | P1 |
| A24 | Each line of `open-licenses.txt` is an id of SPDX, and no id limits the use or the distribution. | `licenses.rs` `is_open` | `each_open_license_is_an_id_of_spdx`, `a_license_that_limits_the_use_is_not_open` | |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| A person, through the caller | Make a claim for this project | Yes |
| An agent | Start an install, read the result, show it | Yes |
| An agent | Write the file of the claims | No. The caller enforces it |
| `plan` | Read `--attestations` and `attestations.json` of the active generation, write the one of the new generation | Yes |
| `lock`, `sbom` | Read `attestations.json` | Yes |
| `build`, `check` | Change a claim | No. No mount, or a mount with no write access |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| `gen-<N>/attestations.json` | ecosystem, name, digest | `plan` | None. A generation never changes | None |
| The file of the caller | ecosystem, name, digest | The caller | One run of an install | A claim for an old text does not match (B4) |
| `.install-<id>/checked/<env>/` | The SHA-256 of the archive, which `lock` compares | The check | The end of the install deletes the folder | None |
| `reviewed-licenses.toml` in the binary | ecosystem, name, version if the row has one, digest | A pull request | A release | A review reaches an install with the next release |
| `license-limits.json` in the binary, from the texts of `spdx` | SPDX id | A pull request | A test compares each line with the text | None |

### Concurrency

| Operations | Result |
| --- | --- |
| Two installs from one generation, each with its claims | One activates. The other one gets `project-changed` and runs again with its own file. It sees the claims of the first one |
| Two people attest one text | The entry that is active first stays |
| The channel changes between `plan` and `lock` | `lock` asks (B6), and the project does not change |

## Questions for the user

None is open. The answers of 2026-12-29: a package that states no license asks. The limit of "What still passes" is accepted. The two lists live in `inflexa_pkg::licenses`.
