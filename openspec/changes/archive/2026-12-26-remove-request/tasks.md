## 1. Tests that fail first

- [x] 1.1 Write a test for each scenario of the spec in `crates/inflexa-pkg/tests/install.rs`, and keep the failure output in the report

## 2. Install

- [x] 2.1 Find and remove a request in `ProjectFile`, with the refusals and their lists
- [x] 2.2 Give `plan` the flag `--remove`, and write `removed` into `plan.json`
- [x] 2.3 Let `Installed::of_active` forget the archives with the version of the base (design, decision 5)
- [x] 2.4 Give `removed`, `left`, and `changed` in the result of `activate`
- [x] 2.5 Solve all removals of an install before its new requests, and name the command that works when an old request that the install replaces blocks this
- [x] 2.6 Give `fetch` only the environment of the base that an environment starts from

## 3. Script, documents, and proof

- [x] 3.1 Give `scripts/project-install.sh` the flag `--remove`, and add the real cases to its test: a CRAN package that the project built, `--conda X` replaced by `--pypi X`, and a package of the base that comes back
- [x] 3.2 Name the command in `README.md` as the way out of a conflict with an old request
- [x] 3.3 Run the real cases in the two images, and write the output into the report
