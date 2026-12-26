## MODIFIED Requirements

### Requirement: Each image has the license texts of its packages
Each image SHALL have `/usr/share/doc/<package>/copyright` for each Debian package. The `provisioner` image SHALL have a folder with at least one license text in `/usr/local/share/licenses/conda/<name>-<version>-<build>/` for each conda package of `/opt/build`, and no other folder there. The build SHALL add the text of Debian for each GNU license that the SPDX expression of a conda package names, and the license texts of the static libraries of GCC (GMP, MPFR, MPC, and isl) to the compilers. A GNU license without a text of Debian, and a conda package that has no text of more than 200 bytes in the end, SHALL stop the build. A shorter text only points to another file. Each image SHALL have `/usr/local/share/licenses/<program>-licenses.txt` (spec `license-texts`) for each static binary in it: `inflexa-pkg` in the two images, and `inflexa-r-recipes`, `uv`, and `rattler-build` in `provisioner`. The file of `inflexa-pkg` SHALL come from the source of the pinned release. No image SHALL have the label `org.opencontainers.image.licenses`, because no short expression is true for all packages. `/usr/local/share/inflexa/SOURCES.txt` of each image SHALL tell where the source is.

#### Scenario: Each package has its license text
- **WHEN** CI compares the installed Debian packages and the records of `/opt/build/conda-meta` with the license files of the two images
- **THEN** each package has a text that is not empty, `gcc_impl` has the GPL-3, the exception of the GCC runtime, the LGPL-3, and the notice of isl, `sysroot` has the LGPL-2.1 and the GPL-2, and no folder belongs to an absent package

#### Scenario: A conda package with unknown terms stops the build
- **WHEN** a conda package holds no license text, or only a text that points to a file, and has an SPDX expression that the build does not know, or its expression has a GNU license for which Debian has no text
- **THEN** the build exits non-zero and names the package and the expression

#### Scenario: No image has a license label
- **WHEN** CI reads the labels of the two images
- **THEN** `org.opencontainers.image.licenses` is absent

#### Scenario: Each static binary has its license file
- **WHEN** CI reads the license files of the two images as uid `1000`
- **THEN** the file of each static binary names the program and its version, and the version of `inflexa-pkg` is the pinned one

### Requirement: Builder stage of the base catalog image
`images/Dockerfile` SHALL define the `base-catalog` stage from the stage `runtime-base` of the same build, which is `runtime` without its license texts, with the `pixi` binary of the `fetch` stage and `squashfs-tools`, `curl`, `unzip`, `python3`, and `python3-yaml` from the apt source of the `runtime` image (one snapshot of `snapshot.debian.org`). The stage SHALL assert that the apt source is the snapshot before it installs. `.github/workflows/images.yml` SHALL publish the `runtime` and `provisioner` images and never the `base-catalog` stage.

#### Scenario: The builder stage passes the pin check and builds
- **WHEN** `images/check-pins.sh images/Dockerfile` runs and `docker build --file images/Dockerfile --target base-catalog .` runs
- **THEN** the check exits `0`, and the stage has `mksquashfs`, `pixi`, `curl`, `unzip`, `python3` with `yaml`, and the `inflexa-pkg` of the `runtime` stage

#### Scenario: An apt source that is not the snapshot stops the builder stage
- **WHEN** the apt source of the `runtime` stage does not name `snapshot.debian.org`
- **THEN** `docker build --target base-catalog` fails at the assertion of the stage

#### Scenario: The builder stage needs no compiler
- **WHEN** `docker build --file images/Dockerfile --target base-catalog .` runs
- **THEN** the build has no stage that compiles Rust or that gets a crate from crates.io
