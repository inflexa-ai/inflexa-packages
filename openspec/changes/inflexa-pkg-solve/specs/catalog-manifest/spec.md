# Spec Delta

## MODIFIED Requirements

### Requirement: `r-sources.toml` declares migrated R sources with exact GitHub and git pins
`r-sources.toml` SHALL declare `bioconductor = "3.24"`, the migrated CRAN packages (including `WGCNA`, and excluding interactive R installers `remotes`, `BiocManager`, `devtools`, and `pak` because sandboxes have no egress and #6 resolves `Imports` automatically), all migrated Bioconductor packages (including `GENIE3`), every `[[github]]` entry with `repo` (`owner/repo`), a mandatory 40-character lowercase hex `commit` SHA, and an optional `tag` resolved exclusively under `refs/tags/<tag>`, and every `[[git]]` entry (`DEP` at `RELEASE_3_22` and `cosmosR` at `RELEASE_3_24`) with `name`, an `https://` `url` on an allowlisted git host (`git.bioconductor.org`) with a repository path, and a 40-character lowercase hex `commit`.

#### Scenario: Committed `r-sources.toml` validates cleanly
- **WHEN** `inflexa-catalog check-r-sources --path r-sources.toml` runs
- **THEN** validation succeeds with exit code 0 and `r-sources.toml` does not list `remotes`, `BiocManager`, `devtools`, or `pak`

#### Scenario: Unpinned, tag-only, branch-named, or malformed `[[github]]` entry is rejected
- **WHEN** a `[[github]]` entry omits `commit` (including tag-only entries), sets an unknown field such as `branch`, sets `tag` to a floating name (`HEAD`, `main`, `master`, `devel`, `dev`, `latest`, `nightly`, `stable`, `release`, `canary`, `edge`), an invalid git ref (`..`, trailing `.`, `.lock`), or a slash path, uses a short or uppercase SHA, or uses traversal, leading `-`/`.`, or `.git` in `repo` or `subdir`
- **THEN** `check-r-sources` fails with a non-zero exit code naming the error

#### Scenario: Exact commit SHA and optional `refs/tags/` tag is accepted for `[[github]]`
- **WHEN** a `[[github]]` entry sets a 40-character lowercase hex `commit` (with optional `subdir`, such as `Danko-Lab/BayesPrism` with `subdir = "BayesPrism"`) and optionally an explicit `tag` (such as `v0.7.10`)
- **THEN** `check-r-sources` accepts the entry

#### Scenario: Malformed `[[git]]` entry or duplicate R package is rejected
- **WHEN** a `[[git]]` entry uses a short/uppercase SHA, a non-HTTPS, unallowlisted host (including cluster DNS, IP, wildcard-IP, or arbitrary third-party host), port, host-only, query/fragment, or metacharacter URL, or invalid `subdir`, or when an R package name repeats across `cran`, `bioc`, and `git` (case-insensitively) or a `(repo, subdir)` repeats in `github`
- **THEN** `check-r-sources` fails with a non-zero exit code naming the invalid entry or duplicate
