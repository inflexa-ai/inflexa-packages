# Give only true hints, and name the newest version when a request gets an older one

## Why

A hint of `plan` must be an install that works. Two hints are not true or ask for too much: the one for an old request names each replaced request, and the one for a built package also comes with `--env`, where its `--conda` goes into the wrong environment. And a request without a version can get a version that is years old, with no message: `--tool meme` on `linux-aarch64` gives 4.11.2 of 2016, although 5.5.9 is there (#138).

## What Changes

- The hint for an old request names only the requests that the base refuses.
- An install with `--env` gets no hint that names a `--conda` for `default`.
- When a new request and an old one exclude each other, the hint of `solve` names the new one, if it solves alone. This needs no removal of the old one.
- `solve`, `install plan`, and `install activate` have a new list `older`. It names the newest version of the channel, and a request that gives a newer one.

## Impact

- Specs: `pkg-solve`, `pkg-install`, `pkg-json-results`. Code: `crates/inflexa-pkg/src/solve/` (`older.rs`, `hint.rs`, `conda.rs`, `mod.rs`, `result.rs`) and `crates/inflexa-pkg/src/install/` (`plan.rs`, `channels.rs`, `activate.rs`).
- No solution changes. A request with an older version costs at most three more solves of its environment, for the first 10 requests.
- `older` is an additive field, and the `schema` number does not change.
- Not in this change: the message of a dropped package can name a request that has no part in it, and an older version from PyPI has no message.
