## REMOVED Requirements

### Requirement: The workflow
**Reason**: It took the role, the bucket, and the region from repository variables, which GitHub prints into the public log.
**Migration**: The requirement "The workflow builds, publishes, and accepts the image" replaces it.

## MODIFIED Requirements

### Requirement: One-time publication with multipart images
The repository SHALL provide `scripts/base-catalog/publish.sh --role <arn> --bucket <name> --directory <dir> --version <version> --sha256 <arch>=<sha256>... <arch>...`, which SHALL need the AWS CLI and a GitHub job with `id-token: write`. Before the first request to the bucket, it SHALL assume the role with the OIDC token of the job, and it SHALL keep the credentials in its own process, and SHALL delete its work directory, which holds the token, at its end. It SHALL exit with code `2` when an architecture has no `--sha256`. For each architecture it SHALL take the two named files `base-catalog-<version>-<arch>.sqfs` and its `.sha256`, never another file of the directory. Before the first write, it SHALL make sure of each pair: the image is there, it is not empty, it has at most 10000 parts of 134217728 bytes, `sha256-file.sh` passes for it, and `--sha256` gives 64 hexadecimal digits for that architecture. In the first phase, one read of each image SHALL give its sha256, the SHA-256 of each part, and its composite value, and that sha256 SHALL be the value that `--sha256` gives (the value that `build` exported).

The value of a SHA-256 file SHALL be its SHA-256 in base64. The value of an image SHALL be the composite SHA-256 of S3 for parts of 134217728 bytes: the base64 of the SHA-256 of the concatenated binary SHA-256 of each part, then `-` and the count of parts. For each file it SHALL read the SHA-256 that the bucket stores for `base-catalog/<file name>`, with the checksum mode of S3 enabled (`--checksum-mode ENABLED`): without it S3 gives no checksum. Each error of the bucket but a missing key SHALL stop the script. An object that is there SHALL have the value of its file ("already published"): an object with another value or without a stored SHA-256 SHALL fail the script before the first write.

An absent image SHALL be written one time with a multipart upload: `create-multipart-upload` with `--checksum-algorithm SHA256 --checksum-type COMPOSITE`, one `upload-part` for each part with the SHA-256 of that part from the first phase (`--checksum-sha256`), and `complete-multipart-upload` with each part, the byte count of the image from the first phase (`--mpu-object-size`), and `--if-none-match '*'`. The script SHALL take each value of the AWS CLI from its standard output only. Each failure after the start of an upload, a refused `upload-part` or `complete-multipart-upload` included, SHALL abort the upload with `abort-multipart-upload` and stop the script. A failed abort SHALL name the open upload. An absent SHA-256 file SHALL be written one time with `put-object`, `--checksum-sha256`, and `--if-none-match '*'`, with the bytes that follow from the sha256 of the first phase and the image name (the bytes that `sha256-file.sh` passed on), not with a later read of the file. A refused write SHALL stop the script. After each write, the stored value SHALL be the value of the file. The script SHALL print one table row for each object with its size and its state.

#### Scenario: The first publication writes each object
- **WHEN** `publish.sh` runs and the bucket holds no object of the version
- **THEN** it writes the image and its SHA-256 file of each architecture and prints `published` for each

#### Scenario: The second publication writes nothing
- **WHEN** `publish.sh` runs again and each object has the SHA-256 of its file
- **THEN** it writes nothing and prints `already published` for each

#### Scenario: An object of a version with other bytes fails the publication
- **WHEN** the bucket holds `base-catalog/<file name>` with a stored SHA-256 that differs from the value of the file of the run
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing

#### Scenario: An error of the bucket fails the publication before a write
- **WHEN** the bucket refuses the read of an object
- **THEN** `publish.sh` exits with a non-zero code, names the object and the error, and writes nothing
- **WHEN** the role has no `s3:ListBucket`, thus the bucket gives `403` for an absent object
- **THEN** `publish.sh` also names this right in the error

#### Scenario: An object without a stored SHA-256 fails the publication
- **WHEN** the bucket holds an object of the version without a stored checksum
- **THEN** `publish.sh` exits with a non-zero code and names the object

#### Scenario: An absent file fails the publication
- **WHEN** the directory holds not the two files of an architecture
- **THEN** `publish.sh` exits with a non-zero code and names the file

#### Scenario: A pair that disagrees fails the publication before the first write
- **WHEN** the SHA-256 file of an architecture names another file or is absent, and the pair of another architecture is correct
- **THEN** `publish.sh` exits with a non-zero code, names the SHA-256 file, and writes nothing

#### Scenario: A refused write stops the publication
- **WHEN** the bucket refuses the write of an object
- **THEN** `publish.sh` exits with a non-zero code, names the object and the error, and writes no other object

#### Scenario: An image with other bytes than the sha256 that build exported fails the publication before the first write
- **WHEN** `publish.sh` takes `--sha256 <arch>=<sha256>`, and the sha256 of the image of that architecture differs from it
- **THEN** `publish.sh` exits with a non-zero code, names the image and the two sha256 values, and writes nothing

#### Scenario: A publication without the sha256 of an architecture fails before the first write
- **WHEN** `publish.sh` runs without `--sha256` for an architecture that it must publish
- **THEN** `publish.sh` exits with code `2`, names the architecture, and writes nothing

#### Scenario: The publication after a refused write completes the pair
- **WHEN** the bucket holds the image of a version with its stored SHA-256 and not its SHA-256 file
- **THEN** `publish.sh` writes the SHA-256 file only and prints `already published` for the image

#### Scenario: An image of the part size goes up in one part
- **WHEN** an image of 134217728 bytes is absent from the bucket
- **THEN** `publish.sh` writes it with a multipart upload of one part, and the stored value is the composite value of one part, with `-1`

#### Scenario: An image one byte over the part size goes up in two parts
- **WHEN** an image of 134217729 bytes is absent from the bucket
- **THEN** `publish.sh` writes it with a multipart upload of two parts, and the stored value is the composite value of two parts, with `-2`

#### Scenario: An image that put-object stored fails the publication
- **WHEN** the bucket holds the image of the version with its plain SHA-256 as the stored checksum
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing

#### Scenario: An empty image fails the publication before the first write
- **WHEN** an image of the directory has 0 bytes
- **THEN** `publish.sh` exits with a non-zero code, names the image, and writes nothing

#### Scenario: An image of more than 10000 parts fails the publication before the first write
- **WHEN** an image of the directory is larger than 1342177280000 bytes
- **THEN** `publish.sh` exits with a non-zero code, names the limit, and writes nothing

#### Scenario: A key that appears between the two phases refuses the completion
- **WHEN** another writer makes the key of an image after the first phase
- **THEN** `complete-multipart-upload` fails, `publish.sh` aborts the upload, exits with a non-zero code, and no upload stays open
- **WHEN** another writer makes the key of a SHA-256 file after the first phase
- **THEN** `put-object` fails, and `publish.sh` exits with a non-zero code and names the key

#### Scenario: A refused part aborts the upload
- **WHEN** the bucket refuses an `upload-part` of an image
- **THEN** `publish.sh` aborts the upload, exits with a non-zero code, names the object and the error, writes no other object, and no upload stays open

#### Scenario: A failed abort names the open upload
- **WHEN** the bucket refuses a part of an image and then the abort of its upload
- **THEN** `publish.sh` exits with a non-zero code and names the error of the part and the id of the open upload

#### Scenario: An image that changes between the two phases fails its part
- **WHEN** a byte of an image changes after the first phase
- **THEN** the bucket refuses the part with `BadDigest`, `publish.sh` aborts the upload, exits with a non-zero code, and writes no object

#### Scenario: A local failure after the start of an upload aborts it
- **WHEN** the image is not there when the second phase copies a part
- **THEN** `publish.sh` exits with a non-zero code, aborts the upload, and writes no object

#### Scenario: A stored checksum that differs after the write fails the publication
- **WHEN** the bucket stores another checksum than the value of the file after a write of an image or of a SHA-256 file
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes no other object

#### Scenario: A SHA-256 file that changes between the two phases does not reach the bucket
- **WHEN** the SHA-256 file of an image changes after the first phase
- **THEN** `publish.sh` writes the SHA-256 file of the checked image, with the sha256 that `build` exported and the image name

#### Scenario: A role that does not trust the job fails the publication
- **WHEN** the token service refuses the role, the job has no right to an OIDC token, or GitHub gives no token
- **THEN** `publish.sh` exits with a non-zero code, names the cause in one line, and writes nothing

## ADDED Requirements

### Requirement: The workflow builds, publishes, and accepts the image
`.github/workflows/base-catalog.yml` SHALL define four jobs. `test` SHALL run on each pull request and on each push to `main` that changes the workflow, `scripts/base-catalog/`, or `images/Dockerfile`, on GitHub-hosted `linux/amd64` and `linux/arm64` runners, with `contents: read` and no secret, and never on a self-hosted runner: it SHALL build the fixture image, run `check.sh` on it through `host-run.sh`, and run `test.sh` through `host-run.sh`. `build` SHALL run on a weekly `schedule` and on `workflow_dispatch` only, on the self-hosted builders, SHALL have `continue-on-error` on the schedule, SHALL stop before the build when the R packages of the generated block of `pixi.toml` and their versions are not the ones of `r-lock.json`, or when the docker root or the workspace lacks the headroom, SHALL build the image of the commit two times with the commit SHA as the version, the second time with the warm caches of the first image, SHALL write the time of each warm workload into the run summary, SHALL write the size and the SHA-256 of each build into the run summary before it compares the bytes, SHALL fail when the bytes differ, SHALL run `check.sh` through `host-run.sh` on one image, SHALL export the sha256 and the byte count of that image as the job outputs `sha256_<arch>` and `bytes_<arch>`, SHALL write the image size and the output of `check.sh` into the run summary, and SHALL upload the image and its SHA-256 file by name. `publish` SHALL need `build`, SHALL run only from a dispatch on `main` in the environment `base-catalog-publish` with `id-token: write` and `contents: read`, SHALL take `BASE_CATALOG_ROLE_ARN`, `BASE_CATALOG_BUCKET`, and `BASE_CATALOG_REGION` from the secrets of that environment, SHALL fail with a message that names the secret before the download of the images when one of these names has no value from a secret, SHALL stop before the download of the images when the workspace has less free bytes than the sum of the byte counts that `build` exported (`bytes_<arch>`), one part of 134217728 bytes, and 1073741824 bytes, and SHALL run `publish.sh` with `--sha256 <arch>=<sha256>` for each architecture, with the sha256 that `build` exported. `acceptance` SHALL need `build` and `publish`, and SHALL call `acceptance.yml` with the sha256 of each image that `build` exported, thus it runs only after a publication.

#### Scenario: A pull request tests the fixture and publishes nothing
- **WHEN** a pull request that changes the workflow, the scripts, or the Dockerfile targets `main`
- **THEN** `test` runs on the two GitHub-hosted runners, and no job has a secret or a self-hosted runner

#### Scenario: The weekly run reports the real catalog
- **WHEN** the schedule starts the workflow
- **THEN** `build` runs on the self-hosted builders with `continue-on-error`, and the run summary holds the size and the SHA-256 of each image and the output of `check.sh`; `publish` does not run

#### Scenario: A dispatch builds, proves, and checks the catalog
- **WHEN** a maintainer dispatches the workflow
- **THEN** `build` of each architecture fails when the second build has other bytes, and uploads the image and its SHA-256 file by name

#### Scenario: A dispatch from main publishes
- **WHEN** a maintainer dispatches the workflow on `main`
- **THEN** `publish` runs `publish.sh` for the two architectures, and then `acceptance` runs the acceptance suite on the image of each architecture

#### Scenario: A dispatch from another branch publishes nothing
- **WHEN** a maintainer dispatches the workflow on a branch other than `main`
- **THEN** `publish` does not run

#### Scenario: A missing secret fails the publication before the download
- **WHEN** one of the three names has no value from a secret
- **THEN** `publish` fails with an error that names the secret, before the download of the images

#### Scenario: A runner without the room for the images publishes nothing
- **WHEN** the workspace of `publish` has less free bytes than the images that `build` exported, one part, and 1073741824 bytes
- **THEN** `publish` fails with an error that names the free bytes and the needed bytes, before the download of the images

#### Scenario: The base and the provisioner image have the same R packages
- **WHEN** `r-lock.json` has a package or a version that `pixi.toml` does not have, or `pixi.toml` has one that `r-lock.json` does not have
- **THEN** the job `build` fails before the build of the image and prints each difference, and no pull request runs this check
- **WHEN** a command of this step fails, or `r-lock.json` has no package
- **THEN** the job `build` fails too

### Requirement: The public log names no internal part
The log, the errors, and the run summary of a publication SHALL hold no name of the bucket, the account, or the role, no unique id of the role, no region, and no credential. The output of `publish.sh` SHALL obey this without a mask of GitHub. The values that GitHub prints for the `env` of a step SHALL come from secrets, thus GitHub masks them. For a failure of the AWS CLI, `publish.sh` SHALL print only the operation, the error code or the exit code of the AWS CLI, the key of the object, the number of the part, and the id of an upload that stays open, because the text of the AWS CLI can hold each of these names. The workflow SHALL not use `aws-actions/configure-aws-credentials` for the publication: it prints the unique id of the role, and IAM gives the account and the name of a role for this id.

#### Scenario: A refused request names no internal part
- **WHEN** the service refuses a request with an error that names the bucket, the account, and the role
- **THEN** `publish.sh` prints the key of the object, the operation, and the error code, and none of these names

#### Scenario: A service that gives no answer
- **WHEN** the AWS CLI cannot connect, and its error holds the host name with the bucket and the region
- **THEN** `publish.sh` prints the key of the object, the operation, and the exit code of the AWS CLI, and none of these names
