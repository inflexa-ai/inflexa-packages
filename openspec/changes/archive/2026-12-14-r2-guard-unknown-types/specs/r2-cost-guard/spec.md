## MODIFIED Requirements

### Requirement: The guard computes the month-to-date cost after the free quota
The guard SHALL read the operations and the storage of the channel bucket for the current calendar month in UTC from the Cloudflare GraphQL Analytics API. It SHALL price Class A operations at $4.50 per million after 1,000,000 free, Class B operations at $0.36 per million after 10,000,000 free, and storage at $0.0185 per GB-month after 10 GB-month free, and it SHALL round the usage of each item above the free quota up to the next billing unit (1,000,000 operations, 1 GB-month). Storage GB-month SHALL be the sum of the daily peak storage of the month divided by 30, with 1 GB equal to 10^9 bytes. Free operations SHALL cost nothing. The classes SHALL be the lists of the R2 pricing page of 2026-12-08, with one addition that the live usage of 2026-12-14 showed: `GetBucketNotificationConfiguration`, a read of the bucket configuration, which the page does not list, is Class B like `GetBucketCors` and `GetBucketLocation`:

- Class A: `ListBuckets`, `PutBucket`, `ListObjects`, `PutObject`, `CopyObject`, `CompleteMultipartUpload`, `CreateMultipartUpload`, `LifecycleStorageTierTransition`, `ListMultipartUploads`, `UploadPart`, `UploadPartCopy`, `ListParts`, `PutBucketEncryption`, `PutBucketCors`, `PutBucketLifecycleConfiguration`.
- Class B: `HeadBucket`, `HeadObject`, `GetObject`, `UsageSummary`, `GetBucketEncryption`, `GetBucketLocation`, `GetBucketCors`, `GetBucketLifecycleConfiguration`, `GetBucketNotificationConfiguration`.
- Free: `DeleteObject`, `DeleteBucket`, `AbortMultipartUpload`.

#### Scenario: Usage inside the free quota costs nothing
- **WHEN** the month has 900,000 Class A requests, 9,000,000 Class B requests, and storage under 10 GB-month
- **THEN** the cost is $0.00

#### Scenario: Usage above the free quota is rounded up to the next billing unit
- **WHEN** the month has 1,000,001 Class A requests, 12,500,000 Class B requests, and 11.2 GB-month of storage
- **THEN** the cost is $4.50 + 3 × $0.36 + 2 × $0.0185 = $5.617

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
