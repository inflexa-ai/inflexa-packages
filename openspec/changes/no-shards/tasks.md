## 1. Index without shards

- [x] 1.1 Write each index without shards in `index-channel.sh`, and call it from `publish.sh`.
- [x] 1.2 Refuse a channel with an index of the shards before the first write, with tests for HTTP 200 and HTTP 403.
- [x] 1.3 Refuse a `PUT` of a shard in the strict proxy.

## 2. Clients

- [x] 2.1 Fail the two smoke tests when the channel has an index of the shards, with tests.

## 3. Documents

- [x] 3.1 Tell in README.md what a person deletes, and in ARCHITECTURE.md why the channel has no shards.
