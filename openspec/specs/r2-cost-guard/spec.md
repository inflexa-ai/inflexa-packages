# r2-cost-guard Specification

## Purpose
Limits the monthly R2 cost of the public channel `packages.inflexa.dev`: an hourly guard estimates the month-to-date cost of the channel bucket and turns off public access at the custom domain when the estimate passes a shutdown threshold. The bill can pass the threshold by the usage between two runs and the delay of the analytics data.

## Requirements

### Requirement: The guard computes the month-to-date cost after the free quota
The guard SHALL read the operations and the storage of the channel bucket for the current calendar month in UTC from the Cloudflare GraphQL Analytics API. It SHALL price Class A operations at $4.50 per million after 1,000,000 free, Class B operations at $0.36 per million after 10,000,000 free, and storage at $0.0185 per GB-month after 10 GB-month free, and it SHALL round the usage of each item above the free quota up to the next billing unit (1,000,000 operations, 1 GB-month). Storage GB-month SHALL be the sum of the daily peak storage of the month divided by 30, with 1 GB equal to 10^9 bytes. Free operations SHALL cost nothing. The classes SHALL be the lists of the R2 pricing page of 2026-12-08, with the additions that the live usage of 2026-12-14 showed: `GetBucketNotificationConfiguration` and `GetBucketSippyConfiguration`. Each is a read of the bucket configuration, which the page does not list, and each is Class B like `GetBucketCors` and `GetBucketLocation`. The reason is that the page lists the other reads of the bucket configuration in Class B, and a Class A price would charge a read as a write. The page calls Sippy free but bills the operations that Sippy makes, and it does not say if a read of the Sippy configuration is free. Thus the guard prices it as Class B, which can only overestimate the cost:

- Class A: `ListBuckets`, `PutBucket`, `ListObjects`, `PutObject`, `CopyObject`, `CompleteMultipartUpload`, `CreateMultipartUpload`, `LifecycleStorageTierTransition`, `ListMultipartUploads`, `UploadPart`, `UploadPartCopy`, `ListParts`, `PutBucketEncryption`, `PutBucketCors`, `PutBucketLifecycleConfiguration`.
- Class B: `HeadBucket`, `HeadObject`, `GetObject`, `UsageSummary`, `GetBucketEncryption`, `GetBucketLocation`, `GetBucketCors`, `GetBucketLifecycleConfiguration`, `GetBucketNotificationConfiguration`, `GetBucketSippyConfiguration`.
- Free: `DeleteObject`, `DeleteBucket`, `AbortMultipartUpload`.

#### Scenario: Usage inside the free quota costs nothing
- **WHEN** the month has 900,000 Class A requests, 9,000,000 Class B requests, and storage under 10 GB-month
- **THEN** the cost is $0.00

#### Scenario: Usage above the free quota is rounded up to the next billing unit
- **WHEN** the month has 1,000,001 Class A requests, 12,500,000 Class B requests, and 11.2 GB-month of storage
- **THEN** the cost is $4.50 + 3 × $0.36 + 2 × $0.0185 = $5.617

### Requirement: The guard turns off public access when the cost passes the limit
When the month-to-date cost is greater than `R2_MONTHLY_LIMIT_USD` and public access at `packages.inflexa.dev` is on, a live run SHALL turn off public access at the custom domain, read the domain again and make sure that it reports access off, and open one GitHub issue that names the cost, the limit, and the time in UTC. When the cost is not greater than the limit, the guard SHALL change nothing. The guard SHALL never turn public access on.

#### Scenario: A cost above the limit turns off public access
- **WHEN** a live run computes a cost above the limit and the custom domain reports access on
- **THEN** the guard sends one request that turns access off, the decision is `disable`, and the workflow opens an issue with the cost, the limit, and the time

#### Scenario: A cost below the limit changes nothing
- **WHEN** a live run computes a cost equal to or below the limit
- **THEN** the guard sends no change request, the decision is `keep`, and the workflow opens no issue

#### Scenario: Access that is already off is not changed again
- **WHEN** a live run computes a cost above the limit and the custom domain reports access off
- **THEN** the guard sends no change request, the decision is `already-off`, and the workflow opens no issue

### Requirement: The guard fails closed when it cannot price the usage
The guard SHALL fail the run and change nothing when the usage read or the domain read fails or is incomplete: an HTTP or connection failure, a socket operation that passes the timeout, GraphQL errors, a missing account or node, a node that returns as many rows as the query limit, a malformed row, an operation type that has no known price class, a storage row with a storage class other than Standard, a malformed domain answer, or a missing or malformed input. An empty usage node SHALL count as zero usage. When the operations node holds more than one operation type without a price class, the failure SHALL name each of them, so that one run shows the full list.

#### Scenario: A failed usage read does not turn off access
- **WHEN** the GraphQL answer holds an error, or the request fails
- **THEN** the run exits non-zero, it sends no change request, and the failed run alerts a person

#### Scenario: An unknown operation type fails the run
- **WHEN** the operations node holds an `actionType` that is not in a price class
- **THEN** the run exits non-zero with a message that names the operation type, and it sends no change request

#### Scenario: One error names all unknown operation types
- **WHEN** the operations node holds more than one `actionType` that is not in a price class
- **THEN** the run exits non-zero with one message that names each unknown operation type once, in sorted order, with all malformed values shown as one `(a malformed value)` entry, and it sends no change request

#### Scenario: A malformed operation type is not echoed
- **WHEN** the operations node holds an `actionType` that is not a plain name of letters (`[A-Za-z]{1,64}`)
- **THEN** the run exits non-zero with a message that says the value is malformed, without the value

### Requirement: The dry run reads and computes but changes nothing
A dry run SHALL read the usage and the domain state, print the month-to-date usage, the cost, the limit, and the decision (`keep`, `would-disable`, or `already-off`), and send no change request. With recorded API answers, the dry run SHALL need no token, and pull-request CI SHALL run it.

#### Scenario: Pull-request CI runs the dry run without a token
- **WHEN** the `test` job runs on a pull request with the recorded API answers
- **THEN** the dry run prints the cost and the decision, and the job reads no secret and no environment

### Requirement: The guard runs each hour on main only, with least permission, and leaks no secret
The guard SHALL run on `schedule` each hour and on `workflow_dispatch`, only on `main`, in the GitHub environment `r2-guard`, with a token that is not the write token of `r2-publish`. The workflow SHALL default to `permissions: contents: read`, grant `issues: write` only to the guard job, pin each action by SHA, and run no job that reads a secret on a pull request. The token, the account id, and the bucket name SHALL come from environment secrets, and no message of the guard SHALL print their values, a request URL, or an API answer body.

#### Scenario: No secret value reaches the log
- **WHEN** the guard runs with a token, an account id, and a bucket name, and the run succeeds or fails
- **THEN** stdout and stderr hold none of the three values
