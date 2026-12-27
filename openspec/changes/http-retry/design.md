# Design

## Context

Facts from the code of the locked versions:

| Client | Retry today | `Retry-After` |
| --- | --- | --- |
| `Gateway` of rattler (shards, shard index) | none | ignored |
| `Gateway` of rattler (`repodata.json.zst`) | 3, only for a connection that is lost in the body | ignored |
| `RegistryClient` of uv | 3, for each 5xx, `408`, `429`, and a lost connection, also in the body | ignored |
| `fetch` | none | ignored |

- `Gateway` takes a `ClientWithMiddleware`, and uv takes `extra_middleware`, which runs inside its retry.
- `astral-reqwest-retry` (in `Cargo.lock` through uv) decides the pause from a policy that does not see the answer, thus it cannot obey `Retry-After`.
- `uv_client::retryable_on_request_failure` is public. It knows the forms of a lost connection, also the ones of HTTP/2 and of a body.
- `astral-reqwest-retry` has the type of the answer of that function, thus it is a direct dependency too. It is in `Cargo.lock` already.
- `copy_verified` of `fetch.rs` is also in use in `inflexa-catalog`, which has its own loop of 3 attempts.

## Decisions

### One module owns the pause, the line, and the last message

`retry.rs` has the state of one request (`Retry`). It decides if another attempt comes, waits, prints the line, and writes the last error. The three clients use it:

1. **conda.** A middleware sends the request again. It owns the attempts.
2. **`fetch`.** A loop around the download of one archive, because a connection can end after 500 MB, and a middleware does not see the body. Each attempt writes a new file. `copy_verified` keeps its one attempt for `inflexa-catalog`.
3. **PyPI.** The same middleware as conda, inside the retry of uv. It does not multiply the attempts: after the last one it gives the error `GaveUp`, which has no source, and `retryable_on_request_failure` gives no class to it, thus uv does not try again. What stays for uv is a connection that ends in the body of an answer, and `501`. uv has its own pause for them and says nothing. A list of packages can thus have more than 4 requests, when both kinds of failure come again and again.

rattler has a loop of its own for a connection that ends in the body of `repodata.json.zst`, and each turn of it is a new request for the middleware. Thus such a file can get more than 4 requests, at most 16, and only when both kinds of failure come again and again. The change does not try to share a count with that loop: rattler gives no access to it.

### What gets another attempt

- `408`, `429`, each `5xx` but `501`, and each error that `retryable_on_request_failure` calls transient. A CDN gives `502`, `504`, and `520` to `524` for a short fault. A wrong certificate is not transient.
- An error of a request that this function has no class for, for example an answer that is not HTTP. uv tries it again too when the method is safe.
- `501` gets no other attempt: rattler takes it as "this channel has no shards" and reads `repodata.json`. For PyPI, uv tries it again. Other answers, for example `404`, get none too.
- Only a request with a safe method. Each request of these clients is a `GET` or a `HEAD` today, and the middleware does not depend on it.
- reqwest sends a request again when an HTTP/2 server refuses the stream before it does any work (`REFUSED_STREAM`, or a `GOAWAY` for a later stream), at most 2 times. The attempts here do not count this, and it stays: without it, an install would wait a second for a normal event of HTTP/2.

### The pause and its bound

- `Retry-After` in seconds, but at least 1, 2, and 4 s for the three pauses, and one second more in each case. Cloudflare rounds the header down: measured on our channel, it counts down from 10, and in the last moment of a block it is `0` while the next requests still get `429`. With the exact value, one request used its attempts in 40 ms and the solve stopped. With the minimum alone, a request needed its last attempt. A `Retry-After` with a date counts as absent. The limit of our channel sends seconds. To read a date needs one more direct dependency, and I know no host of a user that sends one.
- Each pause has up to a quarter more, at random, so that two installs behind one address do not come back at the same moment.
- 3 more attempts, as uv and `inflexa-catalog` have. The proof on the real channel: a solve of 750 shards passes in 41 s, and two at the same time behind one address pass in 79 s (limit of 300 requests in 10 s, 2026-12-27).
- When `Retry-After` is more than 60 s, the request fails at once, and the message gives the number. Thus the longest pause is 76 s (60, the second, and a quarter). To ask earlier breaks the wish of the server, and a longer silent wait looks like a hang.

### A lost body of a shard

rattler does not ask again when the connection ends in the body of a shard or of the index of the shards. Thus the middleware reads the body of each `*.msgpack.zst` with a success itself, and an error there leads to another attempt. The body of a refusal stays unread: its loss must not hide the status and `Retry-After`. Each other answer goes on as a stream, and rattler has its own retry for it.

rattler collects the same body again, thus it is in memory two times for a moment. The limit is 64 MiB for one body, and more ends the request with no other attempt. The largest index is 1.0 MB (`conda-forge/noarch`), and the largest cached shard of a solve with our 747 R packages is 2.6 MB (2026-12-27).

### One line for the person

Up to 16 requests wait at the same time. The first one prints. Another one to the same host prints only when its pause ends clearly later than the end that the last line named: more than 1 s and the random part. Each host has its own end, thus the wait of one host does not hide the wait of another. The line names the complete pause, with the second and the random part, rounded up. The text has the host and no URL, because a URL can have a credential. After a redirect it is the host that answered. When a connection to the second host fails, reqwest gives only the first URL, thus the line names the first host.

The advice to wait some minutes comes only after an HTTP status. For a connection, the cause says more, for example a name that does not exist.

### The recipe generator is a child process

`inflexa-r-recipes generate` reads the index of the channels with the same client, and `install plan` runs it with a pipe for stderr. Thus `install plan` reads this pipe line by line and shows a line of a wait at once. `retry.rs` writes the line and knows it again, thus its form has one owner.

## Responsibility map

| Rule | Text | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| H1 | After `408`, `429`, or a `5xx`, a request comes again, not before `Retry-After`, and not before 1, 2, and 4 s. A lost body does not hide the status | `retry.rs` `Transient::of_response`, `Retry::wait`, `with_complete_body` | `scenario_a_download_gets_another_attempt`, `scenario_a_server_that_stays_at_its_limit`, `a_lost_body_of_a_refusal_keeps_its_status` | C1, K10, K11 |
| H2 | A connection that is lost before or in the answer leads to another attempt, for a shard and for an archive. uv does it for the body of a PyPI answer | `retry.rs` `Transient::of_error`, `with_complete_body` | `scenario_a_download_gets_another_attempt`, `scenario_a_connection_that_ends_in_a_shard`, `a_connection_that_ends_in_the_answer_of_a_package_index` | K9, T3, K12 |
| H3 | One request of a shard, a list of PyPI, or an archive has at most 4 attempts, and none waits after the last. The nested loops are the ones of rattler and uv for a lost body (rattler: at most 16), of uv for `501`, and of reqwest for a refused stream | `retry.rs` `ATTEMPTS`, `Retry::wait`, `GaveUp` | `scenario_a_server_that_stays_at_its_limit`, `uv_does_not_multiply_the_attempts` | K1, C2, C3, K4 |
| H4 | `Retry-After` of more than 60 s, `501`, and an answer that is not in H1 give no wait | `retry.rs` `Retry::wait`, `Transient::of_response` | `scenario_a_wait_that_is_too_long`, `a_package_index_with_a_wait_that_is_too_long`, `scenario_a_channel_without_shards_gives_no_wait`, `tests/fetch.rs` `scenario_a_failed_download_leaves_no_file` | C1 |
| H5 | conda and PyPI have one mechanism, `RetryRequests`. uv sees an answer or `GaveUp` | `solve/conda.rs` `build_gateway`, `solve/pypi.rs` | `scenario_a_package_index_at_its_limit`, `uv_does_not_multiply_the_attempts` | K1, C2 |
| H6 | Requests to one host that wait at the same time give one line on stderr with the complete pause. Each host has its line. stdout has only the result | `retry.rs` `show`, `complete_pause` | `scenario_a_channel_at_its_limit_does_not_stop_an_install`, `each_host_has_its_line`, `scenario_a_download_gets_another_attempt`, each run of `tests/json` | K3, K4, K5, K12 |
| H7 | The last error has exit code 4 and names the host that refused, the cause, and the attempts. No line has a credential | `retry.rs` `host_of`, `Retry::wait` | `scenario_a_server_that_stays_at_its_limit`, `the_line_names_the_server_after_a_redirect`, `a_server_that_gives_no_answer_gives_no_advice_to_wait`, `fetch` in `tests/retry.rs` | C4, K6, K7 |
| H8 | A failed attempt of a download leaves no file, and the sha256 decides each attempt. A wrong sha256 gives no other attempt | `fetch.rs` `fetch_archive`, `try_copy_verified` | `scenario_a_download_gets_another_attempt`, `tests/fetch.rs` `scenario_a_failed_download_leaves_no_file` | |
| H9 | `inflexa-catalog` keeps the attempts that it has | `fetch.rs` `copy_verified` | `inflexa-catalog/tests/dag_ci.rs` | |
| H10 | The body of one shard has at most 64 MiB in memory for this change | `retry.rs` `with_complete_body` | `a_shard_past_the_limit_of_its_size_ends_the_solve` | T1 |
| H11 | A request whose method has an effect is sent one time | `retry.rs` `RetryRequests` | `a_request_with_an_effect_gets_one_attempt` | T2 |
| H12 | `install plan` shows a wait of `inflexa-r-recipes` at once, and the other text of it stays for the error. At most 1 MiB of a line and of this text is in memory, and the read goes to the end, thus the generator never blocks on a full pipe | `retry.rs` `relay_waits`, `install/plan.rs` `run_generator` | `tests/install.rs` `a_wait_of_the_recipe_generator_shows_at_once`, `a_recipe_generator_with_much_text_does_not_block` | K2 |

State and copies: the count of attempts is in `Retry`, one for each request. The end of the last line is one value for each host, in one map of the process with a lock, and only `show` writes it. The hosts come from the config and the lock, thus the map is small. No other state exists.

Concurrency:

| Pair | Result |
| --- | --- |
| 16 shard requests get `429` at the same time | Each one keeps its permit and waits. No new request starts, and one line shows |
| A download waits, and another one fails for good | The run ends with the error of the other one, as today |
| Two installs behind one address | Each one waits by itself, and the two pass (see the proof above) |

Questions for the user: none.

## Risks

- A person without a network gets the error after about 11 s and not at once. uv does this today.
- A server that accepts the connection and never answers uses the read timeout of 60 s four times. The lines on stderr show it.
