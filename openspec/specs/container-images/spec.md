# container-images Specification

## Purpose
Defines the barebone `ghcr.io/inflexa-ai/runtime` image, the `ghcr.io/inflexa-ai/provisioner` image built from it, the checks that CI runs on each image for `linux/amd64` and `linux/arm64`, and their digest-pinned publication with SBOMs and attestations.

## Requirements

### Requirement: Barebone runtime image without compilers
The `runtime` image SHALL start from a digest-pinned `debian:trixie-slim` and add only `ca-certificates`, the user `sandbox` (uid and gid `1000`), the empty mount points `/opt/env` and `/opt/tools`, and the `inflexa-pkg` release binary pinned by its SHA-256 digest. It SHALL contain no compiler, and its compressed size SHALL be under 100,000,000 bytes on each architecture.

#### Scenario: runtime image is under 100 MB
- **WHEN** CI sums the gzip-compressed sizes of the layers of the `runtime` platform image of each architecture, before the push and again from the platform manifest in the registry on `localhost`, before an image becomes public
- **THEN** the sum is under 100,000,000 bytes, and the job summary gives that size and the size without compression

#### Scenario: inflexa-pkg binary is at most 60 MB
- **WHEN** CI reads the size of `/usr/local/bin/inflexa-pkg` in the `runtime` image of each architecture
- **THEN** the size is at most 60,000,000 bytes

#### Scenario: runtime contains zero compilers
- **WHEN** CI searches the `runtime` image for an executable named `gcc`, `g++`, `gfortran`, `cc`, `c++`, `cpp`, `c89`, `c99`, `make`, or `gmake`, also with a target prefix or a version suffix, on `PATH` and in the full file system
- **THEN** the search finds none

#### Scenario: runtime has empty mount points
- **WHEN** CI lists `/opt/env` and `/opt/tools` in the `runtime` image
- **THEN** both are directories without entries

### Requirement: Runtime user and environment contract
The `runtime` image SHALL run as `1000:1000` with `HOME=/home/sandbox` (mode `1777`, owner `1000`). Its environment SHALL be exactly the `runtime` contract of `ARCHITECTURE.md`: `PATH=/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`, `R_LIBS_SITE=/opt/env/lib/R/library`, `HOME`, `RGL_USE_NULL=TRUE`, `RETICULATE_PYTHON_FALLBACK=/usr/local/python/bin/python`, `R_PROFILE=/usr/local/share/inflexa/Rprofile.site`, `NUMBA_CPU_NAME=generic`, and `NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue` on each architecture, without `LD_LIBRARY_PATH` or `PYTHONPATH`. `/usr/local/python/bin/python` SHALL be a link to `/opt/env/bin/python`. The site profile SHALL remove `RETICULATE_PYTHON_FALLBACK` when R runs inside a Python process through `rpy2` with its default options, and SHALL change nothing else.

#### Scenario: runtime runs as uid 1000 with HOME mode 1777
- **WHEN** CI runs `id` and a `stat` of `HOME` in the `runtime` image with no `--user` option
- **THEN** the uid and the gid are `1000`, and `HOME` is `/home/sandbox` with mode `1777` and owner `1000`

#### Scenario: runtime environment equals the contract
- **WHEN** CI reads the environment of the `runtime` image config on each architecture
- **THEN** it holds exactly `PATH`, `R_LIBS_SITE`, `HOME`, `RGL_USE_NULL`, `RETICULATE_PYTHON_FALLBACK`, `R_PROFILE`, `NUMBA_CPU_NAME=generic`, and `NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue` of the contract, `/usr/local/python/bin/python` is the link of the contract, and the site profile is the one of the commit

### Requirement: Runtime materializes and checks a prefix offline
The `runtime` image SHALL run `inflexa-pkg materialize` and `inflexa-pkg load-check` with no network, all Linux capabilities dropped, and uid `1000`, when the lockfile, the filled `pkg-cache/`, and the prefix are on one mount, and also when `pkg-cache/` is on another read-only mount and `materialize` links the prefix in symlink mode. `inflexa-pkg --version` SHALL print the version of the release tag that `images/Dockerfile` pins.

#### Scenario: runtime runs inflexa-pkg materialize and load-check offline
- **WHEN** CI runs the `runtime` image with a literal `docker run --network none` and `--cap-drop ALL` on the fixture lockfile of `images/smoke/` and its filled `pkg-cache/`, mounted at `/opt`
- **THEN** `inflexa-pkg --version` prints the version of the pinned release tag, `inflexa-pkg materialize --prefix /opt/env` exits `0`, `inflexa-pkg load-check --prefix /opt/env` exits `0`, and after CI removes `libonig.so.5` from the prefix, `load-check` exits `1` and names `libonig.so.5`

#### Scenario: runtime checks a symlink-mode prefix with --pkg-cache offline
- **WHEN** CI runs the `runtime` image with `--network none` and `--cap-drop ALL`, with the filled `pkg-cache/` of the fixture on a read-only mount and `/opt/env` on another mount
- **THEN** `inflexa-pkg materialize --prefix /opt/env` exits `0` in symlink mode, `inflexa-pkg load-check --prefix /opt/env --pkg-cache <cache>` exits `0`, and `inflexa-pkg load-check --prefix /opt/env` without `--pkg-cache` exits `1` and names a symlink that escapes the prefix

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

### Requirement: Provisioner works through an HTTP proxy without capabilities
The `provisioner` image SHALL reach package sources only through the standard `HTTP_PROXY` and `HTTPS_PROXY` variables, as uid `1000` with all Linux capabilities dropped, with no `CAP_NET_ADMIN` and no `nftables`.

#### Scenario: provisioner works under HTTP_PROXY with all capabilities dropped
- **WHEN** CI runs the `provisioner` image with `--cap-drop ALL` on a Docker network without egress, where only a forward proxy reaches the internet, with `HTTP_PROXY` and `HTTPS_PROXY` set to the proxy
- **THEN** the effective capability set is empty, and `inflexa-pkg solve`, `inflexa-r-recipes generate --cran`, `uv pip compile`, `git ls-remote`, and `rattler-build build` of a recipe with a `conda-forge` package in `host` succeed

#### Scenario: provisioner without the proxy has no egress
- **WHEN** CI runs `inflexa-pkg solve` in the same `provisioner` container setup without `HTTP_PROXY` and `HTTPS_PROXY`
- **THEN** `inflexa-pkg solve` fails with a network error

### Requirement: CI checks both images on each architecture
GitHub Actions SHALL build the `runtime` and `provisioner` images natively on `linux/amd64` and `linux/arm64` GitHub-hosted runners and run each scenario of the `runtime` and `provisioner` requirements of this capability on each pull request, on each push to `main`, and on `workflow_dispatch`, with read-only repository permissions.

#### Scenario: A pull request builds and checks both images without publication
- **WHEN** a pull request targets `main`
- **THEN** CI builds and checks both images on both architectures, and no job of the run has a write permission to packages or attestations or pushes an image

### Requirement: Digest-pinned multi-arch publication with SBOMs and attestations
On a push to `main` and on `workflow_dispatch` from `main` only, CI SHALL first push the checked images to a registry on `localhost`, and examine their size and their layers there. Then it SHALL push them to `ghcr.io/inflexa-ai/runtime` and `ghcr.io/inflexa-ai/provisioner`, make a `linux/amd64` and `linux/arm64` manifest list for each, and give each platform digest a CycloneDX SBOM attestation and a Sigstore build provenance attestation, and each manifest list a provenance attestation.

#### Scenario: A push to main publishes the checked images
- **WHEN** a commit lands on `main`, or a maintainer dispatches the workflow on `main`
- **THEN** CI pushes the images with the image IDs that the checks used as `:<commit sha>-<arch>`, tags each manifest list `:<commit sha>`, moves `:latest` to it only when the commit is still the head of `main`, writes each digest into the job summary, and writes the SBOM and the provenance attestations to the attestation store of GitHub

#### Scenario: A published provisioner that diverges from the published runtime fails the publication
- **WHEN** the layer digests of the `provisioner` platform manifest in the registry on `localhost` do not start with the full layer digest list of the `runtime` platform manifest of the same architecture
- **THEN** the publication fails before an image of the run becomes public

#### Scenario: A dispatch from another branch publishes nothing
- **WHEN** a maintainer dispatches the workflow on a branch other than `main`
- **THEN** CI builds and checks the images and pushes no image

### Requirement: Runtime apt source pinned to a snapshot
The `runtime` image SHALL install `ca-certificates` from one timestamp of `snapshot.debian.org`, set once in the Dockerfile (`ARG APT_SNAPSHOT`), with `Check-Valid-Until: no` in each apt source. `images/check-pins.sh` SHALL fail when an instruction of the Dockerfile names a live Debian mirror, or when a `RUN` that calls `apt` or `apt-get` does not name `snapshot.debian.org`. CI SHALL check the apt source file of each built `runtime` image.

#### Scenario: runtime apt source is one snapshot
- **WHEN** CI reads each apt source file (`/etc/apt/sources.list` and `/etc/apt/sources.list.d/*`) in the `runtime` image of each architecture
- **THEN** no one-line `deb` or `deb-src` entry exists, each `URIs:` line is a `http://snapshot.debian.org/archive/` URI with the same timestamp, and each source has `Check-Valid-Until: no`, the `Signed-By` keyring of the base image, and no `Trusted:` line

#### Scenario: a live Debian mirror fails the pin check
- **WHEN** an instruction of the Dockerfile names a host of `debian.org` other than `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1` and names the host

#### Scenario: apt without a snapshot source fails the pin check
- **WHEN** a `RUN` of the Dockerfile calls `apt` or `apt-get` and does not name `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1`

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

### Requirement: Runtime solves a project with a JSON result
The `runtime` image SHALL run `inflexa-pkg solve --json` and print one JSON document with the result on stdout.

#### Scenario: runtime solves the fixture project with --json
- **WHEN** CI runs `inflexa-pkg solve --json` in the `runtime` image with network, as uid `1000` with `--cap-drop ALL`, on the fixture lockfile of `images/smoke/` and a project that adds `lz4-c`, which the fixture lockfile does not hold
- **THEN** `solve` exits `0`, stdout is one JSON document with `outcome` `solved`, and the solved lockfile holds `lz4-c`

### Requirement: Runtime holds the accepted failures of the checks
The `runtime` image SHALL hold `check-exceptions.toml` of the same commit at `/usr/local/share/inflexa/check-exceptions.toml`, readable for each user. `inflexa-pkg install check` SHALL read it there when `--exceptions` is absent.

#### Scenario: The files of the images are the ones of the commit
- **WHEN** CI compares the two files of the images with the repository
- **THEN** `check-exceptions.toml` of `runtime` and `r-lock.json` of `provisioner` have the same bytes as in the repository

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

### Requirement: Each published image has its source bundle first
For each published digest `sha256:<hex>` of a platform image or a manifest list, the same registry package SHALL have the tag `sha256-<hex>-source`, an image with only the folder `/sources`, for the two platforms. The bundle tag SHALL be in the registry before the image or the list.

- `/sources/debian` SHALL have the source of each Debian package of the image at its version, and of each source in the field `Built-Using`. apt SHALL get them from the snapshot of the image and SHALL examine the signature.
- The bundle of `provisioner` SHALL also have the recipe folder of each conda package of `/opt/build` in `/sources/conda/<arch>/`, and each source archive that a recipe names in `/sources/archives/<sha256>-<file name>`, with the bytes of this sha256. A source without a sha256 and a `http` or `https` URL, and a recipe without a source, SHALL stop the command.
- `images/source-pins.txt` SHALL give the URL and the sha256 of each source that no recipe names, and the names of the recipe sources that it belongs to. The bundle SHALL have each pin. When a source of a recipe is a binary RPM, its pin SHALL be a source RPM and take its place. A binary RPM without a pin, and a pin that no recipe uses, SHALL stop the command.
- CI SHALL compare the static libraries that `cc1 -version` of the `provisioner` image names with the pins. A library without a pin SHALL stop the run before a publication.
- The same inputs SHALL give the same layers.
- CI SHALL keep each bundle under the tag `sources-<key>`, where the key is the sha256 of the inputs and of the files that make the bundle. When the registry has this tag, CI SHALL download no source. A registry that gives no answer SHALL stop the run, and not start a download.
- A bundle SHALL stay in the registry as long as an image with one of its digest tags. GHCR deletes a version with all its tags, thus nobody SHALL delete a version with a tag `sources-<key>` while one of these images is public.

#### Scenario: The bundle is in the registry before the image
- **WHEN** `images/publish.sh` publishes a platform image or a list
- **THEN** the push of the tag `sha256-<hex>-source` ends before the push of the image starts, and the image has the digest `sha256:<hex>`. A copy that would have another digest stops the script before each push

#### Scenario: An image without a bundle is not published
- **WHEN** the registry does not have `sources-<key>`, and `images/publish.sh` runs
- **THEN** it exits non-zero, and the registry has no new image

#### Scenario: The bundle has each source
- **WHEN** the job `sources` makes a bundle
- **THEN** the source packages and versions of the `.dsc` files are equal to the ones of the images, each sha256 of each recipe has its archive, and each pin has its archive

#### Scenario: A source that cannot be complete stops the job
- **WHEN** a recipe has no source, a source without a sha256, a source with other bytes, a binary RPM without a pinned source RPM, or a pin names a source that no recipe has
- **THEN** `inflexa-catalog fetch-recipe-sources` exits non-zero and names the package or the file

#### Scenario: The bundle has a source that no recipe names
- **WHEN** the recipe of GCC builds the compilers with static copies of GMP, MPFR, MPC, and isl
- **THEN** the bundle has the archive of each one at the version that `cc1 -version` gives

#### Scenario: A push that changes no package downloads nothing
- **WHEN** the registry has `sources-<key>` for the key of the run
- **THEN** the job `sources` downloads no source, and each new digest gets the tag `sha256-<hex>-source` for this bundle

#### Scenario: A pull request pushes no bundle
- **WHEN** a pull request changes the packages of an image
- **THEN** CI makes the bundle and pushes nothing

### Requirement: The provisioner has plain names of the archive tools
The `provisioner` image SHALL have `ar` and `ranlib` on `PATH` without a target prefix, because the build script of some packages calls them so. It SHALL have no other plain name of `binutils`, because a configure script of the catalog can find it.

#### Scenario: A build script calls ar
- **WHEN** CI makes a static library with `gcc`, `ar`, and `ranlib` in the `provisioner` image, and links a program with it
- **THEN** the program runs, and no other name in `/opt/build/<triplet>/bin` is on `PATH`

### Requirement: Each upload has a time limit
Each upload of a source bundle or of an image to `ghcr.io` SHALL run through `images/upload.sh`, which copies it from a registry with `docker buildx imagetools create`. It SHALL give each of three attempts a time limit of 300 seconds, wait 10 seconds between two attempts, and write the result of a failed attempt to the log. No upload to `ghcr.io` SHALL use `docker push`, because the daemon keeps a stalled upload after its client stops. The time limit of each job SHALL be longer than all attempts of its uploads.

#### Scenario: An upload stalls
- **WHEN** the registry stops to read the first upload of a layer, for a source bundle or for an image
- **THEN** the attempt stops at its limit, the log says so, and the second attempt makes the image public

#### Scenario: Each attempt fails
- **WHEN** three attempts of an upload fail
- **THEN** the command fails with the exit code of the last attempt, and nothing after it runs
