# Design

## Context

Facts from the probe of the real data (`tmp/pi/probe/`):

1. `PACKAGES` is Debian control format (DCF). Each record has `Package`, `Version`, `Depends`, `Imports`, `LinkingTo`, `Suggests`, `License`, `MD5sum`, `NeedsCompilation`. It has no `SystemRequirements` and no `Remotes`: those fields are in the `DESCRIPTION` of the source tarball.
2. CRAN moves a superseded package to `src/contrib/Archive/<name>/`. The directory lists `name_<version>.tar.gz` and a `PACKAGES.rds` (R data). `RPMM` is there since 2026-11-30 and 8 Bioconductor packages of the catalog need it. `SeedMatchR` is there since 2025-05-06.
3. `git.bioconductor.org` speaks only git smart HTTP. `git archive --remote` fails. `git init`, `git fetch --depth 1 <url> <sha>`, and `git show FETCH_HEAD:DESCRIPTION` read one `DESCRIPTION` (1.4 MB for `DEP`).
4. GitHub gives `DESCRIPTION` at a commit in one request: `GET /repos/{o}/{r}/contents/{path}?ref={sha}` with `Accept: application/vnd.github.raw`. `GET /repos/{o}/{r}/commits/{ref}` resolves a tag or branch to a commit.
5. V8 8.3.0 `configure`: when `V8_PKG_LIBS` is set, it uses `V8_PKG_LIBS` and `V8_PKG_CFLAGS` and downloads nothing. When `DOWNLOAD_STATIC_LIBV8` is set, it downloads and sources `get-v8-linux.sh` from GitHub with no checksum, and that script downloads the archive only when `.deps/lib/libv8_monolith.a` is absent. The static archives of release `12.4.254.21` of `jeroen/build-v8-static` are `v8-debian-11-amd64.tar.gz` and `v8-debian-11-arm64.tar.gz` (the choice of `get-v8-linux.sh` for glibc with GCC on `x86_64` and `aarch64`).
6. The rules of `rstudio/r-system-requirements` match the prose of `SystemRequirements` only without regard to case: `JAGS`, `GNU make`, `CMake`, `OpenSSL`, `ImageMagick++`, and `ICU4C` match no pattern in a case-sensitive match. The rules name Debian packages (`libxml2-dev`, `zlib1g-dev`). The conda-forge names differ (`libxml2`, `zlib`), thus each rule needs an explicit counterpart.
7. conda-forge R feedstocks put a native library in `host` only. The `run_exports` of the library add the pin to `run`. `jags` and `nlopt` have no strong export and are listed in `run` too. Versions map `-` to `_` (`rjags 5-6` is `5_6`).
8. rattler-build reads a list of sources with `target_directory`, extracts an archive with one top directory one level up, selects list items with `if: / then:` maps, and reads a git source as `git:` and `rev:`.
9. `rattler-build-recipe-generator 0.1.26` sits on the rattler line of the workspace, but its `Recipe` type is private, it reads the r-universe JSON API and not `PACKAGES`, and it covers no Bioconductor pin, GitHub commit, git URL, or `SystemRequirements`. Its conventions are the reference.

## Goals / Non-Goals

**Goals:**
- One library and one command for CI (#7) and the dynamic provisioner.
- Recipes that `rattler-build` builds with no manual edit, for the catalog closure and for an ad hoc package such as `SeedMatchR`.
- Tests with recorded fixtures and a fake fetch layer.

**Non-Goals:**
- A network policy, SSRF, or path-root layer: `r-sources.toml` and the command arguments are operator input (threat model of `ARCHITECTURE.md`). `ARCHITECTURE.md` names resolved-IP and redirect controls at fetch time. The brief of this lane rejects that layer with the threat model as the reason. The generator validates the upstream data where it enters: names, versions, and sizes.
- A part of `rstudio/r-system-requirements`: the generator vendors each rule file, because a matched rule without a counterpart must be reported.
- Builds of the recipes in CI, publication, and R2 upload (#7).
- Windows and macOS selectors. The channel builds `linux-64` and `linux-aarch64`.
- Vendoring a part of `rstudio/r-system-requirements`. The generator vendors each rule file of the repository, because a matched rule without a counterpart must be reported. The counterpart table stays in the crate.

## Decisions

### 1. Two layers: a pure core and a fetch layer

The library has a pure core and an IO layer. The core takes bytes and gives recipes:
- `dcf`: `PACKAGES` text to index records and `DESCRIPTION` text to a description, with the name of each base package.
- `resolve`: roots, indexes, and explicit sources to the closure.
- `builder`: a package of the closure and its facts to the `recipe::Recipe` value.
- `recipe`: the serde types of `recipe.yaml`; `serde-saphyr` serializes them.
- `sysreqs`: `SystemRequirements` text to conda packages, and the overrides.
- `generate`: the run: the indexes, the explicit sources, the closure, the channel, and the recipes.

The IO layer implements one trait, `Fetch`, with `async fn get(&self, url: &Url, max_bytes: usize)` for a document, `async fn download(&self, url: &Url, max_bytes: usize, dest: &Path)` for an archive, `async fn description(&self, origin: &Origin)` for the `DESCRIPTION` of a GitHub or git source, and `async fn has_src(&self, origin: &Origin)` for whether its package directory has a `src` entry. For GitHub, `has_src` is one `GET /repos/{o}/{r}/contents/<subdir>/src?ref=<commit>`: HTTP 200 is true, HTTP 404 is false. For git, it is `git ls-tree --name-only FETCH_HEAD -- <subdir>/src` of a shallow fetch. The run reads the `DESCRIPTION` first and asks `has_src` after the name checks, so a source that the run refuses, or a `Remotes:` repository that gives no missing name, is not read past that file. The command uses the `reqwest` and `git` implementation. The tests use a fake that serves recorded fixtures and synthetic tarballs from a map, and maps a `[[git]]` URL to a local git repository. Each fetch has a size cap, a constant of `fetch.rs` with its measurement (the Limit table of the map): 64 MiB for an index, 1 GiB for a tarball and 1 GiB expanded, 4 MiB for a document (a `DESCRIPTION`, the HTML listing of a CRAN `Archive/` directory, a PAX or long-name record), 32 MiB for an API response or a `git ls-tree` listing, and 256 MiB for a `repodata.json` file. One function, `Budget::spend`, decides each limit: a read passes the limit and fails on the byte after it. The HTTP body, each pipe of `git`, and each synchronous reader (`Bounded`: a file, a gzip stream, an archive, an entry) spend through it. The workspace forbids `unsafe`, so the async reads use a loop over chunks, not a hand `AsyncRead`. `git` runs with `http.lowSpeedLimit=1000` and `http.lowSpeedTime=60`, each command stops after `GIT_TIMEOUT` (60 s: the shallow fetch of the largest `[[git]]` source, `cosmosR`, 2860 KiB, takes 3 s), and the timeout drops the child, which kills it. A read over its limit (`FetchError::TooLarge`) is a source error with exit code `2` on each path, GitHub, git, and an archive. `FetchError::Invalid { path, detail }` is an entry of an archive that the generator refuses (a sparse entry); it is a parse error of that entry with exit code `2`. The token of `GITHUB_TOKEN` goes to `https://api.github.com` only (`is_github_api`: the scheme and the host), never over `http`.

### 2. DCF parsing with `r-description` and `deb822-fast`

`deb822_fast::Deb822::parse` splits `PACKAGES` into paragraphs. `r_description::lossy::RDescription::from_paragraph` gives `name`, `version` (R version order), `depends`, `imports`, `linking_to` as `Relations` (name and constraint per entry), `license`, and `system_requirements`. The paragraph gives `NeedsCompilation`, `MD5sum`, `Remotes`, `URL`, `Title`, and `Description` through `Paragraph::get`. No parser is written by hand.

The free text of a `DESCRIPTION` reaches `about` of the recipe, and `rattler-build` renders each string of the recipe as a Jinja template on the build host. The template syntax of `rattler-build` is `${{ }}`, `{% %}`, and `{# #}` (`crates/rattler_build_jinja/src/jinja.rs` of v0.81.0). Thus a field that holds `{{`, `{%`, or `{#` fails the parse with the file, the record, and the field. No record of CRAN holds them (probe: 0 of 26078). A `+ file X` part of `License` must be a plain file name, because `rattler-build` copies each `about.license_file` from the build host into the package. An empty part gives none: `about.license` is then `LicenseRef-<Package>`.

### 3. One owner for each state

- Compiled code: `NeedsCompilation` is `yes`, `LinkingTo` is not empty, or the package directory has a `src` entry of any type (a directory or a symbolic link: `R CMD INSTALL` follows a link). One fact, `has_src`, says it for each source: the archive scan (`scan_entries`), `Fetch::has_src` for GitHub and git. A compiled package gets one fixed build set, `compiler('c')`, `compiler('cxx')`, `compiler('fortran')`, and `make` (`COMPILED_BUILD`), and no `libblas` and no `liblapack`. A noarch package gets none. The generator does not predict the languages or the BLAS link from the files: the build sees other files than a scan (`configure` writes `src/Makevars` from `src/Makevars.in`, as `RcppArmadillo` and `igraph` do), and each prediction of rounds 1 to 4 missed a case (C239 - B). The render check (`rattler-build` 0.81.0, `linux-aarch64`, 2026-12-14) settled the BLAS part. With `libblas` and `liblapack` in host, `r-jsonlite 2.0.0` got tighter run pins (`liblapack >=3.11.0,<3.12.0a0`, `libblas >=3.11.0,<4.0a0`) and the warnings "Overdepending against liblapack" and "against libblas". With the three compilers alone, `r-rcpparmadillo 15.8.0_1` linked `-llapack -lblas` from the `libblas` and `liblapack` 3.11.0 (OpenBLAS) that `r-base` brings into host, passed its LAPACK test (`fastLmPure`), and got the run dependencies `libgcc`, `libgfortran`, `libgfortran5`, `libstdcxx`, `r-base ==4.6.2`, and `r-rcpp`. `r-base 4.6.2` itself depends on `libblas` and `liblapack`, so each environment that has `r-base` has both.
- Version: the `DESCRIPTION` of the source. For an index package, the `PACKAGES` record and the tarball `DESCRIPTION` must agree on `Package` and `Version`, or the generator fails.
- Name: the `Package` field. The declared name (`cran`, `bioc`, `[[git]].name`) must equal it without regard to case.

### 4. The closure and the explicit sources

Depth-first search from the roots over `Depends`, `Imports`, and `LinkingTo`. `R` and the base packages of `r-base` are skipped. A name resolves in this order: an explicit source (`[[github]]`, `[[git]]`, an ad hoc GitHub root), then the CRAN index, then the Bioconductor indexes. CRAN and Bioconductor share no name (probe: 0 of 26059). When the search needs a name that no source gives, a `Remotes:` entry of the GitHub package that needs it resolves through GitHub (`owner/repo` or `owner/repo@ref` to a commit). Otherwise the run fails and names the dependency and the packages that need it.

A root of an index (`--cran`, `--bioc`, and the `cran` and `bioc` lists) resolves in that index alone: an explicit source of the same name is a second source, which the run refuses before the resolution.

One rule refuses a second source of one name, without regard to case. The `cran`, `bioc`, and `[[git]]` lists of the catalog form the set. Then each `[[github]]` entry and each ad hoc `--github` root adds the `Package` field of its `DESCRIPTION`, and each ad hoc `--cran` and `--bioc` root adds its name. The run holds the set, and a source passes the rule before it gives a package, also a `Remotes:` source. A second source fails the run with both sources. A `Remotes:` source is read only for a name that no source gives.

The repository of a GitHub location, in `--github` and in `Remotes:`, obeys the rule of the catalog (`inflexa_catalog::r_sources::is_valid_github_repo`). The ref, in `--github`, in `Remotes:`, and in the `default_branch` of the API, is one rule: each segment between `/` has letters, digits, `-`, `_`, and `.`, and is not empty, `.`, or `..`, because a URL parser resolves those segments to another path. A `Remotes:` entry with another ref is no entry; an answer of the API that is not a ref fails the run with exit code `4`. The `sha` of a commit answer of the API must be a commit SHA, before it enters a URL or a recipe. A round tries at most `MAX_REMOTES` (1000) `Remotes:` entries, and more entries are a source error with exit code `2`: the 17 `[[github]]` sources of the catalog hold 14 entries in all and 5 at most in one package, and each entry costs up to four calls of the API (the default branch, the commit, the `DESCRIPTION`, and `src`; round 4 read the tree and `src/Makevars` in place of `src`, five calls).

### 5. Sources, hashes, and versions

An index package downloads its tarball once, with concurrency 4, to a temporary file (1 GiB at most, and 1 GiB expanded: the largest source of the catalog closure, `BSgenome.Hsapiens.UCSC.hg38` 1.4.5, is 698 MiB and expands to 787 MiB). One pass over the file hashes it with SHA-256 and MD5 (`rattler_digest`), the `MD5sum` of the index must agree, and a scan through `tar` and `flate2` reads `DESCRIPTION` (a regular file only, so a PAX global record of that name does not replace it) and sets `has_src` for an entry `src` or `src/...`. The scan reads each gzip member (`MultiGzDecoder`), because the hash covers the whole file. It finds a path by its components after the package directory, so `.`, `//`, and a leading `./` hide nothing. `tar` reads a PAX record, a GNU long name or long link, and the map of a sparse entry into memory before it gives the next entry; thus a first pass over the raw entries refuses such a record over 4 MiB, and each sparse entry. A PAX global record is not read by `tar`, and the scan does not read it. The loop keeps no path and no text but the `DESCRIPTION`. The archive is removed after its scan, so at most the 4 archives in flight are on disk. The first failure of a package stops the run (`try_collect`): the futures in flight drop, and no other archive starts. The recipes are written after the scan of each archive of the closure passed, so that a failure writes none. The scan is no defense against a hostile archive: the build runs the `configure` of the same archive, so a scan that is harder than the build protects nothing (the note of Linus, C239). The limits of the scan bound the memory and the disk of the generator. The `DESCRIPTION` of the archive must agree with the record of the index on `Package` and `Version`. The recipe lists the tarball URL and the CRAN `Archive` fallback URL with the sha256. A GitHub or git source pins `git:` and `rev:` and downloads no tarball.

The conda version is the R version with `-` changed to `_`. A constraint keeps its operator and its version with the same change: `coda (>= 0.13)` is `r-coda >=0.13`. A dependency of `Depends` or `Imports` goes into `host` and `run`. A dependency that only `LinkingTo` names goes into `host` alone, as `ARCHITECTURE.md` settles.

### 6. The recipe

The recipe has no Jinja beyond `${{ compiler('...') }}` and `${{ PREFIX }}`, which rattler-build defines. `r-base ==4.6.2` is a constant of the library, as the issue gives it. `rattler-build 0.81.0` refused `test: commands:`, `about.home`, and `$R` in a test, thus the test is `tests: - script:` with `R -e`, and the home page is `about.homepage`. The environment of an override is a list of `export` lines at the start of `build.script`, in one place with the commands that need it. The value of each variable is quoted, because a space in a value ends an `export` assignment (the real build of `r-v8` found that).

`serde-saphyr` writes the YAML: block style, a sequence item at the indent of its key, a long line as a folded scalar, a multi-line text as a block scalar, and each version-like string in quotes. `serde_yaml` was the first choice; it is deprecated (RUSTSEC-2025-0059) and links `unsafe-libyaml`, and the hand-written emitter on top of it duplicated the job of a serializer. The tests parse each recipe back and compare it with the serialized tree, so the style details stay out of the tests.

```yaml
package:
  name: r-v8
  version: 8.3.0
source:
  - url: [https://cran.r-project.org/src/contrib/V8_8.3.0.tar.gz, https://cran.r-project.org/src/contrib/Archive/V8/V8_8.3.0.tar.gz]
    sha256: ...
  - if: linux and x86_64
    then:
      - url: https://github.com/jeroen/build-v8-static/releases/download/12.4.254.21/v8-debian-11-amd64.tar.gz
        sha256: 6b3c...
        target_directory: .deps
  - if: linux and aarch64
    then:
      - url: .../v8-debian-11-arm64.tar.gz
        sha256: d282...
        target_directory: .deps
build:
  number: 0
  script:
    - export V8_PKG_CFLAGS="-I$PWD/.deps/include"
    - export V8_PKG_LIBS="-L$PWD/.deps/lib -lv8_monolith"
    - R CMD INSTALL --build .
  dynamic_linking:
    rpaths: [lib/R/lib/, lib/]
requirements:
  build: [${{ compiler('c') }}, ${{ compiler('cxx') }}, ${{ compiler('fortran') }}, make]
  host: [r-base ==4.6.2, r-rcpp >=0.12.12, r-jsonlite >=1.0, r-curl >=1.0]
  run: [r-base ==4.6.2, r-rcpp >=0.12.12, r-jsonlite >=1.0, r-curl >=1.0]
tests:
  - script: [R -e "library('V8')"]
about:
  homepage: ...
  license: MIT
  license_file: [${{ PREFIX }}/lib/R/share/licenses/MIT, LICENSE]
  summary: ...
  description: |-
    ...
```

The license mapping follows conda-forge: the common R license strings map to SPDX, `+ file X` adds `X` to `license_file`, and a standard license adds the copy that `r-base` ships in `lib/R/share/licenses/`. An unknown license string is written as is. A field that names a file alone (`License: file LICENSE`, as `stringi` writes) gives `LicenseRef-<Package>` and the file: `inflexa-pkg sbom` treats an empty license as a placeholder, and the terms are in the file.

### 7. The overrides

An override is a table entry with a reason, applied by R package name. The rule files of `rstudio/r-system-requirements` are vendored whole (140 files, MIT, named in `NOTICE`, with the license file next to them). The counterpart of each rule in `conda-forge` is a table of the crate, taken from the R feedstocks that need the rule: a library goes into `host` alone (`libgl-devel` for `opengl`, as `r-rgl` lists it), a build tool into `build`, a library with no strong export into `host` and `run`, and a program that the package calls at run time into `run` (`pandoc`, as `r-rmarkdown` lists it). A rule with no table entry adds nothing and is reported. The `SystemRequirements` of the real catalog closure match three such rules: `perl` (`GetoptLong`), `latex` (`rgl`), and `cuda` (`GSVA`). The report names them.
- `V8`: the two static archive sources and `V8_PKG_CFLAGS`/`V8_PKG_LIBS`. `DOWNLOAD_STATIC_LIBV8` is not set, because `configure` sources an unpinned script when it is set (Context 5). The result meets the comment of 2026-12-12: a static V8, a pinned sha256, and no `libv8` or `icu` requirement.
- `arrow`: `ARROW_HOME=$PREFIX`, `LIBARROW_BUILD=false`, and `libarrow` in `host` (the trap of `ARCHITECTURE.md`).
- `systemfonts`: `PKG_CXXFLAGS=-I${PREFIX}/include/freetype2`, the include path of the conda-forge `freetype`.

### 8. The channel

`--channel` is optional, with an `https`, `http`, or `file` URL that has no user name and no password. The generator reads `noarch`, `linux-64`, and `linux-aarch64` `repodata.json` through the `Fetch` trait and parses them with `rattler_conda_types::RepoData`, for the names of the closure. A `file://` channel serves a local build of the channel. A package exists when its version is in `noarch`, or in each of `linux-64` and `linux-aarch64`. Such a package is skipped. The versions compare as `rattler_conda_types::Version` values, so `5.6` in the channel equals `5_6` of the R version `5-6`. HTTP 404 of a subdir is an empty subdir, as `inflexa-pkg solve` does. Another error fails with exit code `4`. The usage errors of `--channel` do not echo the URL, so that a credential stays out of the log. A network error names the channel by its origin (`channel_label`: the scheme, the host, and the port, or `file channel`), because a path or a query can hold a token.

### 9. Ad hoc roots next to the catalog

`--sources` has no default. A run without `--sources` uses the ad hoc roots only, so that a run in a checkout of the catalog does not pick up `r-sources.toml` by surprise. `validate_request` validates each argument one time (`--sources` through the catalog, `--github` through `parse_github_ref`, `--cran` and `--bioc` through `is_valid_r_name`, `--channel` through `parse_channel`), compares the names of the index roots with each other and with the catalog lists, and then makes `--out`, so a refused request makes no directory. It takes no `Fetch`, and `generate` takes only the `ValidatedRequest` that it makes, whose fields are private: an argument cannot reach an effect without its check. The upstream data is validated where it enters: `PACKAGES` and `DESCRIPTION` in `dcf`, the answers of the API in `github_commit` and `github_default_branch`, and the HTML listing in `newest_archive`. No path of a source tree enters a URL or the generator: `has_src` builds its URL from the validated `subdir` and the constant `src`. `--github` takes `owner/repo`, `owner/repo@ref`, and `owner/repo/subdir@ref`: the segments after the repository are a `subdir`, validated with the rule of the catalog. A ref that is not a commit SHA resolves through `GET /repos/{o}/{r}/commits/{ref}`; without a ref, `GET /repos/{o}/{r}` gives the default branch. Only such a resolution goes into the `resolved` lines of the report. The report goes to stdout; an error goes to stderr with its exit code.

### 10. Exit codes

`0` success, `1` I/O error, `2` usage, validation, source, or resolution error, `4` network error. The same codes as `inflexa-pkg`.

## Responsibility map

This map is the contract of the reviews. Each row is one rule that the change must keep, the line that enforces it, its test, and the ids of its findings. Lines are those of the head of round 5 (C239 - B). `src/` is `crates/inflexa-r-recipes/src/`; `catalog` is `crates/inflexa-catalog/src/r_sources.rs`. Tests without a file are in `tests/generate.rs`; unit tests name their module.

The order of the effects. `validate_request` (`src/generate.rs:180`) takes no `Fetch` and has one effect, the `--out` directory, after each check; `generate` (`src/generate.rs:252`) takes only the `ValidatedRequest` that it makes, whose fields are private:

1. `--sources` through the catalog (`src/generate.rs:183`).
2. `--github` through `parse_github_ref` (192).
3. No root (205), the names of `--cran` and `--bioc` (215), `--channel` (223).
4. The duplicate rule of the index roots, among themselves and against the catalog lists (235).
5. **File:** the `--out` directory (238).
6. **Network:** the four indexes, `fetch_indexes` (291).
7. **Network:** each explicit source, `load_explicit` (688): the `DESCRIPTION` (755), the parse and the name checks (773), then `has_src` (777).
8. **Network:** the CRAN `Archive/` roots, `archive_root` (795).
9. **Network:** the closure and the `Remotes:` entries (`resolve_remotes`, 898: the `DESCRIPTION` 940, the name checks 957, then `has_src` 964), the channel (315).
10. **Network and files:** the archives, 4 at one time (329), the first failure stops the others (`try_collect`, 330), each scan and its removal (`scan_and_remove`, 485).
11. **Files:** each recipe (339, `write_recipe` 1012).

### The arguments of the command and its outputs

| Input or output | Parsed at | Validated by | Before | Test | Findings |
| --- | --- | --- | --- | --- | --- |
| `--sources <path>` | `src/cli.rs:29` | the catalog: `validate_r_sources_file` (`src/generate.rs:183`): names, repositories (`catalog:194`), tags, commits (`catalog:251`), subdirs (`catalog:162`), git URLs (`catalog:265`), duplicates | effect 5 | `tests/cli.rs` `sources_that_fail_check_r_sources_exit_with_code_2`; `a_name_that_two_sources_give_is_refused` | — |
| `--github owner/repo[/subdir][@ref]` | `src/cli.rs:29` | `parse_github_ref` (`src/fetch.rs:415`): repository by `catalog:194`, `subdir` by `catalog:162`, ref by `is_github_ref` (`src/dcf.rs:204`). The name of its `DESCRIPTION` passes `refuse_duplicate` (`src/generate.rs:773`) in effect 7, before `has_src`, because the name comes from the `DESCRIPTION` | effect 5 (the parts); effect 7 (the name) | `a_malformed_github_root_is_a_usage_error`, `a_root_and_another_source_of_one_name_are_refused` | F4, F13, S4, S12, F24, R4-15 |
| `--cran <name>`, `--bioc <name>` | `src/cli.rs:29` | the name: `is_valid_r_name` (`src/generate.rs:215`). The duplicate rule among themselves and against the catalog lists: `refuse_duplicate` (`src/generate.rs:235`) | effect 5 | `a_root_that_is_not_an_r_package_name_is_a_usage_error`; `a_root_and_another_source_of_one_name_are_refused` (asserts no request and no `--out`) | R3-4, R4-4 |
| `--channel <url>` | `src/cli.rs:29` | `parse_channel` (`src/generate.rs:993`): a URL, scheme `https`, `http`, or `file`, no user name and no password; `channel_label` (986) names it by its origin in each later error | effect 5 | `a_channel_with_a_credential_is_a_usage_error` (asserts no request); `a_channel_network_error_fails_the_run` (no path, no query); `tests/cli.rs` `usage_errors_exit_with_code_2` | F20, S7, F22, S29 |
| `--out <dir>` | `src/cli.rs:29` | `create_dir_all` (`src/generate.rs:238`), after each check; an I/O error is exit `1` | effect 6 | `an_out_directory_under_a_file_is_an_io_error_before_the_network` (asserts no request); `a_root_and_another_source_of_one_name_are_refused` (no `--out`) | R3-4, R4-4 |
| no root | — | `src/generate.rs:205` | effect 5 | `no_roots_is_a_usage_error` | F20 |
| `GITHUB_TOKEN` (the environment) | `HttpFetch::new` (`src/fetch.rs:255`) | no rule on the value; the destination: `is_github_api` (`src/fetch.rs:238`), `https` and `api.github.com`, at line 276. The scope: a fine-grained token with read-only access to public repositories, stated in `README.md` | — | `fetch` `the_token_goes_to_the_github_api_over_https_only` | S14, S20 |
| exit code (output) | — | `RecipeError::exit_code` (`src/error.rs:62`): usage, parse, source, duplicate, unresolved give `2`; network and git give `4`; I/O gives `1`. A read over its limit is a source error on each path (`map_fetch_error`, `src/fetch.rs:217`; `scan_and_remove`, `src/generate.rs:485`); too many `Remotes:` entries is a source error (906) | — | `tests/cli.rs`; `a_resolved_commit_that_is_not_a_sha_is_refused` (`4`); `a_git_description_over_the_limit_fails_the_run` (`2`); `an_archive_description_over_the_limit_fails_the_run` (`2`); `too_many_remotes_fail_the_run` (`2`) | F3, F29, R3-9, R4-10, R4-11 |
| the error text (output) | — | `Sanitized` (`src/error.rs:106`) writes each character that is not a letter, a digit, ASCII punctuation, or a space as its `escape_default` (112): a line break, a tab, U+202E, `€`. `Usage` (19) and `Sources` (33) print the text of the operator as written, because clap and a TOML error write some lines | — | `error` `sanitized_escapes_bidi_format_characters`, `sanitized_escapes_line_breaks`, `operator_text_keeps_its_lines` | S21, S27, R4-9 |
| `recipe.yaml` (output) | — | each recipe is built before any is written (`src/generate.rs:339`); free text: the Jinja delimiters at parse (`src/dcf.rs:241`); the license file name is plain (`src/builder.rs:190`); `about.license` is never empty (`src/builder.rs:282`); the fixed build set (`src/builder.rs:20`, used at 328) | effect 11 | `a_malformed_description_in_an_archive_writes_no_recipe`, `a_description_that_holds_a_template_delimiter_is_refused`, `a_license_file_that_is_not_a_plain_file_name_is_refused`, `builder` `license_mapping`, `a_compiled_package_gets_compilers_rpaths_and_linkingto_in_host_only` | F1, F2, F21, S1, S3 |

### The upstream data

| Data | Enters at | Rule | Test | Findings |
| --- | --- | --- | --- | --- |
| `PACKAGES` | `parse_index` (`src/dcf.rs:183`) | `MAX_INDEX_BYTES` compressed and expanded (`src/fetch.rs:20`, `gunzip_bounded` 174); name, version, relations; an `MD5sum` is 32 hex digits (`md5sum`, `src/dcf.rs:105`); the record without `Path` wins (`insert_index`, `src/generate.rs:606`) | `dcf` `refuses_a_record_without_version`, `refuses_an_md5sum_that_is_not_32_hex_digits`, `generate` `the_record_without_path_wins_over_the_record_with_path`, `a_malformed_record_fails_and_names_the_file_and_the_record` | F11, S27 |
| `DESCRIPTION` fields | `Description::parse` (`src/dcf.rs:275`) | name, version, relations; `{{`, `{%`, `{#` in each field (`src/dcf.rs:241`); `Remotes:` repository by `catalog:194` and ref by `src/dcf.rs:204`; not UTF-8 is a parse error with the file name (`text_to_string`, `src/generate.rs:547`) | `dcf` `a_field_that_holds_a_jinja_delimiter_is_refused`, `a_remote_ref_obeyes_the_rule_of_a_github_ref`; `a_description_that_is_not_utf8_fails_with_the_file_name` | F18 (rejected), S1, S15, F30, S4 |
| the `sha` of the API | `github_commit` (`src/generate.rs:633`) | `is_commit_sha` (646) | `a_resolved_commit_that_is_not_a_sha_is_refused` | S4 |
| the `default_branch` of the API | `github_default_branch` (`src/generate.rs:654`) | `is_github_ref` (663) | `a_default_branch_that_is_not_a_reference_fails_the_run` (asserts the exact request list) | F26, S11, R3-2 |
| whether a GitHub or git source has `src` | `HttpFetch::has_src` (`src/fetch.rs:374`), `git_source_has_src` (557) | one `contents` call of `<subdir>/src` (384): HTTP 200 is true, 404 is false; `git ls-tree --name-only FETCH_HEAD -- <subdir>/src` (565), bounded by `MAX_API_BYTES`; no path of the tree enters a URL or the generator | `a_github_source_with_src_gets_the_fixed_build_set`, `a_git_source_reads_the_description_at_the_commit`, `tests/generate_live.rs` `a_github_root_comes_from_the_contents_api` | R3-7, R3-8, S19, S26, R4-1, R4-14 |
| a `Remotes:` repository that the closure does not need | `resolve_remotes` (`src/generate.rs:898`) | `Fetch::description` (940) before the name checks (957) and `has_src` (964); a `DESCRIPTION` that does not read or parse gives no entry | `an_unneeded_remotes_repository_is_not_read_past_its_description` | R3-6, R4-5 |
| the CRAN `Archive/` listing | `newest_archive` (`src/generate.rs:846`) | an `href` whose version `r_description::Version` parses; `MAX_DOCUMENT_BYTES` | `a_cran_root_absent_from_the_index_comes_from_the_archive` | — |
| the `repodata.json` of the channel | `channel_versions` (`src/fetch.rs:697`) | `MAX_REPODATA_BYTES` (36); `rattler_conda_types::RepoData`; names and versions for membership only, compared as `Version` values (`ChannelVersions` 737, `has` 743; the recipe version at `src/generate.rs:365`) | `the_channel_skips_the_packages_it_has`, `a_package_in_each_architecture_of_the_channel_is_skipped`, `the_channel_skip_compares_versions_as_values` | N2 |
| the count of `Remotes:` entries | `resolve_remotes` (`src/generate.rs:898`) | at most `MAX_REMOTES` (894), a source error, exit `2`, with the count (906); the comment holds the measurement: 14 entries in the catalog, 5 at most in one package | `too_many_remotes_fail_the_run`, `remotes_at_the_cap_are_tried` | S13, R3-3, R3-5, R4-3, R4-11 |
| an archive, its size | `scan_tarball` (`src/fetch.rs:604`) | `MAX_TARBALL_BYTES` (23); `MAX_EXPANDED_TARBALL_BYTES` 1 GiB (26) through `expanded` (626); `MAX_DOCUMENT_BYTES` (30) for the `DESCRIPTION`; a PAX, long-name, or long-link record over it (a record at it passes), and each sparse entry: `refuse_records` (638) | `fetch` `the_scan_stops_at_the_expanded_limit`, `an_archive_description_over_the_limit_fails_the_run`, `an_archive_description_at_the_limit_gives_a_recipe`, `a_pax_record_over_the_document_limit_fails_the_run`, `a_long_name_at_the_document_limit_passes`, `a_sparse_entry_in_an_archive_is_refused` | F8, S8, F25, S16, R3-5, R4-13, S24 (rejected), R4-2 (rejected) |
| an archive, its paths | `scan_entries` (`src/fetch.rs:678`) | `package_path` (664): the components after the package directory, no `..`; `DESCRIPTION` from a regular file only (686); `has_src` for `src` or `src/...` of any type (688); the loop keeps no path; each gzip member (`MultiGzDecoder`, 626) | `a_dot_in_an_archive_path_does_not_hide_src`, `a_second_gzip_member_of_an_archive_is_read`, `a_symbolic_link_src_makes_a_compiled_package`, `a_global_record_named_description_does_not_replace_it` | S17, S23, N1, S25 |
| an archive on disk | `scan_and_remove` (`src/generate.rs:485`) | removed after its scan (487) | `each_archive_goes_after_its_scan` (at most 4 archives on disk with 6 packages) | S22, R4-12 |
| the output of a git command | `git` (`src/fetch.rs:476`) | each pipe through `read_pipe` (155): `MAX_DOCUMENT_BYTES` for a file, `MAX_API_BYTES` for the listing; `GIT_LOW_SPEED` (467), `GIT_TIMEOUT` 60 s (463) around each command, and `kill_on_drop` (496) | `a_git_description_over_the_limit_fails_the_run`; the speed limit and the timeout have no offline test: no local peer can be slow | S5, S18, S28 (rejected) |
| the URL of a `[[git]]` entry | the catalog | `https` and an allowlisted host (`catalog:265`); the commit (`git_fetch`, `src/fetch.rs:519`) | the catalog tests | S10 (rejected) |

### The rules of the change

| Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- |
| Each argument passes its check before any effect, in one function that reads no network; `--out` is the last step | `validate_request` (`src/generate.rs:180`), `create_dir_all` (238) after the duplicate rule (235); `generate` takes `ValidatedRequest` (252), whose fields are private | `a_channel_with_a_credential_is_a_usage_error`, `a_root_and_another_source_of_one_name_are_refused`, `an_out_directory_under_a_file_is_an_io_error_before_the_network`, each asserting no request | F20, R3-4, R4-4 |
| One rule refuses a second source of one name, before each source gives a package | `refuse_duplicate` (`src/generate.rs:149`), over the set of `validate_request` (235) and `Run.seen` (141); called at 773 (`[[github]]`, `--github`) and 957 (`Remotes:`); the archive root through its `--cran` label | `a_root_and_another_source_of_one_name_are_refused`, `a_name_that_two_sources_give_is_refused`, `two_remotes_that_give_one_name_are_refused`, `a_remotes_entry_and_a_root_of_one_name_are_refused` | F4, S2, R3-4 |
| One order reads and admits an explicit source: the `DESCRIPTION`, the parse, the name checks, then `has_src` | `load_explicit` (`src/generate.rs:755`, 773, 777), `resolve_remotes` (940, 957, 964) | `a_root_and_another_source_of_one_name_are_refused` (`origins()` is empty in the git-against-GitHub case), `an_unneeded_remotes_repository_is_not_read_past_its_description` | R4-5, R3-6 |
| A dependency resolves in an explicit source, then CRAN, then Bioconductor; a root of an index resolves in that index alone | `lookup_dependency` (`src/resolve.rs:235`), `lookup_root` (225) | `resolve` `an_explicit_source_wins_over_an_index_for_a_dependency`, `an_index_root_does_not_fall_back_to_an_explicit_source`; `an_explicit_source_wins_over_an_index_through_generate` | F23, F28 |
| The generator does not predict the build: a compiled package (`NeedsCompilation: yes`, a `LinkingTo`, or `has_src`) gets the fixed set `compiler('c')`, `compiler('cxx')`, `compiler('fortran')`, `make`, and no `libblas` or `liblapack` | `COMPILED_BUILD` (`src/builder.rs:20`), the test of compiled code (309), used at 328 | `builder` `a_compiled_package_gets_compilers_rpaths_and_linkingto_in_host_only`; `a_github_source_with_src_gets_the_fixed_build_set`, `a_package_that_links_blas_gets_no_blas_requirement`, `a_git_source_reads_the_description_at_the_commit`, `the_seedmatchr_case_builds_v8_from_the_static_archive` | F5, S19, S23, R4-1, S25, S26, R4-14 (gone with the prediction) |
| A URL is built from validated parts, in one way | `url()` (`src/fetch.rs:180`), used by `generate.rs` and `fetch.rs` | — | F13, F27, R3-8 |
| The archive agrees with the index on name, version, and `MD5sum` | `verify_archive` (`src/generate.rs:501`) | `an_archive_that_disagrees_with_the_index_is_refused` | F11 |
| Each read that grows with untrusted input has a limit that fails on the byte after it | `Budget::spend` (`src/fetch.rs:82`), the one owner: `Bounded` (103, 117), `each_chunk` (264), `read_pipe` (155); `MAX_REMOTES` (`src/generate.rs:894`) | at each limit: `an_archive_description_at_the_limit_gives_a_recipe`, `a_long_name_at_the_document_limit_passes`, `remotes_at_the_cap_are_tried`; past it: the tests of the upstream data above | F8, F25, S5, S13, S16, S17, S19, R3-5, R4-13 |
| A limit comes with a measurement | the doc comment of each `MAX_*` constant (`src/fetch.rs:18`-`36`, `GIT_TIMEOUT` 460, `src/generate.rs:894`) and the Limit table below | — | R3-3, R4-3 |
| The first failure stops the run; the recipes are built before any is written | `try_collect` (`src/generate.rs:330`); the writes (339) | `the_first_failure_stops_the_downloads`, `a_malformed_description_in_an_archive_writes_no_recipe` | F2, R4-7 |
| `SystemRequirements` maps one time, through the vendored rules | `map_system_requirements` (`src/sysreqs.rs:152`), called in `generate_package` (`src/generate.rs:358`) | `an_unmapped_rule_is_reported_and_a_noarch_recipe_has_no_compiler` | F31 |
| An override keys on the lowercase name | `override_for` (`src/sysreqs.rs:255`) | `sysreqs` `the_v8_override_pins_the_static_archive_per_platform` | F14 |
| A `Remotes:` repository is tried one time; one that does not exist gives no package; one that gives no missing name is not read past its `DESCRIPTION` | `Run.tried_remotes` (`src/generate.rs:144`), `resolve_remotes` (898) | `a_remote_is_read_one_time`, `a_remotes_repository_that_does_not_exist_is_skipped`, `a_remote_that_fails_with_a_network_error_fails_the_run`, `an_unneeded_remotes_repository_is_not_read_past_its_description` | F3, F9, S9, F28, R3-6 |
| Each comment passes the admission test, and each doc names the rule as the code spells it | the doc comments of `src/fetch.rs` and `src/error.rs`; the module doc of `tests/generate_live.rs` names CRAN and GitHub | — | F16, R3-7, R3-11, R4-9 |
| A test asserts what the defect produces: a request list is compared whole, and a message states a cause that the code shows | `a_default_branch_that_is_not_a_reference_fails_the_run` (`assert_eq!` of the request list); the message of the git-against-GitHub case | — | F32, R3-1, R3-2 |
| The production GitHub reader runs by hand before a release | `tests/generate_live.rs` (`#[ignore]`) | `a_github_root_comes_from_the_contents_api` (the `DESCRIPTION` and the `contents` call of `src`) | F28 |
| No dependency without a reason; no `openssl-sys`; `rustls` only; no `unsafe` | `proposal.md` (Impact); `Cargo.toml`; `unsafe_code = "forbid"` of the workspace | `cargo tree --target all -i openssl-sys` is empty | F15 |
| `r-v8` builds from the pinned static archive, with no `libv8` and no `icu` | `v8_override` (`src/sysreqs.rs:198`) | `the_seedmatchr_case_builds_v8_from_the_static_archive`; the render of each target | F17 |
| The threat model of `ARCHITECTURE.md` bounds the change: no network-policy layer; `ARCHITECTURE.md:93` goes to Linus. The scan of an archive bounds the memory and the disk of the generator and is no defense against a hostile archive, because the build runs its `configure` | `design.md` Non-Goals; the doc of `refuse_records` (`src/fetch.rs:630`) | — | F19, S6 (rejected), S24 (rejected), R4-2 (rejected) |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| The operator, or CI (#7) | runs `inflexa-r-recipes generate` with the arguments and `r-sources.toml` | the operator | each argument and each entry is validated one time, in `validate_request`, before the network |
| The generator | reads `PACKAGES.gz` and the archives of CRAN and Bioconductor | CRAN, Bioconductor | bounded; names, versions, `MD5sum`, and relations validated; `MD5sum` against the archive; sha256 into the recipe. Trusted for the bytes that the build host compiles, which `rattler-build` sandboxes. Not trusted for free text, file names, counts, records, or paths |
| The generator | reads the GitHub API, with `GITHUB_TOKEN` | GitHub and the owner of each repository | `sha` and `default_branch` validated; of a tree only the status of the `contents` call of `src`; the token goes to `https://api.github.com` only; the README asks for a fine-grained token with read-only access to public repositories |
| The generator | runs `git fetch --depth 1 <url> <sha>` into a temporary directory, one fetch for the `DESCRIPTION` and one for `has_src` | Bioconductor (`git.bioconductor.org`) | the URL and the commit validated by the catalog; each output bounded; a slow transfer stops after 60 s; each command stops after 60 s, which kills `git` |
| The generator | reads the `repodata.json` of the channel | the operator | parsed; names and versions for membership only; an error names the origin of the channel only |
| The generator | writes `--out/r-<name>/recipe.yaml` and the temporary archives | the operator | `--out` made after each check and before the network; each recipe after all are built; each archive removed after its scan |
| The build host (#7) | builds each recipe with `rattler-build` | the operator | the recipe holds no upstream free text that a template evaluates, and no license file name that leaves the package directory |

### Copies

| State | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| `ValidatedRequest.seen` (`src/generate.rs:175`) | lowercase name, source label | `validate_request` (235) | none: one run; `generate` copies it into `Run.seen` | none |
| `Run.seen` (`src/generate.rs:141`) | lowercase name, source label | `refuse_duplicate` (149) | none: it lives one run | none |
| `Run.explicit` | lowercase name, `ExplicitPackage` (with `has_src`) | `load_explicit`, `archive_root`, `resolve_remotes`, each after `refuse_duplicate` | one run | none |
| `Run.archive_facts` (`src/generate.rs:139`) | name, sha256 and `has_src` | `archive_root` | one run | none |
| `Run.tried_remotes` | repository | `resolve_remotes` | one run; bounded by `MAX_REMOTES` | none |
| the index maps `cran` and `bioc` | lowercase name, `IndexSlot` | `insert_index` (606) | one run | the indexes are read one time per run |
| the temporary archives | `<name>.tar.gz`, `archive-<file>` | `package_facts` (417), `archive_root` | `scan_and_remove` (485) after the scan; a download that fails leaves its file to the end of the run | none |
| `RULES` (`src/sysreqs.rs`) | rule name | `OnceLock`, one time | never | never |

### Concurrency

| Operations at one time | Result | Test |
| --- | --- | --- |
| the download, the scan, and the removal of package A, and of package B (4 at one time, `src/generate.rs:329`) | each archive is its own file; `Run` is read in that phase; the report is sorted, thus the same for each order. The scan and the `fsync` of one archive are synchronous, so they block the other transfers of the runtime thread, for about 10 s on the largest archive (698 MiB); the user accepted that (C239 Q3) | `each_archive_goes_after_its_scan`; `the_seedmatchr_case_builds_v8_from_the_static_archive` |
| an outcome that fails, and the others | `try_collect` (330) returns the first error and drops the futures in flight, so no other archive starts; no recipe is written | `the_first_failure_stops_the_downloads`, `a_malformed_description_in_an_archive_writes_no_recipe` |
| the writes | sequential, after each outcome | the same test counts the directory |
| two git child processes | never: `load_explicit` and `resolve_remotes` await each call | — |
| a git child that hangs, and the run | `git` stops a transfer under 1000 bytes a second for 60 s (`src/fetch.rs:467`), and each command after `GIT_TIMEOUT` 60 s (463, 477); the timeout drops the child, which `kill_on_drop` (496) kills | none: no offline peer can be slow |

### Decisions of the user (C233, 2026-12-14)

1. `--out`: `validate_request` makes the directory before the network. An I/O error is exit `1`, before any read. Round 5 moved it after the duplicate rule of the index roots (R4-4), so a refused request makes no directory.
2. The token stays. `README.md` and #7 state a fine-grained token with the public repositories (read-only) scope.
3. `MAX_EXPANDED_TARBALL_BYTES` is 1 GiB, with a cap on a PAX or long-name record. Measured after the decision on the real archive of the catalog closure: `BSgenome.Hsapiens.UCSC.hg38 1.4.5` is 698 MiB compressed and expands to 787 MiB (ratio 1.13), thus the margin is 1.30 times, not the 7 times that the map said first (that number was the largest source of the SeedMatchR closure). A larger data package stops the run with exit `2` and the limit.
4. `Fetch` reads the `DESCRIPTION` before `has_src`, so a `Remotes:` repository that the closure does not need is never read past its `DESCRIPTION`.
5. One error kind for a document of a source that is not UTF-8: `RecipeError::Parse` with the file.
6. Both notes of the security review are in this change: the scan reads each gzip member, and the channel skip compares versions as values.

### Decisions of the user (C239, 2026-12-14)

1. Path B of the round-4 step back: stop the prediction of the build. A compiled package gets the fixed set, a noarch package none. The scan of the languages and of `Makevars` is deleted.
2. Option 2 of Linus, after the render check: the three compilers and `make`, and no `libblas` or `liblapack` in host, because `r-base` brings both (Decision 3).
3. Q3: the synchronous scan blocks the other transfers for about 10 s; accepted. The concurrency row says so (R4-8).
4. Q4: 60 s in all for each `git` command (`GIT_TIMEOUT`).
5. The note of Linus: the build runs the `configure` of the archive, so a scan that is harder than the build protects nothing; findings that harden the scan against a hostile archive are rejected with that reason (S24, R4-2).
6. One `git` fetch for each read of a `[[git]]` source stays: two fetches cost about 3 s and 1.4 to 2.8 MiB for each `[[git]]` source, bounded by the 60 s timeout (S28, R4-6 rejected).

### The contract of path B

- `validate_request(&GenerateRequest) -> Result<ValidatedRequest>` (`src/generate.rs:180`) holds each check of an argument and then makes `--out`. It takes no `Fetch`: a check cannot read the network. `ValidatedRequest` holds the sources of the catalog, the parsed `--github` locations, the index roots, the channel with the text that names it, the output directory, and `seen`. Its fields are private, and `generate` takes it only. The comparison of a `--github` name with `seen` stays after the `DESCRIPTION` is read, because the name comes from that file.
- Each limit is one `MAX_*` constant with its measurement. `Budget::spend` (`src/fetch.rs:82`) is the one function that decides each byte limit. The workspace forbids `unsafe`, so the design does not implement `AsyncRead` by hand: `Bounded` is the synchronous reader (a file, a gzip stream, an archive, an entry), and the HTTP body (`each_chunk`) and each pipe of `git` (`read_pipe`) spend through a `Budget` in a loop over chunks. `MAX_REMOTES` bounds a count.
- The scan of an archive (`scan_tarball`): a first pass over the raw entries refuses a PAX record, a GNU long name, or a GNU long link over `MAX_DOCUMENT_BYTES`, and each sparse entry, because `tar` 0.4.46 reads those into memory; a PAX global record is not read by `tar` and stays out of the rule. The scan reads each gzip member, compares the components of each path after the first, reads `DESCRIPTION` from a regular file only, and sets `has_src` for an entry `src` or `src/...` of any type.
- `Fetch` has `description(origin)` and `has_src(origin)`. `load_explicit` and `resolve_remotes` read the `DESCRIPTION`, parse it, do the name checks, and then ask `has_src`.
- `git` runs with `-c http.lowSpeedLimit=1000 -c http.lowSpeedTime=60`, inside `GIT_TIMEOUT` (60 s), and with `kill_on_drop`.

| Limit | Bytes | Measurement (2026-12-14) |
| --- | --- | --- |
| `INDEX` | 64 MiB | CRAN `PACKAGES` is 1.9 MiB compressed and 7.2 MiB expanded |
| `TARBALL` | 1 GiB | `BSgenome.Hsapiens.UCSC.hg38 1.4.5` is 698 MiB |
| `EXPANDED` | 1 GiB | the same archive expands to 787 MiB |
| `DOCUMENT` | 4 MiB | the largest recorded `DESCRIPTION` is 2.9 KiB (`azimuth`) |
| `API` | 32 MiB | the largest tree of the catalog is 113 KiB (`numbat`), an upper bound of a listing of its `src` |
| `REPODATA` | 256 MiB | the channel of #7 holds R packages only; `conda-forge/linux-64` is 460 MiB and is refused |
| `MAX_REMOTES` | 1000 entries | 14 entries in the 17 `[[github]]` sources of the catalog, 5 at most in one package |
| `GIT_TIMEOUT` | 60 s | the shallow fetch of `cosmosR` (2860 KiB), the largest `[[git]]` source, takes 3 s |


## Risks / Trade-offs

- **RPMM.** The catalog closure needs `RPMM`, which CRAN archived. The generator fails on it with the packages that need it. The run on the real catalog must end with that error. A pinned `[[github]]` source for `RPMM` in `r-sources.toml` is a catalog decision and goes to Linus.
- **The Archive fallback.** A `--cran` root absent from the index reads the HTML listing of its `Archive` directory and takes the newest `name_<version>.tar.gz`. The listing is a simple `href` format. An archived package is a root only: its dependencies come from the current indexes.
- **Tarball downloads.** The catalog closure downloads about 662 tarballs. Each download is bounded in size and concurrency. CI (#7) can cache by URL and sha256.
