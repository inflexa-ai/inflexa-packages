# Design

## Context

- The repository is public, thus each log and each run summary is public.
- GitHub prints the `env` of a step and the inputs of an action. It replaces the value of a secret with `***`, but not a value that only contains a part of the secret, for example the name of the role in an error of S3.
- `aws-actions/configure-aws-credentials` prints `Authenticated as assumedRoleId <id>` after each success (read in the source of the pinned commit). `mask-aws-account-id` does not mask this id. IAM shows the ARN of a role for its unique id, when the id is in a trust policy of any account.
- The bucket is write-once for this workflow: the role has no right to delete.

## Goals / Non-Goals

**Goals:** one dispatch on `main` builds, publishes, and accepts the image, and its log names no internal part.

**Non-Goals:** the integration in other repositories, a public download of the image, the speed of an install, a check that only tested files go public.

## Decisions

### 1. `publish.sh` takes the role itself

One request for the OIDC token and one `aws sts assume-role-with-web-identity` replace the action. The credentials stay in one process, and no later step has them. The alternative was a mask for the id of the role, but the action prints the id in the same step that gets it.

### 2. The log has a list of what it can hold, not a list of what it hides

`publish.sh` prints the operation, the error code, and the key. The text of the AWS CLI stays in a file that the script deletes. A list of names to hide would miss the next form of a name. The cost: a person sees `PutObject: AccessDenied`, not the policy that denied it.

### 3. The acceptance takes the image from the run, not from the bucket

`publish.sh` compares the checksum that the bucket stores with the image that `build` exported. `acceptance.yml` compares the SHA-256 of its image with the same export. Thus the two have the same bytes. A download from the bucket would give the role to a job that runs the code of all packages.

### 4. The acceptance runs after the publication

Issue #10 asks for the published image. A version is the SHA of a commit, thus a version that fails is never repaired: the correction is a new commit with a new version. A consumer takes a version only after its run is green.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| L1 | No log of a publication names the bucket, the account, the role, or the region, or holds a credential | `aws_error` in `scripts/base-catalog/publish.sh` | `test.sh`: "no log of a publication names ..." on the logs of all its publications | K1, K2, K3, T20 |
| L2 | The names come only from secrets, thus GitHub masks them. They are secrets of the environment. GitHub also takes a secret of the repository or the organization with the same name when the environment has none: it has the same mask, and only this environment gives the job the role | job `publish` of `base-catalog.yml` | none: a review of the workflow, and the first publication | C19 |
| L3 | A name with no value from a secret stops `publish` before the download | step "Check the secrets of the environment" | none, as L2 | C19, K15 |
| L4 | Only the job `publish` can take the role, and only `publish.sh` has its credentials | `permissions` of the job, `assume_role` in `publish.sh` | `test.sh`: the fake refuses a request without the credentials of the role, and an answer in another form | K1 |
| L5 | An error of the role or of the token stops before the first request to the bucket | `assume_role` in `publish.sh` | `test.sh`: "a role that does not trust the job ...", "a job without the right to a token ...", "a refused request for the token ...", "an answer without a token ..." | K4, K13, K14, C20, T21 |
| L6 | Only an absent object is `to publish`. Each other answer stops before the first write | `stored_sha256` in `publish.sh` | `test.sh`: "a bucket that denies a read ...", "a bucket that gives no answer ...", "a role without s3:ListBucket ..." | K5 |
| L7 | A stopped publication completes with the same files | the states `already published` and `to publish` in `publish.sh` | `test.sh`: "the publication after a refused write ..." | |
| L8 | The acceptance runs on the bytes that `publish` put into the bucket | step "Mount the base catalog image" of `acceptance.yml` | trial runs: the step with the real image, and with another SHA-256 on the two platforms (the job stops before the mount). No test runs on each pull request | K8, K10 |
| L9 | With the image, an absent library fails the run | `scripts/acceptance/run.sh`: no `--python-waits` with `--base`. `acceptance` gets a SHA-256 for each architecture, because `publish.sh` stops without one | trial run: 0 `WAITS` | K10 |
| L10 | `acceptance` has no secret and no role | `acceptance.yml`, `permissions: contents: read` | none: a review of the workflow | |
| L11 | A write never replaces an object that is there, also when it appears between the two phases | `--if-none-match '*'` in `publish.sh` | `test.sh`: "a key that appears ...", "a key of a SHA-256 file that appears ..." | K6 |
| L12 | `publish.sh` deletes its work directory, with the token and the text of the AWS CLI, at each end of the script | `cleanup` in `publish.sh` | `test.sh`: "no publication leaves its work directory ..." | K16 |
| L13 | After each write, the bucket stores the checksum of the file, or the script fails | the read after the write in `publish.sh` | `test.sh`: "a stored checksum that differs ...", "a stored checksum of the SHA-256 file that differs ..." | K17 |

### Access

| Caller | Action | Data | Answer |
| --- | --- | --- | --- |
| Pull request, fork, push | publish | bucket | no: `publish` runs only for a dispatch on `main` |
| Dispatch on another branch | publish | bucket | no: the condition of the job, and the environment |
| Dispatch on `main` | write a new object below `base-catalog/` | bucket | yes |
| Dispatch on `main` | overwrite or delete an object | bucket | no: `--if-none-match`, and the role cannot delete |
| `acceptance` | read the bucket | bucket | no: it has no role |

The role needs `s3:PutObject`, `s3:GetObject`, and `s3:AbortMultipartUpload` on `base-catalog/*`, and `s3:ListBucket` on the bucket. Without `s3:ListBucket`, S3 gives `403` for an absent object, thus `publish.sh` writes nothing and names the right.

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| Image in the artifact of the run | run and architecture | `build` | expires after one day | none: each reader compares the SHA-256 |
| Image in the bucket | version and architecture | `publish` | never, write-once | none |

### Concurrency

| Pair | Result |
| --- | --- |
| Two dispatches of one commit | The jobs `publish` run one after the other. The warm caches of two builds differ, thus the second one stops with "other bytes" before the first write |
| Two dispatches of two commits | Two versions, no common object |
| A second run of the failed job `publish`, within one day | The artifact is the same, thus it completes the version |
| A second run after one day | The artifact is gone, thus the job stops at the download. A new commit gives a new version, and the incomplete version stays without a consumer |
| A second run of a failed `acceptance` after one day | The artifact is gone, thus the job stops at the download. The version is in the bucket with no green run, thus no consumer takes it. A new commit gives a new version |
| Three dispatches | GitHub keeps one job that runs and one that waits in a concurrency group, and cancels an older one that waits. A `build` that GitHub cancels publishes nothing. A `publish` that GitHub cancels in this way did not start, and a second run of it within one day publishes |
| The weekly run and a dispatch | The jobs `build` of one architecture run one after the other. The weekly run publishes nothing |

### What no trial can show

The trials use MinIO and a fake of the token service. The green suite on the image of the two platforms ran with the `inflexa-pkg` of #154 in the images of an install. With the images 0.5.0, the install case `packages` fails. That trial ran before the last change of `acceptance.yml`: the final file ran only with a stub of the suite and a small image. Only the first dispatch on `main` shows the OIDC token, the trust and the rights of the role, S3, and the self-hosted builders. The issues #9 and #10 stay open until that run is green: `publish` prints `published` for each object, and `acceptance` has 0 `FAIL` and 0 `WAITS` on the two platforms.

### Questions for the user

None.
