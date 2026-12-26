# Design

## Rules

| Rule | Code | Test |
| --- | --- | --- |
| R1. The metadata wins over the license files | `sbom/license.rs` `resolve_pypi_license` | `scenario_offline_wheel_without_license_metadata_takes_its_license_files` |
| R2. A license file is a regular file inside the wheel, also with no `License-File` header, and its size and the number of files have a limit | `sbom/pypi.rs` `read_license_files` | the same test: a symlink, an empty file, `NOTICE`, a file over the limit, and 65 files |
| R3. Without `--pkg-cache`, nothing is downloaded for a license file, and the error names the option | `sbom/mod.rs` | `scenario_missing_or_placeholder_licenses_fail_and_name_every_offending_package` |
| R4. Each user can read each wheel, in the cache and in the prefixes | `build.sh`, after the `unzip` of all wheels and before `materialize` | `check.sh` on the fixture with `patool` |
| R5. Only `PkgError::Network` leads to another attempt: a network error, an HTTP error status, or a redirect that is not permitted. The error names the cause of each URL | `cache_prep.rs` `fetch_verified_archive` | `a_download_tries_again_after_a_network_error_or_an_http_error_status_only` |
| R6. A silent server does not take the time of the job | `dag_common.rs` `build_http_client_for` | `a_silent_server_does_not_take_the_time_of_the_job` |

## Decisions

- **An attempt asks all URLs, not one URL three times.** A package of R that moved to the archive of CRAN gives 404 on the first URL each time. The second URL then answers at once, with no pause.
- **An HTTP error status counts as a network error.** `copy_verified` gives one error for both. A status of 5xx profits from it. An archive that is absent at all URLs costs 9 seconds more, and the job fails anyway.
- **A wrong archive next to a URL with a network error comes three times.** The next attempt asks all URLs again. The cost is two more downloads in a job that fails, and the error names the wrong SHA-256.
- **`chmod` in `build.sh`, not in `materialize`.** `materialize` links the files of a read-only cache, thus it cannot change them.
