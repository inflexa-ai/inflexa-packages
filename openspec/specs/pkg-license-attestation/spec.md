# pkg-license-attestation Specification

## Purpose
Defines which license of a package is clear, and how a person attests a license that is not.

## Requirements

### Requirement: One rule decides if a license is clear
Only `inflexa_pkg::licenses` SHALL decide if the license of a package that an install adds is clear, for R, conda, and PyPI. `catalog-licenses` has the rule for the packages that we publish, and the two SHALL share only the list of the open licenses. What it does not know SHALL not be clear. `open-licenses.txt` SHALL have the SPDX id of each open license, and no other name. A stated license SHALL be open when it is one of these:
- an SPDX expression that is true with only open licenses. An exception SHALL be one of SPDX, or `exceptions` after a GPL. `freertos-exception-2.0` SHALL be a limit, because it forbids a competitive or comparative use. The name in a `LicenseRef-` SHALL be read as a text of the next form, and SHALL not be open when it is the name of the package.
- a text in which each word is a name of `license-names.txt`, a number, or a word of `license-words.txt`, with at least one name. No word of the list of limits SHALL be in these two files. `-only` directly after a digit SHALL be a part of the version.

`|` SHALL separate the alternatives of the field of an R or a conda package, and one open alternative SHALL be sufficient. An alternative with `file X` SHALL be open only when its license is `MIT`, `BSD_2_clause`, or `BSD_3_clause`, because R defines this file as the year and the holder of the copyright.

The fields of a wheel SHALL have one order. A limit in one of them SHALL win. A `License` with the text of a license SHALL be a license file, and no other field SHALL clear a text that the check does not know. Else `License-Expression` SHALL decide alone. Without it, an open `License` or an open classifier SHALL be sufficient.

#### Scenario: A stated open license
- **WHEN** a package states `MIT`, `GPL-2.0-only OR LicenseRef-x`, `BSD 3-Clause`, `GPL (>= 2)`, or `MIT + file LICENSE`
- **THEN** it is clear, and no license file is read

#### Scenario: A limit in the stated license
- **WHEN** a package states `CC-BY-NC-4.0`, `CC_BY_NC_4.0`, `Free for academic use`, `MIT AND BUSL-1.1`, `BUSL-1.1 WITH Acme-exception`, `GPL-2.0-or-later WITH freertos-exception-2.0`, or the classifier `Free for non-commercial use` beside a GPL
- **THEN** it is not clear, with the reason `limited`, whatever its license files have

#### Scenario: An expression that is not known
- **WHEN** a wheel has `License-Expression: LicenseRef-Vendor`, the classifier of the MIT license, and no license file
- **THEN** it is not clear, with the reason `unknown`

#### Scenario: A word of an open license in a name of another one
- **WHEN** a package states `Modified MIT License`, `MIT-like`, or `MIT WITH Acme-exceptions`
- **THEN** its license is not known, and its license files decide

#### Scenario: The reference of a package to its own license file
- **WHEN** the package `r-zlib` states `LicenseRef-Zlib`
- **THEN** its license is not known, and its license files decide

#### Scenario: A text that the check does not know in the metadata of a wheel
- **WHEN** `License` of a wheel has the lines `Only for research` and `at Acme`, and a classifier or `License-Expression` names the MIT license
- **THEN** it is not clear, and the text for the person has the two lines

### Requirement: License files decide where the stated license does not
When a package states no open license and no limit, it SHALL be clear only when it has a license file and each of its license files is open. A license file SHALL be open when it is, as a whole, the text of one open license: the text detection has a score of 0.9 or more for the complete text of the license and not for its short notice, and no word of the list of limits is in the file more often than in the text of that license. The license files SHALL be these:
- of a conda archive: each file below `info/licenses/` in each part, and the ones in `info/` with the name of a license file. A link SHALL be a file with a text that the check does not know.
- of a wheel: each file below `licenses/` of its metadata folder, and the ones in this folder with the name of a license file or that the last part of a `License-File` names. A file whose name starts with `authors` SHALL be none.
- of a package that the install builds: the ones of the report of `generate`.

License files of an archive with more than 4 MiB together, with their names, SHALL not be clear, whatever the metadata has, and SHALL not be an error. The text for the person SHALL then name the package and its version, thus no row and no claim for another version clears them.

#### Scenario: License files that nobody read
- **WHEN** the license files of an archive have more than 4 MiB, and `License` of its metadata is the text of the MIT license
- **THEN** it is not clear, with the reason `unknown`

#### Scenario: A license file with another name
- **WHEN** a wheel has `licenses/VENDOR_TERMS.md` in its metadata folder
- **THEN** this file is a license file

#### Scenario: `License-File` is a path in the source
- **WHEN** a wheel has `License-File: LICENSES/BUSL-1.1.txt` and the file `BUSL-1.1.txt` in its metadata folder
- **THEN** this file is a license file

#### Scenario: Only a license file
- **WHEN** a package states `file LICENSE`, and the file has the text of the GPL 3
- **THEN** it is clear

#### Scenario: Two license files
- **WHEN** a package states nothing, `LICENSE` has the MIT text, and `NOTICE` has unknown terms
- **THEN** it is not clear, with the reason `unknown`, and the text of the result has `NOTICE` only

#### Scenario: A clause in the middle of an open license
- **WHEN** a license file has the text of the GPL 3 with one more sentence in the middle, `This software is for non-commercial use only.`
- **THEN** the file is not open, and the detail names the word

#### Scenario: Each license of SPDX
- **WHEN** a package has no stated license and one file with the text of a license of SPDX that is not in `open-licenses.txt`
- **THEN** it is not clear

#### Scenario: Nothing is stated
- **WHEN** a package states no license or a placeholder such as `UNKNOWN`, and has no license file
- **THEN** it is not clear, with the reason `not-stated` and an empty text

#### Scenario: The index has no metadata of a wheel
- **WHEN** the index has no `.metadata` of a wheel, or an error for it
- **THEN** the metadata and the files in the wheel decide

### Requirement: A result names each package that its files cleared
The check does not understand each word of a license file. Thus the results of `plan`, `lock`, and `activate` SHALL name each new package that states no open license and that its license files cleared, and each new wheel that one field cleared while another field has a license text or something that the check does not know. A package with only an open name in its fields, also only an open classifier, states its license and SHALL not be named.

#### Scenario: A package with only an open license file
- **WHEN** an install adds a package that states `LicenseRef-Own` and has the text of the ISC license
- **THEN** the install continues, and the results of `plan`, `lock`, and `activate` name the package in `open_not_stated`

#### Scenario: Two classifiers
- **WHEN** a wheel has the classifier of the MIT license and `Other/Proprietary License`
- **THEN** the install continues, and the results name the package

#### Scenario: A license text beside an open classifier
- **WHEN** `License` of a wheel has the text of the MIT license, also with one more sentence without a word of a limit, and a classifier names the MIT license
- **THEN** the install continues, and the results name the package

### Requirement: A reviewed text is clear for its package
`reviewed-licenses.toml` SHALL have one row for each reviewed text, with `ecosystem`, `name`, `license_sha256`, `proof`, `link`, and `reason`, and a `version` if the proof is for one version. A row SHALL clear only this text of this package. A row with a `version` SHALL clear only this version. When the package has no license file with terms, only a row with its version SHALL clear it. `proof` SHALL be `text`, the words permit the use and the distribution for each person, or `permission`, the authors gave a permission to us. A row with `text` SHALL clear an install. A row with `permission` SHALL not clear one, because the person who installs does not have the permission. No row SHALL clear a package that we publish: `base-licenses.toml` has these reviews. A row with an unknown field, a name that is not the normalized name of one package, a version that is not one version, a link that is not a file of a CPAN release or of a commit or a tag with a version on GitHub or GitLab, an empty reason, or an empty text without a `version`, and two equal rows, SHALL fail a test of the repository.

#### Scenario: A row with the proof `text`
- **WHEN** an install adds a package whose text has such a row
- **THEN** the install does not ask

#### Scenario: A row with the proof `permission`
- **WHEN** an install adds a package whose text has such a row
- **THEN** the install asks

#### Scenario: A changed text
- **WHEN** the text of a package with a row changes
- **THEN** the row does not clear it

#### Scenario: A later version of a package without a license file
- **WHEN** a package states no license or only a name, has no license file, and has a row for version `1.0`
- **THEN** version `1.0` is clear, and version `1.1` is not

### Requirement: An install stops at each license that is not clear
`install plan` SHALL examine each archive that the new locks have and that the base and the active generation do not have, in each environment, and each package that the install builds. Before the build, it SHALL stop with `needs-attestation` and exit code `6` when a license is not clear and has no attestation, except for a package that a named environment leaves out. One result SHALL name all of these packages. The project SHALL have the same content as before. `install lock` SHALL do the same for its own locks, except for the packages that the install built. The stop SHALL not depend on a repair: also `plan --after` SHALL exit `6`.

#### Scenario: Three sources in one install
- **WHEN** an install requests an R, a conda, and a PyPI package with a license that is not clear
- **THEN** `plan` exits `6`, the result names the three, no build starts, and the project has the same content as before

#### Scenario: A dependency
- **WHEN** a requested package has an open license and needs a package with a license that is not clear
- **THEN** the result names the dependency

#### Scenario: Open licenses
- **WHEN** each package that an install adds is clear
- **THEN** the install does not stop, and the new generation has no `attestations.json`

#### Scenario: A package that the project has
- **WHEN** the active generation has an attested package, and an install adds another package
- **THEN** the install does not ask for the first one

#### Scenario: The channel changes between plan and lock
- **WHEN** a channel gets a new version with another license text after `plan`, and `lock` takes it
- **THEN** `lock` exits `6`, and the project has no new generation

### Requirement: A named environment leaves out a package that no request needs
A named environment is a copy of the base, and a request can move its packages to other versions. When the license of a package that an install adds to a named environment is not clear and has no attestation, and no request of this environment needs the package, `plan` SHALL not ask for it. The new generation SHALL not have the package in this environment, and also not each package of this environment that needs it. The solver SHALL not run again for this. `default` and `tools` SHALL not leave out a package, and an install SHALL ask for each package that it builds.

A request SHALL need a package when it names the package, or when the requirements of the lock lead from the request to it. An earlier request of the environment SHALL count as a new one. A request or a requirement that names an extra SHALL need the package and what the extra adds. One that does not name the extra SHALL need only the package, also when another package of the environment names it. The lock does not tell what an extra of a conda package adds, thus such an extra SHALL need only the package. Each wheel SHALL need the Python of its environment. Each environment SHALL decide alone: when one environment needs the package, the install SHALL ask.

The next install SHALL decide again. The results of `plan`, `lock`, and `activate` SHALL name each package that is left out, and the text report SHALL have one warning for each environment, with the number of the packages, their names, and the request that gives one back. `moved` of `lock` and `open_not_stated` SHALL not name a package that no environment gets.

#### Scenario: A package that is there only because of the base
- **WHEN** a request of a named environment moves a wheel of the base to a version whose license is not clear, no request needs the wheel, and another wheel of the base needs it
- **THEN** the install activates a generation whose environment has none of the two, and the results of `plan`, `lock`, and `activate` name the two in `left_out`

#### Scenario: A request needs the package
- **WHEN** a new or an earlier request of the named environment is the package, needs it through another package, or names the extra that needs it
- **THEN** `plan` exits `6`, and the result names the package

#### Scenario: An extra that nobody names
- **WHEN** a request is for a wheel that needs the package only for an extra, and no request and no requirement names this extra
- **THEN** the install does not ask, the wheel stays, and the package is left out

#### Scenario: An extra that only another package names
- **WHEN** a wheel of the base that no request needs names the extra, and a request needs the wheel with this extra but does not name the extra
- **THEN** the install does not ask. The package and the wheel that names the extra are left out, and the wheel with the extra stays

#### Scenario: A later request for the package
- **WHEN** an environment is without a package, and a later install requests it or a package that needs it
- **THEN** `plan` exits `6`, and with an attestation the environment gets the package

#### Scenario: Two environments with one archive
- **WHEN** two named environments have the same archive with a license that is not clear, and a request of one of them needs it
- **THEN** `plan` exits `6`

#### Scenario: The same request in default
- **WHEN** a request of `default` moves a package of the base to a version whose license is not clear
- **THEN** `plan` exits `6`

### Requirement: A person attests a text
`install plan --attestations <file>` SHALL read a JSON document with `schema` 1 and `attestations`. An entry SHALL have `ecosystem`, `name`, `license_sha256`, `claim`, `person`, and `date`. `claim` SHALL be `owner`, `organization`, or `license-permits-use`. `person` SHALL have 1 to 128 ASCII letters, digits, `-`, `_`, or `.`. `license_sha256` SHALL have 64 lower-case hex digits. `date` SHALL be a day of the calendar in the form `YYYY-MM-DD`. Another field, schema, or value, and two entries for one text of one package, SHALL stop the install with exit code `2`. An entry SHALL clear only its text of its package. An entry that no package needs SHALL have no effect on an install. The message of the stop, `--help`, and README SHALL say that only a person makes a claim and never an agent. The message and README SHALL say that the file keeps the claims of an earlier stop until the install activates.

#### Scenario: The install continues
- **WHEN** the same install runs again with an entry for each package of the result
- **THEN** it activates a generation

#### Scenario: A changed text asks again
- **WHEN** an entry has the digest of the old text of a package, and the new version has another text
- **THEN** the install asks for this package

#### Scenario: A new version with the same text
- **WHEN** an entry has the digest of the text of a package, and the new version has an equal text
- **THEN** the install does not ask

#### Scenario: An entry for another package
- **WHEN** an entry has the right digest and the name of another package
- **THEN** the install asks

### Requirement: A generation keeps the attestations
`gen-<N>/attestations.json` SHALL have the entries of the active generation and each entry of `--attestations`, also one that `plan` does not need: `lock` can ask for a dependency that only a built archive has. Only `plan` SHALL write it, in the format of `--attestations`, and `lock` SHALL read it. For one text of one package, the entry of the active generation SHALL stay. A generation with no entry SHALL have no such file. No container that runs the code of a package SHALL have write access to it. When the file would have more than 16 MiB, `plan` SHALL stop with exit code `2`.

#### Scenario: A second install
- **WHEN** an install with an attested package is active, and a second install adds an open package
- **THEN** the new generation has the entry of the first one

#### Scenario: An entry that no package needs
- **WHEN** the file of `--attestations` has an entry for a package that the install does not add
- **THEN** the new generation has this entry, and it has no effect

#### Scenario: A dependency that only the built archive has
- **WHEN** `lock` stops at such a dependency, and the same install runs again with an entry for it
- **THEN** it activates a generation
