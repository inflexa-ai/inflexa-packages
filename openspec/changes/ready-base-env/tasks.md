# Tasks

## 1. The layer

- [x] 1.1 Tests of `materialize --base` through the command: an install that adds (compared path by path with the complete environment), each case with no layer, a package of `pkg-cache/` on another file system, and the PROJ link.
- [x] 1.2 One function decides before the first write, and `materialize` writes only the new packages. The base packages get no check of their cache.

## 2. The steps

- [x] 2.1 Tests of `install layer` and `install check --ready`: the same answers as with the complete environment, a mount of one layer, a record too many, a named environment, and the layer of an analysis.
- [x] 2.2 `layer` and `check` take the environments from one function. `check --ready` compares the prefix with the lockfile, and changes nothing in it.

## 3. The script

- [x] 3.1 Cases of `scripts/project-install/test.sh` with real packages and `base-env/`: an add, a move, a real refusal of Docker, an image without the step, a package that does not load, a package that writes into its prefix, and Ctrl-C.
- [x] 3.2 `scripts/project-install.sh` checks on the ready base first, and this way can only pass.

## 4. Documents and proof

- [x] 4.1 `README.md`, and `ARCHITECTURE.md` with the contract for an analysis.
- [x] 4.2 Measure on a hosted runner as uid 1000, with a cold cache: `lubridate` below 5 s, a move, and a removal, and the same result as with the complete environment on the packages of the pilot.
