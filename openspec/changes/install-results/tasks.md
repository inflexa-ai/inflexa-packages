## 1. Tests that fail

- [x] 1.1 `tests/lock.rs` of `inflexa-r-recipes`: `request` of each root, also of two GitHub roots
- [x] 1.2 `tests/install.rs`: the entry of each kind of request against `project.toml` of the new generation, with and without `--env`
- [x] 1.3 `tests/install.rs`: `replaces` for another value, an equal value, another place, and a removal
- [x] 1.4 `tests/install.rs`: the class `project-changed`, and the second run

## 2. Code

- [x] 2.1 The generator reports `request`
- [x] 2.2 `plan` gives `requests`
- [x] 2.3 `PkgError::ProjectChanged` and its class

## 3. Text and proof

- [x] 3.1 `README.md`
- [x] 3.2 `scripts/project-install/fake-generate.sh` gives `request`
- [x] 3.3 The real binaries: `plan` with two real repositories, and `generate` with a request of each flag
