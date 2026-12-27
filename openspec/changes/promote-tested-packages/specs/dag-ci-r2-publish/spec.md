## ADDED Requirements

### Requirement: Tested packages go into the channel without a new build
`.github/workflows/promote.yml` SHALL publish the packages of a test prefix, and their sources, into production or into another test prefix. It SHALL run only by hand, SHALL build no package, and SHALL use no self-hosted builder.

- The person SHALL give the test prefix, the sha256 of the manifest of its packages, and the sha256 of the manifest of its sources. A manifest SHALL have the line `<sha256>  <path>` for each file, sorted by the bytes of the path. The path of a package is `<subdir>/<file name>`, and the path of a source is `<name>-<version>.source.tar.gz`.
- `scripts/dag-ci/promote.sh` SHALL need no credentials. It SHALL make the manifest of the packages from the index of the test prefix (`scripts/dag-ci/channel-manifest.sh`), SHALL refuse an entry that is not the plain name of a `.conda` file in `noarch`, `linux-64`, or `linux-aarch64`, and SHALL compare the sha256 of the manifest before it gets a package. It SHALL get each package and the source beside it, SHALL refuse two different sources of one name and version, and SHALL compare the sha256 of the manifest of the sources.
- `promote.sh` SHALL run phase 1 of `publish.sh` on these files with the index of the target. When the index of the target has a package of the manifest with other bytes, it SHALL exit non-zero.
- Only the step that runs `publish.sh r2` SHALL read the credentials of the channel, after `promote.sh`. Its job SHALL run on `main` only, in the environment `r2-publish`, and in the concurrency group of the other jobs that write the channel.
- This step SHALL give no `--channel` to `publish.sh`, thus the store compares each object, and no old index hides one with other bytes.
- One input SHALL select the target: `production`, or the test prefix.
- After the publication, the job SHALL run `smoke-install.sh` with the manifest of the packages, SHALL wait 90 seconds, SHALL fail when the public index is not equal to this manifest, and the workflow SHALL call `acceptance.yml` on the target.

#### Scenario: The tested files go out
- **WHEN** a promotion gets the two digests of a test prefix, and the target has none of its packages
- **THEN** the target has each package and each source with the bytes of the test prefix, and its index has each package

#### Scenario: The test prefix has other packages than the digest
- **WHEN** the index of the test prefix does not give the sha256 of the packages
- **THEN** `promote.sh` exits non-zero, gives the two digests, and gets no package

#### Scenario: A source has other bytes
- **WHEN** the sources of the test prefix do not give the sha256 of the sources
- **THEN** `promote.sh` exits non-zero and gives the two digests

#### Scenario: The index has an entry that is no package
- **WHEN** a file name of the index of the test prefix has a `/`, a quote, or a line break, or is not a `.conda` file, or its record has no sha256
- **THEN** `promote.sh` exits non-zero, names the entry, and writes no file for it

#### Scenario: The two platforms have different sources for one version
- **WHEN** two packages of the test prefix have one name and version, and their sources have different bytes
- **THEN** `promote.sh` exits non-zero and names the source

#### Scenario: A package is absent or has other bytes than the index
- **WHEN** a package or a source of the test prefix is absent, or a package has other bytes than its record
- **THEN** `promote.sh` exits non-zero and names the file

#### Scenario: The target has other bytes
- **WHEN** the index of the target has a package of the manifest with another sha256
- **THEN** `promote.sh` exits non-zero and names the package, and the step with the credentials does not run

#### Scenario: The next release
- **WHEN** the target has a part of the packages with the same bytes
- **THEN** the promotion writes only the absent packages and their sources, the note, and the index
