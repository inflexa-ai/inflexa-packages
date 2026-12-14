# Proposal

## Why

Cloudflare has no hard spending cap for R2. A flood of requests that miss the cache can cost money, and the zone rules can fail. Issue #17 asks for a guard that bounds the monthly cost of the public channel `packages.inflexa.dev`.

## What Changes

- Add `scripts/r2-cost-guard/r2_cost_guard.py`, a Python standard-library script that reads the month-to-date R2 operations and storage of the channel bucket from the Cloudflare GraphQL Analytics API, computes the cost after the free monthly quota with the public R2 prices, and turns off public access at the custom domain `packages.inflexa.dev` when the cost passes `R2_MONTHLY_LIMIT_USD`.
- A dry-run mode reads and computes but changes nothing. With recorded API answers (fixtures), the dry run needs no token, so pull-request CI runs it.
- Add `.github/workflows/r2-cost-guard.yml`: a secret-free `test` job on pull requests and `main` pushes, and a `guard` job each hour (`schedule`) and on `workflow_dispatch`, on `main` only, in the GitHub environment `r2-guard`. When the guard turns access off, the job opens an issue that names the cost and the time.
- A person turns access on again. The guard never turns access on.

## Capabilities

### New Capabilities

- `r2-cost-guard`: hourly month-to-date R2 cost computation for the channel bucket, fail-closed usage reads, the limit decision that turns off public access at the custom domain, the alert issue, the dry run, and secret hygiene.

### Modified Capabilities

## Impact

- New files: `.github/workflows/r2-cost-guard.yml`, `scripts/r2-cost-guard/r2_cost_guard.py`, `scripts/r2-cost-guard/test_r2_cost_guard.py`, `scripts/r2-cost-guard/fixtures/*.json`.
- Modified files: `README.md` (repository layout).
- No new dependency. The script uses the Python standard library of the runner.
- Before merge: a repository admin makes the environment `r2-guard` (`main` only). A Cloudflare account admin makes an account API token with `Account Analytics: Read` and `Workers R2 Storage: Write`, and stores it with the account id, the bucket name, and the limit in that environment.
- Out of scope: the workflows of #16, the zone rules, and the writes of #7.
