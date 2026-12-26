## 1. The command

- [x] 1.1 Tests of each scenario of `license-texts`, with a fake crates.io
- [x] 1.2 `inflexa-catalog license-texts`, and the texts in `crates/inflexa-catalog/license-texts/`
- [x] 1.3 Run it for the four programs

## 2. The places

- [x] 2.1 The job in `release.yml`, the asset, and `SHA256SUMS`
- [x] 2.2 The stages in `images/Dockerfile`, and the checks of the two images
- [x] 2.3 `README.md`, `SOURCES.txt`, `ARCHITECTURE.md`

## 3. The proof

- [x] 3.1 The crates of each binary for each target are in the file, and the union of the targets equals the file
- [x] 3.2 A real run that fails for a crate without a text
