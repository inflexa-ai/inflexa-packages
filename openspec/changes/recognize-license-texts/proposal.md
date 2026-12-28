# Recognize more license texts of R packages

## Why

A person asks for an R package, and `plan` stops because the generator does not know the text of its license. In a survey of 120 packages this stopped 9, and the person cannot do anything. On 2026-12-28 the table did not know the text of 334 of 30,148 packages of CRAN and Bioconductor, and of 327 of 5,190 R packages that are only on GitHub.

## What Changes

- The table of R license forms gets the texts of these packages that have one clear meaning.
- A license name without a version means each version that `license.db` of R 4.6.2 names. The GNU names keep their rule.
- An SPDX expression of the table is a known text too, for example `Apache-2.0`.
- A license with more than one version and a `file LICENSE` gets parentheses: `(A OR B) AND LicenseRef-<Package>`.
- A line of a `DESCRIPTION` that has only white space ends the record, as `read.dcf` of R reads it.
- A `+` with nothing after it, as in `GPL-3+`, stops. Before, it gave version 3 only.
- A `DESCRIPTION` with fields after a blank line stops, as in R. Before, the generator lost these fields after an empty line.
- A text that is almost a known text still stops, and a license that forbids commercial use still stops (#71).

## Capabilities

### Modified Capabilities

- `r-recipe-generator`: the license texts that the generator knows, and the lines that end a record.

## Impact

- `crates/inflexa-r-recipes/src/builder.rs`, `crates/inflexa-r-recipes/src/dcf.rs`.
- No interface, no dependency, and no recipe of the catalog changes.
