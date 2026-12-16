## ADDED Requirements

### Requirement: Builder stage of the base catalog image
`images/Dockerfile` SHALL define the `base-catalog` stage from the `runtime` stage of the same build, with the `pixi` binary of the `fetch` stage and `squashfs-tools`, `curl`, `unzip`, `python3`, and `python3-yaml` from the apt source of the `runtime` image (one snapshot of `snapshot.debian.org`). The stage SHALL assert that the apt source is the snapshot before it installs. `.github/workflows/images.yml` SHALL publish the `runtime` and `provisioner` images and never the `base-catalog` stage.

#### Scenario: The builder stage passes the pin check and builds
- **WHEN** `images/check-pins.sh images/Dockerfile` runs and `docker build --file images/Dockerfile --target base-catalog .` runs
- **THEN** the check exits `0`, and the stage has `mksquashfs`, `pixi`, `curl`, `unzip`, `python3` with `yaml`, and the `inflexa-pkg` of the `runtime` stage

#### Scenario: An apt source that is not the snapshot stops the builder stage
- **WHEN** the apt source of the `runtime` stage does not name `snapshot.debian.org`
- **THEN** `docker build --target base-catalog` fails at the assertion of the stage
