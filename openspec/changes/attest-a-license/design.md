# Design

## Context

`plan` solves the complete project before a build, and it deletes its folder when it stops. Thus a stop at the end of `plan` is before each build and changes nothing.

What `plan` has at this point:

| Package | The stated license | The license file |
| --- | --- | --- |
| R package that this install builds | `License` of `DESCRIPTION`, read by `inflexa-r-recipes` | In the source that the generator reads |
| conda package, also an R package of a channel | `license` of the record in the lock | `info/licenses/` in the archive. In a `.conda`, it can be in the `info-` part or in the `pkg-` part |
| Wheel | `License-Expression`, `License`, and the classifiers in `<wheel>.metadata`. `sbom` reads them already | `*.dist-info/` in the wheel |

### The numbers

Counted on 2026-12-29 with the check of the texts (decision 2), which the second pull request brings, on the current indexes, before the rows of `reviewed-licenses.toml`. The license files were read for each package whose metadata is not clear. For the R packages with a license such as `MIT + file LICENSE`, they were read for a random sample of 700 of 8,913: no question.

The numbers of conda-forge and bioconda are too high in the two tables. The count read only the `info-` part of a `.conda`. In a random sample of 60 packages for which it found no license file, 23 had one in the `pkg-` part. The second pull request starts with a new count of the two parts.

| Source | Packages | Not clear | Of these, nothing stated | With the rows |
| --- | --- | --- | --- | --- |
| CRAN | 26,206 | 29 | 0 | 27 |
| Bioconductor 3.24 | 3,880 | 32 | 3 | 32 |
| PyPI, the most frequent ones | 4,999 | 159 | 50 | 159 |
| PyPI, bioinformatics | 2,330 | 147 | 101 | 146 |
| conda-forge | 35,187 | 630 | 30 | 617 |
| bioconda | 13,169 | 830 | 153 | 743 |

An install also asks for a dependency. Each package one time as the request, with the dependencies that the base does not have:

| Request | Installs that ask | With the rows |
| --- | --- | --- |
| CRAN | 0.2 % | 0.1 % |
| Bioconductor | 1.7 % | 1.7 % |
| PyPI, the most frequent ones | 3.0 % | 3.0 % |
| PyPI, bioinformatics | 8.3 % | 7.4 % |
| conda-forge | 5.4 % | 3.2 % |
| bioconda | 18.4 % | 15.0 % |

The last column of the two tables also has a row for `x13binary`, which is not in this change, because its license has an indemnity and gives no right to distribute outside the United States. The second pull request counts again. The conda numbers take the newest build of each dependency and not a solve, thus they are estimates. Most of the questions that stay on bioconda are for a package itself, and not for a dependency: its recipe names no license that we know, or its license limits the use. In a list of 120 packages that people asked for, 5 ask.

A package with no metadata is thus rare enough to ask. It does not stop each install.

## Goals / Non-Goals

**Goals:** a person decides about each license that is not clear, before a build, one time for each text. An open license gives no question.

**Non-Goals:**

- The dialog, and the proof that a person made the claim. `inflexa-pkg` cannot prove it. The contract says who gives the file, and the caller enforces it.
- The base catalog. Its packages are reviewed in this repository.
- A package whose stated license is open and whose source has a different file that limits the use. An install does not read each file of a package.
- A legal judgment. The result says what the check found, and not if a use is permitted.

## Two pull requests

The first one has the list of the open licenses, the reviewed texts, and their reader. The catalog (#167) can use `is_open` now. `is_reviewed` needs the digest of decision 4 and the class of each file, thus a caller can use it only with the second pull request. The second one has the check of the stated license and of the texts, the claims, and the stop of an install.

The check of the texts is not finished. Its reviews found limits that pass in silence, each time in a line of the holder of the copyright. Such a line is the only place where a word needs no explanation, and its rule is a list of the words that end it. The second pull request must close these cases first:

- `Copyright (c) 2024 Acme Proprietary` and `Copyright 2024 Acme, CC BY-NC 4.0` pass in silence.
- A condition in a script without lower case passes in silence.
- `Copyright 2024 Acme, Raleigh, NC` in the `License` field of a wheel with an open license asks, because `NC` is also a word of `CC BY-NC`.

## Decisions

### 1. One module decides, for all sources

`inflexa_pkg::licenses` is the only place that says if a license is clear. It takes what a package states and its license files, and gives `clear`, or the reason and the text. R, conda, PyPI, and later the check of the catalog call it.

The list of the open licenses is a file beside it, `open-licenses.txt`, with one SPDX id in each line. It started from the licenses that OSI or FSF approves, plus ids such as `CC-BY-3.0`, `PSF-2.0`, and `HDF5`. Each line is an id of SPDX. An id whose text gives no right to distribute an unmodified copy is not in it, for example `EPICS` and `python-ldap`. `LicenseRef-Unlimited` is not in the list, although the generator writes it for the `Unlimited` of R: the generator writes the same id for a package with the name `Unlimited`, and each author can use a `LicenseRef-`. The field of the R package must decide, and not this id. For an R package of a channel, the record has only this id, thus such a package asks. The second pull request must close this case. An old id such as `GPL-2.0+` is not in the list, thus the caller gives `GPL-2.0-or-later`. `CC-BY-NC-*`, `CC-BY-ND-*`, `BUSL-1.1`, `Elastic-2.0`, and the like are not in it. The flags of the crate `spdx` do not decide, thus an update of the crate changes no answer in silence.

A second list, `reviewed-licenses.toml`, has the texts that a review in this repository cleared: the package, the SHA-256 of the text, the proof, a link, and the reason. A row clears this text of this package and no other one. The digest is the one of decision 4. Thus the catalog and an install share one list, and a changed text needs a new review in the two places.

A digest shows a change only when the text comes from a license file. A package with no license file has an empty text, or only the name that it states, and this text stays equal when the license of a new version changes. The same is true for a file with only the holder of the copyright. Thus a row for such a text also names the `version` that its proof is for, and it clears no other version.

The link of a row is a file of a CPAN release, or of a commit or a tag with a version on GitHub or GitLab. A test refuses each other link, because a branch such as `main` can have other words tomorrow. A branch can also have the form of a version, for example `3.12`. No pattern sees this, thus the person who reviews the row looks at it. The checks of the rows are in the test and not in the program, because the file is a part of the program.

A row says what its proof is:

- `text`: the words permit the use and the distribution for each person. The row clears the catalog and an install.
- `permission`: the authors gave a permission to us. The row clears only the catalog, and an install still asks.

This change makes the file with the rows of the packages that cause most of the questions and that have a proof, for example the Perl modules with no license field. A package without a proof has no row. A row names one package: no row has a prefix or a pattern.

`R_LICENSE_FORMS` stays in the generator. It gives the SPDX id for a recipe, and it does not decide if a license is clear.

### 2. What is clear

The stated license:

1. An SPDX expression is clear when a choice of its `OR` has only open licenses.
2. Another text is clear when each of its words is the name of an open license family (`GPL`, `BSD`, `MIT`), a number, or a word of a short fixed list (`license`, `version`, `or later`). One other word, for example `non-commercial` or `academic`, and the text is not clear.
3. A wheel has three fields, and they have one order. A limit in one of them wins (`Free for non-commercial use`). `License` can be a text of more than one line: then a limit in one line of it also wins, for example `Proprietary` before a line of the holder. The check looks at the single lines only when it knows no license in the text, because the GPL also has the word `proprietary`. Else `License-Expression` decides alone, and no other field clears it when it is not known. Without `License-Expression`, `License` decides. When the check does not know the words of `License`, a classifier of an open license decides, with a warning that names `License`. A field that does not decide and that the check does not know gives the same warning.
4. A name that projects use for a license with a limit is not known: `Modified MIT`, or an exception that is not of SPDX. The one exception of this rule is `WITH exceptions` after a GPL, the name of Fedora for the exceptions of the GNU runtime libraries, which only add permissions.

A limit in the stated license always stops. The license files decide in three cases: when the stated license is not known or absent, when a wheel has an open field beside one that is not known, and when an R package states `<license> + file X`, because `X` adds terms. Of the alternatives of an R license (`|`), one clear alternative is sufficient.

- A file is open when the text detection of `spdx` finds an open license in it and no other one, and the complete text has no phrase that limits the use. The check looks for one license, removes its lines, and looks again, until it finds nothing. When it finds 8, it stops, and the file is not open. The largest count in the packages above is 5.
- Each word of a file has an explanation, or the file has unknown terms. The text of an open license or of an exception of SPDX explains a word when 8 words in a row, with this word, are in it. A line with only the holder of the copyright or only the name of an open license explains its words. There is no tolerance: one word without an explanation is an unknown term. `to any Acme employee obtaining` in the MIT text changes two words, and it changes who gets the permission.
- A line of the holder has the mark of a copyright and names. A word of a condition (`must`, `only`, `customers`), a second sentence, or two words in a row in lower case that no name has, and the line is no line of the holder.
- A limited license can copy an open one, for example `BSD-3-Clause-No-Military-License`. Beside other open texts, almost all of its words have an explanation. For this reason, a line is unknown when it has 8 words in a row that only the limited texts of SPDX have. A sequence that is completely in lines of the holder does not count: `Her Majesty the Queen in Right of Canada` is in a limited text, and it is a name.
- The detection compares the complete file with one license at a time, and thus finds few of them in a file with many. For this reason it also gets the paragraphs with unknown terms alone. It takes from them only a license that is not open. An open license in unknown terms does not make them known.
- For a license that is not known or absent, one open file and no file with a limit are necessary.
- For the same case, the own file of the package (`LICENSE`, `LICENCE`, `COPYING`, or `COPYRIGHT`, with or without a number and an ending, for example `LICENSE0.txt`) must not be completely unknown, also when the field names another file. A file in a folder is the one of a part. Else the open file is only the one of a bundled part, for example of OpenSSL. An unknown file of a bundled part gives a warning. A text in the metadata of a wheel is not a file. The table below has the counts.
- For `<open license> + file X`, only a limit in `X` stops. Of 143 R packages with such a file and a license that is no template, 88 files have an open license or only the holder of the copyright, 47 have other words, for example a note on the citation, and 8 have a limit. A question for each note teaches people to click. A file that the field does not name gives only a warning, also when it has a limit.

When a clear package has a file with unknown terms, the result of `plan` has one warning that names the package and the file. Thus silence has one meaning: the check knows each word that it read. A file with only the year and the holder of the copyright, as R wants it for `MIT + file LICENSE`, has no terms.

The file that R wants for `MIT` or `BSD` can be absent, because conda archives often do not have it: no warning. For another license, an absent `X` gives the warning. A stated license that is not known gives the warning with the name `License` when a file or a classifier of an open license clears it, because this is no proof for the stated name.

A phrase only makes a question from a warning. The list of the phrases is not complete, and a clause that it does not have gives the warning.

The phrases are compared with the text as one line, without the marks of a comment, because a line end can be in the middle of a phrase. Some open licenses have a phrase of a limit, for example "for commercial or non-commercial use". The list of these sentences removes a phrase only when the phrase is completely in the sentence. Thus "commercial or non-commercial use is prohibited" stops. A test reads the text of each license of `open-licenses.txt`, and another test has a sentence for each phrase.

The price of these rules: a limit in words that we do not know passes with a warning and no question. In the 85,771 packages above, 516 give a warning (0.6 %). A title that is not only the name of a license is one cause, for example `The demo license`. The section "Risks" names what passes with no warning.

| Alternative | Why not |
| --- | --- |
| Fewer than 4 words in a row without an explanation are a title or a name | `For Acme, without restriction` passes in silence. Without this tolerance, 39 more packages give a warning |
| Only the stated license | `file LICENSE` says nothing: of 58 R packages with it, 33 have an open license, 15 have a limit, and 10 have a text that we do not know |
| Only the text detection | It needs the archive of each package. A stated open license is enough for 97 % of the packages of the count |
| `spdx::imprecise_license_id` | It compares a prefix, and it maps `gnu gpl v2` to `GPL-3.0` |
| 12 or fewer words beside an open license are a title | `You must pay a yearly fee to the vendor.` has 8 words and passes in silence |
| Compare only with the license that the detection found | It often names another variant, and then the own text of 148 open licenses has unknown terms |
| Shorter sequences than 8 words | With 4 or 6 words, two limited texts of SPDX, `Clips` and `pkgconf`, pass in silence beside open ones. With 8, none does |
| No classifier clears an unknown `License` field | 26 more wheels ask, each with an open license, for example `pytest-django` and `pyinstaller`, whose field is a sentence and not a name |
| Ask also for each unknown note beside an open license | 47 more R packages ask, all with an open license |
| (a) When the stated license is not known, ask for each file with unknown terms | 141 more packages of the 85,771 of the count ask, almost all with an open license |
| (b) The same, only for the own file of the package when it is completely unknown. **Selected** | 3 more packages ask, and one of them has a limit |
| (c) The same, only a warning | One package with a limit installs with a warning, because the license of OpenSSL is in a file beside its own |

### 3. What an install adds

An archive that is in the new lock, and not in the base and not in the active generation. The SHA-256 of the archive decides, as for `fetch`. A package that stays gives no question, also when the project has it from before this change.

### 4. The text and its digest

`text` in the result is what the person reads and signs, and `license_sha256` is the SHA-256 of exactly these UTF-8 bytes. It has these parts: the stated license when it names a limit or a license that we do not know, or when there is no license file that is not open, and then each license file that is not open or has terms beside an open license, in the order of the names. The license text in the metadata of a wheel is a part with the name `License text`, before the files. One part is the text as it is. With more than one, each part is a line `==> <name> <==`, the text, and a line end if the text has none. The name of the stated license is `License`. The name of a file is its path in the folder of the license files, without the version of the package. Else each version has another digest. For a package that states nothing and has no file, the text is empty.

The digest is over the text and not over the archive. Thus a new version with the same text gives no question, and a changed text gives one. A byte that is not UTF-8 becomes U+FFFD. The largest text of the count has 1.3 MB. The limit is 4 MiB for one package, and an install with a larger text stops with an error.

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
      "environments": ["default"],
      "license": "file LICENSE",
      "reason": "limited",
      "detail": "the license text says \"non-commercial\"",
      "text": "Free for non-commercial use",
      "license_sha256": "6f0c..."
    }
  ]
}
```

- `reason` is `limited` (a word or a known license limits the use), `unknown` (we do not know the text), or `not-stated`.
- `license` is `null` when the package states none.
- The result has all packages of all environments, sorted, with one entry for each text of a version. A person decides one time.

It is not the outcome `error`: a caller can act on it, as on `conflict`. The new exit code tells a script the same.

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
- An unknown field, claim, or schema is a usage error. An entry that no package needs has no effect, and the project does not keep it.

**Who gives the file.** Only a person makes a claim. The caller writes the file from the answer of a person to the shown text. An agent must not write the file and must not select `--attestations`. `inflexa-pkg` cannot see the difference, thus README and `--help` say it, and the caller enforces it. No step that runs the code of a package gets the file: `build` does not mount the project, and `check` has no write access.

### 7. The project keeps the claims of its packages

`gen-<N>/attestations.json` has one entry for each archive of the generation that a claim cleared: the fields of the claim, the version, and `archive_sha256`. The SHA-256 of the archive is the key: two builds of one version can have different texts, and an environment can have each of them.

`lock` is the only writer, because only `lock` knows the archives of the new generation: it solves again, and the archive of a build does not exist before.

- `plan` puts the claims that its packages need into `plan.json`, and nothing into the generation.
- An archive that stays keeps its entry.
- An archive that the install adds gets an entry from an entry of the active generation with the same name and digest of the text, or else from `plan.json`.
- An archive that leaves takes its entry with it. The older generation still has it.

A generation with no such archive has no file. The digest of `check` covers the file, because it covers each file of the generation, thus nothing can change it before `activate`.

### 8. `lock` asks the same question again

`lock` solves again, and a channel can change after `plan`. Thus `lock` calls the same function on its own lock, before it fetches an archive, with the entries of the active generation and the claims of `plan.json`. An archive with a text that none of them has stops the install. The packages of the build are not asked again: `plan` had their license, and `take_built` refuses each other name and version. `plan.json` is not in a mount of `build`.

### 9. The SBOM

`inflexa-pkg sbom --attestations <file>` takes the file of a generation. The SHA-256 of the archive selects the component. A component with an entry gets the properties `inflexa:attestation:claim`, `:person`, `:date`, and `:license_sha256`. A package that states no license stops the SBOM today. With an entry it does not.

### 10. The generator

`generate --json` gives the stated license and the texts of the license files of each recipe: the files of `file X`, or `LICENSE` and `LICENSE.md` when the text is not known. In an ad hoc run, an unknown text gives the recipe `LicenseRef-<Package>`, as `file LICENSE` does. With `--sources` it is an error as before, because this run is for the public channel.

A package that needs an attestation is in `custom-pkgs/` of its project only. No step of an install writes to a channel, and this change adds none.

## Risks

- **A wrong stop** breaks "please install this". The numbers above are the measurement, the reviewed list is the correction with no change of the code, and the person can always continue.
- **A wrong pass.** Terms that the check does not know give only a warning. These terms pass in silence:
  - **Removed words.** The check looks for words without an explanation, and an absent word is not there. One phrase finds `without modification, are permitted` in a BSD text. No rule finds the general case.
  - **A clause of open licenses.** Each sequence of 8 words in it is in the text of an open license.
  - **Terms in a line of the holder that look like a name.** For example, `Copyright 2024 Acme Internal Release`.
- **A private package with the name of a reviewed one.** A row for an empty text knows only the name and the version. It also clears a package with the two from another channel of `channels.toml`.
- **Equal scores.** The detection of `spdx` takes one of two licenses with the same score at random. Two runs of the count gave the same answers, but `lock` asks the same question again and can thus, in theory, stop an install that `plan` passed.
- **`spdx` changes its texts.** `open-licenses.txt` is ours. `Cargo.toml` permits each `0.13`, and the second pull request, which compares the texts, pins the version.
- **Time.** `plan` makes one more request for each new wheel (8 at a time) and downloads the archive of a package that is not clear. The text detection loads in 75 ms. The word sequences of the texts of SPDX load in 0.5 s, one time, when the first file is read. The check needs a mean of 7 ms for the license files of a package, and 9 s for the worst input of 4 MiB. The implementation measures an install before and after.
- **Size.** The second pull request adds the texts of `spdx` to the binary, 6.4 MB: 2.1 MB for the detection, and 4.3 MB for the explanation of the words.

## Responsibility map

`missing` is a rule of the second pull request.

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| A1 | Only `licenses::clearance` decides if a license is clear, for each source. | missing | the names of open licenses in each usual form, and a name that needs the file | C5, K9, K25 |
| A2 | Each archive that the install adds goes through A1, in each environment, also a dependency. | missing | a dependency that nobody asked for, in `default`, `tools`, and a named environment | |
| A3 | An archive of the base or of the active generation gives no question. | missing | a second install in a project with an attested package, and with one from before this change | |
| A4 | A stop comes before the first build, leaves no file, and names all packages in one result. | missing | an R, a conda, and a PyPI package in one install, with the content of the project before and after | |
| A5 | An open license gives no question and no file. | missing | each source with an open license | |
| A6 | `license_sha256` is the digest of `text` in the same result. | missing | the digest of the shown text, and a changed name of a license that is not known | K22 |
| A7 | A claim clears only its package and its text. The claim of a person is about the right to use the package, thus it stays true for a new version with an equal text, also with an empty one. A row of A16 is a proof from a link, thus it does not. | missing | another package, another text, and the text of the metadata one time | V7 |
| A8 | The claims of a generation are the ones of its archives. `lock` is the only writer. | missing | add, keep, upgrade, and remove an attested package | |
| A9 | `lock` examines each new archive with A1, also one that `plan` did not see. It passes only when A1 or a claim clears it, except for the packages that the install built. | missing | a channel that changes between the two steps | |
| A10 | No code of a package reaches the claims. | `project-install.sh`, the mounts of `build` and `check` | the mounts in the script test | |
| A11 | `sbom` names each claim, and an attested package with no license does not stop it. | missing | an SBOM of a project with the two cases | |
| A12 | A file of claims with an unknown field, claim, or person id is refused as a whole. | missing | a file of claims with each of these problems | K27 |
| A13 | The catalog does not get weaker: `--sources` still refuses an unknown license text. | `builder.rs` `map_license` | exists, `a_license_form_without_a_spdx_mapping_is_refused` | |
| A14 | Our text says who can make a claim, in README, `--help`, and the message. | missing | the text of `--help` | |
| A15 | Each word of a license file that the check read is explained by the text of an open license, by a line of the holder, or by a line with only the name of an open license. There is no tolerance for a small count of words. A line with words that only limited licenses have is not explained. Else a clear package gives one warning with the package and the file, also when its field does not name the file. | missing | a clause, a changed word, a title, a name, and a holder with terms beside an open text | S1, S6, K6, K7, K8, K10, K11, K17, X30, X31, R1, T28, T30, T31, V3, V5, V9, V11, T33 |
| A16 | A row of `reviewed-licenses.toml` clears one text of one package. Without a license file with terms, it clears only the version that it names. The proof `text` is a right to use and distribute for each person, and it clears the catalog and an install. `permission` clears only the catalog. | `licenses.rs` `is_reviewed`. The caller says if a text has terms | `a_row_clears_one_text_of_one_package_for_its_proof`, `a_row_for_a_text_without_a_license_file_clears_only_its_version`, `an_embedded_row_clears_its_version`, `an_embedded_row_without_a_version_needs_a_text_with_terms`, `the_reviewed_licenses_are_valid` | K24, R5, T32, V6, V8, X33, X45, Y1, Y3, Y4, Y5, Y8, Y9, Y11 |
| A17 | A phrase that limits the use raises a warning to a question, wherever it is in the file. No open license has such a phrase. The list is not complete, and A15 catches the other terms. | missing | each phrase, each harmless sentence, and the text of each open license | C6, S2, K1, K4, K5, K16, K18, R4, V4, X35, T36 |
| A18 | A text of a license that is not open stops, also beside open ones in the same file. When it is almost equal to an open text, it gives a warning, and never silence. When the check stops before the end of a file, the file is not open. | missing | each limited license of SPDX beside open ones, and a file with too many licenses | K2, K19, X29, T29, M1, V1, V8 |
| A19 | When the stated license is not known, the own file of the package is not completely unknown. The own file is `LICENSE`, `LICENCE`, `COPYING`, or `COPYRIGHT`, with or without a number and an ending, and not in a folder. It counts also when the field names another file. A text in the metadata is not a file. | missing | an open file of a part beside an unknown own file, and a text in the metadata | K3, R2, R6, T34 |
| A20 | An open license does not ask, in each usual form of its text and its name. | missing | the text and the name of each open license | K12, K13, K14, K15, X32 |
| A21 | More than 4 MiB of license files of one package are an error. | missing | two files with more than 4 MiB together | C7, S3, K20 |
| A22 | The name of a file has no version of the package. | missing, the callers give the name | two versions with equal files | K23 |
| A23 | The fields of a wheel have one order. A limit in one of them wins, also in one line of a longer `License`. Else `License-Expression` decides alone, and no other field clears it. Without it, `License` decides, and an open classifier clears words of `License` that the check does not know, with a warning. | missing | each combination of the fields, and a limit in one line | S5, K10, K25, X28, R3, V2 |
| A24 | Each line of `open-licenses.txt` is an id of SPDX, and no id limits the use or the distribution. | `licenses.rs` `is_open` | `each_open_license_is_an_id_of_spdx`, `a_license_that_limits_the_use_is_not_open` | X41, Y2, Y6, Y7, Y15, Y16 |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| A person, through the caller | Make a claim for this project | Yes |
| An agent | Start an install, read the result, show it | Yes |
| An agent | Write the file of the claims | No. The caller enforces it |
| `plan` | Read `--attestations` and `attestations.json` of the active generation | Yes |
| `lock` | Write `attestations.json` of the new generation | Yes |
| `sbom` | Read `attestations.json` | Yes |
| `build`, `check` | Change a claim | No. No mount, or a mount with no write access |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| `gen-<N>/attestations.json` | SHA-256 of the archive | `lock` | None. A generation never changes | None |
| The file of the caller | ecosystem, name, digest | The caller | One run of an install | A claim for an old text does not match A7 |
| The claims in `plan.json` | ecosystem, name, digest | `plan` | The end of the install deletes the folder | A claim that the lock does not need has no effect (A8, A9) |
| `reviewed-licenses.toml` in the binary | ecosystem, name, version if the row has one, digest | A pull request | A release | A review reaches an install with the next release |

### Concurrency

| Operations | Result |
| --- | --- |
| Two installs from one generation, each with its claims | One activates. The other one gets `project-changed` and runs again with its own file. It sees the claims of the first one |
| Two people attest one text | The entry that is active first stays |
| The channel changes between `plan` and `lock` | `lock` asks (A9), and the project does not change |

## Answers

The owner of the project and the maintainer answered the questions of the first version on 2026-12-29:

1. A package that states no license asks.
2. A note beside an open license does not ask when it names no limit. It gives a warning (A15).
3. The two lists live in `inflexa_pkg::licenses`. The rows of the most frequent packages come with this change (A16).
