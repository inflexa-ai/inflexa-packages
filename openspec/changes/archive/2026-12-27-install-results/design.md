## Context

- `plan` reads `project.toml` of the active generation, takes the removals out, and puts each request in. `ProjectFile` gives the normalized name of each request, and `plan` uses it only to refuse two requests for one package.
- For an R package, `plan` learns the name from `inflexa-r-recipes generate --json`. The report has only the flag (`root`: `cran`, `bioc`, `github`). With two `--github` requests, nothing tells which repository gave which package.
- `activate` refuses an install in two places: the active generation is not the one that `plan` read, or the rename finds the folder of the other install. Each one gives `PkgError::Install`, which has the class `io`.

## Decisions

**1. `requests` of `planned` has one entry for each request**, in the order `--conda`, `--pypi`, `--tool`, `--cran`, `--bioc`, `--github`, and inside of one flag in the order of the command line. `clap` does not keep the order between two flags. The fields `environment`, `section`, and `name` are the ones of `removed` in `activated`.

```json
{
  "flag": "github", "request": "me/Demo@abc",
  "environment": "default", "section": "conda", "name": "r-demo",
  "value": "r-demo ==0.2", "replaces": "r-demo ==0.1"
}
```

**2. `flag` is necessary.** `--conda demo --cran demo` gives two entries with the same text and the same section. Without `flag`, a caller cannot tell them apart.

**3. `value` and `replaces` are the entry of `project.toml` as text**, from `ProjectFile::requests()`, which `--remove` already uses in its messages. Thus an earlier value is a text that `--conda`, `--pypi`, or `--tool` takes again. `replaces` is null when the active generation has no request for the place. With the same value, `replaces` is equal to `value`: the request did replace one, and the caller sees that nothing changed.

**4. `replaces` compares with the active generation, before the removals of the same install.** `--remove polars --pypi 'polars >=1'` on `pypi:polars` gives the earlier value. A request for another section (`--remove conda:polars --pypi polars`) replaces nothing, and `removed` of `activated` names the one that left.

**5. The generator gives the text.** `packages[].request` is the text of the argument that `root` names, or null. Not chosen: to compute `r-<name>` for CRAN and Bioconductor and to guess for GitHub. That is a second owner of the name, and it does not solve two GitHub requests. When a request of the command line does not have exactly one package in the report, or a root has no request, `plan` stops with an error. It never omits an entry.

**6. `PkgError::ProjectChanged` gives the class `project-changed`, with the exit code `1`.** The class now comes from the error, not from its exit code. The message does not have the number of the active generation, because a third install can change it before the message is there. Not chosen: a new exit code. The issue asks for the class only.

## Limits of the facts

- The entry of a GitHub package has the version, not the commit. Two commits with one version give the same `value`. A caller sees the difference in `request` only when it names the commit, because a branch can move, and `changed` of `activated` names the other archive.
- `project-changed` says that the active generation is not the one that `plan` read, thus a new run is correct. This is also true for an `activate` that runs again after its own rename, for example after a loss of power between the rename and the end. The new run then makes one more generation with the same requests. When the install had a `--remove`, the new `plan` can stop with exit code `2`, because the request left already. The same is true when another install removed the request. It does not stop when the active generation has a request in this place again, for example after `--remove dep --conda 'dep >=2'`.

## Responsibility map

The paths are in `crates/inflexa-pkg/src/`, and the tests in `crates/inflexa-pkg/tests/install.rs`, if the table names no other place.

| Field | Source | What gives it |
| --- | --- | --- |
| `flag` | the list of `Requests` that has the request | `plan` |
| `request` | the argument of the command line, unchanged. For R: `packages[].request` of the generator, compared with the arguments | `plan`, the generator |
| `environment` | `--env`, else `default`, or `tools` for `--tool` | `RequestPlace` |
| `section` | `conda` for `--conda`, `--cran`, `--bioc`, `--github`, else `pypi` or `tool` | `RequestPlace` |
| `name` | the normalized key in `project.toml`. For R: `packages[].name` of the generator | `ProjectFile::request_*`, the generator |
| `value` | the project after all requests of this install | `ProjectFile::requests()` |
| `replaces` | `project.toml` of the active generation, before the removals | `ProjectFile::requests()` |
| `error.class` = `project-changed` | the number of the active generation, and the rename | `activate` |

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | Each request of the command line has exactly one entry, for each flag, with and without `--env`, and each root of the generator has one request | `install/plan.rs` (`Asked`, `generate_recipes`) | `scenario_each_kind_of_request`, and `World::plan` compares each successful plan of the tests | K1, 121-1, S1 |
| R2 | `environment`, `section`, `name`, and `value` of an entry are the ones of `project.toml` of the new generation | `project.rs` (`request_*`, `requests`) | `scenario_each_kind_of_request`, and `World::plan` compares each successful plan of the tests | |
| R3 | Each entry of R has the text of its own request, also with two repositories and a package that the base has | `inflexa-r-recipes/src/generate.rs` (`ad_hoc_closure`), `install/plan.rs` (`generate_recipes`) | `scenario_two_repositories`, `scenario_a_report_that_does_not_name_each_request`, and in `inflexa-r-recipes/tests/lock.rs` `each_github_root_has_its_own_request` and `the_json_report_has_each_package_of_the_closure` | K1, K2, S2 |
| R4 | `replaces` is the value of the active generation for the same place, or null. The same name in another section or environment is no replacement | `install/plan.rs` (`of_active`) | `scenario_a_request_replaces_an_earlier_one`, `a_request_for_another_section_replaces_nothing`, `another_source_of_an_r_package_replaces_the_earlier_request`, `a_pypi_request_and_a_tool_replace_the_earlier_ones`, and `World::plan` compares each successful plan with the active generation | K3 |
| R5 | `plan` changes no generation, thus a caller can stop after it | `install/plan.rs` (`plan`) | `scenario_each_other_step_leaves_the_list_of_generations` | |
| R6 | Each stop because of another generation has the class `project-changed`, and no other failure has it | `output.rs` (`ErrorReport::from`), `install/activate.rs` | `scenario_two_installs_from_one_generation`, `the_rename_refuses_a_generation_that_another_install_made`, and the class `io` in the test of a result that is not for these bytes | 121-2 |
| R7 | After `project-changed`, the same new requests with a new id succeed, and the packages of the two installs are there. A `--remove` can find no request any more (see the limits) | `install/activate.rs` (`activate`) | `scenario_two_installs_from_one_generation` | |
| R8 | The lock of an install does not change: only results change | the order of the solves in `install/plan.rs` | the existing tests of the locks | |

Copies: `requests` is only in the result. `plan.json` does not have it, thus no later step can disagree with it.

Concurrency: two `plan` from one generation give the same `replaces`. The second `activate` stops with `project-changed`, and its new `plan` reads the generation of the first one, thus `replaces` then has the value of the first one.

Access: no new caller and no new file.

Decided (2026-12-27): `flag` and `value` stay, the exit code is `1`, and `replaces` has the value also when it is equal. There is no open question.
