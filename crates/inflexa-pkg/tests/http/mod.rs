//! An HTTP server for the integration tests.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// What the server does in place of its answer.
#[derive(Clone, Copy)]
#[allow(dead_code, reason = "some test files need no fault")]
pub enum Fault {
    /// A status line and the header `Retry-After`.
    Status(&'static str, Option<&'static str>),
    /// The same, and the connection ends in the middle of the body.
    HalfStatus(&'static str, Option<&'static str>),
    /// The connection ends in the middle of the body.
    HalfBody,
    /// The connection ends before the answer.
    NoAnswer,
    /// The answer is not HTTP.
    NotHttp,
    /// The answer of the path, before a later fault.
    Nothing,
}

/// An HTTP server that gives one body for each path and HTTP 404 for each other path, and keeps
/// the head of each request. The faults of a path come before its body.
pub struct Server {
    pub origin: String,
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    #[allow(dead_code, reason = "some test files give faults")]
    pub fn start(routes: &[(&str, &[u8])]) -> Self {
        Self::with_faults(routes, &[])
    }

    pub fn with_faults(routes: &[(&str, &[u8])], faults: &[(&str, &[Fault])]) -> Self {
        let routes: BTreeMap<String, Vec<u8>> = routes
            .iter()
            .map(|(path, body)| (path.to_string(), body.to_vec()))
            .collect();
        let mut faults: BTreeMap<String, VecDeque<Fault>> = faults
            .iter()
            .map(|(path, faults)| (path.to_string(), faults.iter().copied().collect()))
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let origin = format!("http://{}", listener.local_addr().expect("local addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                // `fetch` drops its other downloads after the first failure, thus a client can leave
                // before the end of its answer. The server must stay for the next request.
                Self::answer(stream.expect("accept"), &routes, &mut faults, &log).ok();
            }
        });
        Self { origin, requests }
    }

    fn answer(
        mut stream: TcpStream,
        routes: &BTreeMap<String, Vec<u8>>,
        faults: &mut BTreeMap<String, VecDeque<Fault>>,
        log: &Mutex<Vec<String>>,
    ) -> io::Result<()> {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte)?;
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).expect("request head is UTF-8");
        let path = head.split(' ').nth(1).unwrap_or_default().to_string();
        let is_head = head.starts_with("HEAD ");
        log.lock().expect("log").push(head);
        let fault = faults.get_mut(&path).and_then(VecDeque::pop_front);
        let (status, body) = match (fault, routes.get(&path)) {
            (Some(Fault::NoAnswer), _) => return Ok(()),
            (Some(Fault::NotHttp), _) => return stream.write_all(b"no HTTP\r\n\r\n"),
            (Some(Fault::Status(status, pause) | Fault::HalfStatus(status, pause)), _) => {
                let pause = pause.map(|pause| format!("\r\nRetry-After: {pause}"));
                let body = b"refused".as_slice();
                (format!("{status}{}", pause.unwrap_or_default()), body)
            }
            (Some(Fault::HalfBody | Fault::Nothing) | None, Some(body)) => {
                ("200 OK".to_string(), body.as_slice())
            }
            (Some(Fault::HalfBody | Fault::Nothing) | None, None) => {
                ("404 Not Found".to_string(), b"".as_slice())
            }
        };
        let content_type = if path.contains("/simple/") {
            "application/vnd.pypi.simple.v1+json"
        } else {
            "application/octet-stream"
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes())?;
        match fault {
            _ if is_head => Ok(()),
            Some(Fault::HalfBody | Fault::HalfStatus(..)) => {
                stream.write_all(&body[..body.len() / 2])
            }
            Some(Fault::Status(..) | Fault::NoAnswer | Fault::NotHttp | Fault::Nothing) | None => {
                stream.write_all(body)
            }
        }
    }

    pub fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .requests
            .lock()
            .expect("log")
            .iter()
            .map(|head| head.split(' ').nth(1).unwrap_or_default().to_string())
            .collect();
        paths.sort();
        paths
    }

    #[allow(dead_code, reason = "some test files count no request")]
    pub fn count(&self, path: &str) -> usize {
        self.paths().iter().filter(|asked| *asked == path).count()
    }
}
