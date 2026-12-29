//! The spec `pkg-cli-frame`, "A refused or lost request gets another attempt", for the requests of the
//! generator.

#[path = "../../inflexa-pkg/tests/http/mod.rs"]
mod http;

use std::fs;

use http::{Fault, Server};
use inflexa_r_recipes::fetch::{Fetch, FetchError, HttpFetch};
use url::Url;

const PATH: &str = "/src/contrib/PACKAGES.gz";
const BODY: &[u8] = b"the complete body";
const LIMIT: Fault = Fault::Status("429 Too Many Requests", Some("0"));

fn server(faults: &[Fault]) -> (Server, Url) {
    let server = Server::with_faults(&[(PATH, BODY)], &[(PATH, faults)]);
    let url = Url::parse(&format!("{}{PATH}", server.origin)).expect("a test URL");
    (server, url)
}

fn client() -> HttpFetch {
    HttpFetch::new().expect("the HTTP client")
}

#[tokio::test]
async fn scenario_the_recipe_generator_loses_a_connection() {
    let faults = [
        Fault::NoAnswer,
        Fault::HalfBody,
        LIMIT,
        Fault::Status("503 Service Unavailable", None),
    ];
    let check = async |fault: Fault| {
        let (server, url) = server(&[fault]);
        let body = client().get(&url, 1024).await.expect("the second attempt");
        assert_eq!(body, BODY);
        assert_eq!(server.count(PATH), 2);

        let (server, url) = self::server(&[fault]);
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("demo.tar.gz");
        let download = client().download(&url, 1024, &dest).await;
        download.expect("the second attempt");
        // A part of the first attempt must not stay before the second one.
        assert_eq!(fs::read(&dest).expect("the archive"), BODY);
        assert_eq!(server.count(PATH), 2);
    };
    futures_util::future::join_all(faults.map(check)).await;
}

#[tokio::test]
async fn a_server_that_stays_at_its_limit_gets_four_requests() {
    let (server, url) = server(&[LIMIT; 9]);
    let err = client().get(&url, 1024).await.expect_err("no answer");
    assert!(matches!(err, FetchError::Transport(_)), "{err:?}");
    let text = err.to_string();
    let host = server.origin.strip_prefix("http://").expect("http origin");
    for part in [host, "429", "4 attempts"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(server.count(PATH), 4);
}

#[tokio::test]
async fn another_failure_gets_one_request() {
    let not_found = Fault::Status("404 Not Found", None);
    let forbidden = Fault::Status("403 Forbidden", None);
    for (fault, max_bytes, expected) in [
        (Some(not_found), 1024, "HTTP 404"),
        (
            Some(forbidden),
            1024,
            "unexpected HTTP status 403 Forbidden",
        ),
        (None, 4, "response exceeds the limit of 4 bytes"),
    ] {
        let (server, url) = server(fault.as_slice());
        let err = client().get(&url, max_bytes).await.expect_err("a refusal");
        assert_eq!(err.to_string(), expected);
        assert_eq!(server.count(PATH), 1, "{expected}");
    }
}
