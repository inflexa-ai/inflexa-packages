# license-texts Specification

## Purpose
This specification defines the file with the license texts and the notices of each part of a static binary that we give to a person: how `inflexa-catalog license-texts` makes it, and when the command refuses to make it.

## Requirements

### Requirement: One file has the license texts of each part of a program
`inflexa-catalog license-texts` SHALL write one text file for one program. The file SHALL have the name, the version, the license, and the URL of the source of each crate of the program that is from crates.io, and each license text and notice file of the crate. The list of the crates SHALL come from the section `.dep-v0` of the binary, or from `cargo tree --locked` for each given target. A crate that is not from crates.io and not in the source of the program SHALL stop the command.

#### Scenario: The crates of our program are in the file for each target
- **WHEN** the command runs for a package with two targets, and one crate is only for one of them
- **THEN** the file has the crates of the two targets, and no crate that only the tests or a build script use

#### Scenario: The crates of a binary with an audit list are in the file
- **WHEN** the command runs for an ELF binary with `.dep-v0`
- **THEN** the file has each crate of the list with its version, and not the versions of a `Cargo.lock`

#### Scenario: A notice and a vendored license are in the file
- **WHEN** a crate has `NOTICE`, and `LICENSE` in a folder of vendored code
- **THEN** the file has the two texts, and no license file of the tests of the crate

#### Scenario: A crate under the Mozilla Public License has its source
- **WHEN** the license of a crate names `MPL-2.0`
- **THEN** a section of the file tells that the source is available, with the name, the version, and the URL of the source of this crate

### Requirement: The file has the parts that are not crates
The file SHALL have the license files of the root of the source and of the folder of each local crate, the notices of the Rust standard library, and the notice of musl when a target is a musl target.

#### Scenario: The data of parselmouth has its license
- **WHEN** the command runs for `inflexa-pkg`
- **THEN** the file has the text of `crates/inflexa-pkg/src/solve/conda_names/LICENSE`

#### Scenario: The license of the data is empty
- **WHEN** a license file of the source, of the Rust standard library, or of musl is empty
- **THEN** the command exits non-zero and names the file

### Requirement: A crate without a license text stops the command
When the archive of a crate has no license text of more than 200 bytes at its root (or in `LICENSES` there), the command SHALL use the text in `crates/inflexa-catalog/license-texts/` for the `repository` and the `license` of the crate. A license in another folder is for vendored code or for an earlier owner, and does not count. A notice does not count. If there is no text, or the entry gives no such text, the command SHALL name each such crate, exit non-zero, and write no file.

#### Scenario: Two crates have no text
- **WHEN** two crates have no license text, and `index.toml` has no entry for them
- **THEN** the command exits non-zero, the message names the two crates with their versions, and there is no file

#### Scenario: A crate changes its license
- **WHEN** `index.toml` has the repository of a crate with another license
- **THEN** the command exits non-zero and names the crate

#### Scenario: The license of vendored code is not the license of the crate
- **WHEN** the only license file of a crate is `src/vendor/LICENSE`
- **THEN** the command exits non-zero and names the crate
