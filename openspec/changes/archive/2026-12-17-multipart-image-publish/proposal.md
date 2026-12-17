# Proposal: multipart upload of the base catalog images

## Why

`scripts/base-catalog/publish.sh` writes each image with `aws s3api put-object`, which takes at most 5368709120 bytes (5 GiB). The images measure about 4.9 GB per architecture before the R packages join `pixi.lock` (#7), and will be larger after. The `publish` job of `.github/workflows/base-catalog.yml` downloads the images of the two architectures onto one GitHub-hosted runner with no check of the free disk (issue #49).

S3 cannot store a full-object SHA-256 for a multipart upload: the full-object checksum type is for CRC64NVME, CRC32, and CRC32C only, and SHA-256 is composite only (S3 user guide, "Checking object integrity for data uploads", table "Multipart uploads"). Card C309 settled the design: each image goes up with multipart upload and a composite SHA-256 with a fixed part size, with no size threshold. The SHA-256 files stay on `put-object` with their plain SHA-256.

## What Changes

- `publish.sh` uploads each image with `create-multipart-upload` (`--checksum-algorithm SHA256 --checksum-type COMPOSITE`), `upload-part` with the SHA-256 of each part (`--checksum-sha256`), and `complete-multipart-upload` with `--if-none-match '*'`. The part size is 134217728 bytes (128 MiB).
- The stored checksum of an image is the composite SHA-256 of S3: `<base64 of the SHA-256 of the concatenated part digests>-<count of parts>`. Phase 1 computes it from the file and compares it with the stored value. Phase 2 sends the part digests of phase 1, and reads the stored value again after the write.
- Each failure after the start of an upload (for example a refused part, or a refusal of `If-None-Match`) aborts the upload with `abort-multipart-upload`, and stops the script.
- The 5368709120-byte limit goes. An empty image, or an image of more than 10000 parts, fails before the first write.
- The SHA-256 file stays on `put-object`, and takes the SHA-256 of phase 1 (`--checksum-sha256`).
- `build` exports the byte count of each image. The `publish` job stops before the download when the workspace lacks the room for the images, one part, and a margin.
- The fake AWS CLI of `test.sh` gets the multipart operations, with the refusals of S3.

## Capabilities

### Modified Capabilities
- `squashfs-base-catalog`: the publication requirement (multipart upload, composite SHA-256, abort on a failure) and the workflow requirement (disk check of `publish`).

## Impact

- `scripts/base-catalog/publish.sh`
- `scripts/base-catalog/test.sh` (the fake AWS CLI and the publication section only)
- `.github/workflows/base-catalog.yml` (`publish` job)
- `openspec/specs/squashfs-base-catalog/spec.md`
- A consumer that compares the stored S3 checksum of an image with the SHA-256 file must use the SHA-256 file object, or compute the composite value with the part size of 134217728 bytes.
- Deploy dependencies of the bucket and the publish role:
  - `s3:AbortMultipartUpload` on `base-catalog/` (the `PutObject` permission covers the other multipart operations).
  - An `AbortIncompleteMultipartUpload` lifecycle rule on `base-catalog/`, for an upload that the script cannot abort (SIGKILL, a lost answer of `create-multipart-upload`, a failed abort).
  - `kms:Decrypt` and `kms:GenerateDataKey` on the key, if the bucket uses SSE-KMS: without them S3 stores a multipart object without a checksum.
