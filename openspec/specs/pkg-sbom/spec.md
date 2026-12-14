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
`inflexa-pkg sbom` SHALL resolve every Conda package license from the lockfile record and every PyPI package license from PEP 658 wheel Core Metadata (`<wheel_url>.metadata`), falling back to the PyPI JSON API (`<index-origin>/pypi/<name>/<version>/json`) only when `.metadata` is absent (HTTP 404, including source distributions), and SHALL fail before writing output if any package has no resolved license.

#### Scenario: Conda and PyPI licenses resolve into CycloneDX license entries
- **WHEN** a lockfile contains Conda packages with `license` metadata, PyPI wheels serving PEP 658 `.metadata` (including `License-Expression`, `License`, or specific `License ::` classifiers), and PyPI source distributions resolved through the PyPI JSON API
- **THEN** `inflexa-pkg sbom` maps single SPDX IDs to `license.id`, compound SPDX expressions to `expression`, and non-SPDX or ambiguous declarations to `license.name` (preserving multiline declared text in `license.text` when no classifier exists), validates the resulting CycloneDX 1.6 BOM, and writes the SBOM

#### Scenario: Package with missing or placeholder license fails and names every offending package
- **WHEN** a lockfile contains one or more Conda or PyPI packages with no license metadata (including a wheel whose HTTP 200 `.metadata` omits license headers) or only placeholder values (`UNKNOWN`, `NONE`, `N/A`, `NOASSERTION`, or bare `License :: OSI Approved`)
- **THEN** `inflexa-pkg sbom` exits with code `2`, prints an error naming every offending package in sorted order to stderr with terminal control characters (including newlines in individual values) escaped, and writes no output file

#### Scenario: Non-404 PyPI metadata network error fails cleanly
- **WHEN** fetching PyPI `.metadata` or JSON API metadata fails with a transport error or non-404 HTTP status (such as HTTP 500 or connection refused)
- **THEN** `inflexa-pkg sbom` exits with code `4`, prints a sanitized diagnostic naming the failing package or endpoint to stderr, and writes no output file
