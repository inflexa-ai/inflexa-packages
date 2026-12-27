# Proposal

## Why

`inflexa-pkg` asks for each archive and each shard of a channel one time. One `429 Too Many Requests`, one `503`, or one lost connection stops the install of a user with exit code 4.

- The rehearsal `rehearsal-20261226b` showed it: the limit of the channel is 300 requests in 10 s for each address, the answer has `Retry-After: 10`, and the solve stopped in 4 s.
- Users behind one address share this limit, and `conda-forge` and PyPI have limits of their own.

The publication without shards removes most of the requests. This change is for the rest: a wait of some seconds must not end an install.

## What Changes

- The clients of `solve` and `install`, and the downloads of `fetch`, ask again after `408`, `429`, a `5xx`, and a lost connection: 3 more attempts for one request. They wait as long as `Retry-After` asks and some seconds more. When it asks for more than 60 s, the request ends.
- The PyPI client gets the same retry. The one of uv stays for a connection that ends in the body of an answer.
- A person sees one line for each wait on stderr. The error at the end names the host, the cause, and the number of attempts.

No new flag, and no new field in a JSON result.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-cli-frame`: a new requirement for each client of `solve`, `install`, and `fetch`.

## Impact

- Code: a new `crates/inflexa-pkg/src/retry.rs`, `solve/conda.rs` (`build_gateway`), `solve/pypi.rs` (the client), and `fetch.rs` (one download).
- Dependencies: `http`, `astral-reqwest-middleware`, and `astral-reqwest-retry` become direct, and `rmp-serde` for the tests, which write shards. All are in `Cargo.lock` already, and `rattler_networking` and `uv-client` give the types of the first three in the interfaces that this change uses.
- `inflexa-r-recipes generate` reads the index of the channels through `build_gateway`, thus these requests get the retry too. `install plan` (`install/plan.rs`) shows their waits.
- Out of scope: `sbom`, `inflexa-catalog`, and the downloads of `inflexa-r-recipes` from CRAN, Bioconductor, and GitHub. The images get the change with the next release of `inflexa-pkg`.
