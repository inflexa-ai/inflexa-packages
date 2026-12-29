# pkg-sbom Specification

## Purpose
Defines `inflexa-pkg sbom`, which reads a solved `pixi.lock`-format lockfile, resolves Conda and PyPI package licenses, fails if any package lacks a resolved license, and writes a byte-deterministic CycloneDX 1.6 JSON SBOM.

## Requirements

### Requirement: Deterministic CycloneDX 1.6 JSON generation from a solved lockfile
`inflexa-pkg sbom` SHALL read a solved lockfile in `pixi.lock` (`rattler_lock` V7) format, emit a valid CycloneDX 1.6 JSON document (`bomFormat = "CycloneDX"`, `specVersion = "1.6"`) containing sorted package components with PURLs, hashes, distribution references, and licenses, omit `serialNumber` and `metadata.timestamp`, and write the output file atomically.

#### Scenario: Two runs on the same lockfile produce identical bytes
- **WHEN** `inflexa-pkg sbom` runs twice on the same lockfile with the same filters, tool version, and resolved package metadata (including across different invocation times)
- **THEN** both runs exit with code `0`, emit valid CycloneDX 1.6 JSON containing no `serialNumber` and no `metadata.timestamp`, sort all components and nested arrays deterministically, and write byte-for-byte identical files

#### Scenario: Platform and environment filters scope the emitted SBOM
- **WHEN** `inflexa-pkg sbom` runs with `--platform <platform>` and/or `--environment <env>`
- **THEN** only packages from the selected platforms and environments appear in the SBOM, duplicate references to the exact same artifact URL are deduplicated into one component, and an unknown platform or environment fails with exit code `2`

### Requirement: Mandatory license resolution across Conda and PyPI packages
`inflexa-pkg sbom` SHALL resolve every selected Conda package license from the lockfile record. When `--pkg-cache` is omitted, `inflexa-pkg sbom` SHALL resolve every selected PyPI package license from PEP 658 wheel Core Metadata (`<wheel_url>.metadata`), falling back to the PyPI JSON API (`<index-origin>/pypi/<name>/<version>/json`) only when `.metadata` is absent (HTTP 404, including source distributions). When `--pkg-cache` is set, `inflexa-pkg sbom` SHALL resolve every selected PyPI wheel license offline from `--pkg-cache` without making network requests. In both modes, `inflexa-pkg sbom` SHALL fail before writing output if any selected package has no resolved license and no entry in the file of `--attestations`.

#### Scenario: Conda and PyPI licenses resolve into CycloneDX license entries
- **WHEN** a lockfile contains Conda packages with `license` metadata, PyPI wheels serving PEP 658 `.metadata` (including `License-Expression`, `License`, or specific `License ::` classifiers), and PyPI source distributions resolved through the PyPI JSON API, and `inflexa-pkg sbom` runs without `--pkg-cache`
- **THEN** `inflexa-pkg sbom` maps single SPDX IDs to `license.id`, compound SPDX expressions to `expression`, and non-SPDX or ambiguous declarations to `license.name` (preserving multiline declared text in `license.text` when no classifier exists), validates the resulting CycloneDX 1.6 BOM, and writes the SBOM

#### Scenario: Package with missing or placeholder license fails and names every offending package
- **WHEN** a lockfile contains one or more selected Conda or PyPI packages with no license metadata and no entry in the file of `--attestations` (including a wheel whose HTTP 200 `.metadata` omits license headers, or whose local `*.dist-info/` has no license headers in `METADATA` and no license file) or only placeholder values (`UNKNOWN`, `NONE`, `N/A`, `NOASSERTION`, or bare `License :: OSI Approved`)
- **THEN** `inflexa-pkg sbom` exits with code `2`, prints an error naming every offending package in sorted order to stderr with terminal control characters (including newlines in individual values) escaped, and writes no output file; AND when `--pkg-cache` is omitted, the text of each such wheel says that `--pkg-cache` also reads the license files of a wheel

#### Scenario: Non-404 PyPI metadata network error fails cleanly
- **WHEN** `inflexa-pkg sbom` runs without `--pkg-cache` and fetching PyPI `.metadata` or JSON API metadata fails with a transport error or non-404 HTTP status (such as HTTP 500 or connection refused)
- **THEN** `inflexa-pkg sbom` exits with code `4`, prints a sanitized diagnostic naming the failing package or endpoint to stderr, and writes no output file

### Requirement: Offline PyPI wheel license resolution from `--pkg-cache`
`inflexa-pkg sbom` SHALL accept an optional `--pkg-cache <dir>` flag. When `--pkg-cache <dir>` is set, `inflexa-pkg sbom` SHALL validate that `<dir>` exists and is a directory before reading package metadata (even when no PyPI packages are selected), SHALL resolve every selected PyPI wheel license solely from `*.dist-info/` inside its unpacked directory under `<dir>/<wheel-stem>/` or `<dir>/wheels/<wheel-stem>/` (where `<wheel-stem>` is the URL path basename without `.whl`): from `METADATA`, or, when `METADATA` names no license, from the text of each license file. The command SHALL read the license files only in that case. A license file is a regular file directly in `*.dist-info/` or `*.dist-info/licenses/` whose name starts with `LICENSE`, `LICENCE`, or `COPYING` in any case, also when `METADATA` has no `License-File` header. A symlink is no license file. A byte of a license file that is not UTF-8 SHALL become U+FFFD in the SBOM. `inflexa-pkg sbom` SHALL refuse distinct lock records mapping to the same wheel directory unless their lock `sha256` values are identical, SHALL NOT require unselected platforms or environments to exist in `<dir>`, and SHALL make zero network requests. When `--pkg-cache` is omitted, online resolution via PEP 658 `.metadata` and the PyPI JSON API SHALL remain unchanged.

#### Scenario: Offline SBOM generation from `--pkg-cache` makes zero network requests
- **WHEN** `inflexa-pkg sbom --pkg-cache <dir>` runs on a lockfile containing Conda packages and selected PyPI wheels whose unpacked directories exist in `<dir>/wheels/<wheel-stem>/` or `<dir>/<wheel-stem>/` with valid `*.dist-info/METADATA` license headers (and optionally unselected PyPI entries absent from `<dir>`), even when the lockfile's PyPI URLs point to a local server that fails or records any request
- **THEN** `inflexa-pkg sbom` exits with code `0`, makes zero network requests, emits a deterministic valid CycloneDX 1.6 JSON SBOM whose license entries match PEP 639 `License-Expression`, `License`, and `Classifier` resolution rules, and produces byte-identical output across repeated runs

#### Scenario: Offline wheel with absent or placeholder license fails with missing-license error
- **WHEN** `inflexa-pkg sbom --pkg-cache <dir>` runs on a lockfile containing a selected unpacked PyPI wheel whose `*.dist-info/METADATA` has valid `Name` and `Version` headers but omits license metadata or contains only placeholder values (`UNKNOWN`, `NONE`, `N/A`, `NOASSERTION`, or bare `License :: OSI Approved`), and whose `*.dist-info/` has no license file with a text
- **THEN** `inflexa-pkg sbom` exits with code `2`, prints an error naming every offending package in sorted order to stderr, makes zero network requests, and writes no output file

#### Scenario: Invalid `--pkg-cache`, missing wheel, non-wheel entry, or corrupt local metadata fails closed offline
- **WHEN** `inflexa-pkg sbom --pkg-cache <dir>` runs and `<dir>` is missing or unreadable (I/O error, exit code `1`) or not a directory (usage error, exit code `2`, including on a Conda-only lockfile), or `--pkg-cache` does not satisfy the lockfile (a selected PyPI entry is not a `.whl`, its unpacked wheel directory is absent from `<dir>`, distinct locked entries map to the same wheel directory without identical `sha256`, it does not contain exactly one regular `*.dist-info` directory with a regular `METADATA` file, or `METADATA` or a license file that the command reads exceeds the size limit, or the command finds more than 64 license files in one wheel, or `METADATA` fails to parse, or has a `Name` or `Version` that does not match the locked package)
- **THEN** every failure where `--pkg-cache` does not satisfy the lockfile exits with code `2` (`PkgError::Lock`), prints a diagnostic naming the failing path or package to stderr, makes zero network requests, and writes no output file

#### Scenario: A wheel with a license file and no license metadata
- **WHEN** `METADATA` of a wheel in `--pkg-cache` names no license or has `License: UNKNOWN`, and `*.dist-info/LICENSE` or `*.dist-info/licenses/LICENSE.txt` has the text of a license
- **THEN** the SBOM has one license for each license file, in the order of the paths, with the first line that is not empty as `license.name` (120 characters at most) and the complete text, without the white space at its two ends and with `\n` as the end of each line, as `license.text`; AND when `METADATA` names a license, the SBOM has only that license

### Requirement: A lost answer of PyPI is asked again
Each request for the metadata of a PyPI package SHALL come again after a failure that another attempt can correct, with the same rules as each other download of `inflexa-pkg`. After the last attempt, the error SHALL be a network error that names the address and the cause.

#### Scenario: The index refuses one time
- **WHEN** the index answers with HTTP 503 one time, and then with the metadata
- **THEN** the command uses the metadata

#### Scenario: The index does not answer
- **WHEN** the index answers each attempt with HTTP 503
- **THEN** the command exits non-zero, names the address and the status, and names no package without a license

### Requirement: The SBOM names each attestation
`inflexa-pkg sbom --attestations <file>` SHALL read an `attestations.json` of a generation. Each component with the ecosystem and the name of an entry SHALL get one property `inflexa:attestation` for each such entry, with the JSON of the entry as its value. An entry with no component SHALL have no effect. An invalid file SHALL stop the command with exit code `2` before it writes the output.

#### Scenario: An attested package
- **WHEN** a lockfile has a package with an entry and a package without one
- **THEN** only the component of the first one has the property, and the SBOM is valid CycloneDX 1.6

#### Scenario: An attested package that states no license
- **WHEN** a package states no license and has an entry
- **THEN** the SBOM has its component with the property and no license, and the exit code is `0`
