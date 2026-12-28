# Design

## Context

`map_license` compares each part of the `License` field with `R_LICENSE_FORMS`. The count ran this function on the `DESCRIPTION` text of each package.

| Source | Packages | Unknown before | Unknown after |
| --- | --- | --- | --- |
| CRAN and Bioconductor 3.24 | 30,148 | 334 | 24 |
| Only on GitHub (the index of r-universe) | 5,190 | 327 | 88 |

Most of the remaining texts forbid commercial use (#71), or they name no license. Some are clear for a person and still stop, for example `BSD_3_clause Clear + file LICENSE`, `CC-0`, and `GPL-3 plus file LICENSE`, each in few packages on GitHub.

R defines the field: `share/licenses/license.db` has the licenses, and `tools:::analyze_license` reads a text. R 4.6.2 gives one license for almost each text of this change.

## Goals / Non-Goals

**Goals:** a text with one clear meaning does not stop an install. A wrong name is a false legal statement, thus a text with a doubt stops.

**Non-Goals:** an unclear license, or one that forbids a use (#71). The licenses of the public channel. The text of a license that `r-base` does not ship, for example `CC BY 4.0`, `EUPL`, `CeCILL`, and `EPL`: the recipe has the SPDX name, and the text only when the package has it, as for `MPL-2.0` before.

## Decisions

### 1. The table stays, with more rows

Each text is one row, and a reader can compare it with its license. The alternative is a parser for the version grammar of R (`GPL (>= 2.0, < 3)`). It accepts texts that nobody read, and it does not accept frequent texts of GitHub, for example `GPL >= 2.0`.

### 2. An SPDX expression of a row is a known text

An author on GitHub writes `Apache-2.0` where R wants `Apache License 2.0`. The name of the license in the result is the text of the author, thus there is no doubt. A row whose only form is the SPDX id of another row is not necessary.

`GPL-3.0+` is not such a text. The parser divides at `+`, and before this change it gave `GPL-3.0-only`, without the later versions. R refuses a `+` with nothing after it, and the generator does the same now. None of the 35,338 packages has it.

### 3. A version that does not exist

`GPL (>= 2.1)`, `GPL (>= 2.10)`, and `GPL (>= 2.15.1)` give `GPL-3.0-or-later`, and `GPL (<= 2)` gives `GPL-2.0-only`. R reads them in the same way. An author who meant `GPL (>= 2)` permits version 3 too, thus the statement is true for each reading. `EPL (>= 1.0)` gives `EPL-1.0 OR EPL-2.0`: R knows only version 1.0, but the author permits each later version, and version 2.0 exists.

`Apache-2.0 or MIT` with a file gives `(Apache-2.0 OR MIT) AND LicenseRef-<Package>`. The file then restricts the MIT alternative too, which is the strict reading. No package has this text.

### 4. A name without a version

The owner decided the rule on 2026-12-28: a name without a version means each version that `share/licenses/license.db` of R 4.6.2 names, because R defines the field. For the GNU licenses, the rule of 2026-12-19 stays: their text lets the user select each version that the FSF published. `R_VERSIONLESS_FORMS` is the one table of this rule. For example, `EUPL` is `EUPL-1.1 OR EUPL-1.2`, and `EPL` is `EPL-1.0`, also when a later version exists that R does not name. `Apache License` is an exception: the owner decided in #155 that it is `Apache-2.0`, and R also names version 1.1.

A new R can name a new version. Nothing changes in silence then: the table is in the code, and no program reads `license.db`. The test `a_new_r_needs_a_look_at_the_licenses_without_a_version` fails when `r-base` gets another version. A person compares the new `license.db` with the table and with each `>=` row that names its versions, for example `EUPL (>= 1.1)`, decides on each new version, and then changes the version in the test. The table stays apart from `R_LICENSE_FORMS`, because it is the record of the decision of the owner.

`CC BY` without a version still stops: R does not know it, and the versions 1.0 to 4.0 have different terms.

### 5. Lines of white space

`read.dcf` of R ends a record at a line of white space, also in the middle of a file. The format library reads the line as a continuation, and Debian control format wants that. `dcf.rs` makes such a line empty before the parse, in the function that also changes CRLF.

In the middle of a `DESCRIPTION`, the fields after such a line are not in the record any more, and one of them can be `Imports`. R refuses such a file (`contains a blank line`), thus the generator refuses it too.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| L1 | Only `R_LICENSE_FORMS` and `R_VERSIONLESS_FORMS` decide which text is which license. | `builder.rs` `license_forms` | `each_clear_license_text_maps_to_spdx`, `a_license_without_a_version_maps_to_each_version_that_r_names` | C2, C3, K1, K7, K11 |
| L2 | A text that is almost a known one, or that forbids a use, stops with the package and the text. | `builder.rs` `map_license` | `a_text_that_is_almost_a_known_license_is_refused` | |
| L3 | Each result parses as strict SPDX, also with a file and an alternative. | `builder.rs` `map_license` | `each_spdx_value_of_the_table_parses_in_strict_mode` | |
| L4 | The terms of a file restrict each version of the license. | `builder.rs` `map_license` | `a_license_file_restricts_each_version_of_a_license` | |
| L5 | A new version of R changes no license in silence. | `builder.rs` tests | `a_new_r_needs_a_look_at_the_licenses_without_a_version` | K3, K8 |
| L6 | A record of a `DESCRIPTION` or of an index ends where `read.dcf` of R ends it. | `dcf.rs` `normal_lines` | `a_line_with_only_white_space_ends_a_record` | O1, S1 |
| L7 | A `DESCRIPTION` with fields after a blank line stops, and no dependency is lost. | `dcf.rs` `Description::parse` | `a_description_with_a_blank_line_between_its_fields_is_refused` | K2 |
| L8 | No character of the text is lost: a `+` with nothing after it stops. | `builder.rs` `map_license` | `a_plus_with_nothing_after_it_is_refused` | C1 |

The change has no copy of state, no access rule, and no operation that runs at the same time as another one.
