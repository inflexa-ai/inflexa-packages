## MODIFIED Requirements

### Requirement: The upload of a publication survives a network fault
`publish.sh` SHALL upload each source and each `.conda` archive in one way: one `PUT` with `If-None-Match: *` and with the signed sha256 of the bytes from the verified manifest. The digest SHALL come from `inflexa-catalog verify-manifest`, which compared it with the bytes. Only `README.txt` and the index SHALL be written again.

- An upload that gets no answer or a transient HTTP status, for example 503, SHALL start again after 10 seconds, or after the time that `Retry-After` of the store gives. An object SHALL get three attempts at most, and a failure more than 30 minutes after the start of the first attempt SHALL be the last one.
- When the object exists, `publish.sh` SHALL compare the sha256 of the stored bytes. Only a complete download with HTTP 200 gives the stored bytes. Each other answer, also a redirect, SHALL be a failed download. Equal bytes are correct. With other bytes, `publish.sh` SHALL name the key of the object in the bucket, start no other upload, wait for the uploads that run, and exit non-zero. Thus a new build adds as few objects as possible to the ones of a stopped run.
- A failed upload SHALL NOT stop the upload of the other objects of its list. After the list, `publish.sh` SHALL exit non-zero and name each failed object with the error code of the store.
- A run that stops after its first write SHALL tell how to continue, unless an object has other bytes, because then the same publication fails again.
- No index SHALL start before each source and each archive of the run is in the bucket. An index holds each archive of the bucket, also one of a stopped run.

#### Scenario: The same publication continues after a failed upload
- **WHEN** one archive gets HTTP 503 at each attempt, the answer for another archive is lost, and the same publication runs again without a fault
- **THEN** the first run uploads each other archive, sends no `PUT` of repodata, exits non-zero, and names the archive and "Re-run failed jobs". The second run uploads only the absent archive, and the index has each archive with the sha256 of its manifest

#### Scenario: A stored archive with other bytes
- **WHEN** the bucket has an archive of the run with other bytes
- **THEN** `publish.sh` exits non-zero, names the object, does not change the stored bytes, starts no other upload, ends after each upload that it started, does not advise to run the same publication again, and sends no `PUT` of repodata

#### Scenario: An index that stopped before its shards
- **WHEN** the index of a subdir wrote a new archive into `repodata.json` and stopped before `repodata_shards.msgpack.zst`, which is there without the archive, and the same publication runs again
- **THEN** the second run uploads no archive, and the new index of the shards has it

#### Scenario: A redirect for a stored object is no comparison
- **WHEN** the bucket has an object of the run, and the store answers its download with HTTP 302
- **THEN** `publish.sh` exits non-zero, reports a failed download with the status and not other bytes, and names "Re-run failed jobs"

### Requirement: Each published package has its source next to it
The object `<subdir>/<stem>.source.tar.gz` SHALL hold the source of the package `<subdir>/<stem>.conda`. For a source with a URL, it SHALL be the archive with the `sha256` of the recipe. For a git source, it SHALL be a gzip tar archive of each file of the pinned commit, and its bytes SHALL depend only on the package name, the commit, and `Cargo.lock`, not on the version of `git`, the time, the attributes of the repository, or the size of the parts in which `git` gives a file.

- `inflexa-catalog fetch-sources` SHALL write `<name>-<version>.source.tar.gz` for each recipe of the `--recipes-dir` directories, and a manifest with the sha256 of each one. A recipe SHALL have one source. No source, a second source, a conditional source, an unknown key of the source, an archive that is not `.tar.gz`, a commit with a submodule, with a link target of more than 100 bytes, or with files of more than 1 GiB, and two directories with different sources for one package SHALL each stop the command and name the package.
- `fetch-sources` SHALL accept only `https://` URLs, and SHALL obey a redirect only to `https://`. `git` SHALL use no other protocol, and SHALL ignore each `GIT_*` variable of the environment. `git` SHALL examine each object of the commit (`fetch.fsckObjects`), thus a path with `..` or `.git`, and a link and a folder with one name, SHALL stop the command. A git transfer below 1000 bytes a second for 60 seconds SHALL stop the command.
- `publish.sh` SHALL connect a source to a package by the name and the version.
- The job `sources` SHALL run it on a GitHub-hosted runner without secrets, after `plan` and beside the builds. No build job SHALL need it. `publish` SHALL need it.
- No `.conda` archive SHALL start its upload before each source of the run is in the bucket. An index run publishes each package of the bucket, also one of a publication that stopped, thus a package is never visible without its source.
- `README.txt` at the root of the channel, or of the test prefix, SHALL tell where the source, the recipe, and the license texts of a package are. Each publication SHALL write it.

#### Scenario: A package of CRAN has the archive of the lock
- **WHEN** `fetch-sources` runs on a recipe with a URL and a `sha256`
- **THEN** `<name>-<version>.source.tar.gz` has this `sha256`, a URL that is absent or gives other bytes is followed by the next URL of the recipe, and the command stops when no URL gives these bytes

#### Scenario: A git source gives the same bytes two times
- **WHEN** `fetch-sources` runs two times on a recipe with a `git` URL and a `rev`, and the branch of the repository moves between the runs
- **THEN** the two archives are equal byte for byte and hold the files of the pinned commit, also when `git` gives the files in parts of a different size

#### Scenario: Each file of the commit is in the archive
- **WHEN** the commit has an executable, a symbolic link with the target `./a//b`, a path of more than 100 bytes, a path that is not UTF-8, and a `.gitattributes` with `export-ignore`, `export-subst`, and `eol=crlf`
- **THEN** the archive has each file with the path, the bytes, and the mode of the commit, and each link with the target of the commit

#### Scenario: A source that cannot be complete stops the command
- **WHEN** a recipe has no source, two sources, a conditional source, or an archive that is not `.tar.gz`, or the commit has a submodule
- **THEN** `fetch-sources` exits non-zero and names the package and the cause

#### Scenario: The URL of a source is `https`
- **WHEN** the URL of a source has the scheme `http`, `file`, `ssh`, or `ext`, or is a path of the machine
- **THEN** `fetch-sources` exits non-zero, names the URL, and gets nothing

#### Scenario: A redirect goes to a permitted scheme only
- **WHEN** a server answers the request for an archive with a redirect to a URL whose scheme is not `https`
- **THEN** `fetch-sources` gets nothing from that URL and tries the next URL of the recipe. When no URL gives the archive, it exits non-zero and names the package and the scheme

#### Scenario: A commit that is not safe to extract stops the command
- **WHEN** a commit has a path with the component `..` or `.git`, also after the first 100 bytes, or a link and a folder with one name
- **THEN** `fetch-sources` exits non-zero, names the package and the cause, and writes no manifest

#### Scenario: A package without a source stops the publication
- **WHEN** `publish.sh` gets a package whose source is absent or has another version, a source that is not in the manifest, or a source with other bytes than the manifest
- **THEN** it exits non-zero in phase 1 and sends zero `PUT` requests

#### Scenario: Each source is in the bucket before the first package
- **WHEN** `publish.sh` publishes packages
- **THEN** the last `PUT` of a source and the `PUT` of `README.txt` end before the first `PUT` of a `.conda` archive, and an anonymous `GET` of each source gives the bytes of the manifest

#### Scenario: A failed upload of a source publishes no package
- **WHEN** the upload of one source or of `README.txt` fails, or a stored source cannot be read for the comparison
- **THEN** `publish.sh` exits non-zero and sends no `PUT` of a `.conda` archive and no `PUT` of repodata

#### Scenario: A short fault of the store does not stop the publication
- **WHEN** the store gives HTTP 503 for one source, and the answer for another source is lost
- **THEN** `publish.sh` sends the two sources again and continues, and the source that the store has already is correct

#### Scenario: A run after a crash accepts the sources that are there
- **WHEN** the sources of a run are in the bucket and its packages are not, and `publish.sh` runs again
- **THEN** it publishes the packages. AND when a stored source has other bytes, it exits non-zero, names the object, and sends no `PUT` of a `.conda` archive
