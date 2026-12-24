# Tasks

## 1. generate

- [x] 1.1 `inflexa_pkg::repodata`: the records of some names from some channels, through the gateway
- [x] 1.2 `Fetch::records`, `published::newest` on it, and delete the reader of the full index. Compare the two for each row of `r-lock.json`
- [x] 1.3 The published recipe of an ad hoc package, with the note and the rules when it is not usable
- [x] 1.4 `--json`: `requirements` and `unmapped` of each recipe. A note for a text that no rule matches

## 2. plan

- [x] 2.1 A record for each planned package in the first solve. Delete the project without its builds and the loop
- [x] 2.2 A dependency that the project has in a permitted version is not built
- [x] 2.3 A package of a channel, the second solve, and `--build`
- [x] 2.4 The stop for an unknown system requirement
- [x] 2.5 The order of the builds, one `rattler-build` for each recipe, and the stop for two packages that need each other

## 3. Tests and documents

- [x] 3.1 The random test: the new shapes, the comparison of the two locks, and the counts
- [x] 3.2 `ct`: `sodium` with `--build`, `jsonvalidate` with no flag, and the order in `rebuild`. The time of the job
- [x] 3.3 `README.md`: the sources, `--build`, the stop, and the limits that go away
- [x] 3.4 SeedMatchR on linux-aarch64, with its time
