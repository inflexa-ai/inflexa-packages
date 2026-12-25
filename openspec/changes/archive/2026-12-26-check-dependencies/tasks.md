## 1. Tests that fail first

- [x] 1.1 Write a test for each scenario of the spec in `crates/inflexa-pkg/tests/install.rs`, and keep the failure output in the report
- [x] 1.2 Write the tests that the responsibility map calls missing, with the real texts of `git` and `slack` for the cause

## 2. Load check

- [x] 2.1 Make one table of targets with all owners, and use it in place of `select_packages` and `LoadCheckRequest.packages`
- [x] 2.2 Give a failure of the check itself its internal field, and start each interpreter one time before the packages
- [x] 2.3 Complete the format characters, and find the loader error of an R batch

## 3. Install

- [x] 3.1 Divide the list of `check` into the packages that must load and the dependencies (design, decision 2)
- [x] 3.2 Run the dependencies after the others, and make a warning of each failure that has an owner
- [x] 3.3 Give the warnings in the results of `check` and `activate`
- [x] 3.4 Let a package of the Inflexa channel be one that must load, with the URL of the channel in `plan.json`
- [x] 3.5 Let one function own the prefix, from before `materialize_prefix` until it is empty

## 4. Proof and documents

- [x] 4.1 Install `snakemake` with `scripts/project-install.sh`, run a small workflow offline, and see the three dependencies in the result
- [x] 4.2 Write the warnings into README.md and ARCHITECTURE.md, where they describe `check`
