# Design

## Context

See `proposal.md` for the motivation. The channel bucket (Standard storage, no jurisdiction) serves anonymous reads at the custom domain `packages.inflexa.dev`. The `r2.dev` address is off. The environment `r2-publish` holds the write credentials of #16, and this change does not use it.

Sources, read on 2026-12-14:

- R2 pricing, `https://developers.cloudflare.com/r2/pricing/`, modified 2026-12-08.
- R2 metrics and analytics, `https://developers.cloudflare.com/r2/platform/metrics-analytics/`, modified 2026-12-01.
- GraphQL Analytics API errors, `https://developers.cloudflare.com/analytics/graphql-api/errors/`, and limits, `https://developers.cloudflare.com/analytics/graphql-api/limits/`, modified 2026-11-23.
- R2 custom domain API, `https://developers.cloudflare.com/api/resources/r2/subresources/buckets/subresources/domains/subresources/custom/methods/get/` and `.../methods/update/`.
- R2 API token permission groups, `https://developers.cloudflare.com/r2/api/tokens/`.
- The GraphQL schema of the R2 datasets (`AccountR2OperationsAdaptiveGroupsDimensions`, `AccountR2StorageAdaptiveGroupsDimensions`), from the schema docs at `https://pages.johnspurlock.com/graphql-schema-docs/cloudflare.html`. Introspection needs a token, and none was available for this change.

Probe results: an unauthenticated `POST https://api.cloudflare.com/client/v4/graphql` and `PUT .../r2/buckets/x/domains/custom/packages.inflexa.dev` both return HTTP 400 with `{"success":false,"errors":[{"code":9106,...}]}`. Thus the endpoints exist, and the REST error envelope is the documented one. No live usage answer can be recorded before a Cloudflare account admin makes the token. The fixtures follow the documented response shapes, and the first dry run on `main` proves the live shapes.

## Goals / Non-Goals

**Goals:**

- One script, one cost rule, one decision. The script fails when it cannot price the usage completely, and it never turns access off by error.
- The dry run with fixtures runs in pull-request CI without a token.

**Non-Goals:**

- Turning access on again. A person does this.
- Account-wide cost. The issue names the bucket of the channel.
- Infrequent Access prices. The bucket uses Standard storage.

## Decisions

### 1. Prices and units

The script holds the prices of the pricing page as constants:

| Item | Price | Free each month | Billing unit |
| --- | --- | --- | --- |
| Storage | $0.0185 per GB-month | 10 GB-month | 1 GB-month |
| Class A operations | $4.50 per million | 1,000,000 | 1,000,000 |
| Class B operations | $0.36 per million | 10,000,000 | 1,000,000 |

The cost of each item is `ceil(max(0, usage - free) / unit) * price`. The pricing page rounds usage up to the next billing unit. The total is the sum of the items, in `decimal.Decimal`. Egress is free.

- The storage price is the new price. Pay-as-you-go accounts keep $0.015 until 2027-03-15. The higher price can only overestimate the cost.
- 1 GB is 10^9 bytes. This unit is smaller than 2^30 bytes, so it can only overestimate the cost.
- The free quota is per account. If another bucket of the account uses the quota, the bucket cost underestimates the bill. The setup of #16 made one bucket in the account (see Risks).

### 2. Operation classes

The script maps `actionType` to a class with the lists of the pricing page. The spec holds the lists.

An `actionType` that is not in a list fails the run and names the type. The message holds the value only when it matches `[A-Za-z]{1,64}`, else it says that the value is malformed. The same rule applies to `storageClass`. A GraphQL error code is shown when it matches `[A-Za-z_]{1,64}`. Alternative: count an unknown type as Class A. It keeps the guard on, but it prices with a guess, and the brief asks for no decision on a guess. A failed run alerts a person, who adds the type to a list.

The script counts each request, also a request that failed (`actionStatus` is not used). This can only overestimate the cost.

### 3. Usage queries

One GraphQL request (`POST https://api.cloudflare.com/client/v4/graphql`) holds two nodes under `viewer.accounts(filter: {accountTag})`:

- `r2OperationsAdaptiveGroups(limit: 10000, filter: {bucketName, datetime_geq: <month start>, datetime_lt: <now>})`, `sum { requests }`, `dimensions { actionType }`. No doc gives the `storageClass` of a bucket-level operation or of a read of a missing key, so the operations node does not group by it. The storage node proves that the stored data is Standard.
- `r2StorageAdaptiveGroups(limit: 10000, filter: {bucketName, date_geq: <month start date>, date_leq: <today>})`, `max { payloadSize metadataSize }`, `dimensions { date storageClass }`.

The month is the calendar month in UTC. A month has at most 31 days, which is the maximum range of a query.

Storage GB-month to date is `sum over days (max payloadSize + max metadataSize) / 10^9 / 30`. The pricing page averages the daily peak over a 30-day period. The sum of the two maxima is at least the peak of the sum, so it can only overestimate.

### 4. Fail-closed rules

The run fails (exit 1, a message on stderr, no change) when:

- the HTTP status is not 200 (a redirect included), the connection fails, or one socket operation (connect or one read) passes 30 seconds. The limit is not on the full request. The workflow runs the script under `timeout 120`, so a peer that sends a few bytes before each 30 seconds, or a DNS lookup that hangs, fails the step with exit 124. The run then ends as a failure and alerts a person. A job that `timeout-minutes` stops ends as cancelled, which can send no alert. This item does not obey the opening sentence: the step exits 124 with no message from the script, and a kill after the `PUT` can leave access off with no issue, as in Decision 5
- the GraphQL `errors` array is not null or empty, or `data` is null. The message names each `extensions.code` that is a plain name, because the first live run is the first check of the query against the live schema
- `viewer.accounts` does not hold exactly one account
- a node is missing, or a node returns 10000 rows (the result can be truncated)
- a row is malformed (a value is missing or not a non-negative integer)
- an `actionType` is not in a class list, or a storage row has a `storageClass` that is not `Standard`
- the custom domain answer has `success` not true, or `result.enabled` is not a boolean
- an input is missing or malformed

An empty node is usage zero. At the start of a month, and for a bucket with no storage samples, Cloudflare returns no rows. Analytics data arrives some minutes late, so the cost to date is a little low. The cost to date only grows, so the next hour sees the late data.

### 5. Decision and the custom domain

The script reads the custom domain state with `GET /accounts/{account}/r2/buckets/{bucket}/domains/custom/packages.inflexa.dev`. The decision is:

| Cost against limit | Domain enabled | Domain disabled |
| --- | --- | --- |
| cost <= limit | `keep` | `keep` |
| cost > limit, live run | `disable`: `PUT {"enabled": false}`, then the job opens an issue | `already-off`: no change, no issue |
| cost > limit, dry run | `would-disable`: no change | `already-off`: no change |

After the `PUT`, the script makes sure that the answer has `success: true`, and reads the domain again with the `GET`. If access is still on, the run fails. The `PUT` answer marks `result.enabled` optional, and the `GET` answer does not. The read before the change makes the hourly run idempotent: one issue for one shutdown. If the issue step fails after the change, the run fails, and the failure notification is the alert. The next runs see `already-off` and open no issue. If a person turns access on again while the cost is still above the limit, the next run turns it off again and opens a new issue. To keep access on, the person raises `R2_MONTHLY_LIMIT_USD`.

The script writes `decision` and `cost` to `$GITHUB_OUTPUT`. The workflow opens the issue with `gh issue create` only when `decision` is `disable`.

### 6. Requests and dry run

The script reads the API through one function `request(method, path, body) -> dict`. The live function uses `urllib.request` with `Authorization: Bearer`, a 30-second timeout, and the host `https://api.cloudflare.com/client/v4`. It follows no redirect, because urllib sends the token to the host of the redirect, and the Cloudflare API does not redirect. With `--fixtures DIR`, the function reads `DIR/graphql.json` and `DIR/domain.json`, and it refuses each write. `--fixtures` implies the dry run, and an empty `--fixtures` value fails the run. `--dry-run` without fixtures reads the live API and changes nothing.

### 7. Inputs and secret hygiene

- `CLOUDFLARE_API_TOKEN` (secret), `R2_ACCOUNT_ID` (secret, 32 lowercase hex), `R2_BUCKET` (secret, the rule of `scripts/index-channel.sh`: `^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$`), `R2_MONTHLY_LIMIT_USD` (variable, a positive decimal). `ARCHITECTURE.md` forbids an account id or an internal bucket name in a log, and GitHub masks only secrets, so the account id and the bucket name are secrets as in #16.
- The fixture dry run needs only `R2_MONTHLY_LIMIT_USD`.
- The messages of the script name an input, never its value. An error message never holds a URL, a request body, or an answer body. The answer of the API can echo the account id.
- The custom domain is the constant `packages.inflexa.dev`. It is public in the repository already.

### 8. Workflow

- Triggers: `schedule` (`17 * * * *`), `workflow_dispatch` with the input `dry_run` (boolean, default `true`), `pull_request` and `push` to `main` on the paths of the workflow and the script.
- Top-level `permissions: contents: read`. Actions are pinned by SHA. `persist-credentials: false`.
- Job `test`: on `pull_request` and `push`. No environment, no secret. It runs the unit tests and the fixture dry run with `python3 -I`.
- The step runs the script under `timeout 120` (Decision 4).
- The step maps `DRY_RUN` with a `case`: `true` gives the dry run, `false` gives the live run, and each other value fails the step.
- Job `guard`: on `schedule` and `workflow_dispatch`, `github.ref == 'refs/heads/main'`, `environment: r2-guard`, `permissions: contents: read, issues: write`, `timeout-minutes: 10`. The concurrency group `r2-cost-guard` does not cancel a run in progress.
- A failed scheduled run sends the GitHub failure notification. This is the alert of the fail-closed rule.

### 9. Language

Python standard library, because the runner has it, and the existing workflows use `python3 -I` already. A Rust binary adds a build to each hourly run. A shell script with `curl` and `jq` cannot do decimal arithmetic without a guess.

## Risks / Trade-offs

- [The token is account-wide] `Workers R2 Storage: Write` is the only permission group that can change a custom domain. It is "Admin Read & Write": it can make and delete buckets, change bucket settings, and read and write objects in each bucket of the account. It is the most powerful R2 credential of the repository. → Mitigation: only the `guard` job on `main` in `r2-guard` reads it. A Cloudflare account admin can set a TTL on the token.
- [The free quota is per account] → A second bucket in the account makes the guard underestimate. Mitigation: the PR notes it. The guard of a second bucket needs a change of this design.
- [The billing period is not the calendar month] → Mitigation: the PR notes it. In the worst case, a period that covers two calendar months costs up to two limits.
- [The limit is a threshold, not a cap] Usage accrues between the hourly runs and while analytics data is late. → The bill can pass the limit by the usage of about one hour. Set the limit below the amount that must not be passed.
- [Adaptive sampling] Operation counts are estimates of Cloudflare. → The price rounding up to the next million covers small errors.
- [Unknown operation names stop the guard] → Each failed run alerts a person. The fix is one line in a class list. The known rows give a lower bound of the cost, and a lower bound above the limit is not an error. The guard still does not act on it: a partial answer has one rule, fail, and a second rule is a second path that decides a shutdown. This is an accepted trade-off.
- [Overestimation makes a shutdown cheaper for an attacker] The guard counts failed requests. If R2 records rejected anonymous writes as Class A `PutObject`, about 4,000,001 of them pass a limit of $15. → The guard does not read `actionStatus`. After the first dry run, a Cloudflare account admin runs this query one time in the GraphQL explorer of the Cloudflare dashboard, with the same month filter as the guard. If public traffic shows failed write rows, the admin decides whether to exclude them.

  ```graphql
  query R2OperationStatus($accountTag: string!, $bucket: string!, $start: Time!, $end: Time!) {
    viewer {
      accounts(filter: {accountTag: $accountTag}) {
        r2OperationsAdaptiveGroups(limit: 10000, filter: {bucketName: $bucket, datetime_geq: $start, datetime_lt: $end}) {
          sum { requests }
          dimensions { actionType actionStatus }
        }
      }
    }
  }
  ```
- [The GitHub schedule stops] GitHub disables a scheduled workflow of a public repository after 60 days with no repository activity. The failure notification of a scheduled run goes only to the user who last changed the cron line. → The PR notes both. A keepalive is out of scope.
- [The live shapes are not recorded] → The first `workflow_dispatch` dry run on `main` proves them. A scheduled live run can come before that dry run. It changes access only on a complete, valid answer whose cost passes the limit, because each unexpected shape fails the run (Decision 4). An activation flag is a second owner of the live state, so the design has none.

## Migration Plan

1. Before the merge, a repository admin makes the environment `r2-guard` with the branch rule `main`, and a Cloudflare account admin makes the token. The admins store the settings (see the PR, "Settings before merge"). If the settings do not exist at the first run, GitHub makes the environment with no branch rule, and the `guard` job fails on the missing inputs each hour.
2. Merge. The schedule starts.
3. Before minute 17, run the workflow with `workflow_dispatch` and `dry_run: true`. The log shows the cost and the decision. Then run the one-time `actionStatus` query (see Risks).
4. Rollback: disable the workflow in GitHub, or revert the commit.
