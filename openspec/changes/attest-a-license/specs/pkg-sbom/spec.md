## ADDED Requirements

### Requirement: The SBOM names each attestation
`inflexa-pkg sbom --attestations <file>` SHALL read an `attestations.json` of a generation. A component with the `archive_sha256` of an entry SHALL get the properties `inflexa:attestation:claim`, `inflexa:attestation:person`, `inflexa:attestation:date`, and `inflexa:attestation:license_sha256`. An entry with no component SHALL have no effect. An invalid file SHALL stop the command with exit code `2` before it writes the output.

#### Scenario: An attested package
- **WHEN** a lockfile has a package with an entry and a package without one
- **THEN** only the component of the first one has the four properties, and the SBOM is valid CycloneDX 1.6

#### Scenario: An attested package that states no license
- **WHEN** a package states no license and has an entry
- **THEN** the SBOM has its component with the four properties and no license, and the exit code is `0`

## MODIFIED Requirements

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
