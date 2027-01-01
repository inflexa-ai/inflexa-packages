# Design

Measured with `satijalab/seurat` (2027-01-01): the commit of a reference 0.7 s, the fetch of one commit 0.6 s and 128 KB (17 MB and 2.3 s with all files), the first read of a file 0.6 s, a short commit 1.6 s and 5 MB. The commits of `apache/arrow` take 5.8 s and 16 MB.

| Rule | Place | Test |
| --- | --- | --- |
| R1. No code names the API of a host | `git.rs` is the one reader of a repository, `fetch.rs` gives it the address | each test of `tests/git.rs` reads a local repository through `HttpFetch`. By hand: the hosts of real runs |
| R2. A ref is the complete name of a reference, in the order of `git rev-parse`. A ref that starts with `refs/` is this name only. An annotated tag gives its commit. The tag of a catalog entry is asked as `refs/tags/<tag>` | `git.rs`, `commit_of` | `a_reference_gives_exactly_its_commit`, `a_branch_with_the_name_of_an_absent_tag_is_not_the_tag`, `a_moved_tag_is_refused` |
| R3. A short commit (7 to 39 digits) that is no reference is the start of one commit of a branch or a tag | `git.rs`, `complete_commit` | `a_short_commit_names_one_commit_of_a_branch_or_a_tag` |
| R4. One fetch for each repository and commit in a run | `git.rs`, `fetched` | `a_commit_is_fetched_one_time` |
| R5. What is not there is no network error. `408`, `429`, `5xx` but `501`, a lost connection, and an answer that stalls for 15 s get 4 attempts. A command at its limit of 60 s gets no other attempt, because a killed `git` leaves its lock files and its helper. Each other status, a refused certificate, and a full disk get one | `git.rs`, `Refusal` | `a_host_at_its_limit_gets_four_requests_and_a_refusal_gets_one`, `a_host_that_does_not_answer_ends_the_run`, `a_github_root_that_is_not_there_is_an_error_of_the_request`, the unit test of `Refusal` |
| R6. `git` asks for no password, and uses no configuration, key, or password of the user. `git` looks for no repository above its folder. The system configuration stays, because it names the certificates of the provisioner image | `git.rs`, `run_without_limit` | `the_configuration_of_the_user_changes_no_request`. By hand: a repository that is not there ends at once |
| R7. No text of a person or of a package becomes an option of `git`. The address and the ref have a rule of their characters, each command has `--` before the address, each name that `git` gets starts with `refs/` or is `HEAD`, and a commit is 40 hex digits | `fetch.rs`, `parse_github_ref`, and `git.rs` | the tests of `parse_github_ref`, `a_ref_cannot_be_an_option_of_git` |
| R8. Each read from `git` has a limit of its bytes, and each command a limit of its time. The objects that a fetch stores have only the limit of the time | `git.rs`, `GitCommand` | `a_file_over_the_limit_is_refused`, `a_host_that_does_not_answer_ends_the_run` |
