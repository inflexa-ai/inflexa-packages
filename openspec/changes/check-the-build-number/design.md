# Design

## The inputs of a package

The check compares the files that this repository has for one package, and builds nothing:

- the source and the published recipe of its row in `r-lock.json`
- `<name>.patch` in `crates/inflexa-r-recipes/src/sysreqs/`
- each file of its folder in `python-recipes/`

The patches are the usual way to correct an R package: the first correction, `r-preprocesscore`, changes nothing else. Without them, the check would not see it. The file name of a patch gives the package. A test of the generator makes sure that `override_for` obeys this. A patch whose name is not a package of `r-lock.json` stops the check, else a wrong name would hide the package. This stop is only for the repository and not for the base, because a pull request can repair the base.

The check compares bytes, also for a comment of a `recipe.yaml`, because a published package holds its recipe.

## The base is a folder

`--base` takes a checkout, not a commit. The command reads the two repositories with the same function and starts no `git`. CI makes the folder with `git worktree` from the first parent of the merge commit. `pull_request.base.sha` can be older than this parent, and then a change of `main` would look like a change of the pull request.

## The number of the base, not of the channel

The number must be higher than the one on the base branch. The channel can have a lower one, for example before the first publication. Then the check asks for a number that is not necessary, and this does no harm. An answer of the channel would make each pull request depend on the network, and on a publication that occurs at the same time.

## A changed source

`promote.sh` takes one source for one name and version. Thus a higher number is not sufficient for a public package whose source changed, and the error tells it. The check does not refuse the higher number, because a package that is not public can keep its version.

The `tag` of a `[[github]]` row is no input: `lock` reads it, and the recipe has the commit. The Bioconductor release of the lock is no input: it gives only a folder of the URL, and the sha256 of the row pins the bytes.

## Limits

- A change of the generator that is not a patch: `script_env` and the other fields of `override_for`, `rules.json`, and the code. It can change many recipes. No published package gets it without a row.
- A change of only the dependencies of a row. They come from the source archive, thus they change alone only by hand or with the code of `lock`. Such a code can change many rows at the same time.
- `lock --update-all` takes the newest published recipe of each package, also when the version stays. Each of these packages then needs a number, or its old row. `README.md` tells it.
- A package that goes back to a version that is already public, or that comes back after its removal. The check compares only two commits, thus it passes, and the plan builds nothing.
- The base commit is read with the code of the pull request. A pull request that makes the format of `r-lock.json` or `corrections.toml` on the base invalid must change this check too.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| N1 | A package with other inputs and the same version has a higher number than on the base | `corrections.rs` `check_changes` | `a_changed_recipe_has_a_higher_number` | E4 |
| N2 | Each input that belongs to one package counts: the source and the published recipe of the row, the patch, the folder | `corrections.rs` `read_inputs` | the same test, one case for each input | D26, E10, E13 |
| N3 | A patch belongs to a package of the lock, or the check stops | `check`, and for the name `override_for` | the same test, `a_patch_for_no_package_can_go_away`, and `each_patch_file_has_the_name_of_its_package` | E2, E8, 25 |
| N4 | A new package, a new version, and an equal package pass | `check_changes` | the same test | E1, E9 |
| N5 | One run names each package | `check_changes` | `a_run_names_each_changed_recipe` | |
| N6 | Each pull request to `main` runs the check against the first parent of its merge commit | `ci.yml` | `ci_compares_each_pull_request_with_its_base`, and a red run and a green run of this pull request, after #173 is on `main` and it targets `main` | E12 |

No access, copy, or concurrency table: the check reads two folders and writes nothing.

Questions for the user: none. The patch is part of the approved check, because it changes the recipe. The dependencies of a row are not.
