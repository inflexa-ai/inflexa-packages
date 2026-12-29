# Run the required checks in a merge queue

## Why

`main` requires that a pull request is up to date. Thus each merge makes each other pull request old: it needs a rebase, a push, and a new CI run. The user decided on a merge queue. GitHub then tests each pull request on the newest `main` and merges it.

## What Changes

- `ci.yml`, `dco.yml`, and `version-guard.yml` run on `merge_group`.
- The checks of `dco.yml` and `version-guard.yml` are about the author of a pull request. In the queue, their jobs pass without them.
- A test makes sure that no other workflow runs in the queue.

## Impact

- Specs: `workspace-layout`.
- Not in this change: the settings of the queue. An administrator makes them after the merge.
