# Design

## Context

- `plan` solves `host` of each build before the first build. `HostSolver::solve` first pins each package of the lock. When this has no solution, it lets packages move, and a library can move too.
- A library that moves in `host` is wrong for the project: the build links a version that the project does not have.
- An earlier rule looked for the packages of a channel that exclude a library of the lock, from their metadata. Two review rounds found cases where this rule and the solver disagree: another build of the same version, a constraint that does not apply, an indirect need. Thus the solver decides here.
- Of 231 builds in 204 installs of the trials, 13 had a library in another version than the lock. Each of them has `LinkingTo: RcppGSL`, and each one failed.

## Goals / Non-Goals

**Goals:** a build links the libraries of the project, with as few more builds as possible.

**Non-Goals:** the second try after a failed build (#143), a change of the base or of the channels.

## Decisions

### 1. The solver gets the recipes as packages

A recipe is a planned record: its version, and its `run` requirements. The solve of `host` offers these records beside the packages of the channels, and pins each library of the lock. A solution names the recipes that `host` needs. No code compares requirements with versions.

The steps for one `host`. The other ones come only when the first one has no solution:

1. each package of the lock is pinned
2. find a maximal set of libraries that can stay, with all recipes offered. The first trial pins each library
3. find a minimal set of recipes for these libraries
4. find a maximal set of R packages that can stay too

A set is maximal when no other package can stay beside it. It is not always the largest set: the search starts from one solution of the solver. The largest one costs too many solves.

A library is each package of the lock that is no R package. The rule does not look at `r-base`, because each recipe has its exact version.

A library moves when neither a channel nor a recipe can keep it beside the other libraries that stay. The planned record of a recipe excludes another version of each library that the recipe names in `host` or in `run`, because its build links the version of the lock. The generator writes a library into `host` only.

### 2. The set of recipes is minimal

The solver prefers the higher build number, and then the package with the newer dependencies. A planned record has build number 0. Thus the solver can take the recipe where the package of the channel fits. This order is no proof that a build is necessary. Thus `solve` takes the recipes away again, by the same search that keeps the packages of the lock. Its first trial is the solve without a recipe. When this trial has a solution, `host` adds no build. The result is a minimal set: with one recipe absent, the other ones are not sufficient. It is not always the smallest set, because two packages can each solve a conflict, and the solver takes one of them.

### 3. A recipe that a host needs is one more build, and nothing else

The project never gets such a package: the lock does not have it. Thus `plan` solves the project one time, and only the solves of `host` run again. `lock` solves the project again, with the archives. It must get the same packages as `plan`, thus `plan.json` stores which builds the solution of a `host` added, and `lock` leaves them out. In an earlier form, `lock` offered them to the project, and the solver took a newer package of a channel that needs one of them. The requirements of the recipe are no requests. Its own `host` goes through the same steps, and takes them from the channels, or needs one more recipe.

A recipe is not offered when:

- its package is compiled and has a system requirement with no known package, because its build cannot work
- the lock has a package with its name, because the build can move this package of the project in silence

Each turn adds one recipe. A failure after it is the fault of this recipe: its own `host` moves a library, another `host` has no solution any more, or the builds have no order. This recipe leaves the offer, and the search starts again with no added recipe.

## Risks / Trade-offs

- [A recipe fails in the compiler, where the package of the channel has only headers] → the install stops with the failure of the build. #143 can take the package of the channel then.
- [The steps 2 to 4 and the turns cost solves] → only for a `host` with no solution in step 1. On hosted runners, all steps for one `host` of the eight packages took 0.3 to 3.6 s, with one recipe. A turn that adds a recipe solves each `host` again, and a turn after a recipe that cannot help starts with no added recipe. On small channels, a debug build took 0.6 s for 16 recipes that cannot help, and 5.0 s for 16 of them with 16 that can. Nobody measured many recipes with the real channels.
- [A recipe can name a `-devel` package in `host`, or get a library through another package] → the planned record does not exclude another version of this library. The package that uses such a build can then fail when it loads, as without the build. The case also needs a library that must move.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| H1 | A `host` that solves with the lock adds no build | step 1 of `HostSolver::solve` | `a_host_with_the_library_of_the_project_adds_no_build`, `a_host_with_the_library_of_the_project_keeps_its_packages_when_another_one_changes` | |
| H2 | The libraries of `host` that stay are a maximal set, with the recipes offered: no other library can stay beside them | `keep_most` of the libraries, and `query` | `a_build_links_the_library_of_the_project`, `a_host_without_a_solution_takes_a_package_from_its_recipe`, `a_package_that_only_a_package_of_a_channel_needs_comes_from_its_recipe`, `a_package_of_a_channel_can_exclude_a_library_that_it_does_not_need`, `a_package_that_no_channel_has_comes_from_its_recipe`, `a_library_that_must_move_does_not_move_another_one`, `a_recipe_behind_a_package_of_a_channel_gets_its_own_requirements` | K4, T9, C10, C13, R5 |
| H3 | The recipes of a `host` are a minimal set | `necessary_recipes` | `a_host_adds_no_build_of_a_package_that_the_channel_gives`, `a_constraint_that_does_not_apply_adds_no_build`, and the random test (`check_builds_for_hosts`) | K3, T10 |
| H4 | A build that a `host` adds links the libraries of the project, and no `host` has it beside another version of a library that its recipe names in `host` or in `run` | `has_libraries_of_lock` in `turn`, and `with_libraries` | `a_build_that_a_host_adds_links_the_library_of_the_project_too`, `the_message_is_about_the_request_when_no_recipe_can_help`, `a_host_does_not_mix_a_build_with_another_version_of_its_library` | R2 |
| H5 | A recipe that cannot help stops no install and no other recipe | `offered`, and the loop of `decide` | `a_recipe_with_an_unknown_requirement_does_not_stop_another_host`, `a_recipe_that_stops_another_host_does_not_take_a_good_recipe_away`, `a_package_of_a_channel_that_nothing_can_build_stays_in_host`, `a_package_of_a_channel_whose_build_needs_the_build_after_it_stays_in_host`, `a_recipe_that_cannot_link_the_library_of_the_project_does_not_stop_another_host` | K2, K10, C11 |
| H6 | The search ends | a turn adds a recipe of the offer, or the offer gets smaller | each test of H4 and H5 | T11 |
| H7 | An error that is not the absence of a solution stops the install | the outer `Result` of `solve` and of `turn`. Only a value of `Turn` takes a recipe away | the types | K8 |
| H8 | The message is about a package of the request, not about a build that a `host` added | `decide` returns an error of `turn` only with no added recipe | `the_message_is_about_the_request_when_no_recipe_can_help` | |
| H9 | A recipe that a `host` needs, and what this recipe needs, move no package of the project | the one solve of the project in `decide`, and `offered` | `a_host_does_not_build_a_package_that_the_project_has`, `a_build_that_a_host_adds_moves_no_package_of_the_project` | K1, C12 |
| H10 | The needs of an added recipe are no requests: they come from a channel, or from a recipe that its `host` needs | `decide` adds the recipe to the builds only | `a_build_that_a_host_adds_takes_its_own_needs_from_the_channel` | K1, K2, K3 |
| H11 | `plan` and `lock` solve the project with the same builds, and a build that the solution of a `host` added is in neither solve | `Plan::for_hosts`: `plan` writes it, `lock` reads it | `the_project_does_not_get_a_build_that_only_a_host_needs` | R1 |

### Copies

| Copy | Writer | Reader | Staleness |
| --- | --- | --- | --- |
| `for_hosts` in `plan.json`: the builds that the solution of a `host` added | `plan` | `lock` | None. It lives for one install |

### Concurrency

| Pair | Result |
| --- | --- |
| two installs of one project | Each one has its own `.install-<id>/`. `activate` permits one of them, as before |
| two turns of one `plan` | One after the other. A turn writes no file |

## Open Questions

None.
