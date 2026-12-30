# A `Remotes` entry can name a subfolder

## Why

`cole-trapnell-lab/monocle3` does not install: "no source gives these R packages: bpcells". Its `Remotes` field names `github::bnprks/BPCells/r`. The generator knows neither `github::` nor a subfolder in this field, although `--github` takes a subfolder. Of 740 R tools on GitHub, 17 have such an entry (#196).

## What Changes

- The generator reads an entry of `Remotes` with the parser of `--github`. The second parser and its type are gone.
- Two subfolders of one repository are two sources.
- The report and the errors name the subfolder of a GitHub package. The `[[github]]` entry that `lock` prints has it too.
- An entry whose ref is gone gives no source, and another entry of the same repository can give the package. Before, it stopped the run, also when the run did not need it.
- A later round can take a package that an earlier round read and did not need.
- A package in a subfolder that names its license file builds and ships the text, from the subfolder or from the root of the repository. Before, `rattler-build` looked only at the root and stopped after the compile.

## Impact

- Specs: `r-recipe-generator`, `r-source-lock`. Code: `crates/inflexa-r-recipes`.
- The generator reads `Remotes` only when a package is in no index and in no other source. Thus a run that needs no entry does not change.
