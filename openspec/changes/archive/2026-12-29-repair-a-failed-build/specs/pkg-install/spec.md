# pkg-install Delta

## ADDED Requirements

### Requirement: A failed build names its cause
When a build fails, `build` SHALL exit `1` or `7` with the outcome `not-built`, and SHALL leave no archive. The message SHALL name the package, its version, the probable cause, and the next step. `build` SHALL find the cause in the output of the last build of the package, and SHALL still write this output to stderr. The kinds of a cause SHALL be, and the first one with a fact SHALL win:

- `no-output`: the build wrote nothing for 60 minutes. `build` SHALL stop such a build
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
A repair SHALL be `<package>=library:<rule>`, with a rule of the table of the generator, `<package>=package:<name>`, with an R package that the package uses and does not declare, or `<package>=script`, which takes the build command of the generator and no script, file, or patch of the published recipe. The possible repairs of a failed build SHALL be the library of each absent header, name of `-l`, and module of our table, each absent R package that the lock of the R packages, CRAN, or Bioconductor has, and `script` when the published recipe brought a script with a file, or a patch, and the cause is `library`, `file`, `compiler`, or `unknown`. No repair SHALL be possible for the causes `no-output` and `memory`, and `script` SHALL not be possible for an archive with another checksum than the recipe has. A repair that the recipe already has, a library or an R package that the recipe names without a repair, and a library for a `noarch` package SHALL not be possible. The message SHALL name the repairs of this install that the project does not have beside each possible one. When the project has a repair of the package that failed, and no round comes after, the message SHALL name this repair and the way to a build without it. The result SHALL have each possible repair, and `repair`, the one that the next round takes, or null.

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
`project.toml` of the new generation SHALL have `repairs`: the ones of the active generation, and the ones of this install. Each later `plan` SHALL give them to the generator. A repair that no recipe takes SHALL be no error when it comes from the active generation. `lock` SHALL remove each repair whose package the lock of the new generation does not have, also when no request named the package. Thus a project keeps no repair of a package that only a `host` needs. `planned` and `activated` SHALL name each repair that a recipe of the install took.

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
- **WHEN** the active generation has a repair with a rule that the table does not have, or for a package that a channel has now
- **THEN** the install succeeds without it

## MODIFIED Requirements

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, and one more time only as "A build uses the cores and the memory of its container" says, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. The channels of a recipe SHALL be, in this order: the packages that this run of `build` made, the packages of `host` of this recipe that `plan` solved, the packages of `default` of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL solve `host` of each recipe before the first build, with the packages of the new generation, the packages that the project built before and that no request of the install names, the packages that this install builds, and the channels. A package of `host` SHALL have another version than the lock that `plan` solved only when no solution of this `host` has the version of that lock. When `host` takes the version of that lock for a package that the install builds in another version, `plan` SHALL exit `1`, SHALL name the recipe, the package, and the two versions, and SHALL remove `.install-<id>/`. When `host` has no solution, `plan` SHALL exit `1`, SHALL name the recipe and the reason, and SHALL remove `.install-<id>/`. When an archive says that its build used another version of a package than `default` of the new generation, `lock` SHALL exit `1` and SHALL name the build, the package, and the two versions, unless `plan` found that no solution of this `host` has the version of its lock and the new generation still has that version. When an archive does not say what its build used, `lock` SHALL exit `1` and SHALL name the build. A package that the new generation does not have SHALL be no error. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. `plan` SHALL also write each recipe that "A build links the libraries of the project" names. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package of its solved `host`. When a package that the install builds and a package of the `host` need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

#### Scenario: The input folder has special characters in its path
- **WHEN** the path of `--in` has a space, `#`, `?`, or `%41`
- **THEN** each local channel of the build is the folder of that path

#### Scenario: A dependency that the project built before
- **WHEN** the project built an R package from a commit of GitHub, and a new R request needs the same version of that package from CRAN
- **THEN** `plan` writes no recipe for it, and the new generation has the archive of the commit

#### Scenario: A conda request for a dependency of an R request
- **WHEN** one install requests `r-demo` from conda and an R package of CRAN that needs `r-demo`
- **THEN** the plan has no build of `r-demo`, and the project has the archive of the channel

#### Scenario: A package of a channel needs a package that is built again
- **WHEN** the project has `r-x`, which needs `r-zdep`, and an install builds `r-zdep` 1.1 and a package that needs only `r-x`
- **THEN** `r-zdep` is built first, and the build environment of the other package has `r-zdep` 1.1

#### Scenario: Only host needs a newer version of a package of the base
- **WHEN** the base has `r-lib` 1.0, a channel has `r-lib` 2.0, and `host` of a recipe needs `r-lib >=2.0`
- **THEN** the build environment has `r-lib` 2.0, and the new generation has `r-lib` 1.0

#### Scenario: No channel has the version that host needs
- **WHEN** `host` of a recipe needs `r-lib >=2.0`, a conda request names `r-lib`, and the channels have only `r-lib` 1.0
- **THEN** `plan` exits `1` and names `r-lib >=2.0`, no build starts, and the active generation stays

#### Scenario: A package that only host needs leaves the project
- **WHEN** the project built `r-dep`, an install replaces the only package that needs it at run time, and `host` of a recipe needs it
- **THEN** the build environment has `r-dep` of the project

#### Scenario: Two packages need each other
- **WHEN** the project has `r-old`, which needs `r-new` 1.0, and an R request is `r-new` 2.0, whose recipe needs `r-old`
- **THEN** `plan` exits `1` and names `r-new` and `r-old`, no build starts, and the project has the same content as before

#### Scenario: A build takes the version of the project
- **WHEN** a channel has a newer version of a package than the lock of the project
- **THEN** the build environment of a recipe has the version of the lock

#### Scenario: A dependency that the project has from a channel
- **WHEN** the project has `r-dep` 1.1 from a channel, the base has no `r-dep` or an older one, and an R request needs `r-dep` 1.1
- **THEN** `plan` writes no recipe for `r-dep`, and the build environment has `r-dep` 1.1

#### Scenario: A request needs another version of a dependency that the project has
- **WHEN** the project has `r-dep` 1.1 from a channel, and one install requests an R package that needs any `r-dep` and a conda package that only `r-dep` 1.0 permits
- **THEN** the install succeeds with `r-dep` 1.0

#### Scenario: The lock of the R packages does not agree with the base
- **WHEN** an R request needs a package that `r-lock.json` and `base.lock` have in two versions
- **THEN** `plan` exits `2` and names the package and the two versions

#### Scenario: CRAN has a newer version of a dependency than the project
- **WHEN** the project has `r-dep` 1.0, CRAN has `r-dep` 1.1, and an R request needs any `r-dep`
- **THEN** `plan` writes no recipe for `r-dep`, and the new generation has `r-dep` 1.0

#### Scenario: A dependency that the project has needs a newer package in its new version
- **WHEN** the project has `r-dep` 1.0 and `r-low` 1.0, `r-dep` 2.0 of CRAN needs `r-low >=2.0`, and an R request needs any `r-dep`
- **THEN** `plan` writes no recipe for `r-dep` and for `r-low`

#### Scenario: A recipe needs a newer version of a dependency than the project
- **WHEN** the project has `r-dep` 1.0, no channel has `r-dep` 1.1, and an R request needs `r-dep >=1.1`
- **THEN** `plan` writes the recipe of `r-dep` 1.1, and the new generation has it

#### Scenario: The lock has another version than the recipe of a channel package
- **WHEN** the base has `r-low` 1.0, the lock has `r-dep` 1.0 of a channel, the recipe of `r-dep` 2.0 needs `r-low >=2.0`, a channel has `r-low` 2.0, and the install builds `r-other`, which needs `r-low`
- **THEN** the build of `r-other` sees `r-low` 1.0, the version of the new generation

#### Scenario: A package of a channel that leaves the project orders two builds
- **WHEN** the project has `r-dep` and `r-zdep` 1.0 of a channel, `r-dep` needs `r-zdep`, and an install builds `r-zdep` 2.0 and `r-demo` 2.0, which needs `r-dep` in `host` only
- **THEN** `r-zdep` is built before `r-demo`, and the build of `r-demo` sees `r-zdep` 2.0

#### Scenario: Only a recipe of another version needs a package
- **WHEN** the base has `r-low` 1.0, the lock has `r-dep` 1.0 of a channel, only the recipe of `r-dep` 2.0 needs `r-new`, the recipe of `r-new` needs `r-low >=2.0`, a channel has `r-low` 2.0, and the install builds `r-other`, which needs `r-low`
- **THEN** the build of `r-other` sees `r-low` 1.0

#### Scenario: The build gets a newer version of a package, which needs a newer version of another one
- **WHEN** the base has `r-headers` 1.0 and `r-low` 1.0, only `host` of a recipe needs `r-headers >=2.0`, and `r-headers` 2.0 of a channel needs `r-low >=2.0`
- **THEN** the build sees `r-headers` 2.0 and `r-low` 2.0, and the new generation has the two in 1.0

#### Scenario: A channel has an older package than its recipe
- **WHEN** the project has `r-low` 1.0, `host` of a recipe needs `r-headers`, a channel has `r-low` 2.0 and `r-headers`, which needs `r-x`, and the channel has only `r-x` 1.0, which permits each `r-low`, and the recipe of `r-x` 2.0 needs `r-low >=2.0`
- **THEN** the build sees `r-x` 1.0 and `r-low` 1.0, the version of the new generation

#### Scenario: Only an older package of a channel permits the version of the project
- **WHEN** the project has `r-low` 1.0, `host` of a recipe needs `r-headers` and `r-low`, and a channel has `r-headers` 3.0, which needs `r-low >=2.0`, and `r-headers` 2.0, which does not
- **THEN** the build sees `r-headers` 2.0 and `r-low` 1.0

#### Scenario: The project built a newer version than the base
- **WHEN** the base has `r-dep` 1.0, the project built `r-dep` 2.0, the new generation goes back to `r-dep` 1.0, and `host` of a recipe needs `r-dep >=2.0`
- **THEN** the build sees `r-dep` 2.0 of the project

#### Scenario: A build used another version than the new generation has
- **WHEN** the new generation has `r-dep` 1.0, `host` permits it, and the archive says that the build used `r-dep` 2.0
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: A channel changes after the plan
- **WHEN** a build used `r-dep` 1.0 of a channel, and the channel gets `r-dep` 2.0 before `lock`, which takes it
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: An archive has a pin that its recipe does not have
- **WHEN** a build used `r-dep` 1.0, and its archive needs `r-dep >=2.0`
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: An archive does not say what its build used
- **WHEN** an archive has no `rendered_recipe.yaml`, or one with no package of `host`
- **THEN** `lock` exits `1` and names the build

#### Scenario: A build permits the version that the project keeps
- **WHEN** a request keeps `r-dep` 1.0, and the install builds `r-dep` 2.0 for the `host` of one package, and `host` of another package permits each version
- **THEN** `plan` exits `1`, names the other package and the two versions, and leaves the project as it was

#### Scenario: A package adds a requirement to a build
- **WHEN** the archive says that the build used a package that the new generation does not have
- **THEN** `lock` exits `0`

### Requirement: An unknown system requirement stops before the build
When a compiled package that the install builds has a system requirement with no known package, `install plan` SHALL exit `2`, SHALL name each such package and requirement with the reason and the next step, and SHALL remove `.install-<id>/`. When the build is only necessary because the solve with the packages of the channels has a conflict, `plan` SHALL exit `3` with that conflict. For a `noarch` package, `plan` SHALL print the requirement on stderr and continue.

#### Scenario: A compiled package needs an unknown library
- **WHEN** a compiled package has a requirement that matches a rule with no `conda-forge` counterpart, and it has no usable published recipe
- **THEN** `plan` exits `2`, names the package and the rule, no build starts, and the project has the same content as before

#### Scenario: A channel gives the package
- **WHEN** a channel has a package with such a requirement for the R of the base
- **THEN** the install succeeds

#### Scenario: A conflict with an unknown library
- **WHEN** a channel has a package with such a requirement for the R of the base, and another request of the install is impossible
- **THEN** `plan` exits `3` with the conflict of that request

#### Scenario: A noarch package needs a program
- **WHEN** a `noarch` package has such a requirement
- **THEN** `plan` prints the package and the rule on stderr and exits `0`

### Requirement: One command runs the steps in two images
`scripts/project-install.sh --project <dir> --base <dir> [--cache <dir>] [--config <file>] [--provisioner-image <image>] [--runtime-image <image>] [--json] <request>...` SHALL run the steps `plan`, `build`, and `lock` in the provisioner image, and `check` and `activate` in the runtime image. When `build` exits `7`, it SHALL run `plan --after` with the result of this `build`, and `build` again, each time with a new `.install-<id>/`. It SHALL run `build` a maximum of 3 times, whatever a result says. `--repair <package>=<repair>` SHALL go to `plan`. `--base` SHALL have `base.lock` and `pkg-cache/`. Each container SHALL run without capabilities, with a read-only root, and not as root. The container of `build` SHALL mount only `build/in` read-only and `build/out`. The container of `check` SHALL have no network, and the project read-only. `GITHUB_TOKEN` SHALL go to `plan` only. The script SHALL ask no question. Its exit code and its `--json` document SHALL be the ones of the step that ended the install, but the exit code SHALL be `1` when the third `build` exits `7`. A wrong argument and a start as root SHALL exit `2` before the first container, with a message and no document. When Docker cannot run a step, the exit code SHALL be the one of Docker, with no document. After a failure, it SHALL remove each `.install-<id>/` that it made.

#### Scenario: A build script leaves a folder without rights
- **WHEN** a build script makes a folder with the mode 000 in its output
- **THEN** the install exits `1`, and the project has no `.install-<id>/`

#### Scenario: A build script looks for the files of the user
- **WHEN** a build script tries to read the project, the cache, and `GITHUB_TOKEN`, and to write its input
- **THEN** each try fails

#### Scenario: A package tries to write while it loads
- **WHEN** the load code of a package tries to write the project and to open a connection
- **THEN** each try fails

#### Scenario: A user installs an R package from GitHub
- **WHEN** a user runs the script with `--github <owner>/<repo>@<commit>`
- **THEN** a function of the package runs in the runtime image from the new generation, without a network

#### Scenario: A build script forges the result
- **WHEN** a build script writes a result that asks for a repair, in each round
- **THEN** the script ends after the third `build`, and the project has the same content as before

### Requirement: A build uses the cores and the memory of its container
`install build` SHALL run each build with one number of jobs. Without a value in `CPU_COUNT`, this number SHALL be the smaller one of two: the cores that the container can use, with its affinity and its CPU limit, and the 3 GiB parts of the memory that the container can use, after 1 GiB for the other tools. This memory SHALL be the smallest one of the free memory of the machine and of each limit of its cgroup and of the parents of it. The number SHALL be at least one, and SHALL be one when the memory is not known. A number in `CPU_COUNT` SHALL win, an empty value SHALL be no value, and each other value SHALL exit `2` before the first build. The build script of each recipe SHALL get the number in `CPU_COUNT`, and `make` SHALL get it with no change of the recipe. When a build with more than one job fails, `build` SHALL run it one more time with one job and SHALL say so on stderr, and the result of the second build SHALL decide. It SHALL not do so when a library of our table is a possible repair, when the build wrote nothing for the limit, or when it was the third build of the package in the rounds where it failed. `scripts/project-install.sh` SHALL give `CPU_COUNT` of the caller to `build`.

#### Scenario: Each form of a recipe gets the jobs
- **WHEN** a recipe has a `build.sh`, and another one has only the command `R CMD INSTALL --build .`
- **THEN** `make` runs `CPU_COUNT` rules at the same time in each of the two

#### Scenario: The container has a limit
- **WHEN** a container with 2 cores has a memory limit of 7 GiB or of 6 GiB
- **THEN** the build has 2 jobs with the first limit, and 1 job with the second one

#### Scenario: A value of the user
- **WHEN** `CPU_COUNT` is `3`, is empty, or is `0`
- **THEN** the build has 3 jobs, has the number of the machine, or does not start, and `build` exits `2` for `0`

#### Scenario: A build fails only with parallel jobs
- **WHEN** a rule of `make` does not name a file that it needs, and the build fails with 3 jobs
- **THEN** the package builds with one job, and stderr names it one time

#### Scenario: A build fails with one job
- **WHEN** the second build also fails
- **THEN** `build` ends with the outcome `not-built`, names the recipe, and leaves no archive
