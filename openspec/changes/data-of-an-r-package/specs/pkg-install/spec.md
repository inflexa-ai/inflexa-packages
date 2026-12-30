# pkg-install Delta

## ADDED Requirements

### Requirement: The code of the caller gets the data of an R package
`scripts/project-install.sh --data <package>=<code>` (repeatable) SHALL give the repair `<package>=data:<code>` to each `plan` of the install, also after a failed `build`, and also when the caller writes it as `--repair <package>=data:<code>`. The build of the package SHALL run the code, and the files that the code writes below its home folder SHALL be files of the archive, below `share/inflexa/home`. The package SHALL be built, also when a channel has it. A later install that does not build the package SHALL keep its archive.

Only the caller SHALL give code. The result of a failed `build` SHALL have no `data:<code>` in `repairs`, `candidates`, and `repair`. `plan --after` SHALL exit `2` when `repair` of the result has one, and SHALL ignore one in `repairs`. The message of a failed build SHALL name the `--data` of the package without the code, also when the project has the code from an earlier install. For a cause of `--data`, the message SHALL have the limit or the next step, no repair SHALL be possible, and `build` SHALL not build the package again with one job.

`plan` SHALL exit `2` when the install does not build the package of a `--data`, and when the project does not get the archive of this build, because only the build of another package needs it, in this version. The message SHALL name the package and the ways out, also for a package of the base, and SHALL not have the code. A code whose data the project keeps is no fault. `lock` SHALL exit `1` and name the package when the new lock does not have the archive of this build.

#### Scenario: An install puts data into the project
- **WHEN** an install has `--cran demo` and `--data r-demo=<code>`, and a later install has another request
- **THEN** the project has the archive with the data after the first install, the second install takes the same archive and runs no code, and `--remove r-demo` takes the archive and the code out of the project

#### Scenario: A channel has a package with data
- **WHEN** a channel has the same version of the package
- **THEN** the install builds the package

#### Scenario: A new version of a package with data
- **WHEN** a later install without `--data` builds a new version of the package
- **THEN** the build runs the stored code again, and when the check of the new data fails, the project does not change

#### Scenario: The code gives no data
- **WHEN** the code ends with an error, reaches the limit of the time or of the size, or writes no file
- **THEN** the cause is `data-error`, `data-time`, `data-size`, or `data-no-file`, the message names the next step and does not have the code, and the package has one build

#### Scenario: The result of a build has code
- **WHEN** a build script writes a result with `data:<code>` in `repair`, or in `repairs`
- **THEN** `plan --after` exits `2` for the first one, and gives no code to the generator for the second one

#### Scenario: A built archive needs less than its recipe

- **WHEN** an install gives `--data` for `r-demo`, which only the recipe of another package needs, and the built archive of that package does not need `r-demo`, or needs an older one that the project has without data
- **THEN** `lock` exits `1`, the message names `r-demo`, and the project does not change

#### Scenario: The install does not build the package of the code
- **WHEN** an install has `--data r-demo=<code>` with `--conda r-demo`, with no request that needs `r-demo`, or with a request whose build alone needs `r-demo`, also in another version than the one that the project keeps
- **THEN** `plan` exits `2` and names the package, `--cran`, `--bioc`, and `--github`

### Requirement: The check runs the code of `--data` with no network
When an install changes `default`, `check` SHALL run the code of each package with data of `default` again, also of a package that an earlier install built. The container has no network. The home folder SHALL be a copy of `share/inflexa/home` of the environment, and the codes SHALL run one after the other in this copy, each one with a limit of 30 minutes. When a code fails, `check` SHALL give `failed` with the package. The detail SHALL say that a session cannot use the data, and SHALL have the output of the code. When other packages have data too, the detail SHALL name them, and SHALL say that packages with one cache need their codes in one package. The detail SHALL also have the way out for a code of an earlier install. A package with a stored code whose archive has no file below `share/inflexa/home` SHALL fail the check too.

#### Scenario: The code needs the network each time
- **WHEN** the code of a package works in the build, and fails with no network
- **THEN** the check fails for the package, and the project does not change

#### Scenario: Two packages have one file
- **WHEN** the project has a package with data, and an install adds a package with data that has a file with the same path and other content
- **THEN** the check runs the codes of the two, and when one fails, the detail names the other package

#### Scenario: The code changes a file of another package
- **WHEN** the code of a build changes a data file of a package that the build uses, and needs the change in a session
- **THEN** the check fails, and the detail names the other package

#### Scenario: The script of a build ends before the code
- **WHEN** the archive of a package with a stored code has no data
- **THEN** the check fails, and the detail says that the script of the build ended before the code

### Requirement: No install loses data in silence
When the project has a `data:<code>` for a package, and the new lock takes this package from a channel, `plan` and `lock` SHALL exit `2`. The message SHALL name the package, the version, the channel, and the two ways out: a request for its source in the same install, or `--remove` of each request for the package and of each request that needs it, in an install of its own. The hint of a conflict SHALL name no install that stops for this reason.

#### Scenario: An install would lose data
- **WHEN** the project has data for `r-demo` 1.0, and an install requests `r-demo` with `--conda`, or a package that needs `r-demo >=1.1` of a channel, also with `--remove r-demo` in the same install
- **THEN** `plan` exits `2`, and after an install with `--remove r-demo` the same request succeeds

### Requirement: A person confirms the license of the data
Before a build gets data, `plan` SHALL exit `6` with one entry for each code that no claim of a person covers. The entry SHALL have the ecosystem `conda`, the package and its version, `license` null, and the reason `unknown`. Its `text` SHALL have the package, the version, the address of the source of the package, the code, and that the program does not know the license of the data. A claim SHALL count for this text only.

#### Scenario: A person confirms the license of the data
- **WHEN** an install has `--data` with no claim, and then with the claim of a person, and a later install has another code for the package
- **THEN** the first one exits `6` before a build, the second one activates a generation, and the later one asks for the other code only

### Requirement: An install names each package that gets data at its first use
`check` SHALL look at the functions of each R package that a request of this install names and that the base does not have, also at the methods of its S4, R5, and R6 classes. When they name a cache folder (`R_user_dir`, `user_cache_dir`, or `BiocFileCache`) and a function that gets a file from the network, `passed` and `activated` SHALL name the package in `gets_data`. The text SHALL say that a session has no network, that the code must write below `~`, and SHALL have the arguments of the install that gets the data, with one gap for the code, and for a package of GitHub one more for its repository. `activate` SHALL make these arguments from the requests of the plan, because the code of a package can forge the result of `check`. A package with a `data:<code>` SHALL not be there. A failure of this search SHALL be a warning on stderr and SHALL not stop the install.

#### Scenario: A plain request names the package that gets data
- **WHEN** an install requests `--cran demo`, and the functions of `demo` name a cache folder and a download
- **THEN** `gets_data` has `r-demo` with the arguments `--cran demo --data 'r-demo=<R code>'`, and the install succeeds

#### Scenario: The search fails
- **WHEN** R stops during the search
- **THEN** the install succeeds with a warning, and `gets_data` is empty

## MODIFIED Requirements

### Requirement: A failed build names its cause
When a build fails, `build` SHALL exit `1` or `7` with the outcome `not-built`, and SHALL leave no archive. The message SHALL name the package, its version, the probable cause, and the next step. `build` SHALL find the cause in the output of the last build of the package, and SHALL still write this output to stderr. The kinds of a cause SHALL be, and the first one with a fact SHALL win:

- `no-output`: the build wrote nothing for 60 minutes. `build` SHALL stop such a build
- `data-error`, `data-time`, `data-size`, or `data-no-file`: the code of `--data` gave no data (see "The code of the caller gets the data of an R package"). Only a package with such a code SHALL have these causes
- `memory`: the kernel stopped a compiler or a linker, or it got no memory
- `library`: a header, a name of `-l`, or a module of `pkg-config` is absent, and our table has a library for it
- `file`: the same, and our table does not have it
- `r-package`: an R package is absent
- `compiler`: the compiler gave an error
- `download`: a source or a package did not download
- `unknown`: none of these, also an archive with another checksum than the recipe has

The message and the document SHALL have no text of the output, except the name of a file, a library, a module, or an R package. Such a name SHALL have a maximum of 100 characters of `[A-Za-z0-9._+/-]`, else the cause SHALL have no name. `build` SHALL keep a maximum of 4 KiB of one line and of 16 facts. A line of a source that a compiler quotes (`<line> | <source>`) SHALL be no fact.

#### Scenario: The compiler stops
- **WHEN** the output has an error of the compiler and no absent file
- **THEN** the cause is `compiler`, and the message names the package and says to look for another source with `--github`

#### Scenario: A download fails
- **WHEN** `rattler-build` cannot download the source or a package
- **THEN** the cause is `download`, and the message says to start the install again later

#### Scenario: The output has an instruction
- **WHEN** a build script writes a line with an instruction for the reader, also in the place of the name of an absent header
- **THEN** neither the message nor the document has it

#### Scenario: A compiler quotes the source
- **WHEN** the compiler shows the source line `yyerror (YY_("memory exhausted"));` below a warning, and then a header is absent
- **THEN** the cause is the absent header

#### Scenario: A line has no end
- **WHEN** a build writes 1 GiB with no end of a line
- **THEN** `build` reads it with a constant memory, and the output still goes to stderr

#### Scenario: A build waits without an end
- **WHEN** a build writes nothing for the limit
- **THEN** `build` stops it, and the cause is `no-output`

### Requirement: An install repairs one clear failure
A repair SHALL be `<package>=library:<rule>`, with a rule of the table of the generator, `<package>=package:<name>`, with an R package that the package uses and does not declare, `<package>=script`, which takes the build command of the generator and no script, file, or patch of the published recipe, or `<package>=data:<code>`, which only the caller gives. The possible repairs of a failed build SHALL be the library of each absent header, name of `-l`, and module of our table, each absent R package that the lock of the R packages, CRAN, or Bioconductor has, and `script` when the published recipe brought a script with a file, or a patch, and the cause is `library`, `file`, `compiler`, or `unknown`. No repair SHALL be possible for the causes `no-output` and `memory` and for the causes of `--data`, and `script` SHALL not be possible for an archive with another checksum than the recipe has. A repair that the recipe already has, a library or an R package that the recipe names without a repair, and a library for a `noarch` package SHALL not be possible. The message SHALL name the repairs of this install that the project does not have beside each possible one. When the project has a repair of the package that failed, and no round comes after, the message SHALL name this repair and the way to a build without it. The result SHALL have each possible repair, and `repair`, the one that the next round takes, or null.

`build` SHALL exit `7` only when there is exactly one possible repair, this repair is no R package or the lock that `plan` solved has the R package, the cause is not the one of the last build of the package in the round before, the package had less than 3 builds in the rounds where it failed, and this is not the third round. In each other case it SHALL exit `1`, and `repair` SHALL be null. `plan --after <file>` SHALL plan with the repairs of the active generation, with the ones of such a result, and with `repair`. It SHALL exit `2` for a result without `repair`, or with one for another package than the last failed one. An error for the file SHALL not quote its text. When the plan with a repair of `--after` fails, the message SHALL also name the failed build, the name of its cause, and the repair, for each kind of error. A conflict SHALL have them in `reason`, and its `hint` SHALL stay as the solve gave it. When a package failed two times in one round, its build in the next round SHALL have one job. `plan --repair <package>=<repair>` SHALL plan with the repair of the caller, and SHALL exit `2` when no package that the install builds takes it. `plan --after` SHALL exit `2` when no recipe of the install takes one of the repairs of the result. The recipe SHALL have the library of a repair as one of `SystemRequirements`, thus `plan` and `lock` treat the two in the same way.

#### Scenario: One library is absent
- **WHEN** a package links `-llzma`, does not declare it, and no `#include` shows it
- **THEN** the install builds it again with `liblzma`, succeeds, and names the repair

#### Scenario: An old file of a published recipe
- **WHEN** the published recipe of a package replaces a file of the source, and the package does not compile with it
- **THEN** the install builds it again with our own build command, succeeds, and names the repair

#### Scenario: The project has an R package that another one does not declare
- **WHEN** a package uses `ggrepel` and does not declare it, and the base or the project has `r-ggrepel`
- **THEN** the install builds it again with `package:r-ggrepel`, succeeds, and the archive names `r-ggrepel` in `run`

#### Scenario: The project does not have the R package
- **WHEN** a package uses `ggrepel` and does not declare it, and neither the base nor the project has it
- **THEN** the install stops after the first round, the result has `package:r-ggrepel` as a possible repair, and an install with it as `--repair` gets the two packages

#### Scenario: A log names an R package that does not exist
- **WHEN** the output names an absent R package that neither the lock of the R packages, CRAN, nor Bioconductor has, or a text that is no name
- **THEN** the result has no possible repair for it, and no round comes after

#### Scenario: Two possible repairs
- **WHEN** a build fails for an absent library, and its published recipe replaces a file of the source
- **THEN** the install stops after the first round, the result has the two repairs, and an install with one of them as `--repair` takes it

#### Scenario: The same cause comes back
- **WHEN** the header is absent also after the repair
- **THEN** the install stops after the second round, and the project has the same content as before

#### Scenario: The third build fails
- **WHEN** a package fails with more than one job, with one job, and after its repair
- **THEN** no fourth build starts, and the install stops

#### Scenario: A result that no round can follow
- **WHEN** `plan --after` gets the result of a `build` that exited `1`, also one with one possible repair
- **THEN** it exits `2`, and no build starts

#### Scenario: The file of the result has another text
- **WHEN** the file for `--after` has a text in the place of a repair, a kind, or a field
- **THEN** `plan` exits `1` or `2`, and neither stderr nor the document has this text

#### Scenario: The plan with the repair has no solution
- **WHEN** no channel has a package that the recipe needs after the repair
- **THEN** `plan --after` exits `1`, and the message names the package, the failed build, its cause, and the repair

#### Scenario: An index does not answer in the round of the repair
- **WHEN** the generator gets no answer from an index in `plan --after`
- **THEN** `plan` exits `4`, and the message names the index, the failed build, and the repair

#### Scenario: A result names another package
- **WHEN** the result of a failed `build` has a repair for a package that no recipe of the install has
- **THEN** `plan --after` exits `2`, and no build starts

#### Scenario: Another install becomes active between two rounds
- **WHEN** another install makes a new generation after the first round, and the second round succeeds
- **THEN** the new generation has the packages of the two installs

#### Scenario: A removal becomes active between two rounds
- **WHEN** the project keeps a repair of a package, and another install removes the package between two rounds of an install that builds it
- **THEN** the next round plans without the repair that the project kept

#### Scenario: A repair of the caller has no effect
- **WHEN** the caller gives a repair for a package that the install does not build, or a rule that the table does not have
- **THEN** `plan` exits `2` and names the repair

### Requirement: A project keeps its repairs
`project.toml` of the new generation SHALL have `repairs`: the ones of the active generation, and the ones of this install. Each later `plan` SHALL give them to the generator. A repair that no recipe takes SHALL be no error when it comes from the active generation. `lock` SHALL remove each repair whose package the lock of the new generation does not have, also when no request named the package. Thus a project keeps no repair of a package that only a `host` needs. `planned` and `activated` SHALL name each repair that a recipe of the install took, also the ones that the generator finds in a `NAMESPACE`. The project, the result of a failed `build`, and its message SHALL not have those: the generator finds them again in each run. When `--repair` gives the same package, the project SHALL keep this repair.

#### Scenario: A second install of the package
- **WHEN** an install repaired a package, and a later install builds the package again
- **THEN** the later install has one round, and its result names the repair

#### Scenario: A package leaves the project
- **WHEN** a package with a repair leaves the lock, because a removal names it or because no other package needs it
- **THEN** `project.toml` of the new generation does not have the repair, and a later install of the package builds without it

#### Scenario: A stored repair makes a build fail
- **WHEN** a build fails with a repair of the active generation, and no other repair is possible
- **THEN** the message names the repair and says to remove the package and to install it again

#### Scenario: A failed install stores nothing
- **WHEN** an install stops after a repair
- **THEN** `project.toml` of the active generation has no new repair

#### Scenario: A stored repair has no effect any more
- **WHEN** the active generation has a repair with a rule that the table does not have, or one that is no `data:<code>` for a package that a channel has now
- **THEN** the install succeeds without it

#### Scenario: A package that NAMESPACE adds
- **WHEN** the generator adds `r-extra` to `r-demo` because of its `NAMESPACE`, the first build of `r-demo` misses a library, and the second one succeeds
- **THEN** `planned` and `activated` name `r-demo=package:r-extra` and the repair of the library, and `project.toml` keeps only the repair of the library
