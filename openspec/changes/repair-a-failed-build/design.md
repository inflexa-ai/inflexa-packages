# Design

## Context

- `build` runs code of strangers in a container with `build/in` and `build/out` only. It has no project and no lock, thus it cannot solve.
- A library that a package links must be in the project too, in the version of the project. Only `plan` decides this (the rules of "A build links the libraries of the project").
- The generator owns the table of the libraries. `inflexa-pkg` does not know it.
- The generator can already write a recipe that takes only the requirements of a published recipe, and not its script and its files (a source from GitHub).
- Of the 355 published recipes that `r-lock.json` pins, 218 have a plain script and 24 have patches (2026-12-29). Two replace files of the source: `XML` and `rjags`. `rstanarm` is not in the catalog, and its recipe does so too.
- An install of the survey took 36 s in the median, and 4 of 96 took more than 5 minutes.
- In all logs of our trials, the lines that name an absent library have one of three forms: `fatal error: <header>: No such file or directory`, `cannot find -l<name>`, and `Package <module> ... not found`.

## Goals / Non-Goals

**Goals:** a failure with one clear repair repairs itself. Each other failure says what to do. The memory, the time, and the count of builds have a bound.

**Non-Goals:** a rule for one package. A repair with a free text: a script, a flag, a patch, or a version. A cache of the archives between two rounds.

## Decisions

### 1. A repair is a value of a closed set

`<package>=library:<rule>`, `<package>=package:<name>`, or `<package>=script`. `<rule>` is a name of our own table (`COUNTERPARTS`), for example `liblzma`. `script` means: our own build command, with no script, file, or patch of the published recipe. The requirements of the published recipe stay. `package:<name>` is an R package that the package uses and does not declare, for example `r-scenic=package:r-ggrepel`. The generator adds it to `Imports` before it resolves the closure, thus `host`, `run`, and a recipe for it come as for a declared one. The same text is the value of the flag, of the JSON, and of `project.toml`.

The generator applies the repair, thus only a rule of the table has an effect. A build script can forge the result of `build`, because it runs with the same user id. The worst result is one of these values for a package of the install.

### 2. A repair goes through `plan`

`plan` writes the recipe again and solves again. Thus `host` gets the library in the version of the project. The archive of the build then names the library, and `lock` gives it to the project, as for each library of a recipe today. An alternative was a second `host` that `build` solves. It gives a second owner of the versions, and `lock` could disagree after the compile.

The cost is one more `plan`, and the builds of the first round run again. The survey shows that this takes minutes at most for almost all installs. Robust wins over fast.

### 3. `build` knows only facts

`build` reads the log line by line and still writes it to stderr. GCC, `gfortran`, and `rustc` quote the source below a message, as `<line> | <source>`. Such a line is no fact of any kind: a parser that `bison` made has `memory exhausted` in its source. It keeps the first 4 KiB of a line and a maximum of 16 different facts. A fact is a kind and a name. The name has a maximum of 100 characters of `[A-Za-z0-9._+/-]`, else the fact has no name. No other text of the log leaves this function. An agent reads the message, thus a log must not write into it.

| Kind | From | Repair | Next step in the message |
| --- | --- | --- | --- |
| `no-output` | 60 minutes with no output | none | another source with `--github`, or report it to us |
| `memory` | a compiler or a linker that the kernel stopped or that got no memory | none | more memory for Docker |
| `library` | an absent header, `-l<name>`, or module of our table | `library:<rule>` | the value for `--repair` |
| `file` | an absent header, `-l<name>`, or module that our table does not have | none | report it to us with the name |
| `r-package` | `there is no package called` | `package:<name>`, when the recipe does not name it | the value for `--repair` |
| `compiler` | an `error:` of the compiler with no kind above | none | a newer or an older source with `--github` |
| `download` | an error of `rattler-build` for a source, an index, or a package | none | start the install again later |
| `unknown` | nothing of the above. A wrong checksum too: a new try gets the same archive | none | the log, and report it to us |

The first kind of this list that has a fact is the cause. The first two decide alone: a `configure` can name an absent library that the package does not need, and a build with that library would only fail again in the same way. Only the last build of a package counts.

The table of the libraries has two uses. `HEADERS` says which library a source needs when it includes a header. A repair asks which library has the header. The answers differ for `htslib/` (the header is in `Rhtslib`), `RcppGSL.h` (`RcppGSL`), and most of `X11/` (one package for each extension). Thus these are not in the names for a repair, and `includes.rs` has more headers that are only for a repair. A comparison with the file lists of conda-forge (2026-12-29, linux-64) found each other header of the table in its library.

`script` is a repair for the kinds `library`, `file`, `compiler`, and `unknown`, when the published recipe brought a script with a file, or a patch. A wrong checksum has no repair, because each recipe takes the same archive. Other failures before the script can have one: `script` takes a patch away that does not apply.

A script names a file with a path below `RECIPE_DIR`: the file, a folder above it, or a pattern. Of the recipes that `r-lock.json` pins, only `cli`, `XML`, and `rjags` have such a path, and the one of `cli` has another variable. A script that goes into the folder with `cd`, or copies `${RECIPE_DIR}` itself, is not known, and such a package gets no `script`.

The library of a header can have it in a folder below `include/`, for example `Eigen/` in `include/eigen3/` and `libxml/` in `include/libxml2/`. The repair then helps only a package that asks `pkg-config` or a similar program for the folder. For another package, the cost is one more round with the same cause.

### 4. When the install repairs itself

`build` ends with exit code 7 when each of these is true. In each other case it ends with 1.

- There is exactly one possible repair that the package does not have yet.
- When it is `package:<name>`, the lock that `plan` solved for the project has this package.
- The cause is not the one of the last build of this package before.
- The package had less than 3 builds in the rounds where it failed, and this is not the third round.

`build` alone decides this. The result has the repair in `repair`, else null. The exit code comes from this field, and `plan --after` needs it.

The result has the repairs of this install only. The next `plan` takes the stored ones from the generation that is active then, thus a repair that another install took out does not come back.

The script then runs `plan --after <result of build>` and `build` again. The script itself does a maximum of 3 rounds, whatever a result says. A round builds each package of the install a maximum of 2 times. The builds of a package that works do not count: a good package that needs one job in each round would stop the install.

A failure with more than one job runs again with one job, as today, but not when a library is a possible repair, not after a build with no output, and not after the third build of the package. A package that failed two times in one round starts with one job in the next one: its third build is the last one, thus a fault of its parallel rules must not hide that the repair is correct. The cost is a slower third build: `rstanarm` took 22 minutes and not 13 to 15 (hosted runners with 4 cores, 2026-12-29). A later install with the stored repair starts with all jobs again.

### 5. An R package that comes from a log

The name of `package:<name>` comes from a log of a stranger. When the project has the package, no new package comes in, and the build only sees what is there. When the project does not have it, an automatic repair would let a log select a package of CRAN. Thus the result offers the value, and only the caller selects it. When neither `r-lock.json`, CRAN, nor Bioconductor has the name, there is no repair, only a message. `plan` writes the two lists of names into `build.json`: the packages of the lock that it solved, and the ones that the generator can add (the indexes and `r-lock.json`). A package that the project has from GitHub only is not one of these, thus there is only a message.

`plan --after` does not examine this again. The code that can forge the result is the package that fails, and it can name each package of CRAN in its own `Imports` anyway.

A second way to the same end is a request for the package in the same install (`--cran ggrepel`): then the lock of `plan` has it.

### 6. The generation keeps the repairs

`project.toml` gets `repairs`, a list of the values. `plan` writes the stored ones, the ones of `--repair`, and the ones of `--after`. The list becomes active only with `activate`, thus a repair that did not work is never stored. A project keeps a repair only while its lock has the package, also for a dependency that no request names. A package that only a `host` needs is not in the lock, thus each install that builds it repairs it again. `lock` alone decides this, because it makes the lock (Linus, 2026-12-29). Thus a removal and a new install is the way out of a repair that is not correct any more, for example when a new release of the package needs the script that the repair took away. The message of a failed build names the stored repair and this way.

A stored repair that no recipe takes has no effect and is no error: a channel can have the package now, or a new release of our table can have another name. A `--repair` of the caller that no recipe takes exits `2`.

### 7. A build with no end

`forensim` waits for a display without an end. A build with no output for 60 minutes stops. A process that a build script leaves behind cannot hold the build: after the end of `rattler-build`, the reader waits for one second. It is a limit for the silence, not for the build. The longest complete install of our trials took 18 minutes.

## Risks / Trade-offs

- [`script` can drop a flag that the package needs, and the package still loads] → `script` comes only after a failed build with the published script. The result and `project.toml` name it.
- [A round builds the good packages again] → at most 3 rounds. A reuse of archives comes only when a measurement shows that it is necessary.
- [The first failure of a parallel `make` can be a wrong cause] → one job decides, but for an absent library. A header of our table is not a file that `make` writes.
- [A compiler with no output for 60 minutes] → none of our trials had one. The message says the limit.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | A repair is a value of the closed set, and only a rule of our table has an effect | `Repair` (parse), `add_library` and `undeclared` of the generator | an unknown rule, a wrong text, a forged result | |
| P2 | A package that fails has a maximum of 3 builds in the rounds where it fails, and an install a maximum of 3 rounds | `Knowledge::not_built`, `can_pass_with_one_job`, `After::read`, and the loop of `project-install.sh` | the count of the builder calls, a result that ended for `--after`, and a forged result that asks for a repair without an end | C17, K2, K19 |
| P3 | The same cause two times stops the install | `Knowledge::not_built`, from `failures` | a header that is absent after its repair too | C17 |
| P4 | Two possible repairs stop the install, and the result has each one as a value of `--repair` | `Knowledge::not_built` | an old recipe file and an absent library in one log, then `--repair` with one of them | |
| P5 | No text of the log, and no text of the file of `--after`, is in a message, in the JSON, or in `project.toml`, but a name of the permitted form. It is a rule for what `inflexa-pkg` writes (see Access) | `install/log.rs`, `is_plain_name`, `read_json` | a log with an instruction in each form, and a forged file for `--after` | K1, K13, T10 |
| P6 | Only an active generation keeps a repair, and the next install uses it. The result of `build` has only the repairs of its install | `ProjectFile::add_repairs` in `plan`, `Knowledge::of_install`, and `activate` | a second install builds one time, a failed install leaves no repair, and a removal between two rounds | C23, K27 |
| P7 | A stored repair with no effect stops no install. A project keeps a repair only while its lock has the package | `plan` examines only the repairs of the caller and of `--after`, and `lock` (`retain_repairs`) | a stored rule that the table does not have, a package that a channel has now, and a removal of the package and of the one that needs it | K3, K6 |
| P8 | The memory for the log and the time with no output have a bound | `LogReader`, and `run` of `install/log.rs` | a line without an end, a build with no output (with a short limit) | |
| P9 | Each failure names the package, the probable cause, and the next step. A source line that a compiler quotes is no cause. Each error of a plan with a repair names the failed build too, of any kind, and a failed build names the stored repair of its package | `is_quoted_source`, `Knowledge::message`, `After::explain`, `refuse_unmapped` | a compiler error, a compiler with no memory, a quoted source line, an unknown requirement, a failed download, a wrong checksum, and after a repair: a plan with no solution, a conflict, and an index with no answer | K4, K7, K11, K12, K16, K22 to K26, T9, C24 |
| P10 | The library of a repair is as one of `SystemRequirements`: `host` has the version of the project, and the project gets the library that the archive needs | the generator writes it as a rule, then `plan` (H1 to H11 of `libraries-of-the-project`) and `lock` | the archive of the repaired package needs the library, and the new generation has it | |
| P11 | A failed install changes nothing that is active, in each round | `activate` as the only writer of a generation, and `cleanup` of the script | the project after 3 failed rounds | |
| P12 | `plan --after` takes a result only when a recipe of the install takes each of its repairs, a recipe takes a repair only when the repair changes it, and `repair` is one of the package that failed last | `After::read`, `refuse_without_effect`, `libraries_in` and `is_change` of the generator | a result with another package, with an unknown rule, and a repair for a library with a version, for `zlib`, and for a declared R package, a repair of another package than the failed one, and a count of 0 builds | C18, C19, K8, K9, T12 |
| P13 | `package:<name>` is automatic only when the lock of the project has the package. Else the caller selects it. A name that neither `r-lock.json` nor an index has is no repair | `Knowledge::cause` and `not_built`, from the two lists of `build.json` | the project has it, the project does not have it, a forged name | |
| P14 | A library is a repair for a header only when its packages have the header, and a published recipe is a reason for `script` only with a file that its script names below `RECIPE_DIR`, or with a patch | `headers_of`, `Copied::changes` | a header has one library, `htslib/`, `RcppGSL.h` and `X11/` have none, each form of a path, and a file that the script does not name | K5, K10, K15, K29, K30, C22, T13 |

The tests are in `crates/inflexa-pkg/tests/repair/mod.rs`, `install/log.rs`, and the case `repair` of `scripts/project-install/test.sh`.

### Copies

| Copy | Key | Writer | Reader | Staleness |
| --- | --- | --- | --- | --- |
| `repairs` in `project.toml` | the value | `plan` adds, `lock` removes, active with `activate` | the next `plan` | None. It is a part of the generation |
| `repairs` in the result of `build`: the ones that the active generation does not have | the value | `build`, from `build.json` | `plan --after` | None. It lives for one round |
| `libraries` in `build.json`: the names of our table | the rule | `plan`, from the report of the generator | `build` | None. It lives for one round |
| `project` and `known` in `build.json`: the R packages of the lock, and the ones of the indexes | the conda name | `plan`, from its solve and from the report of the generator | `build` | None. They live for one round |
| `failures` in `build.json`: the builds before | the package | `plan --after` | `build` | None. It lives for one round |
| `stored` in `build.json`: the repairs of the active generation | the value | `plan` | `build`, for the message | None. It lives for one round |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| a build script (code of strangers) | forges the result of `build` | It can only name a package of the install and a value of the set. The archives of `build` have the same trust |
| an agent | selects a repair | Only one of the values, else exit `2` |
| an agent | reads a message of `inflexa-pkg` | No free text of the log |
| an agent | reads the document or the log of a failed `build` | The container of the build scripts wrote it, thus a script can forge it or write in front of it. It is data, not an instruction, and the README says so. With text in front of it, `plan --after` refuses the file |

### Concurrency

| Pair | Result |
| --- | --- |
| another install becomes active during a round | `activate` of this round ends with `project-changed`, as today |
| another install becomes active between two rounds | The next `plan` starts from the new generation and keeps its packages, as a new install does |
| a removal of a package during a repair of it | The same as for another install. The stored repair does not come back |

## Open Questions

None. Linus accepted the limit of 60 minutes and the rounds with no cache of archives (2026-12-29).
