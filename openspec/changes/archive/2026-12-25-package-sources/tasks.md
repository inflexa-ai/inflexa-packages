# Tasks

## 1. The license texts and the recipe (L1, L2)

- [x] 1.1 Add the `GPL-3` text to each form of the license table with the `LGPL-3` text. Verify: a test on the full table fails before the change.
- [x] 1.2 Add the test on `--no-include-recipe`. Verify: it fails when a build script has the flag.

## 2. The sources (`inflexa-catalog`)

- [x] 2.1 Add `fetch-sources`: the archive of the lock, the archive of a revision, the manifest. Verify: tests of S2, S3, S4, S7 on local servers and local repositories.
- [x] 2.2 Give `verify-manifest` the sources, and write the list of the uploads. Verify: tests of S1.

## 3. The publication

- [x] 3.1 Upload the sources and the note before the packages, and accept equal bytes. Verify: `test.sh` against MinIO and the strict proxy (S1, S5, S6, S9).
- [x] 3.2 Add `--publish-mode dry-run`. Verify: `test.sh` runs it with no credentials.
- [x] 3.3 Add the job `sources` and the job of the dry run to `packages.yml`. Verify: the workflow tests (S8).

## 4. Documents and measurements

- [x] 4.1 `README.md` (what a person does when a stored source has other bytes) and `ARCHITECTURE.md`.
- [x] 4.2 Measure the time of `fetch-sources` for the full plan and for one package.
- [ ] 4.3 The common dry run with #85 shows a source next to each built package.
