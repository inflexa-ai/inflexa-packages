## MODIFIED Requirements

### Requirement: The generator skips the packages that the channel already has
When a channel is configured, the generator SHALL query its `noarch`, `linux-64`, and `linux-aarch64` repodata and skip a package whose name and version the channel has in `noarch`, or in each of `linux-64` and `linux-aarch64`. The generator SHALL compare the versions as conda versions, not as text. With `--corrections <corrections.toml>`, the recipe of a package SHALL have the build number of its row, or 0 without a row for this version. Then the generator SHALL skip the package only when each of these places has this build number, and SHALL fail and name the package and the two numbers when a subdir has a higher one. Without `--corrections`, a recipe SHALL have the build number 0, and each build number of the channel SHALL be sufficient for a skip. HTTP 404 of a subdir is an empty subdir. An error of the channel SHALL name the channel by its origin, or as `file channel`, and SHALL not show its path or its query.

#### Scenario: The channel versions compare as values
- **WHEN** the channel has `r-alpha 5.6` in `noarch` and the closure needs `alpha 5-6`
- **THEN** no `r-alpha` recipe is written, and the report names the skipped package

#### Scenario: A package that the channel has is skipped
- **WHEN** the channel has `r-jsonlite 1.8.8` in `noarch` and the closure needs `jsonlite 1.8.8`
- **THEN** no `r-jsonlite` recipe is written, and the report names the skipped package

#### Scenario: A package with another version is written
- **WHEN** the channel has `r-jsonlite 1.8.8` and the closure needs `jsonlite 2.0.0`
- **THEN** the recipe of `r-jsonlite 2.0.0` is written

#### Scenario: A package built for one architecture only is written
- **WHEN** the channel has `r-rcpp 1.1.2` for `linux-64` and not for `linux-aarch64`, and the closure needs `Rcpp 1.1.2`
- **THEN** the recipe of `r-rcpp 1.1.2` is written

#### Scenario: A channel subdir that answers 404 is empty
- **WHEN** the channel answers HTTP 404 for a subdir
- **THEN** the generator treats that subdir as empty and continues

#### Scenario: Another network error fails the run
- **WHEN** the channel `https://host/t/<token>/ch?key=<secret>` answers HTTP 500 or the connection fails
- **THEN** the generator fails with exit code `4` and names the channel as `https://host`, without the token and the secret

#### Scenario: A network error on a `Remotes:` repository fails the run
- **WHEN** a `Remotes:` repository answers HTTP 500 or the connection fails while the generator looks for a missing dependency
- **THEN** the generator fails with exit code `4` and names the repository, and a repository that does not exist is skipped

#### Scenario: A `Remotes:` entry with a ref that is not a reference gives no entry
- **WHEN** a `Remotes:` entry has a ref with an empty, `.`, or `..` segment
- **THEN** the generator reads no repository for that entry, and the dependency stays unresolved

#### Scenario: An unneeded `Remotes:` repository is read to its `DESCRIPTION` only
- **WHEN** the `DESCRIPTION` of a `Remotes:` repository gives no missing name, or is not UTF-8, or does not parse
- **THEN** the generator reads nothing more of that repository, and the run continues

#### Scenario: Too many `Remotes:` entries fail the run
- **WHEN** the GitHub packages of the closure name more than 1000 `Remotes:` entries
- **THEN** the generator fails with exit code `2`, names the count and the limit, and reads no repository

#### Scenario: Only the corrected package builds again
- **WHEN** the channel has each package of the lock with the build number 0, and `corrections.toml` has a row with the build number 1 for one of them
- **THEN** only this package gets a recipe, with the build number 1

#### Scenario: A row that is gone
- **WHEN** the channel has the build number 1 of a package on one platform or more, and `corrections.toml` has no row for it
- **THEN** the generator fails and names the package, its version, and the two numbers

#### Scenario: A run without the corrections
- **WHEN** the channel has the build numbers 0 and 1 of a version, and the generator runs without `--corrections`
- **THEN** no recipe is written for the package
