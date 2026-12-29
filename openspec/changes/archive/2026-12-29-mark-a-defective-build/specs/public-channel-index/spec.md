## ADDED Requirements

### Requirement: An index run keeps the marks of the defective builds
`rattler-index` deletes each entry of `removed` when it runs without a patch. Thus `scripts/index-channel.sh` SHALL give `--repodata-patch patches/inflexa.conda` to each run when the channel has `noarch/patches/inflexa.conda`. When the channel does not have the patch, and the index of a subdir has an entry in `removed`, the script SHALL exit non-zero before it writes, and SHALL name the subdir and the patch. In `fs` mode, a channel has no marks. It SHALL ask the store, and `publish.sh` SHALL ask before the first upload. An answer other than HTTP 200 and 404 SHALL stop the run.

#### Scenario: The channel has the patch
- **WHEN** `index-channel.sh` runs in `s3` or `s3-uri` mode, and the channel has `noarch/patches/inflexa.conda`
- **THEN** each run of `rattler-index` gets the patch, and `removed` of the new index has each mark

#### Scenario: The patch is absent
- **WHEN** the index of a subdir has a mark, and the channel does not have the patch
- **THEN** `index-channel.sh` and `publish.sh` exit non-zero, write nothing, and name the subdir and `noarch/patches/inflexa.conda`

#### Scenario: The store gives no clear answer about the marks
- **WHEN** the store answers the question about the patch with HTTP 403, or the question about an index with HTTP 503
- **THEN** `index-channel.sh s3` exits non-zero, writes nothing, and names the object and the status
