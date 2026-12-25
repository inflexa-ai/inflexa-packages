## ADDED Requirements

### Requirement: No compiled R object of a built package holds a path of its build
`inflexa-catalog check-build-paths --pkg-cache <dir> --specs <tsv>` SHALL read, for each built package of the rows that `verify-manifest --write-specs` writes, each lazy-load database (`<name>.rdb` with its index `<name>.rdx`) in `lib/R/library/*/R/` and `lib/R/library/*/data/`. It SHALL fail when an object holds a path that starts with the build folder of its package: `build_dir` of `info/recipe/rendered_recipe.yaml`, up to and with `/rattler-build_`. A package without such a database needs no `rendered_recipe.yaml`.

The check SHALL read each record of an index to its end. It SHALL report no path of two records, by the structure of the database and never by the name of a package:

- The record that the variable `.__NAMESPACE__.` names. R does not read it when it loads a package.
- A record that R writes for the source file of a function: a record with a divided key in the index, or a record of the class `srcfile`. R shows its name and its text, and opens no path of it.

It SHALL NOT read `help/`, where each package has the path and nothing reads it as a path.

The check SHALL fail closed, with the package and the file: a package of the rows without a folder in `--pkg-cache`, a file that is not a regular file, a database without its index or the reverse, an unknown compression, a record that is not complete in the file, a record that is shorter or longer than the size it claims, an index that it cannot read, and a `build_dir` without `/rattler-build_`. It SHALL read each compression that R writes: zlib, bzip2, LZMA2, and none. A plain file in `lib/R/library/` is no package, and the check SHALL pass over it. It SHALL read a record in blocks, and SHALL NOT hold a record as a whole, except an object of 1 MiB or less whose content it must know. The size of an index SHALL have a limit.

One run SHALL report the findings of each database that the check can read. A database with a record that the check cannot read SHALL give one error and no findings, because the package is damaged and must be built again. A finding SHALL name the package, the file, the object, and the path. When the path is in an environment, the finding SHALL name the variables that lead to it, from the references in the records and not from their text. A control character in a name of a package SHALL show as its escape, so that a package cannot start a line of the log. The last line SHALL say what a person does with a finding: one more patch in the generator. The check SHALL have no list of exceptions.

#### Scenario: An object that an install computed is found
- **WHEN** a package computes an object of `R/`, of `sysdata`, or of `data/` from a folder of its host environment while it installs
- **THEN** the check fails and names the package, the file, the object, and the path

#### Scenario: An object that R computes at its first use passes
- **WHEN** the package makes the same object with `delayedAssign`, and keeps the source of its functions
- **THEN** the check passes

#### Scenario: A path on the border of two blocks is found
- **WHEN** a record is larger than one block, and a path starts or ends at each position around the end of the block
- **THEN** the check finds the path one time

#### Scenario: A file that the check cannot read fails
- **WHEN** a record has an unknown compression, or has fewer or more bytes than it claims, or an index has no data file, or a file is a link
- **THEN** the check fails and names the package and the file

#### Scenario: A damaged record that the check leaves out
- **WHEN** the namespace record, or one part of the record of a source file, is not complete in the file
- **THEN** the check fails, and names the package, the file, and the record

#### Scenario: Each compression of R is read
- **WHEN** a package stores its records with zlib, with bzip2, with LZMA2, or without compression
- **THEN** the check reads each record

#### Scenario: A name with a line break
- **WHEN** the name of an object with a finding holds a line break or an escape character
- **THEN** the finding is one line and shows the escape of the character

#### Scenario: A package that the cache does not have fails
- **WHEN** a row names a package that has no folder in `--pkg-cache`
- **THEN** the check fails and names the package

#### Scenario: A package that does not tell its build folder fails
- **WHEN** a package with a lazy-load database has no `rendered_recipe.yaml`, or a link in its place, or its `build_dir` has no `/rattler-build_`
- **THEN** the check fails, because it does not know which path to search

#### Scenario: The gate runs the check
- **WHEN** `gate.sh packages` runs on a package whose R object holds a path of its build
- **THEN** the gate exits non-zero, names `build-paths` as failed, and also runs `elf-audit` and `load-check`

## MODIFIED Requirements

### Requirement: One run of a gate shows the failures of all checks
`gate.sh packages` and `gate.sh catalog` SHALL require `--exceptions <file>` (the committed `check-exceptions.toml`, specification `pkg-elf-audit`) and SHALL give it to `elf-audit` and `load-check`. When `build-paths` of `gate.sh packages`, `elf-audit`, `load-check`, or the comparison with `ldd` fails, the gate SHALL run the other checks and then exit non-zero. A failure of `check-links.py` SHALL stop the gate, because `elf-audit`, `load-check`, and `ldd` open the files of the prefix. `load-check` SHALL run before `ldd`, because `ldd` needs the list of files of `elf-audit`: when the audit gives no list, the gate stops after `load-check`. At its end, the gate SHALL print the names of the checks that failed and the names of the checks that have no result.

`load-check` SHALL run with 4 jobs, because each job loads 48 R packages and the default is one job for each CPU. On all R packages of the catalog, 3 jobs used 4.1 GB at most, and 12 jobs were too many for a machine with 7.8 GB. At its start, the gate SHALL print the CPUs and the memory that the Docker daemon has.

#### Scenario: Two checks fail in one run
- **WHEN** `gate.sh packages` runs on a package that needs an absent library and on a package whose program does not start, with an exceptions file that has a row for each of them
- **THEN** the gate exits non-zero, prints the two failures, refuses the two rows because we build the packages, and names `elf-audit` and `load-check` as failed

#### Scenario: A bad link stops the gate
- **WHEN** a prefix of `gate.sh packages` or `gate.sh catalog` has a link to nothing
- **THEN** the gate exits non-zero, runs no later check, and names these checks as checks without a result

#### Scenario: The audit gives no list of files
- **WHEN** the container of `elf-audit` stops without a result in `gate.sh catalog`
- **THEN** the gate exits non-zero, `load-check` has its result, and the gate names `ldd` as a check without a result

#### Scenario: An examined failure of a package that others build passes
- **WHEN** the exceptions file of `gate.sh catalog` has a row for a library of a wheel that needs an absent library, and a row for a Python module that does not import
- **THEN** the gate exits `0`, and the comparison with `ldd` agrees with the accepted failure of the library

#### Scenario: A finding covers one library of one file
- **WHEN** the audit has a finding, failed or accepted, for an absent library of a file, and `ldd` reports another error of this file, an exit code that is not 0, or the absent library for a second file that links this file
- **THEN** the comparison reports an `elf-audit-miss` for each of them and fails

#### Scenario: A finding on a file that ldd did not examine
- **WHEN** the audit accepts a failure on a file whose dynamic section it cannot read
- **THEN** the comparison reports a `no-ldd-record` for the file and fails
