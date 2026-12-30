# Data of an R package

## Why

Some R packages get their data from the network at the first use. `msigdbr` gets the gene sets from zenodo.org, and `STRINGdb` gets a species from string-db.org (#196). A session has no network. Thus the two install, load, and then fail in the first analysis. Nothing in the install says so.

## What Changes

- `--data r-<name>=<R code>` runs the code of the caller one time, at the end of the build of the package, with the network. The files that the code writes below its home folder become a part of the archive of the package.
- The last check runs the same code again, with a copy of these files as home folder and with no network. When it fails, the install fails, and the project does not change.
- A person confirms the license of the data one time for each code and each version of the package, because another version can get other data.
- The project keeps the code as a repair of the package: a new version of the package runs it again, and the code and the data leave with the package.
- An install that takes the package from a channel would lose the data. It stops and names the ways out.
- After a plain request, the result names each requested R package whose functions name a cache folder and a download, with the arguments of the install that gets the data.
- A session copies one folder into its home folder at its start.

## Impact

- Specs: `pkg-install`, `pkg-json-results`, `r-recipe-generator`. Code: `crates/inflexa-pkg`, `crates/inflexa-r-recipes`, `scripts/project-install.sh`.
- `planned` has one more field for each build, `source`.
- An install without `--data` builds and checks as before. For each install with a new requested R package, the last check starts R one time more, for some seconds.
- A consumer of a generation gets one new duty: the copy at the start of a session.
