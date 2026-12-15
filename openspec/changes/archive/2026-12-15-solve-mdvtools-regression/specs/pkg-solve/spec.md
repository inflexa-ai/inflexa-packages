## ADDED Requirements

### Requirement: Regression of the inflexa-mdvtools and anndata conflict
`inflexa-pkg solve` SHALL keep one `anndata` for the request that the old package store refused: a base catalog with `scanpy 1.12.6` and `anndata 0.13.2`, and a plan that adds `inflexa-mdvtools`, which needs `anndata >=0.12.2,<0.14`, where `anndata 0.13.5` is in the index. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: inflexa-mdvtools keeps the base anndata
- **WHEN** `project.toml` requests `inflexa-mdvtools` with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `anndata` (`0.13.2`) and `inflexa-mdvtools 1.3.0.post1`, each base package keeps its base version, and no archive is downloaded
