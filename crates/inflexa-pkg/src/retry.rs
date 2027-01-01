//! Another attempt for a request that a server refuses for a short time, or whose connection ends.

use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use http::Extensions;
use reqwest::{Request, Response, ResponseBuilderExt, StatusCode, Url, header::RETRY_AFTER};
use reqwest_middleware::{Error, Middleware, Next, Result};
use reqwest_retry::Retryable;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

use crate::error::sanitize_single_line;

const ATTEMPTS: u32 = 4;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_SHARD_MIB: usize = 64;
const MAX_CHILD_TEXT: usize = 1 << 20;
const NEXT_ATTEMPT: &str = "Another attempt comes in about";

/// The end of the pause that the last line on stderr names, for each host.
static SHOWN_ENDS: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

/// A failure that another attempt can correct.
pub struct Transient {
    host: String,
    cause: String,
    advice: &'static str,
    retry_after: Option<Duration>,
}

impl Transient {
    pub fn of_response(response: &Response) -> Option<Self> {
        let status = response.status();
        // rattler takes 501 as "this channel has no shards" and reads `repodata.json`.
        let is_transient = status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::REQUEST_TIMEOUT
            || (status.is_server_error() && status != StatusCode::NOT_IMPLEMENTED);
        is_transient.then(|| Self {
            host: host_of(Some(response.url())),
            cause: format!("answered {status}"),
            advice: ". Wait some minutes, and start the command again",
            retry_after: response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.trim().parse().ok())
                .map(Duration::from_secs),
        })
    }

    /// The error of a request with a safe method.
    pub fn of_error(error: &reqwest::Error) -> Option<Self> {
        let is_transient = match uv_client::retryable_on_request_failure(error) {
            Some(Retryable::Transient) => true,
            Some(Retryable::Fatal) => false,
            // uv knows no class for it, for example an answer that is not HTTP. For a safe method,
            // uv sends such a request again too.
            None => error.is_request(),
        };
        is_transient.then(|| {
            // The first cause has no URL, and a URL can have a credential.
            let first = std::iter::successors(error.source(), |&err| err.source()).last();
            let first = first.map(|err| format!(" ({err})")).unwrap_or_default();
            Self {
                host: host_of(error.url()),
                cause: format!("gave no complete answer{first}"),
                advice: "",
                retry_after: None,
            }
        })
    }

    /// The failure of a `git` command that asked the host of `url`, with the text that it wrote.
    pub fn of_git(url: &str, text: &str) -> Self {
        let is_cause = |line: &&str| line.starts_with("fatal: ") || line.starts_with("error: ");
        let cause = text.lines().find(is_cause).unwrap_or("no message");
        Self {
            host: host_of(Url::parse(url).ok().as_ref()),
            cause: format!("did not answer git ({cause})"),
            advice: ". Wait some minutes, and start the command again",
            retry_after: None,
        }
    }

    fn of_result(result: &Result<Response>) -> Option<Self> {
        match result {
            Ok(response) => Self::of_response(response),
            Err(Error::Reqwest(err)) => Self::of_error(err),
            Err(Error::Middleware(_)) => None,
        }
    }
}

fn host_of(url: Option<&Url>) -> String {
    let Some((url, host)) = url.and_then(|url| Some((url, url.host_str()?))) else {
        return "the server".to_string();
    };
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GaveUp(String);

/// The failed attempts of one request.
#[derive(Default)]
pub struct Retry {
    failed: u32,
}

impl Retry {
    /// Wait before the next attempt. The error says why no other attempt comes.
    pub async fn wait(&mut self, transient: Transient) -> std::result::Result<(), GaveUp> {
        self.failed += 1;
        let Transient {
            host,
            cause,
            advice,
            retry_after,
        } = transient;
        let attempts = match self.failed {
            1 => "1 attempt".to_string(),
            failed => format!("{failed} attempts"),
        };
        let retry_after = retry_after.unwrap_or_default();
        if retry_after > MAX_RETRY_AFTER {
            let seconds = retry_after.as_secs();
            return Err(GaveUp(format!(
                "{host} {cause} and asks for a pause of {seconds} s ({attempts}). Start the command again after it"
            )));
        }
        if self.failed == ATTEMPTS {
            return Err(GaveUp(format!("{host} {cause} ({attempts}){advice}")));
        }
        let pause = complete_pause(retry_after.max(Duration::from_secs(1 << (self.failed - 1))));
        show(host, &cause, pause);
        tokio::time::sleep(pause).await;
        Ok(())
    }
}

/// One second more than `least`: the limit of Cloudflare rounds `Retry-After` down, thus it is `0` in
/// the last moment of a block and still refuses the next requests. Up to a quarter comes on top, so
/// that two installs behind one address do not come back together.
fn complete_pause(least: Duration) -> Duration {
    let [part, ..] = RandomState::new().hash_one(()).to_le_bytes();
    least + Duration::from_secs(1) + least * u32::from(part) / 1024
}

/// Requests to one host that wait at the same time share a line.
fn show(host: String, cause: &str, pause: Duration) {
    let end = Instant::now() + pause;
    // The value is a map of times, which a panic of another thread cannot leave half written.
    let mut shown = SHOWN_ENDS.lock().unwrap_or_else(PoisonError::into_inner);
    // The random part of a pause is not a reason for a new line.
    if shown
        .get(&host)
        .is_some_and(|&shown| end < shown + Duration::from_secs(1) + pause / 5)
    {
        return;
    }
    let seconds = pause.as_secs_f64().ceil();
    let line = format!("{host} {cause}. {NEXT_ATTEMPT} {seconds} s");
    eprintln!("{}", sanitize_single_line(&line));
    shown.insert(host, end);
}

/// Shows each line of a wait on the stderr of a child at once, and gives the last `MAX_CHILD_TEXT` bytes
/// of the other lines. It reads to the end, because a child that writes to a full pipe stops.
pub async fn relay_waits(stderr: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut stderr = BufReader::new(stderr);
    let mut others = Vec::new();
    loop {
        // A longer line comes in more than one piece.
        let mut line = Vec::new();
        let mut piece = (&mut stderr).take(MAX_CHILD_TEXT as u64);
        if piece.read_until(b'\n', &mut line).await? == 0 {
            return Ok(String::from_utf8_lossy(&others).trim().to_string());
        }
        let text = String::from_utf8_lossy(&line);
        if text.contains(NEXT_ATTEMPT) {
            eprintln!("{}", sanitize_single_line(text.trim_end()));
        } else {
            others.extend_from_slice(&line);
            others.drain(..others.len().saturating_sub(MAX_CHILD_TEXT));
        }
    }
}

/// Sends a request with a safe method again.
pub struct RetryRequests;

#[async_trait::async_trait]
impl Middleware for RetryRequests {
    async fn handle(
        &self,
        request: Request,
        extensions: &mut Extensions,
        next: Next<'_>,
    ) -> Result<Response> {
        let mut retry = Retry::default();
        let is_shard = request.url().path().ends_with(".msgpack.zst");
        loop {
            let copy = request.try_clone();
            let Some(copy) = copy.filter(|copy| copy.method().is_safe()) else {
                return next.run(request, extensions).await;
            };
            let mut result = next.clone().run(copy, extensions).await;
            if is_shard && let Ok(response) = result {
                result = with_complete_body(response).await;
            }
            let Some(transient) = Transient::of_result(&result) else {
                return result;
            };
            retry.wait(transient).await.map_err(Error::middleware)?;
        }
    }
}

/// rattler sends no new request when the connection ends in the body of a shard. It keeps this body
/// in memory in one piece too. The body of a refusal has no use, and its loss must not hide the status.
async fn with_complete_body(mut response: Response) -> Result<Response> {
    if !response.status().is_success() {
        return Ok(response);
    }
    let mut complete = http::Response::builder()
        .status(response.status())
        .version(response.version())
        .url(response.url().clone());
    if let Some(headers) = complete.headers_mut() {
        headers.clone_from(response.headers());
    }
    let mut body = Vec::new();
    loop {
        let chunk = response.chunk().await;
        let Some(chunk) = chunk.map_err(|err| err.with_url(response.url().clone()))? else {
            break;
        };
        if body.len() + chunk.len() > MAX_SHARD_MIB << 20 {
            return Err(Error::middleware(GaveUp(format!(
                "{} gives more than {MAX_SHARD_MIB} MiB for one shard",
                host_of(Some(response.url()))
            ))));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(complete.body(body).map_err(Error::middleware)?.into())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use reqwest::Method;

    use super::*;

    struct Refuse(Arc<AtomicU32>);

    #[async_trait::async_trait]
    impl Middleware for Refuse {
        async fn handle(&self, _: Request, _: &mut Extensions, _: Next<'_>) -> Result<Response> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let answer = http::Response::builder().status(StatusCode::SERVICE_UNAVAILABLE);
            Ok(answer.body("").map_err(Error::middleware)?.into())
        }
    }

    #[tokio::test]
    async fn a_request_with_an_effect_gets_one_attempt() {
        let sent = Arc::new(AtomicU32::new(0));
        let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new())
            .with(RetryRequests)
            .with(Refuse(Arc::clone(&sent)))
            .build();
        let answer = client.request(Method::POST, "http://localhost/").send();
        let status = answer.await.expect("the refusal").status();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(sent.load(Ordering::Relaxed), 1);
    }
}
