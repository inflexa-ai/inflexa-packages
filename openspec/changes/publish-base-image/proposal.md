# Proposal

## Why

The base catalog image builds, but nobody published it (issue #9), and the acceptance suite never ran on it, thus the Python libraries of the base have no proof (issue #10). The job `publish` also writes the account, the bucket, and the role into the public log.

## What Changes

- `publish` takes the role, the bucket, and the region from the secrets of its environment, not from repository variables.
- `publish.sh` takes the role itself, with the OIDC token of the job. `aws-actions/configure-aws-credentials` goes away, because it prints the unique id of the role.
- `publish.sh` prints the operation and the error code of a failure, never the text of the AWS CLI.
- `base-catalog.yml` gets the job `acceptance`: after the publication, it runs the acceptance suite on the published image, on the two platforms.
- `acceptance.yml` can take the image of the calling run.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `squashfs-base-catalog`: the secrets, the role, the log of the publication, and the job `acceptance`.
- `acceptance-suite`: the run on the published image.

## Impact

- `.github/workflows/base-catalog.yml`, `.github/workflows/acceptance.yml`, `scripts/base-catalog/publish.sh`, `scripts/base-catalog/test.sh`, `ARCHITECTURE.md`.
- The environment `base-catalog-publish` must have the secrets `BASE_CATALOG_ROLE_ARN`, `BASE_CATALOG_BUCKET`, and `BASE_CATALOG_REGION` before the first dispatch on `main`.
