## MODIFIED Requirements

### Requirement: A user install keeps the locked versions
`generate` with ad hoc roots and `--lock` SHALL resolve each locked package from its row and each other package from the live indexes, SHALL write a recipe only for a package that takes no row, and SHALL not write the lock. A locked package that a new package needs in another version SHALL move as in `lock`: it gets a recipe from the index, and the report names it. A `--github` root SHALL win over the row of the same name. A run that succeeds without `--lock` SHALL succeed with it, unless an import of a `NAMESPACE` or a repair needs a package that only the lock has: when the closure does not resolve with the locked packages, the run SHALL move the locked packages that prevent it, and the report SHALL name them. A locked package that no other source has SHALL keep its version, and so SHALL one whose newest version needs a package that no source has, and each locked package that agrees only with one of these. When a package that has no other version disagrees with one of these, the run SHALL fail with exit code `2`, and SHALL name the requirement and why the locked version stays.

#### Scenario: A dependency keeps its locked version
- **WHEN** `generate --cran new --lock r-lock.json` runs, `new` needs a locked package, and CRAN has a newer version of the locked package
- **THEN** the run writes the recipe of `new` and no recipe of the locked package

#### Scenario: A new compiled package and its new dependencies get recipes
- **WHEN** the root is compiled and needs a package that has no row
- **THEN** the run writes a recipe for each of the two

#### Scenario: A requirement of a user package moves a locked package
- **WHEN** the root needs `>=2.0` of a package that is locked at `1.0`
- **THEN** the run writes the recipe of version `2.0`, and the report names the package, the two versions, and the requirement

#### Scenario: An install that works without the lock works with it
- **WHEN** only the `Remotes:` field of the root or of a locked package gives the version that the root needs, or a locked package forbids the version that the root needs, or CRAN archived a locked root, or no live version satisfies a constraint between two packages that have no row
- **THEN** the run writes the recipes as it does without `--lock`, but no recipe for a locked package that the closure accepts at its locked version

#### Scenario: A dependency that only the lock has
- **WHEN** a new package needs `gone`, which only the lock has, and the closure does not resolve with another locked package, also when a repair gives `gone`
- **THEN** `gone` keeps its version, and only the packages that prevent the closure move

#### Scenario: A dependency that only the lock has needs another version
- **WHEN** `gone`, which only the lock has, needs `dep (< 2.0)`, and a new package needs `dep (>= 2.0)`
- **THEN** the run fails with exit code `2`, names the requirement of each of the two packages, and writes no recipe

#### Scenario: A new version needs a package that no source has
- **WHEN** the newest version of a locked package needs a package that no source has, and the closure does not resolve with another locked package
- **THEN** the locked package keeps its version, and the run fails only when a package that has no other version disagrees with it

#### Scenario: A locked root does not need the CRAN archive
- **WHEN** `generate --cran old --lock r-lock.json` runs, `old` has a row, and CRAN archived `old`
- **THEN** the run takes the row and does not read the archive

#### Scenario: An ad hoc run never writes the lock
- **WHEN** an ad hoc run with `--lock` succeeds
- **THEN** the bytes of the lock are the same
