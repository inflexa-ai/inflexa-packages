# Proposal

## Why

`r-rcppgsl` of conda-forge needs GSL 2.7, and the base has GSL 2.8. When a requested package has `LinkingTo: RcppGSL`, its `host` gets an older `r-base` with GSL 2.7. The package builds, links `libgsl.so.25`, and does not load in the project. Eight packages of the trial of #144 fail in this way, for example `mvabund`.

## What Changes

- The solver gets the recipes of the install beside the packages of the channels, when no package of a channel gives `host` the libraries of the project. Its solution says which recipes must be built.
- The libraries of `host` that keep the version of the project are a maximal set. No channel and no recipe can keep one more beside them.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-install`: the libraries of `host`.

## Impact

- `crates/inflexa-pkg`: `solve/host.rs`, `install/plan.rs`.
- An install whose `host` solves with the packages of the lock has the same plan as before.
