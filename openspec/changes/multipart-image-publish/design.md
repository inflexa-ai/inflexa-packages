# Design: multipart upload of the base catalog images

## Context

Facts from the AWS documentation (read 2026-12-17):

- S3 user guide, "Checking object integrity for data uploads", table "Multipart uploads": SHA-256 supports the composite type only. The full-object type is for CRC64NVME, CRC32, and CRC32C.
- S3 user guide, "Uploading and copying objects using multipart upload", table "Checksums with multipart upload operations": for a composite checksum, `CreateMultipartUpload` needs `x-amz-checksum-algorithm`, each `UploadPart` needs its part checksum, and `CompleteMultipartUpload` needs each part checksum in the part list. The part numbers must be consecutive from 1.
- S3 user guide, tutorial "Upload an object through multipart upload and verify its data integrity": `head-object --checksum-mode enabled` gives `ChecksumSHA256` as `<base64>-<parts>`, the base64 of the SHA-256 of the concatenated binary part digests. A one-part upload obeys the same rule: `<base64 of sha256(sha256(part))>-1`.
- API reference `CompleteMultipartUpload`: `If-None-Match: *` refuses the completion with `412 Precondition Failed` when the key is there. A part other than the last must be at least 5 MiB (`EntityTooSmall`). An upload stays open until a completion or an abort, and its parts cost storage.
- A part is at most 5 GiB, and an upload has at most 10000 parts.
- AWS CLI 2.43.3: `create-multipart-upload --checksum-type`, `upload-part --checksum-sha256`, `complete-multipart-upload --if-none-match --multipart-upload`, and `abort-multipart-upload` exist.

## Decisions

### 1. One upload path for each image (C309)

Each image goes up with multipart upload, with no size threshold. The part size is the constant 134217728 bytes (128 MiB):

- The composite value depends on the part size. Thus the part size is part of the stored contract, and a constant.
- 10000 parts of 128 MiB hold 1342177280000 bytes. A larger image fails before the first write.
- An image of 20 GB takes about 150 calls of `upload-part`. A smaller part gives more calls, and each call of the AWS CLI has a start cost.
- The test needs an image of exactly one part and an image of two parts (one byte over the part size). 128 MiB keeps those files small enough for the temporary directory of `test.sh`.

An empty image fails before the first write: S3 has no empty multipart upload, and `build.sh` never writes an empty image.

### 2. Phase 1 owns each digest

Phase 1 reads each image one time, with the Python standard library. The same read gives the sha256 of the whole image, the SHA-256 of each part, and the composite value. Phase 1 compares that sha256 with the value that `build` exported, thus the part digests are of the image that `build` checked, not of a later copy. The part digests go to a file of the temporary directory. Phase 2 sends these digests with `upload-part --checksum-sha256`, and the SHA-256 of the SHA-256 file with `put-object --checksum-sha256`. When a file changes between the two phases, S3 refuses the part (`BadDigest`), and nothing is stored under the key.

Phase 1 compares the stored value of each object with the value of the file: the composite value for an image, the plain SHA-256 for a SHA-256 file. A stored value of another form (for example the plain SHA-256 of an image that `put-object` wrote) is "other bytes" and fails the script.

### 3. Write once, and abort on a failure

`complete-multipart-upload` takes `--if-none-match '*'`: a key that another writer made between the two phases refuses the completion. It also takes `--mpu-object-size` with the byte count of the image from the read of phase 1: S3 refuses a completion whose parts have another size (`InvalidRequest`), before the write-once key exists. The AWS CLI turns an answer of HTTP 200 with an `Error` body into an error (botocore `_handle_200_error`), thus the exit status of the CLI is the result of the completion.

The script keeps the standard error of each AWS CLI call in a file, and uses the standard output only as the value (an upload id, an ETag, a stored checksum). A warning of a call that succeeds thus does not change the value. The key and the id of the open upload are two variables. After the start of an upload, the script keeps its key and its id until the completion. The `EXIT` trap aborts the upload of these two variables, thus each failure after the start aborts it: a refused part, a refused completion, and a local failure (for example the copy of a part). A failed abort prints the upload id, because only an abort or a lifecycle rule frees the parts. The trap cannot run on SIGKILL, and cannot know the id of an upload whose answer the CLI lost and retried: the bucket needs an `AbortIncompleteMultipartUpload` lifecycle rule on `base-catalog/` for these cases (deploy dependency). After the completion, phase 2 reads the stored value and compares it with the value of phase 1.

A failed `create-multipart-upload` has no upload to abort.

### 4. A disk check before the download

The `publish` job keeps the two architectures in one run of `publish.sh`: phase 1 must read each object of the version before the first write (rule 4 of the four rules). Thus `build` exports the byte count of its image (`bytes_<arch>`) beside its sha256, and a step of `publish` before the download stops the job when the workspace has less free bytes than the sum of the images, one part of 134217728 bytes, and 1 GiB of margin.

### 5. The fake is stricter than S3

The fake AWS CLI of `test.sh`:

- refuses `create-multipart-upload` without `--checksum-algorithm SHA256` and `--checksum-type COMPOSITE`,
- refuses `upload-part` of an unknown upload, a part number out of 1 to 10000, or a missing or wrong `--checksum-sha256` (`BadDigest`),
- refuses `complete-multipart-upload` when the part list is not consecutive from 1, a part is not the uploaded part (ETag or checksum), a part other than the last is under 5 MiB, `--mpu-object-size` is absent or is not the size of the parts, or `--if-none-match '*'` meets a key that is there. Like S3, a refused completion leaves the upload open,
- refuses `put-object` without `--checksum-sha256`, or with a value that is not the SHA-256 of the body,
- refuses a `put-object` of an image key, because the script must not use it for an image.

`test.sh` asserts that no upload stays open after each case.

## Responsibility map

| Id | Rule | Code | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | Before the first write, each image is not empty and has at most 10000 parts. | `publish.sh` check of each pair | `an empty image fails the publication before the first write`, `an image of more than 10000 parts fails the publication before the first write` | |
| P2 | Phase 1 reads each image one time for its sha256, its part digests, and its composite value, and compares the sha256 with the value that `build` exported. The bytes of each SHA-256 file follow from that sha256 and the image name; phase 1 writes them to the temporary directory, takes their SHA-256, and phase 2 writes them from there. It compares each stored value before the first write. | `publish.sh` `composite_of`, phase 1 | `an image with other bytes than the sha256 that build exported fails the publication before the first write`, `an object of a version with other bytes fails the publication`, `an image that put-object stored fails the publication`, `a SHA-256 file that changes between the two phases does not reach the bucket` | C1, T2, K15, C16 |
| P3 | Each image goes up with multipart upload and a composite SHA-256, with the part digests and the byte count of phase 1 at the completion. The values of the AWS CLI come from its standard output only. | `publish.sh` `upload_image` | `an image of the part size goes up in one part`, `an image one byte over the part size goes up in two parts` (the stored value equals a composite value that the test computes apart), `an image that changes between the two phases fails its part`, `a warning of the AWS CLI on a success changes no value` | Codex W3, K1, C2, K8, K10, C3, T3, K11, T4 |
| P4 | A completion takes `If-None-Match: *`. A key that is there refuses it. | `publish.sh` `upload_image` | `a key that appears between the two phases refuses the completion` | |
| P5 | Each failure after the start of an upload aborts it (two variables, the key and the id, and one `EXIT` trap), and no upload stays open. A failed abort names the upload id. | `publish.sh` `EXIT` trap | `a refused part aborts the upload`, `a key that appears between the two phases refuses the completion`, `a local failure after the start of an upload aborts it`, `a failed abort names the open upload`, `a failed abort names the error of the part` | Codex W1, W2, T5, K5, K6, K7, K9, K12 |
| P6 | After each write, the stored value equals the value of phase 1. | `publish.sh` phase 2 | `a stored checksum that differs after the write fails the publication` | K2 |
| P8 | A refused write of a SHA-256 file stops the script. | `publish.sh` phase 2 | `a refused write of the SHA-256 file stops the publication` | K3 |
| P9 | The fake keeps each object and its stored checksum together: a case that removes or makes an object also removes or makes its `.stored`. | `test.sh` fake, `absent_two` | each case after `absent_two`, the case of one part | K4, C17 |
| P7 | `build` exports the byte count of each image. The `publish` job stops before the download when the workspace has less free bytes than the images, one part, and 1 GiB. | `base-catalog.yml` `build`, `publish` | (workflow, read by review) | Codex C2, T1, K14 |

## Questions for the user

None open: C309 settled the checksum type, the absence of a threshold, and the disk check.
