## 1. One Rust cache

- [ ] 1.1 Give the jobs that build the static binaries one `shared-key`, and give `plan` the key that it shares with `project-install` of #87.
- [ ] 1.2 Test W12.

## 2. Two platforms at the same time

- [ ] 2.1 Test-first: evaluate the `if` and `needs` of the real workflow, and show that the implicit `success()` skips `publish` after a skipped job.
- [ ] 2.2 Add `noarch` to the outputs of `plan`, and add `build-arm64-now` with the steps of `build-arm64`.
- [ ] 2.3 Name each needed result in `publish` and `smoke-live`.
- [ ] 2.4 Tests W1 to W6 and W13.

## 3. The record of a passed catalog gate (one commit of its own)

- [ ] 3.1 Add `passed-gates`: the key of the inputs, and the search for a record.
- [ ] 3.2 Omit the steps of a catalog gate with a record, and write a record after a full pass.
- [ ] 3.3 Tests W7 to W11.

## 4. Documents

- [ ] 4.1 Update `README.md` and `ARCHITECTURE.md`.
