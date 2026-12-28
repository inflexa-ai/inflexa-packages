## ADDED Requirements

### Requirement: A package that is taken down is in no catalog and in no publication
`takedowns.toml` SHALL name each package that the catalog and the channel must not have. Each row SHALL give the conda name in `package`, a `reason` that is not empty, and in `files` the path `<subdir>/<file>.conda` of each public archive of the package. A package SHALL have one row at most, and a path SHALL be a file of the package of its row.

- `inflexa-catalog check-takedowns` SHALL fail and name the package when `r-lock.json`, `python-recipes/`, or a conda record of `pixi.lock` has a package of a row, in any version. The test suite SHALL run it on the files of the repository, and `packages.yml` SHALL run it before `generate`.
- Phase 1 of `publish.sh` SHALL refuse an archive of a package of a row, in any version, before the first write. `publish.sh` reads `takedowns.toml` of its own commit when no other file is given. Thus a promotion is refused too.

#### Scenario: The catalog has a package that is taken down
- **WHEN** `r-lock.json`, `python-recipes/`, or a conda record of `pixi.lock` has a package of a row
- **THEN** `check-takedowns` fails, and names the package, the file, and the reason

#### Scenario: A row that is not correct
- **WHEN** a row has no reason or no file, names a file of another package or of another folder, or is the second row of a package
- **THEN** each command that reads `takedowns.toml` fails and names the row

#### Scenario: A publication has a package that is taken down
- **WHEN** a manifest of `publish.sh` has another version of a package of a row
- **THEN** the publication fails before its first request to the store, and names the archive

### Requirement: A take-down deletes exactly the approved files
`scripts/dag-ci/take-down.sh` SHALL be the only script that deletes a package from the channel. `take-down.yml` SHALL run it on `main` only, in the environment `r2-publish`, and in the concurrency group of the jobs that write the channel.

- It SHALL list the complete bucket first, and SHALL print each key, below any prefix, that is an archive of `takedowns.toml` or the source of one. It SHALL fail, and SHALL name each such key, when the bucket has an archive or a source of a package of a row that `files` does not name. It SHALL fail when an answer of the store is not a complete list, or when a transfer did not end.
- Without `--files-sha256`, it SHALL print the SHA-256 of the files of each target that has one, and SHALL send no request that writes.
- The files of a target SHALL be the archives of the rows, and then their sources, with the test prefix of the target. `validate-prefix` SHALL refuse a test prefix whose first segment is `production`, because this name is the target without a prefix. With `--files-sha256`, the script SHALL stop before the first deletion when the SHA-256 of these keys is another one, or when the index of the target in the store (`repodata.json.zst`, which the clients take) has a package without a row that needs one of a row. When the target has an index, the script SHALL also stop before the first deletion if the bucket has an archive of the target that this index does not name and that no row names, because the index run would make it public. It SHALL stop when a subdir has `repodata.json` and no `repodata.json.zst`.
- It SHALL delete the archives, then the sources, and then it SHALL write the index with `index-channel.sh`. `rattler-index` puts each archive of the bucket into the index, thus the archive goes first. When the target has no index, the script SHALL write none.
- After the index, it SHALL list the bucket again, and SHALL compare the stored index with the one before the deletion. It SHALL fail when a file is still there, or when another package is absent, new, or has other bytes.
- A run that stopped SHALL continue when the same run starts again, with the same SHA-256.
- A job without credentials SHALL then run `check-taken-down.sh`. It SHALL print the URL of each file of the target for the purge, also when each file is gone. It SHALL then ask the public address, and SHALL fail until each file gives HTTP 404 and no index names one. An answer other than 200, 206, and 404 SHALL be an error that names the status.

#### Scenario: A test prefix that nobody named
- **WHEN** the bucket has a file of a row below a prefix that has no index
- **THEN** the list has its key, and the output gives the SHA-256 for this target

#### Scenario: The bucket has a file that is not in the list
- **WHEN** the bucket has another version or another build of a package of a row
- **THEN** the run fails, names the key, and deletes nothing

#### Scenario: A run without the approval
- **WHEN** `--files-sha256` is absent, or is the one of another target
- **THEN** the store gets no request to delete

#### Scenario: Another package needs the package
- **WHEN** the index of the target has a package without a row that needs a package of a row
- **THEN** the run fails before the first deletion, and names the two packages

#### Scenario: The bucket has an archive that the index does not name
- **WHEN** a publication into the target stopped before its index
- **THEN** the run fails before the first deletion, and names the archive

#### Scenario: The list of the bucket is not complete
- **WHEN** the store ends the list early, or gives another answer than a list
- **THEN** the run fails, and deletes nothing

#### Scenario: The store refuses a deletion or the index
- **WHEN** the store refuses the deletion of a source, after the deletion of the archives, or refuses the index
- **THEN** the run fails, and the same run then does the steps that are left

#### Scenario: The index after a deletion
- **WHEN** a take-down of one target is complete
- **THEN** its index has each other package with the same SHA-256, and another prefix still has its files

#### Scenario: The cache still has a file
- **WHEN** the public address gives a deleted file
- **THEN** the last job fails, names the URL, and deletes nothing

#### Scenario: The data center that the job asks has no file
- **WHEN** each URL gives HTTP 404
- **THEN** the last job passes, and its output has each URL for the purge
