## MODIFIED Requirements

### Requirement: The acceptance run uses published artifacts
The suite SHALL take the URL of a channel, and SHALL use the images that `scripts/project-install.sh` names by digest. It SHALL use no package, no image, and no `inflexa-pkg` of a local build. With `--base <dir>`, it SHALL use a directory with the layout of the base catalog image. `acceptance.yml` SHALL mount the image that the calling run published and give it with `--base` when its caller gives the SHA-256 of the image, and SHALL stop before the mount when the SHA-256 of the image is not the one that the caller published. Without it, the suite SHALL make this directory from the channel and `r-lock.json`, and SHALL take each R package of the lock from the channel only. With `--base`, the suite SHALL solve all R packages of the lock against the channel, thus an absent package also fails this run. Each install SHALL resolve against the same channel.

#### Scenario: A package of the lock is absent from the channel
- **WHEN** the channel does not have one package of `r-lock.json` at its version
- **THEN** the run fails, and the summary names the package

#### Scenario: The run of a publication of the base catalog image
- **WHEN** `base-catalog.yml` calls `acceptance.yml` with the SHA-256 values of its images
- **THEN** the suite runs on the mounted image, and an absent Python library fails the run

#### Scenario: An image with other bytes
- **WHEN** the SHA-256 of the image is not the one that the caller gives
- **THEN** the job fails before the mount

### Requirement: The workflow is no gate of a pull request
The workflow SHALL run on GitHub-hosted runners for the two architectures, by hand, after a publication to the channel, and after a publication of the base catalog image. It SHALL use no secret, and no pull request SHALL start it.

#### Scenario: A dry run
- **WHEN** `packages.yml` runs in the `dry-run` mode
- **THEN** the acceptance job does not run
