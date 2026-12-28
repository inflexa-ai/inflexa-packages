# Proposal

## Why

An R package that uses a system library must build at the first try (issue #144). A trial of 42 CRAN packages that link a library on the two platforms showed these causes of a failure:

- The table of system requirements has no package for a rule. Thus the install refuses 67 packages of CRAN.
- The package does not declare the library. Thus the compiler does not find its header.

## What Changes

- Each vendored rule has a package of conda-forge or a written reason.
- The generator reads the `#include` lines of the C and C++ files of a source archive. It adds each library of a table of headers that a requested package does not declare.

A third cause stays for the next change: `host` gets an older GSL than the project has, because `r-rcppgsl` of conda-forge needs it.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `r-recipe-generator`: the counterparts, the reasons, and the includes.

## Impact

- `crates/inflexa-r-recipes`: `sysreqs.rs`, the new `includes.rs`, `fetch.rs`, `generate.rs`.
- No recipe of `r-lock.json` changes.
