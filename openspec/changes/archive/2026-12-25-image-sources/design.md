# Design

## Context

- `images.yml` builds and checks the two images on each pull request. On main, it pushes them, and then makes the manifest list of each one.
- `runtime` has 80 Debian packages. `provisioner` adds 50 conda packages at `/opt/build` and no Debian package.
- The registry digest of an image exists only after a push, because the push compresses the layers.
- `scripts/dag-ci/build.sh` and `common.sh` are in the key of the kept outputs. A change of them builds all packages again.

## Goals / Non-Goals

**Goals:** a person finds the source of an image from its digest alone. No image is public without its complete source, also after a crash. The images stay small.

**Non-Goals:** the versions that are public today, the pin of the new images in `common.sh`, the notices of the crates with MIT, BSD, or MPL terms.

## Decisions

### 1. The bundle is an image in the same package

`ghcr.io/inflexa-ai/<image>:sha256-<hex>-source` has only `/sources`. A new registry package would start private, and a person knows this name from the digest. One bundle has the sources of the two platforms, because almost each source is the same on both. It gets three tags: the digest of amd64, of arm64, and of the list. The bundle of `provisioner` is the layer of `runtime` and one more layer.

```text
/sources/debian/                       the .dsc file and the archives of each Debian source
/sources/conda/<arch>/<package>/       the recipe of each conda package, with its patches
/sources/archives/<sha256>-<name>      each upstream archive, the sha256 is in the recipe
```

Alternative: a layer in the image. `runtime` has a limit of 100 MB, and its sources have 395 MB.

### 2. The input of a bundle is a small folder from the build

The job `build` writes `<arch>/debian.txt` (each source package and version, with `Built-Using`) from the built image, and `<arch>/conda/<package>/` from the package cache of the stage `toolchain`. The command compares the folder names with `/opt/build/conda-meta`. Thus the job `sources` reads no lockfile and unpacks no package.

`Built-Using` is the field that Debian uses for the sources that a license asks for. `Static-Built-Using` of `sqv` names 58 more crates, and none has GPL or LGPL terms. The snapshot of apt is not a part of the input: the source of one version is the same in each snapshot.

### 3. A key prevents a download on each push

A bundle has 1.22 GB, and most pushes change no package. The key is the sha256 of the input folder and of the files that make the bundle: `source-pins.txt`, `source-bundle.sh`, `sources.Dockerfile`, `image_sources.rs`, and `dag_common.rs` (the file name of a URL). `images/Dockerfile` is not in the key, although `apt` and `tar` run in its stage `runtime`: the signed index and the comparison with the lists decide the Debian sources, and another `tar` changes only the layer, not a source. The job `bundle` pushes a complete bundle as `sources-<key>`, and the publication of an image only adds the tag of the digest to it. When `sources-<key>` is in the registry, the job `sources` downloads nothing.

- There is no second source of truth: the key is a function of the input, and no file stores it.
- Only the answer `not found` starts a download. Another error of the registry stops the job.
- A host that is down stops a push only when the sources changed. Then the stop is correct: the other result is an image without its source.
- A pull request reads the same key without an account. Thus it downloads only when it changes the sources, and the job needs no path filter.

### 4. One script publishes a platform image and a list

`images/publish.sh <repository> <key> <tags> <name>@sha256:<hex>` does three steps: make sure that a copy keeps the digest (`imagetools create --dry-run`), give `sources-<key>` the tag of the digest, copy the image. A copy with another digest stops the script before a push. If `sources-<key>` is absent, step 2 fails and step 3 does not occur. The test runs this script against two local registries.

Each image goes first to a registry on `localhost` of the job, which gives it its digest. The checks of the size and of the layers read the platform images there, thus an image that fails a check is never public. The job `manifest` makes the list there from the public platform images. This copies about 1.1 GB for `provisioner`, and in exchange no digest is a guess.

`--prefer-index=false` is necessary. Without it, `buildx` puts one platform image into a new index, and the digest changes.

### 5. License texts

The stage `toolchain` copies `info/licenses/` of each conda package. The packages of the gcc family have none, `sysroot` and the kernel headers hold only the text of the conda-forge recipe, and `git` has no LGPL text. Thus the script links the GNU text of Debian for each GNU license in the SPDX expression of each package, also when the package has it. A name without a text of Debian stops the build, thus a new spelling cannot lose a text.

Three facts are not in an expression, and the script names them: the static libraries of the compilers (LGPL-3 and the notice of isl), the LGPL-2.1 of glibc, and `pcre2`, whose own text only says where its license is.

### 6. The sources that no recipe names

`images/source-pins.txt` pins the URL and the sha256 of each one, and names the recipe sources that it belongs to. A name that no recipe has stops the command, thus a new version of a package makes a person read the file.

- **GCC.** Its build script runs `contrib/download_prerequisites` and links GMP, MPFR, MPC, and isl into the compilers. MPFR and MPC have LGPL-3 terms. The sha512 of the four archives is the one in the archive of GCC 16.2.0. The script also gets gettext, which is not in the compilers (`--disable-nls`). `check-provisioner.sh` compares the pins with `cc1 -version`.
- **RPMs.** `sysroot` and `kernel-headers` repack binary RPMs of AlmaLinux. The pin names each binary RPM of its source RPM. The signature of AlmaLinux (key ced7258b) was correct on the two source RPMs (2026-12-25).

This is the result of a search in each recipe of the two platforms: the build scripts, and the host packages that are not in the image. The only other downloads of a build are the crates of `uv` and `rattler-build`. No crate has GPL or LGPL as its only terms. `priority-queue` of `uv` has `LGPL-3.0-or-later OR MPL-2.0`, and the others with GPL or LGPL terms also offer MIT or Apache-2.0. The source of the MPL-2.0 crates (`priority-queue`, `astral-pubgrub`, `astral-version-ranges`, `option-ext`) is not in the bundle. It belongs to the question of the notices, which is not in this change. No check finds a recipe that starts to download a source. A person must do this search again when `pixi.lock` gets a new or changed package for `build`.

## Measurements (2026-12-25)

| Part | Value |
| --- | --- |
| Debian, 62 sources | 395 MB, 18 s |
| conda, 46 upstream archives of the two platforms | 674 MB, the largest has 193 MB |
| Time to make the complete bundle on a Mac | 76 s |
| The sources of `source-pins.txt` | 163 MB |
| License texts of the conda packages | 14.2 MB, 0.7 MB compressed |

A public package of GHCR has no price, and a layer with an equal digest uploads one time.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| S15 | The archive of a git source is safe to extract: no `..`, no `.git`, no link and folder of one name. `git` compares the names with their case | `sources.rs:286` (`fetch.fsckObjects`, and an error for each of the three cases) | `a_path_that_is_not_safe_to_extract_stops_the_command` | T7 of #91, P19, T11 |
| I1 | No image has the label `org.opencontainers.image.licenses` | `images/Dockerfile` has no such label | `check_licenses` of `check-runtime.sh` and `check-provisioner.sh` | |
| I2a | Each Debian package has its `copyright` file | the packages of Debian | `check-runtime.sh:124` | |
| I2b | Each conda package of `/opt/build` has its license texts, with the GNU texts that its terms name | `conda-info.sh:26` | `test-check-tools.sh` (the cases `licenses`), and `check_licenses` of `check-provisioner.sh`, both ways | P4, P5, P6, T13 |
| I2c | A package without a license text in the end stops the build | `conda-info.sh:53` | `test-check-tools.sh`: unknown terms, GNU terms without a text, and a text that only points to a file | P7 |
| I3a | The bundle has each Debian source of the two images, and no other | `source-bundle.sh:99`, the comparison of the `.dsc` files with the lists | the job `sources` | |
| I3b | The bundle has the recipe and each source archive of each conda package | `source-bundle.sh:54` (the recipes) and `fetch_recipe_sources` of `image_sources.rs` (the archives) | `each_archive_of_each_recipe_is_there_one_time`, `a_source_that_cannot_be_complete_stops_the_command` | |
| I3c | A binary RPM without a pinned source RPM of its own stops the command | `image_sources.rs`, `fetch_recipe_sources` | `a_source_that_cannot_be_complete_stops_the_command`, `a_pin_adds_a_source_or_takes_the_place_of_a_binary_rpm` | P11, P12, 63-24, T9 |
| I3g | The bundle has the source of each static library of GCC, which no recipe names | `source-pins.txt`, and `check_compiler_sources` of `check-provisioner.sh` | the same, on the real image | P1 |
| I3h | A pin that no recipe uses stops the command | `image_sources.rs`, `fetch_recipe_sources` | `a_source_that_cannot_be_complete_stops_the_command` | P1 |
| I3i | A fault of the registry is not an absent bundle | `source-bundle.sh`, `exists` | `test-publish.sh`: a registry that gives no answer | P3 |
| I3j | A bundle stays as long as an image that has its digest tag | missing: only a person with the rights of the registry can delete a version. `README.md` gives the rule and the recovery | none | P2 |
| I3d | The complete bundle is in the registry before the image, for a platform image and for a list | `publish.sh:26`, and the job `push` needs the job `bundle` | `test-publish.sh`: an absent bundle for an image and for a list, the order of the requests, and a copy with another digest | P8, P15, 63-23, T12 |
| I3e | Two bundles of one key have the same layers | `source-bundle.sh`, `make`, and `add_archive` of `image_sources.rs` | `each_archive_of_each_recipe_is_there_one_time` (one archive with two names), and a probe with two builds | P13, 63-25 |
| I3f | The key changes when an input or a file that makes the bundle changes | `source-bundle.sh`, `key` | `test-publish.sh`: each maker, each input, and a file that is not regular | P14, 63-26 |
| I4 | `runtime` stays under 100 MB | `check_size` of `check-runtime.sh`, and the job `push` | the same | |

### External inputs

| Input | Who it can be | Size | After a short fault |
| --- | --- | --- | --- |
| Debian source | snapshot.debian.org with http, and the signature of the Release file | the signed index gives it | apt asks again 3 times |
| Upstream archive | the http or https URLs of the recipe, and its sha256. Some recipes have only a http URL, and the sha256 decides the bytes | 1 GiB | the next URL of the recipe, then the job stops, and a person runs it again |
| Source of `source-pins.txt` | gcc.gnu.org and vault.almalinux.org, and the sha256 of the pin | 1 GiB | the job stops, and a person runs it again |
| Recipe | conda-forge, in a package with the sha256 of `pixi.lock` | `MAX_RECIPE_BYTES` | none, local |
| `sources-<key>` in the registry | only a job of main with `packages: write` can write it | the registry | the job stops, and a person runs it again |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| Anyone | get a bundle | yes, with no account |
| Job `sources` (hosted, read only, no secret) | download and pack | yes. It runs no code of a package |
| Jobs `bundle`, `push`, `manifest` (`packages: write`, main only) | push a bundle | yes |
| A pull request, also from a fork | push a bundle | no |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| `sources-<key>` | input and maker files | job `bundle` | never: another input has another key | none |
| `sha256-<hex>-source` | digest of the image | `images/publish.sh` | never | none |
| Artifact of the job `sources` | the run | job `sources` | 1 day | one run |

### Concurrency

| Pair | Result |
| --- | --- |
| Two runs on main | the group of the workflow: one after the other |
| A stop after the bundle and before the image | a bundle with no image, which harms nobody |
| A second run of one commit | the same key, thus no download. The digest gets the tag again. Only the second run on `main` shows this path, because a pull request writes no bundle |
| A person deletes the version of `sources-<key>` | GHCR deletes the version with all its tags, thus each image of this key loses its source. The next run makes only the tags of its own digests. A person must restore the version (30 days), or make the bundle again and tag each digest (`README.md`) |

### Questions for the user

None in this change. The versions that are public today are a question of their own.
