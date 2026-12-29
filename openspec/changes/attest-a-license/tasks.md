# Tasks

## 1. The lists and the rule (`licenses.rs`)

- [x] 1.0 `open-licenses.txt`
- [ ] 1.1 The stated license of R, conda, and PyPI (A1, A20, A23)
- [ ] 1.2 The license files: detection, phrases that limit the use, notes (A15, A17, A18, A19, A21), with the open cases of design.md
- [ ] 1.3 The text and its digest (A6)
- [x] 1.4 `reviewed-licenses.toml` and its reader (A16)
- [ ] 1.5 The file of the attestations and its limits (A7, A12)
- [ ] 1.6 Count again on the real indexes

## 2. The generator, after #165

- [ ] 2.1 `license` in the report, with the files of CRAN, Bioconductor, and GitHub
- [ ] 2.2 An unknown text in an ad hoc run. `--sources` still fails (A13)

## 3. The install, after #171 and #174

- [ ] 3.1 The packages that an install adds, with their license from the record, the wheel, or the report (A2, A3)
- [ ] 3.2 The stop in `plan`, the result, and exit code 6 (A4, A5)
- [ ] 3.3 `attestations.json` of the generation (A8)
- [ ] 3.4 The stop in `lock` (A9)
- [ ] 3.5 `--attestations` in `project-install.sh`, and its test (A10)
- [ ] 3.6 `sbom --attestations` (A11)

## 4. Rows, documents, proof

- [x] 4.1 Rows of the packages that cause most of the questions, each with a proof (A16)
- [ ] 4.2 README, ARCHITECTURE, `--help` (A14)
- [x] 4.3 The numbers again with the rows
- [ ] 4.4 Time of an install before and after
- [ ] 4.5 An R, a conda, and a PyPI package with a limited license stop and then install, on `linux-64` and `linux-aarch64`
