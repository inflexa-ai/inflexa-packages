## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`, the `NAMESPACE` of a GitHub package and the license files of a package in a run for a user, the files that a published patch or the patch of an override names, and, in a source archive, its `NAMESPACE` and the C and C++ files below `src`, of which it reads the names in `#include` in the first 4 MiB of each file. Of the rest of the tree it asks only for the paths, and whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 8 GiB unpacked, the limit of an unpacked package. A source archive that a patch changes SHALL unpack to at most 1 GiB, because an install has this tree in memory. A source archive over 1 GiB before the unpack SHALL stop at that limit. The error SHALL name the limit that stopped the run. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` and the fetched commit of a GitHub or git source stay until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 15 seconds, which is a lost connection. A `git` command that does not end in 60 seconds SHALL end the run with exit code `4`. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The generator SHALL read a GitHub and a git source with the `git` command only, and SHALL send no request to the API of a host. A `git` command SHALL ask for no password, and SHALL use no configuration, key, or password of the user, and no `GIT_` variable. A run SHALL fetch each commit of a repository one time, without its history. Only for a short commit it SHALL fetch the commits of the branches and the tags before, without their files.

#### Scenario: The indexes and the pinned sources load
- **WHEN** `inflexa-r-recipes lock` runs with no `r-lock.json`
- **THEN** it reads the CRAN and the three Bioconductor `PACKAGES` files, reads the `DESCRIPTION` of each `[[github]]` entry and each `[[git]]` entry at `commit` with a shallow git fetch, and the `Package` field of each `[[git]]` `DESCRIPTION` equals the `name` of the entry

#### Scenario: A malformed record is refused with its position
- **WHEN** a `PACKAGES` file or a `DESCRIPTION` file has a record without `Package`, without `Version`, or with a dependency field that does not parse
- **THEN** the generator fails with exit code `2`, names the file and the record, and writes no recipe, also when the `DESCRIPTION` is in a source archive of the closure

#### Scenario: A `DESCRIPTION` that holds a template delimiter is refused
- **WHEN** a `DESCRIPTION` of a GitHub source or of a source archive holds `{{`, `{%`, or `{#` in a field other than `Title` and `Description`
- **THEN** the generator fails with exit code `2`, names the file, the record, and the field, and writes no recipe

#### Scenario: A git source over the limit fails the run
- **WHEN** the `DESCRIPTION` of a `[[git]]` source is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the entry, `DESCRIPTION`, and the limit

#### Scenario: An archive document over the limit fails the run
- **WHEN** the `DESCRIPTION` of a source archive of the closure, or a license file that the generator reads from it, is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the package, the file, and the limit, and writes no recipe

#### Scenario: A record of an archive over the limit fails the run
- **WHEN** a source archive holds a PAX record, a GNU long name, or a GNU long link larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the package and the limit, and writes no recipe

#### Scenario: A sparse entry of an archive is refused
- **WHEN** a source archive holds a GNU sparse entry
- **THEN** the generator fails with exit code `2` and names the file under the archive URL

#### Scenario: A record of an archive at the limit passes
- **WHEN** a source archive holds a GNU long name of exactly 4 MiB that names `pkg/src/...` for the next entry
- **THEN** the generator writes an architecture recipe for the package

#### Scenario: A path form does not hide `src`
- **WHEN** a source archive names a file `pkg/./src/x.c`, `./pkg/src/x.c`, or `pkg//src/x.c`, and the record has `NeedsCompilation: no`
- **THEN** the recipe has the fixed build set of a compiled package

#### Scenario: The scan reads each gzip member
- **WHEN** a source archive is two gzip members, and the second member holds `src/x.c`
- **THEN** the recipe has the fixed build set of a compiled package

#### Scenario: A global record named `DESCRIPTION` does not replace the file
- **WHEN** a source archive holds the regular file `pkg/DESCRIPTION` and then a PAX global record named `pkg/DESCRIPTION`
- **THEN** the generator reads the regular file and writes the recipe

#### Scenario: The first failure stops the downloads
- **WHEN** the download of each archive of a closure of 6 index packages fails
- **THEN** the generator fails, no more archives than the 4 downloads in flight are requested, and no recipe is written

#### Scenario: Each archive is removed when its package is done
- **WHEN** the closure has 6 index packages, with or without a published recipe
- **THEN** at most the archives of the 4 packages in flight are on disk at one time

#### Scenario: Other dependencies in the index than in the archive fail the run
- **WHEN** the `PACKAGES` record of a package has `Imports: dep`, and the `DESCRIPTION` of its archive has `Imports: dep (>= 1.0)`
- **THEN** the generator fails with exit code `2`, names the package and `Imports`, and writes no recipe

#### Scenario: An `MD5sum` that is not 32 hex digits is refused
- **WHEN** a `PACKAGES` record has an `MD5sum` that is not 32 hex digits, also with a continuation line
- **THEN** the generator fails with exit code `2` and names the file and the record

#### Scenario: Upstream text cannot start a line of the log
- **WHEN** an error message holds upstream text with a line break, a tab, a format character such as U+202E, or a symbol such as `€`
- **THEN** the message shows each of them as its escape (`\n`, `\t`, `\u{202e}`, `\u{20ac}`), and the text of the operator (a usage error, a TOML error of `--sources`) keeps its lines

#### Scenario: A template delimiter in the Title or the Description is plain text
- **WHEN** the `DESCRIPTION` of `whisker` has `Title: {{mustache}} for R, Logicless Templating`
- **THEN** the run succeeds, and the recipe has the summary `{ {mustache}} for R, Logicless Templating`

#### Scenario: A source archive that unpacks to more than 1 GiB
- **WHEN** a source archive has 318 MiB and unpacks to 1.33 GiB, as `reactome.db` does
- **THEN** the generator writes its recipe

#### Scenario: A source archive over the unpacked limit
- **WHEN** a source archive unpacks to more than 8 GiB, also with bytes after the end marker of the tar
- **THEN** the generator fails with exit code `2`, writes no recipe, and the message says that the package unpacks to more than 8 GiB

#### Scenario: A source that a patch changes is too large for the patch
- **WHEN** a source archive unpacks to more than 1 GiB, and the catalog has a patch for the package
- **THEN** a run for the catalog fails with exit code `2`, a run for a user writes the recipe without the patch and a note, and each of the two texts says that the source unpacks to more than 1 GiB

### Requirement: The generator resolves the closure and refuses a name that two sources give
The generator SHALL resolve the closure of the roots over `Depends`, `Imports`, and `LinkingTo`, skip `R` and the base packages of `r-base`, give an explicit source (`[[github]]`, `[[git]]`) precedence over an index for a dependency of the same name, resolve a root of an index in that index alone, refuse a name that two sources give before it reads more of the second source than its `DESCRIPTION`, try at most 1000 `Remotes:` entries, and fail when a dependency is in no index and no source. A `Remotes:` entry SHALL have the form `owner/repo[/subdir][@ref]`, with the rules of a `--github` root. `<package>=` with the name of an R package, `github::`, or the two in each order can be in front of it, each one time. Each other form gives no source. An entry SHALL give no source when GitHub has no such repository or no such ref, or when the repository is empty. Such an entry SHALL not hide another entry of the same repository and subfolder. A run SHALL read each entry one time, and a later round SHALL take what an earlier round read. The `DESCRIPTION` files that a run reads through `Remotes:` SHALL have at most 16 MiB together. GitHub compares the name of a repository without regard to case, and thus the generator does so too.

#### Scenario: The closure follows the three dependency fields
- **WHEN** the roots name packages whose `Depends`, `Imports`, and `LinkingTo` name more packages
- **THEN** the generator writes one recipe for each package of the closure, and no recipe for a package that only `Suggests` or `Enhances` names

#### Scenario: A name that two sources give is refused
- **WHEN** the `Package` field of a `[[github]]` `DESCRIPTION` or of a `Remotes:` source equals a name of `cran`, of `bioc`, of a `[[git]]` entry, of another `[[github]]` entry, or of an ad hoc root, without regard to case
- **THEN** the generator fails with exit code `2`, names the package and the two sources, reads nothing of the second source after its `DESCRIPTION`, and writes no recipe

#### Scenario: An explicit source wins over an index
- **WHEN** a package of the closure depends on a name that an index gives and that a `[[github]]` entry also gives
- **THEN** the dependency resolves to the `[[github]]` entry at its `commit`

#### Scenario: A dependency that no source gives fails the run
- **WHEN** a package of the closure depends on a name that is in no index and that no source gives
- **THEN** the generator fails with exit code `2` and names the dependency and the packages that need it

#### Scenario: A `Remotes:` entry with a subfolder gives a missing dependency
- **WHEN** a dependency is in no index, and the `Remotes:` field of a GitHub package has `github::owner/repo/r`, or `<package>=github::owner/repo/r@ref`
- **THEN** the generator reads `r/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and enters `r`, and the report names `owner/repo/r` and the commit

#### Scenario: Two packages of one repository
- **WHEN** two dependencies are in no index, and two `Remotes:` entries name two subfolders of one repository
- **THEN** each one gives its package, at the commit of its own ref

#### Scenario: A `Remotes:` entry of another type gives no source
- **WHEN** a `Remotes:` entry has `gitlab::`, `bioc::`, `url::`, `git::`, `#<number>`, or `@*release`, also with `=owner/repo` at its end
- **THEN** the generator reads no repository for that entry

#### Scenario: A `Remotes:` entry names a ref that is gone
- **WHEN** the repository of one entry does not have the ref, or has no commit, and another entry, also one of the same repository and subfolder, gives the absent package
- **THEN** the generator writes the recipes

#### Scenario: A later round needs a package that an earlier round read
- **WHEN** `Remotes:` names `two` and then `one`, the root needs only `one`, and `one` needs `two`
- **THEN** the generator writes a recipe for each of the two

### Requirement: The command accepts roots next to the catalog
`inflexa-r-recipes generate` SHALL accept `--sources` together with `--lock` for the catalog, or ad hoc roots with an optional `--lock`: repeatable `--cran`, `--bioc`, and `--github owner/repo[/subdir][@ref]` roots, an optional `--channel` (an `https`, `http`, or `file` URL with no user name and no password), and `--out` (the default `recipes`). A `--cran` or `--bioc` root SHALL be a valid R package name. A `--github` repository SHALL obey the rule of the catalog for a GitHub repository, and a `--github` ref SHALL have segments of letters, digits, `-`, `_`, and `.`, with no segment that is empty, `.`, or `..`. The same rule SHALL hold for the ref of a `Remotes:` entry. A `--cran` root that the CRAN index lacks and that has no locked version in the run falls back to the newest archive of `https://cran.r-project.org/src/contrib/Archive/<name>/`. `git ls-remote` SHALL give the commit of a `--github` ref that is not a complete commit, and of the default branch for a root without a ref, and the recipe pins that commit. The ref SHALL be the complete name of a reference, with or without `refs/`, `refs/tags/`, or `refs/heads/` in front, in the order of `git rev-parse`. A ref that starts with `refs/` SHALL be this name only. An annotated tag SHALL give the commit that it names. A ref of 7 to 39 hex digits that names no reference SHALL be the start of one commit of a branch or a tag, and 40 hex digits SHALL be a commit, also in upper case. The start of the object of an annotated tag SHALL name no commit. A repository without `DESCRIPTION` in the folder SHALL fail the run with exit code `2`. For a start that no commit of a branch or a tag has, the error SHALL ask for the 40 digits, because a commit of a pull request needs them. A repository, a ref, or a commit that is not there SHALL fail the run with exit code `2`, and a start that more than one commit has SHALL do so too. When `tag` is set on a new or changed `[[github]]` entry, `lock` SHALL make sure that `refs/tags/<tag>` resolves to `commit`. The usage errors of `--channel` SHALL not echo the URL. One function SHALL validate each argument, compare the names of the index roots with each other, and then make the `--out` directory, before the run reads the network: a run with no root or with an invalid argument SHALL fail with exit code `2` before it reads an index, and a `--out` that cannot be made SHALL fail with exit code `1` before it reads an index.

#### Scenario: A GitHub root by branch pins the commit
- **WHEN** `--github owner/repo@main` runs and `main` resolves to commit `abc…`
- **THEN** the recipe has `git: https://github.com/owner/repo` and `rev: abc…`, and the report names the resolved commit

#### Scenario: A GitHub root with a subdir enters it
- **WHEN** `--github owner/repo/pkg@main` runs
- **THEN** the generator reads `pkg/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and `rev: <commit>`, and its build script enters `pkg` before `R CMD INSTALL`

#### Scenario: A moved tag is refused
- **WHEN** `lock` runs, a new `[[github]]` entry sets `tag`, and `refs/tags/<tag>` resolves to another commit than `commit`
- **THEN** `lock` fails with exit code `2` and names the entry, the tag, and the two commits

#### Scenario: A ref is a part of the name of another reference
- **WHEN** `--github owner/repo@v1` runs, and the repository has the tag `v1` and the branch `x/v1` at two commits
- **THEN** the recipe has the commit of the tag

#### Scenario: A ref that is not there
- **WHEN** `--github owner/repo@gone` runs, and the repository has no such branch, tag, or commit
- **THEN** the generator fails with exit code `2`, names the repository and the ref, and writes no recipe

#### Scenario: A short commit
- **WHEN** `--github owner/repo@<the first 7 digits>` runs, and one commit of a branch starts with them
- **THEN** the recipe has the complete commit

#### Scenario: The files of one package come from one fetch
- **WHEN** the generator reads some files of a GitHub source and asks for its `src`
- **THEN** it fetches the commit one time

#### Scenario: An output directory that cannot be made fails before the network
- **WHEN** `--out` names a path under a file
- **THEN** the command exits with code `1`, names the path, and reads no index

#### Scenario: A refused request makes no output directory
- **WHEN** `--cran alpha --bioc Alpha` runs with an `--out` that does not exist
- **THEN** the command exits with code `2`, names the two roots, makes no `--out`, and reads no index

#### Scenario: Usage errors exit with code 2
- **WHEN** `--sources` names a file that fails `check-r-sources`, an unknown flag is passed, no root is passed, `--github` names a repository that the rule of the catalog refuses or a ref with a `..` segment, or `--channel` has another scheme than `https`, `http`, or `file`, or has a user name or a password
- **THEN** the command exits with code `2`, names the error, echoes no credential, and reads no index
