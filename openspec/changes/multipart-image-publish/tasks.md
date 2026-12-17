# Tasks

- [x] 1. Make the fake AWS CLI of `scripts/base-catalog/test.sh` obey the multipart contract of S3 and refuse what S3 refuses. Write the new publication cases, and run them on the old `publish.sh` to show that they fail.
- [x] 2. Change `scripts/base-catalog/publish.sh`: part digests and the composite value in phase 1, multipart upload with abort on a failure in phase 2, `--checksum-sha256` on `put-object`, no 5368709120-byte limit.
- [x] 3. Add the disk check before the download in the `publish` job of `.github/workflows/base-catalog.yml`.
- [x] 4. Run `openspec validate multipart-image-publish --strict`, `shellcheck`, `actionlint`, and the publication cases through `bell-labs permit --`.
