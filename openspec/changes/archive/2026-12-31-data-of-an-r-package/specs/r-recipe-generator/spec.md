# r-recipe-generator Delta

## ADDED Requirements

### Requirement: The code of a repair runs at the end of the build
`generate --repair <package>=data:<code>` SHALL write `<code>`, unchanged, as a file of the recipe directory of the package, and SHALL add one command to the end of its script, also when the script is the one of a published recipe. `<code>` SHALL have 1 to 4096 bytes, with no NUL and not only white space. A package can have more than one code. The codes SHALL run in the order of their texts.

The command SHALL run each code with `Rscript --vanilla`, with `HOME` as `$PREFIX/share/inflexa/home` and with no variable `XDG_*` or `R_USER_*`. It SHALL fail, and its last line SHALL be `inflexa-data: <fault>`, for each of these faults:

- `error`: a code ends with an error
- `time`: the codes of the package need more than 1800 seconds together
- `no file`: the codes write no file into the home folder. A file that was there before SHALL not count
- `size`: the new files have more than 1 GiB together, and each hard link counts as a file

#### Scenario: Code with characters of a shell
- **WHEN** a run gets a code with quotes, `$HOME`, a backquote, and a line end, for a package with the script of a published recipe, and for one with the script of the generator
- **THEN** a file of each recipe directory has the bytes of the code, the last command of each script runs it, and `recipe.yaml` does not have the code

#### Scenario: Each fault of the code
- **WHEN** the code of a build ends with an error, needs too much time, writes no file, or writes more than 1 GiB
- **THEN** the build fails, and its last line names this fault

#### Scenario: A cache folder outside the home folder
- **WHEN** the build has `XDG_CACHE_HOME` and `R_USER_DATA_DIR` of another folder
- **THEN** the code does not have the two variables

## MODIFIED Requirements

### Requirement: A repair changes a recipe
`generate --repair <package>=<repair>` (repeatable) SHALL change the recipe that the run writes for the conda package `<package>`. `library:<rule>` SHALL add the conda-forge packages of the rule, as a rule of `SystemRequirements` does, also when the recipe has a published one. `package:<name>` SHALL add the R package to `Imports` of the package before the run resolves the closure, thus the package gets it in `host` and `run`, and the run writes a recipe for it as for each other dependency. `script` SHALL take only the requirements of the published recipe, as for a source with no R source archive. `data:<code>` SHALL change it as "The code of a repair runs at the end of the build" says. Another form of the value SHALL exit `2`. A repair SHALL have no effect, and SHALL be no error, when the run writes no recipe for the package, or, for `library` and `script`, the package is not compiled. `package:<name>` SHALL have no effect when neither the lock, an explicit source, nor an index has the package, or when `Depends` or `Imports` has it. `library:<rule>` SHALL have no effect when the table has no such library, or when the recipe without the repair has its packages in `host`, in any version. `script` SHALL have no effect when the published recipe brought neither a patch nor a script that names a file of its recipe directory. The report SHALL name each repair with no effect. With `--json`, only `repairs` of each package SHALL say it. `--repair` SHALL not go with `--sources`.

#### Scenario: A library for a package with a published recipe
- **WHEN** a run gets `--repair r-demo=library:liblzma`, and `r-demo` has a published recipe without this library
- **THEN** the recipe has the package of this rule in `host`, and the script of the published recipe

#### Scenario: An R package that DESCRIPTION does not name
- **WHEN** a run gets `--repair r-demo=package:r-extra`, and only the CRAN index has `extra`
- **THEN** `r-demo` has `r-extra` in `host` and `run`, and the run writes a recipe of `r-extra`

#### Scenario: The script of a published recipe goes away
- **WHEN** a run gets `--repair r-demo=script`, and the script of the published recipe copies `Makevars` into `src`
- **THEN** the recipe has the build command of the generator, no `Makevars`, and the requirements of the published recipe

#### Scenario: The recipe has the library with a version
- **WHEN** a run gets `--repair r-demo=library:liblzma`, and the published recipe has `xz >=5` in `host`
- **THEN** the recipe is the one without the repair, and the package has an empty `repairs`

#### Scenario: A repair with no effect
- **WHEN** a run gets a repair with a rule that the table does not have
- **THEN** the recipe is the one without the repair, the package has an empty `repairs`, and the report names the repair

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. It SHALL have `request`: the text of the argument of that flag, unchanged, or null when `root` is null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, `unmapped`, the rules of its `SystemRequirements` with no counterpart, `repairs`, the values of `--repair` that it took and each package that its `NAMESPACE` adds, in the same form, and `from_published`, the files of the recipe directory that the published script names and the patches. The document SHALL have `libraries`: for each rule of the table with a library, the headers, the names of `-l`, and the modules of `pkg-config` that its packages have. A header that only another package has SHALL not be there, also when an include of it shows that a source needs the library. The document SHALL have `known`, the conda name of each R package of the indexes that the run read and of `--lock`, and `reasons`, why each rule of an `unmapped` has no package. It SHALL have `lost_names`: for each package and each of its dependencies whose newest version lost a name, the `package`, the `dependency`, `newest`, `older`, the version that the run takes in its place or null, and `names`. `plan` makes the text from it, thus `report` SHALL not have this text. A package with a recipe SHALL also have `libraries`, the rules whose packages its recipe has in `host`. It SHALL have `unpacked`, the bytes of its unpacked source archive, or null when the source is a git tree, and `source`, the address of its source, for a git tree with `@` and the commit. Without `--json`, stdout SHALL not change.

#### Scenario: A GitHub root has the name of its DESCRIPTION
- **WHEN** a run gets `--github owner/Repo@<commit>` and `--json`
- **THEN** `packages` has `r-<package>` of its `DESCRIPTION` with its version, the root `github`, and the request `owner/Repo@<commit>`

#### Scenario: A root that the lock has
- **WHEN** a run gets `--cran <name>` for a package of `--lock` and `--json`
- **THEN** `packages` has the package with the version of its row, the kind `locked`, the root `cran`, and the request `<name>`

#### Scenario: The requirements of a recipe
- **WHEN** a run with `--json` writes the recipe of a compiled package with `Imports: dep (>= 1.1)`, `LinkingTo: headers`, and a requirement for CUDA
- **THEN** the package has `r-dep >=1.1` in `host` and `run`, `r-headers` in `host` only, and `cuda` in `unmapped`

#### Scenario: Two GitHub roots
- **WHEN** a run gets two `--github` roots whose packages have other names than the repositories, and `--json`
- **THEN** each package has the text of its own root in `request`

#### Scenario: The unpacked size of a source
- **WHEN** a run with `--json` writes the recipe of a package of CRAN and the recipe of a package of GitHub
- **THEN** `unpacked` of the first one is the size of its unpacked archive, and `unpacked` of the second one is null
