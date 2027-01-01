# The first install names what moved

## Why

The first install of a project can move a package of the base, and its result does not tell it (#213, F6). `--cran tidyverse` moves `libjpeg-turbo` from 3.2.1 to 3.2.2, and `changed` is empty. `activate` compares only with the active generation, and the first install has none. A later install has the same fault when it adds a named environment.

## What Changes

- `lock` calculates `removed`, `left`, and `changed`, and `activate` reports them. `lock` has the base, the active generation, and the final locks. `activate` has no base.
- An environment that the active generation does not have is compared with the one of the base.

## Impact

- Spec: `pkg-install`. Code: `crates/inflexa-pkg/src/install/`.
