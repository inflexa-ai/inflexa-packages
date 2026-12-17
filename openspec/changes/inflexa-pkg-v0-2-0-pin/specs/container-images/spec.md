## MODIFIED Requirements

### Requirement: Runtime materializes and checks a prefix offline
The `runtime` image SHALL run `inflexa-pkg materialize` and `inflexa-pkg load-check` with no network, all Linux capabilities dropped, and uid `1000`, when the lockfile, the filled `pkg-cache/`, and the prefix are on one mount, and also when `pkg-cache/` is on another read-only mount and `materialize` links the prefix in symlink mode. `inflexa-pkg --version` SHALL print the version of the release tag that `images/Dockerfile` pins.

#### Scenario: runtime runs inflexa-pkg materialize and load-check offline
- **WHEN** CI runs the `runtime` image with a literal `docker run --network none` and `--cap-drop ALL` on the fixture lockfile of `images/smoke/` and its filled `pkg-cache/`, mounted at `/opt`
- **THEN** `inflexa-pkg --version` prints the version of the pinned release tag, `inflexa-pkg materialize --prefix /opt/env` exits `0`, `inflexa-pkg load-check --prefix /opt/env` exits `0`, and after CI removes `libonig.so.5` from the prefix, `load-check` exits `1` and names `libonig.so.5`

#### Scenario: runtime checks a symlink-mode prefix with --pkg-cache offline
- **WHEN** CI runs the `runtime` image with `--network none` and `--cap-drop ALL`, with the filled `pkg-cache/` of the fixture on a read-only mount and `/opt/env` on another mount
- **THEN** `inflexa-pkg materialize --prefix /opt/env` exits `0` in symlink mode, `inflexa-pkg load-check --prefix /opt/env --pkg-cache <cache>` exits `0`, and `inflexa-pkg load-check --prefix /opt/env` without `--pkg-cache` exits `1` and names a symlink that escapes the prefix

## ADDED Requirements

### Requirement: Runtime solves a project with a JSON result
The `runtime` image SHALL run `inflexa-pkg solve --json` and print one JSON document with the result on stdout.

#### Scenario: runtime solves the fixture project with --json
- **WHEN** CI runs `inflexa-pkg solve --json` in the `runtime` image with network, as uid `1000` with `--cap-drop ALL`, on the fixture lockfile of `images/smoke/` and a project that adds `lz4-c`, which the fixture lockfile does not hold
- **THEN** `solve` exits `0`, stdout is one JSON document with `outcome` `solved`, and the solved lockfile holds `lz4-c`
