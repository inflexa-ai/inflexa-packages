# Give a package back to the base when the channel does not list its version

## Why

A base image keeps its archives for months, and a channel can take an archive out of its index at each time. Then a package that a request moved does not go back to the version of the base after `--remove`, and an install can stop although the image or the project has the archive (#139). In `removed`, the report can also name a package that does not give the removed PyPI package (#140).

## What Changes

- Each archive that the base or the active generation has is a candidate of the solve, also when no channel lists it, or when a channel with a higher priority has another version. The preference does not change.
- One rule decides which conda package gives a PyPI name: its version is one of PEP 440, and between two packages the first name in conda wins. The report of `activate` asks this rule, and its own search leaves.

## Impact

- Specs: `pkg-solve`, `pkg-install`. Code: `crates/inflexa-pkg/src/solve/` (`conda.rs`, `pypi.rs`, `mod.rs`) and `crates/inflexa-pkg/src/install/` (`channels.rs`, `removed.rs`).
- When two conda packages give one PyPI name in different versions, a solve can take the other one of the two. This and the return of a package that another channel hides are the only changes for channels that withdraw nothing.
- No new flag, no new field in the JSON, no new dependency.
