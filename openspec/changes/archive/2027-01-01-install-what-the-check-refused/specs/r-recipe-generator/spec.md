## MODIFIED Requirements

### Requirement: The generator writes a script that makes no tarball of R
Each script that the generator writes SHALL install the package with `R CMD INSTALL .`, for a run for a user and for the catalog. It SHALL not have `--build`, because `rattler-build` makes the archive from the installed files and no step reads the tarball of R. Before this command, the script of a package with a `src` folder from a git repository SHALL delete `src/*.o` and `src/*.so` of the package, because `make` takes a compiled file that is there. A script that the recipe takes from a published recipe SHALL stay as it is, also with `--build`.

#### Scenario: A package in a subfolder
- **WHEN** a run gets `--github owner/repo/pkg`, and `pkg` has no `src` folder
- **THEN** the script of the recipe is `cd pkg && R CMD INSTALL .`

#### Scenario: A repository with compiled files
- **WHEN** a run gets `--github owner/repo/pkg`, and `pkg` has a `src` folder, for example with `RcppExports.o` of another machine
- **THEN** the script of the recipe is `cd pkg && rm -f src/*.o src/*.so && R CMD INSTALL .`

#### Scenario: A package with a published script
- **WHEN** a compiled package takes the `build.sh` of its published recipe, and this file has `R CMD INSTALL --build .`
- **THEN** the recipe has `script: {file: build.sh}`, and the text of `build.sh` does not change
