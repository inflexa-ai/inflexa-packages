# pkg-license-attestation

## Purpose

Defines which license of a package is clear, and how a person attests a license that is not.

## ADDED Requirements

### Requirement: One rule decides if a license is clear
Only `inflexa_pkg::licenses` SHALL decide if the license of a package is clear, for R, conda, and PyPI. `open-licenses.txt` SHALL have the SPDX id of each open license, and no other name. A stated license SHALL be open when it is one of these:
- an SPDX expression that is true with only open licenses. An exception SHALL be one of SPDX, or `exceptions` after a GPL.
- a text in which each word is the name of a family of open licenses, a number, or a word of a fixed list, with at least one name of a family. `|` SHALL separate alternatives.
- for a wheel without `License-Expression`, a classifier of an open license, when `License` is absent or not known.

The fields of a wheel SHALL have one order. A limit in one of them SHALL win, also in one line of a `License` text in which the check knows no license. Else `License-Expression` SHALL decide, and no other field SHALL clear it. Without it, `License` SHALL decide, and then the classifiers.

A license file SHALL be open when the text detection finds an open license and no other one, and no phrase of the complete text limits the use. A license that is not open SHALL stop also in a file with some open ones. When its text is almost equal to an open one, a warning SHALL be sufficient. When the detection stops before the end of a file, the file SHALL not be open. A phrase that limits the use SHALL never be in the text of an open license.

#### Scenario: A stated open license
- **WHEN** a package states `MIT`, `GPL-2.0-only OR LicenseRef-x`, `BSD 3-Clause`, or `GPL (>= 2)`
- **THEN** it is clear, and no license file is necessary

#### Scenario: A limit in the stated license
- **WHEN** a package states `CC-BY-NC-4.0`, `Free for academic use`, `MIT AND BUSL-1.1`, `Apache-2.0 WITH Commons-Clause`, or the classifier `Free for non-commercial use` beside a GPL
- **THEN** it is not clear

#### Scenario: A clause in the middle of an open license
- **WHEN** a license file has the text of the GPL 3 with one more sentence in the middle, `This software is for non-commercial use only.`
- **THEN** the file is not open, and the reason names the phrase

#### Scenario: A license with a limit and an open one in one file
- **WHEN** a license file has the text of `BUSL-1.1` and then the text of `Apache-2.0`, or the two in the other order
- **THEN** the file is not open

#### Scenario: A license with a limit between open ones
- **WHEN** a license file has the texts of `MIT`, `Apache-2.0`, `BUSL-1.1`, `BSD-3-Clause`, `MPL-2.0`, and `ISC`
- **THEN** the file is not open, and the reason names `BUSL-1.1`

#### Scenario: A limit in one line of the metadata
- **WHEN** a wheel has a `License` field with the line `Proprietary` and then a line of the holder of the copyright, and the classifier of the MIT license
- **THEN** it is not clear, with the reason `limited`

#### Scenario: An expression that is not known
- **WHEN** a wheel has `License-Expression: LicenseRef-Vendor`, the classifier of the MIT license, and no license file
- **THEN** it is not clear, with the reason `unknown`

#### Scenario: A word of an open license in a name of another one
- **WHEN** a package states `Modified MIT License` or `MIT WITH Acme-exceptions`
- **THEN** its license is not known, and its license files decide

### Requirement: License files decide where the stated license does not
A limit in the stated license SHALL make the package not clear. When the stated license is not known or absent, the license files SHALL decide: the package is clear when one file is open, no file limits the use, and its own file is not completely unknown. The own file SHALL be `LICENSE`, `LICENCE`, `COPYING`, or `COPYRIGHT`, with or without a number and an ending, and not in a folder. It SHALL count also when the field names another file. A text in the metadata SHALL not be a file. A classifier of an open license SHALL be sufficient beside a `License` field that is not known, when no file limits the use. When a package states an open license and `+ file X`, only a limit in `X` SHALL make it not clear.

#### Scenario: Only a license file
- **WHEN** a package states `file LICENSE`, and the file has the text of the GPL 3
- **THEN** it is clear

#### Scenario: A file that limits an open license
- **WHEN** a package states `GPL-3 + file LICENSE`, and the file permits only academic research
- **THEN** it is not clear, with the reason `limited`

#### Scenario: The open file of a bundled part
- **WHEN** a package states no license that is known, `LICENSE` has unknown terms, and `LICENSE-OpenSSL.txt` has the OpenSSL text
- **THEN** it is not clear, with the reason `unknown`

#### Scenario: The unknown file of a bundled part
- **WHEN** a package states nothing, `LICENSE` has the MIT text, and `part/LICENSE` has unknown terms
- **THEN** it is clear, and the warning names `part/LICENSE`

#### Scenario: Nothing is stated
- **WHEN** a package states no license or a placeholder such as `UNKNOWN`, and has no license file
- **THEN** it is not clear, with the reason `not-stated` and an empty text

### Requirement: Unknown terms beside an open license give a warning
When a clear package has a license file that the check read, and the file has terms that the check does not know, `plan` SHALL give one warning that names the package and the file. This SHALL also be true for terms beside an open license in the same file, and for a file that the field of the package does not name. Each word SHALL be an unknown term when it is not in a sequence of words from the text of an open license or of an exception of SPDX, and not in a line with only the holder of the copyright or the name of an open license. A line with a sequence of words that only limited licenses have SHALL be an unknown term. No limited license of SPDX SHALL pass in silence beside open ones. A file with only `YEAR`, `COPYRIGHT HOLDER`, `ORGANIZATION`, and lines of a copyright SHALL give no warning.

#### Scenario: A note on the citation
- **WHEN** an install adds a package with `GPL-3 + file LICENSE`, and the file asks for a citation
- **THEN** the install continues, and one warning names the package and `LICENSE`

#### Scenario: A clause that no phrase knows
- **WHEN** a license file has the text of the GPL 3, and `You must pay a yearly fee to the vendor.` at the start, in the middle, or at the end
- **THEN** the install continues, and one warning names the package and the file

#### Scenario: A changed word in an open license
- **WHEN** a license file has the text of the MIT license with `to any Acme employee obtaining` in place of `to any person obtaining`
- **THEN** the install continues, and one warning names the package and the file

#### Scenario: A copy of an open license with a limit
- **WHEN** a license file has the texts of open licenses and of `BSD-3-Clause-No-Military-License`
- **THEN** the install continues, and one warning names the package and the file

#### Scenario: A file that the field does not name
- **WHEN** a package states `GPL-3 + file LICENSE`, and `NOTICE` permits only academic use
- **THEN** the install continues, and one warning names the package and `NOTICE`

#### Scenario: The holder of the copyright
- **WHEN** the file has only `YEAR: 2025` and `COPYRIGHT HOLDER: A. Person`
- **THEN** there is no warning

#### Scenario: A known and an unknown license in one expression
- **WHEN** a package states `Apache-2.0 AND LicenseRef-Vendor`, and its only license file has the Apache text
- **THEN** the install continues, and one warning names the package and `License`

#### Scenario: A stated license that is not known
- **WHEN** a wheel states `Vendor EULA` and the classifier of the MIT license, and no file limits the use
- **THEN** the install continues, and one warning names the package and `License`

### Requirement: The license files of a package have a limit
The license files and the license text in the metadata of one package SHALL have a maximum of 4 MiB. A larger package SHALL be an error.

#### Scenario: Two large files
- **WHEN** a package has two license files with more than 4 MiB together
- **THEN** the check stops with an error that names the package

### Requirement: A reviewed text is clear for its package
`reviewed-licenses.toml` SHALL have one row for each reviewed text, with `ecosystem`, `name`, `license_sha256`, `proof`, `link`, and `reason`, and a `version` if the proof is for one version. A row SHALL clear only this text of this package. A row with a `version` SHALL clear only this version. When the package has no license file with terms, only a row with its version SHALL clear it. `proof` SHALL be `text`, the words permit the use and the distribution for each person, or `permission`, the authors gave a permission to us. A row with `text` SHALL clear the catalog and an install. A row with `permission` SHALL clear only the catalog. A row with an unknown field, a name that is not the normalized name of one package, a version that is not one version, a link that is not a file of a CPAN release or of a commit or a tag with a version on GitHub or GitLab, an empty reason, or an empty text without a `version`, and two equal rows, SHALL fail a test of the repository.

#### Scenario: A row with the proof `text`
- **WHEN** an install adds a package whose text has such a row
- **THEN** the install does not ask

#### Scenario: A row with the proof `permission`
- **WHEN** an install adds a package whose text has such a row
- **THEN** the install asks, and the check for the catalog is clear

#### Scenario: A changed text
- **WHEN** the text of a package with a row changes
- **THEN** the row does not clear it, for the catalog and for an install

#### Scenario: A later version of a package without a license file
- **WHEN** a package states no license or only a name, has no license file, and has a row for version `1.0`
- **THEN** version `1.0` is clear, and version `1.1` is not

### Requirement: An install stops at each license that is not clear
`install plan` SHALL examine each archive that the new locks have and that the base and the active generation do not have, in each environment, and each package that the install builds. Before the build, it SHALL stop with `needs-attestation` and exit code `6` when a license is not clear and has no attestation. One result SHALL name all of these packages. The project SHALL have the same content as before. `install lock` SHALL do the same for its own locks before it fetches an archive, except for the packages that the install built.

#### Scenario: Three sources in one install
- **WHEN** an install requests an R, a conda, and a PyPI package with a license that is not clear
- **THEN** `plan` exits `6`, the result names the three, no build starts, and the project has the same content as before

#### Scenario: A dependency
- **WHEN** a requested package has an open license and needs a package with a limited one
- **THEN** the result names the dependency

#### Scenario: Open licenses
- **WHEN** each package that an install adds is clear
- **THEN** the install does not stop, and the new generation has no `attestations.json`

#### Scenario: A package that the project has
- **WHEN** the active generation has a package with a limited license and no attestation, and an install adds another package
- **THEN** the install does not ask for the first one

#### Scenario: The channel changes between plan and lock
- **WHEN** a channel gets a new version with a limited license after `plan`, and `lock` takes it
- **THEN** `lock` exits `6`, and the project has no new generation

### Requirement: A person attests a text
`install plan --attestations <file>` SHALL read a JSON document with `schema` 1 and `attestations`. An entry SHALL have `ecosystem`, `name`, `license_sha256`, `claim`, `person`, and `date`. `claim` SHALL be `owner`, `organization`, or `license-permits-use`. `person` SHALL have 1 to 128 ASCII letters, digits, `-`, `_`, or `.`. `date` SHALL be a date in the form `YYYY-MM-DD`. Another field, schema, or value, and two entries for one text of one package, SHALL stop the install with exit code `2`. An entry SHALL clear only its text of its package. An entry that no package needs SHALL have no effect. The message of the stop, `--help`, and README SHALL say that only a person makes a claim and never an agent.

#### Scenario: The install continues
- **WHEN** the same install runs again with an entry for each package of the result
- **THEN** it activates a generation

#### Scenario: A changed text asks again
- **WHEN** an entry has the digest of the old text of a package, and the new version has another text
- **THEN** the install asks for this package

#### Scenario: An entry for another package
- **WHEN** an entry has the right digest and the name of another package
- **THEN** the install asks

### Requirement: A generation keeps the attestations of its packages
`gen-<N>/attestations.json` SHALL have one entry for each archive of the generation that an attestation cleared: the fields of the attestation, `version`, and `archive_sha256`. Only `lock` SHALL write it, from its own locks. An archive that stays SHALL keep its entry. An archive that an install adds SHALL take the entry of the active generation for the same name and text before the one of `--attestations`. An archive that leaves SHALL lose its entry. A generation with no entry SHALL have no such file. No container that runs the code of a package SHALL have write access to it.

#### Scenario: A new version with the same text
- **WHEN** an install takes a new version of an attested package, and the text is equal
- **THEN** it does not ask, and the entry has the new version

#### Scenario: A removal
- **WHEN** an install removes an attested package
- **THEN** the new generation has no entry for it, and the older one still has it

#### Scenario: The lock takes another version than the plan
- **WHEN** a channel gets a new version of an attested package after `plan`, with the same text, and `lock` takes it
- **THEN** the entry has the version and the archive of the lock
