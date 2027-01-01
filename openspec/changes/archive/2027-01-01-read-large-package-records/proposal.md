# The check reads the record of a package with very many files

## Why

`deepvariant` does not install on linux-64, and the message is false: `the check does not find the package google-cloud-sdk` (#213, F2). The record of `google-cloud-sdk` has 46490 files and about 20 MB, and the check reads 16 MiB at most. `materialize` wrote this record itself, with a limit of 64 MiB for the list of the files. The check then looks for the package, and stops before it tells that a record was not read.

## What Changes

- The limit for a record is four times the limit of `materialize` for the list of the files.
- A record that the check cannot read is the error of the check, with its path and the reason.

## Impact

- Specs: `pkg-install`, `pkg-load-check`. Code: `crates/inflexa-pkg/src/load_check.rs`, `crates/inflexa-pkg/src/install/table.rs`.
