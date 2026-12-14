## Context

Issue #24 follows #17. The live storage node holds rows with `storageClass: InfrequentAccess`. The R2 pricing page (https://developers.cloudflare.com/r2/pricing/, modified 2026-12-08) gives a separate price table for Infrequent Access, and says: "The free tier only applies to Standard storage, and does not apply to Infrequent Access storage."

The GraphQL schema has a `storageClass` dimension on `r2OperationsAdaptiveGroups` ("The storage class that applies to this request") and on `r2StorageAdaptiveGroups`. The operations node also has the sums `responseBytes` ("Sum of retrieved bytes") and `responseObjectSize` ("Sum of Response Object Sizes").

## Decisions

### 1. One price table for each storage class

`PRICES` maps a storage class to its prices and free quota:

| Class | Class A per million | Class B per million | Storage per GB-month | Retrieval per GB | Free A | Free B | Free storage |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `Standard` | $4.50 | $0.36 | $0.0185 | $0 | 1,000,000 | 10,000,000 | 10 GB-month |
| `InfrequentAccess` | $9.00 | $0.90 | $0.01 | $0.01 | 0 | 0 | 0 |

The guard rounds each item of each class up to its billing unit, as for Standard: 1,000,000 operations, 1 GB-month, and 1 GB of retrieval. The operation lists (Class A, Class B, Free) are the same for each class, because the page gives one list.

### 2. The operations are grouped by storage class

The query adds `storageClass` to the dimensions of the operations node. Each row is priced with the table of its class. An operation row whose class is unknown fails the run like a storage row.

This changes decision 3 of the archived design `2026-12-14-r2-cost-guard`, which did not group the operations by class, because no doc gives the `storageClass` of a bucket-level operation or of a read of a missing key. That reason stays true. But Infrequent Access operations have their own prices, so the guard cannot price them without the class. If a live row carries an empty or other class, the run fails, and the error names that class with the full list. No token for the live usage was available for this change, so the dry run on `main` after the merge shows the classes. Then a follow-up change prices each new class.

### 3. Data retrieval is the bytes of each read and the object size of each copy, and each copy is an Infrequent Access retrieval

The page bills retrieval "any time objects are read or copied". The guard counts `sum.responseBytes` ("Sum of retrieved bytes") of the `GetObject` rows in the class of the row. It counts `sum.responseObjectSize` of the `CopyObject` and `UploadPartCopy` rows as Infrequent Access retrieval, whatever the class of the row. A copy returns no object body, so only the object size can measure the bytes that it reads. The guard assumes that a read bills the bytes of the answer. The pricing page does not say which bytes a range read bills. With the object size, each small range request on a large object prices as the full object. For example, about 1,500 range requests on 1 GB objects pass a limit of $15, and that makes a shutdown cheap for an attacker. `HeadObject` reads metadata only, so it is not a retrieval. The schema does not say which object and which class apply to a copy row. If the class of the row is the destination, a copy from Infrequent Access to Standard hides its retrieval. Thus the guard charges each copy at the Infrequent Access retrieval price (decision of the user, 2026-12-14). Compared with the class of the row, this rule can only raise the cost. The channel publishes with `PutObject`, so a copy is not an expected operation of the bucket.

### 4. The strict rule extends to storage classes

The guard has no default price for an unknown storage class (decision of the user, 2026-12-14). The guard collects the unknown operation types and the unknown storage classes of both nodes, and fails after the loops with one message, for example `graphql: operation type 'X' has no price class, and storage class 'Y' has no price`. A storage class is shown when it matches `[A-Za-z]{0,64}`, thus an empty class shows as `''`, so that the next run names it. A row with a bad count still fails at once.

### 5. The output shows the usage of each class

The guard prints one usage line for each class of `PRICES`. The outputs of `GITHUB_OUTPUT` do not change.

## Risks

- Infrequent Access has a minimum storage duration of 30 days. An object that is deleted, moved, or replaced earlier is billed for 30 days. The aggregate storage data has no age of an object, so the guard does not include this charge, and it can underestimate the cost of early deletions. A fail-closed rule for each Infrequent Access delete would fail on the normal lifecycle of the bucket. The user accepts this trade-off (2026-12-14).
- If a range read bills the full object, the guard underestimates the retrieval of range reads. The guard accepts this, because the object size makes a shutdown cheap for an attacker (decision 3).
- No doc or schema text defines `responseObjectSize` for a copy row. If it is 0 or partial, the guard charges less retrieval than the bill. If it is the full source size for an `UploadPartCopy` with a range, the guard charges more.
- The Class A price of a copy uses the class of the row. If the row carries the class of the destination, a copy from Infrequent Access to Standard is priced at the Standard Class A price, with the Standard free quota. The channel does not copy, so the guard accepts this.
