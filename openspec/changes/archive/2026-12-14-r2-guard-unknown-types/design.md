## Context

Issue #24 follows #17. The live usage holds an `actionType` that the pricing page of 2026-12-08 does not list.

## Decisions

### 1. Class of GetBucketNotificationConfiguration

`GetBucketNotificationConfiguration` is Class B. Source: the R2 pricing page (https://developers.cloudflare.com/r2/pricing/) lists the reads of the bucket configuration (`GetBucketCors`, `GetBucketLocation`, `GetBucketEncryption`, `GetBucketLifecycleConfiguration`) in Class B, and it lists no type for the notification configuration. This operation is a read of the bucket configuration like these, so it is Class B ($0.36 per million after 10,000,000 free). Class A would price a read as a write, and a free price would not be a fact of the page.

### 2. The strict rule stays

The guard has no default price for an unknown type. The user decided on 2026-12-14 to keep the strict list: each failed run shows the missing types, and a person adds them until the job is clean.

### 3. One error names all unknown types

`count_operations` collects each operation type that has no price class, and it fails after the loop with one message. The names are sorted and unique. Each name keeps the display rule of the first design (`[A-Za-z]{1,64}`, else `(a malformed value)`), so all malformed values show as one entry. One type reads `operation type 'X' has no price class`. More types read `operation types 'X', 'Y' have no price class`. A row with a bad request count still fails at once, because it is not a missing price class.

## Risks

- The pricing page can list the type later with a different class. Then the list and the spec must follow the page.
