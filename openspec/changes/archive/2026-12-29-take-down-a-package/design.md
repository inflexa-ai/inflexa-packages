# Design

## One list, for the block and for the deletion

`takedowns.toml` has one row for each package: the conda name, the reason, and the path of each public `.conda` file. The name blocks the package in the catalog and in each publication. The paths are the exact deletion. The source beside each archive follows from its path. A person deletes the row when a new review clears the package.

A row for each package that needs a removed one is necessary, because its files are public too. The script stops when a package outside the list needs a listed one.

## The bucket is the truth, not the index

A file can be public with no index that names it, for example in an old test prefix, or after a stopped publication. Thus the script reads the list of the complete bucket first. It stops at each file of a listed package that the row does not name. The index run of the deletion makes each archive of the target public, thus the script also stops when the target has an archive that its index does not name.

A transfer that did not end gives the status 000, and is never an answer. The list of the bucket is complete only when the store says so, and each page has its closing element.

Limit: an old test prefix can have a package that needs a listed one and has no row. Its take-down then stops. Such a package needs a row too, or a person deletes the prefix.

## Approval of the exact files

A deletion has no way back. Thus a run without a digest prints what the bucket has, and one SHA-256 for each target. This digest is the one of the keys that `takedowns.toml` gives for the target, with the test prefix. It is not the one of the files that are there, because a run that stopped must continue with the same approval. A changed list, or another target, has another digest.

## The archive first, then the index

`rattler-index` makes the index from the bucket: an archive that is there goes into the index, and the entry of an absent one leaves it (measured with the locked 0.34.12). The script deletes the archives, then the sources, then it writes the index.

The other order needs a second program that writes the index. When it stops between the two steps, the archive is still in the bucket, and the next index run makes it public again. With the archive first, a stop leaves an index that names an absent file. An install of this package then fails with a message, and the same run continues, because a deletion of an absent object succeeds.

An archive goes before its source, thus no package is visible without its source.

## The cache of Cloudflare

The public address can give a deleted file from the cache for days. No job has the right to purge it, and this change adds no secret for it. The last job prints each URL of the target, and a person purges all of them. The job then gets each URL, and fails until each one answers 404. This check is a sample: each data center of Cloudflare has its own cache, and the job asks one of them. Thus the purge is necessary also when the job passes.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| T1 | The catalog (`r-lock.json`, `python-recipes/`, the conda records of `pixi.lock`) has no package of the list | `takedowns.rs`: `check`. The test suite and the plan of `packages.yml` run it | `no_part_of_the_catalog_has_a_package_of_a_row`. `catalog_integration.rs`: the files of the repository. `packages_workflow.rs`: the order | |
| T2 | No publication and no promotion writes an archive of a listed package | `takedowns.rs`: `refuse_archives`, from `verify-manifest` in phase 1 of `publish.sh` | `a_publication_with_an_archive_of_a_row_is_refused`. `test.sh`: no request to the store | |
| T3 | A deletion takes exactly the approved keys | `take-down.sh`: the comparison before the first deletion | `test.sh`: `take_down_stops`, with no digest and with the digest of another target | |
| T4 | The list is complete for the target | `take-down.sh`: `list_bucket` takes only a complete list of the bucket. `takedowns.rs`: `search`, on this list, and `check_dependents`, on `repodata.json.zst` of the store | `the_search_finds_each_file_below_each_prefix`, `a_package_that_needs_one_of_a_row_stops_the_run`. `test.sh`: a list with two pages, half of a list, and an answer that is no list. `only_a_complete_list_of_the_bucket_is_read` | K2, F2, S1, S2, F6, R1 |
| T5 | A stopped run can continue | `take-down.sh`: the digest does not depend on the files that are there, and a deletion of an absent object succeeds. After a comparison that failed, the next run does not show the difference again, and the message tells it | `test.sh`: a refused source, a refused index, then the same run | K6 |
| T6 | After the run, no index names the package, and each other package is in the index with the same SHA-256 | `takedowns.rs`: `compare_indexes` | `the_index_loses_the_packages_of_the_rows_and_no_other` | |
| T7 | A run changes one target only | `take-down.sh`: each key starts with the prefix of the target. `dag_common.rs`: no test prefix has the name `production` | `test.sh`: the other prefix has its packages after a run on a test prefix, and after one on production | F4, K18 |
| T8 | The generator has no patch for a package that the catalog does not have | `sysreqs.rs`: `override_for` | `each_patch_belongs_to_a_package_of_the_catalog` | K5 |
| T9 | The index run makes no other package public | `takedowns.rs`: `check_not_indexed`, before the first deletion. `take-down.sh`: `stored_index` stops at a `repodata.json` without its `repodata.json.zst`, and a target without an index gets none | `an_archive_without_an_index_entry_stops_the_run`. `test.sh`: `dag-late`, `ci-smoke/half`, `ci-smoke/bare` | K3, F3 |
| T10 | The public address gives no file | A person purges each URL of the target. `check-taken-down.sh` prints them in each case, and asks one data center for each file | `only_http_404_says_that_a_file_is_gone`. `test.sh`: `check_taken_down` | K1, K10 |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| A pull request, or a branch | The deletion | The channel | No. The job needs `main` and the environment `r2-publish` |
| A person who can dispatch, with no digest | The list of the files | Public | Yes |
| A person who can dispatch, with the digest | The deletion of these files | The channel | Yes, after the approval of the user for this list |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The object in the bucket | the key | `publish.sh` | `take-down.sh` | none |
| The index | the subdir | `rattler-index` | the index run after the deletion | about 60 seconds, in the cache |
| The cache of Cloudflare | the URL | Cloudflare | a person purges it | days without the purge. The last job sees one data center only |
| The files of a test prefix | the prefix | `publish.sh` | one run for each prefix | without it, they stay public. T2 stops their promotion |
| An artifact of a workflow run, for example a base image | the run | GitHub Actions | the end of its retention | at most 5 days for the ones that exist now |
| A published base image | the tag and the digest | `base-catalog.yml` | none in this change | none exists: no version of the image is published (2026-12-29) |
| An environment or a cache of a user | the machine | the user | none | no end |

### Concurrency

| Operations | Result |
| --- | --- |
| A take-down and a publication, a promotion, or an index run | One after the other (group `packages-r2-publish`) |
| A publication that planned before the take-down merged, and starts after the deletion | `packages.yml` checks out its own commit, thus T2 reads the old list. The run writes the package again. README.md tells that no run from an older commit can be active, and that nobody starts one again. The last job sees the file only if the publication ended before it |
| Two runs of the same take-down | The second one deletes nothing and writes the same index |

Questions for the user: none. The order, the files of each test prefix, and the purge by a person are decided (2026-12-29).
