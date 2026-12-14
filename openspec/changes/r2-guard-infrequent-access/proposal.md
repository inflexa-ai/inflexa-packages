## Why

The dry run of the R2 cost guard on `main` after PR #26 failed: `storage holds storage class 'InfrequentAccess', only Standard has a price` (run 49319415619, issue #24). The storage node of the live usage returns a row with the storage class `InfrequentAccess`. The guard prices only Standard, so each hourly run fails.

## What Changes

- Price the Infrequent Access storage class from the R2 pricing page: storage, Class A and Class B operations, and data retrieval. The free tier applies only to Standard.
- Read the operations grouped by storage class, and price each group with the table of its class.
- One error names all unknown operation types and all unknown storage classes of one run.
- The strict rule stays: an unknown storage class or operation type fails the run, with no default price.

## Capabilities

### Modified Capabilities

- `r2-cost-guard`: the cost of the month for each storage class, and the failure for unknown storage classes.

## Impact

`scripts/r2-cost-guard/r2_cost_guard.py`, its tests, and `openspec/specs/r2-cost-guard/spec.md`. The limit, the Standard prices, and the shutdown logic do not change.
