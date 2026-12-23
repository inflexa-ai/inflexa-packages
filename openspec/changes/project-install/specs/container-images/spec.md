## ADDED Requirements

### Requirement: Runtime holds the accepted failures of the checks
The `runtime` image SHALL hold `check-exceptions.toml` of the same commit at `/usr/local/share/inflexa/check-exceptions.toml`, readable for each user. `inflexa-pkg install check` SHALL read it there when `--exceptions` is absent.

#### Scenario: The files of the images are the ones of the commit
- **WHEN** CI compares the two files of the images with the repository
- **THEN** `check-exceptions.toml` of `runtime` and `r-lock.json` of `provisioner` have the same bytes as in the repository

## MODIFIED Requirements

### Requirement: Provisioner image built from runtime with a pinned toolchain
The `provisioner` image SHALL be built from the `runtime` image of the same commit. It SHALL add the `build` environment of `pixi.lock` at `/opt/build`, `inflexa-r-recipes`, and `r-lock.json` of the same commit at `/usr/local/share/inflexa/r-lock.json`. It SHALL run as `1000:1000` with `PATH=/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin` and the other `runtime` variables.

#### Scenario: provisioner is built from runtime
- **WHEN** CI compares the layer lists of the `provisioner` and `runtime` images of one build
- **THEN** the `provisioner` list starts with the full `runtime` list

#### Scenario: provisioner toolchain is pinned to base.lock
- **WHEN** CI reads the `conda-meta` records of `/opt/build` in the `provisioner` image
- **THEN** each record equals a package of the `build` environment of `pixi.lock` for the platform of the image, each package that `default` also locks has the same file name in `default`, and `/opt/build/bin` holds no `python` and no `R`

#### Scenario: provisioner compiles C, C++, and Fortran without capabilities
- **WHEN** CI runs the `provisioner` image as uid `1000` with `--network none` and `--cap-drop ALL`
- **THEN** `gcc`, `g++`, and `gfortran` compile a program that runs, and `cmake`, `make`, `git`, `uv`, `rattler-build`, and `inflexa-r-recipes` print their version
