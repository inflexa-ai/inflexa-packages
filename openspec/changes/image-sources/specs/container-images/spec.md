## ADDED Requirements

### Requirement: Each image has the license texts of its packages
Each image SHALL have `/usr/share/doc/<package>/copyright` for each Debian package. The `provisioner` image SHALL have a folder with at least one license text in `/usr/local/share/licenses/conda/<name>-<version>-<build>/` for each conda package of `/opt/build`, and no other folder there. The build SHALL add the text of Debian for each GNU license that the SPDX expression of a conda package names, and the license texts of the static libraries of GCC (GMP, MPFR, MPC, and isl) to the compilers. A GNU license without a text of Debian, and a conda package that has no text of more than 200 bytes in the end, SHALL stop the build. A shorter text only points to another file. No image SHALL have the label `org.opencontainers.image.licenses`, because no short expression is true for all packages. `/usr/local/share/inflexa/SOURCES.txt` of each image SHALL tell where the source is.

#### Scenario: Each package has its license text
- **WHEN** CI compares the installed Debian packages and the records of `/opt/build/conda-meta` with the license files of the two images
- **THEN** each package has a text that is not empty, `gcc_impl` has the GPL-3, the exception of the GCC runtime, the LGPL-3, and the notice of isl, `sysroot` has the LGPL-2.1 and the GPL-2, and no folder belongs to an absent package

#### Scenario: A conda package with unknown terms stops the build
- **WHEN** a conda package holds no license text, or only a text that points to a file, and has an SPDX expression that the build does not know, or its expression has a GNU license for which Debian has no text
- **THEN** the build exits non-zero and names the package and the expression

#### Scenario: No image has a license label
- **WHEN** CI reads the labels of the two images
- **THEN** `org.opencontainers.image.licenses` is absent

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

## MODIFIED Requirements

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
