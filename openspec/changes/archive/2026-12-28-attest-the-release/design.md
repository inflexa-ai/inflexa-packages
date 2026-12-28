# Design

## A job of its own signs

The build runs code of many crates. If a job built and signed, this code would have the token, and it could sign any file at any commit with any content of the attestation. Thus `attest` has `id-token: write` and `attestations: write`, and it runs two pinned actions: `actions/download-artifact` and `actions/attest`. It has no checkout and no script.

The limit: `attest` signs what `build` uploads. Code of the build can thus change the binary that it builds, and code of a different job of the run can replace an artifact. The attestation proves the workflow and the commit, not that each crate is good. `subject-path` names each binary, thus no other file gets a signature.

## `publish` examines what it publishes

`needs: attest` stops the release when the signature fails. It does not prove that the attested bytes are the published bytes, because `publish` downloads the artifacts again. Thus `publish` runs `gh attestation verify` on its own copy of each binary, with the commit of its run and the literal identity of `README.md`. If the command of `README.md` would refuse a binary, no release is made.

## The identity and the commit are exact

`--repo` alone accepts each workflow of the repository, on each branch. `--signer-workflow` accepts `release.yml` on each branch. A person who can push a branch can change `release.yml` there. `--cert-identity` compares the complete identity, thus `.../release.yml@refs/heads/main` is the only signer.

An old binary has a correct attestation too. `--source-digest` with the commit of the release tag refuses it. `README.md` gives the two options in one command. `gh` takes an empty `--source-digest` as no check, thus the command stops when it does not get the commit.

`gh` compares bytes and not names: the attestation of a run is for all its binaries. A binary with the name of a different platform thus passes, and it usually does not start. `build` runs each binary on its own platform before the upload.

## The proof run

A release cannot run as a test. A temporary workflow on the branch had the job `attest` and the check of `publish` from `release.yml`, with four test files in place of the binaries. The only difference is the identity: the check had the one of the temporary workflow. [Run 52370813951](https://github.com/inflexa-ai/inflexa-packages/actions/runs/52370813951) gave these results with the `gh` of the runner:

| Case | Result |
| --- | --- |
| The four files, with the workflow, the branch, and the commit of the run | accepted |
| One changed byte | refused: `HTTP 404: Not Found` |
| One changed byte, with the bundle of the original file | refused |
| A file that nobody signed | refused: `HTTP 404: Not Found` |
| The identity of `release.yml` on `main` | refused, because a different workflow signed the file |
| The identity of the same workflow on `main` | refused, because the branch signed the file |
| The commit of the tag of 0.5.0 | refused: `expected SourceRepositoryDigest to be ...` |
| `--repo` or `--signer-workflow` in place of `--cert-identity` | **accepted**. Thus `README.md` gives `--cert-identity` |

The first release after this change is the first proof with `release.yml` on `main`. If the identity in `publish` is not correct, that release stops before the draft.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| A1 | Only `attest` can sign, and it runs no script and no code of the repository. Each action has a pin | `permissions` and `steps` of the jobs in `release.yml` | `scenario_only_a_job_without_code_of_the_build_can_sign_a_release` | K2, K5, K11, S2 |
| A2 | No release without a signature | `needs` and `if` of `publish` | the test of A1 | K1, S3 |
| A3 | Each published binary has the attestation that the command of `README.md` accepts | the step with `gh attestation verify` in `publish`, before the draft | `scenario_a_failed_signature_stops_the_release` runs the step with a `gh` that refuses one binary. The proof run has the real `gh` | K1, W1, S1 |
| A4 | A changed byte, a different workflow, a different branch, and a different release are refused | `--cert-identity` and `--source-digest` in `release.yml` and `README.md` | `scenario_a_failed_signature_stops_the_release` for `release.yml`, the test of A7 for `README.md`, and the proof run | K3, K6, K9, R15, W3, S4 |
| A5 | `SHA256SUMS` keeps its form | the step "Generate SHA-256 checksums" does not change | the diff | |
| A6 | A pull request that changes the pin shows which binary has which result | `CONTRIBUTING.md` | a person reads it | R3, K4, W4, S5 |
| A7 | The command of `README.md` stops when it does not get the commit of the release | `&&` and the test of an empty value in the command | `scenario_the_command_of_the_readme_needs_the_commit_of_the_release` takes the command from `README.md` and runs it | R14 |

### Access

| Caller | Action | Owner | Answer |
| --- | --- | --- | --- |
| `build`, `license-texts` | sign | the attestation store | no: the token can only read contents |
| `attest` | sign | the attestation store | yes, and it cannot write a release |
| `publish` | read attestations, make the release | the store, the releases | yes, and it cannot sign |
| `build`, `license-texts` | write an artifact that `attest` signs | the artifacts of the run | yes. This is the limit of the first part |
| A person who can push a branch | sign with a workflow on that branch | the attestation store | GitHub permits it. The identity has the branch, thus the command of `README.md` refuses it |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The binary in the artifact, in `attest`, and in `publish` | the artifact name in the run | `build` | a new run | none: A3 compares the bytes in `publish` |

### Concurrency

| Operations | Result |
| --- | --- |
| Two runs of `release.yml` | one after the other (group `release-inflexa-pkg`) |
| A second attempt after a failure in `publish` | the first attestation stays, and it is correct. If `build` runs again, `attest` signs the new bytes too |
| A run that signs and then does not publish | an attestation without a release. A person can download the artifact of the run, and its attestation is true. If no release tag has the commit, `--source-digest` refuses the file. If a second attempt of the same commit makes the release, the command accepts the files of the two attempts: it proves the workflow and the commit, not that the file is in the release. `SHA256SUMS` of the release has the published files |

Questions for the user: none.
