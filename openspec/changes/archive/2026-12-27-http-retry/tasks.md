# Tasks

## 1. Tests that fail first

- [x] 1.1 `fetch`: `429` with `Retry-After`, a `5xx`, a connection that ends in the body, the last message, a long `Retry-After`, `404` with one request
- [x] 1.2 `solve`: `429` for shards that are asked at the same time (one line), a connection that ends in a shard, `429` of the package index

## 2. Code

- [x] 2.1 `retry.rs`: the state of one request, and one middleware for conda and PyPI
- [x] 2.2 `build_gateway`, the client of `solve/pypi.rs`, and the download of `fetch.rs`

## 3. Proof

- [x] 3.1 A solve with the 747 R packages in the base passes on the real channel with shards, also two at the same time
- [x] 3.2 README and the responsibility map have the final state
