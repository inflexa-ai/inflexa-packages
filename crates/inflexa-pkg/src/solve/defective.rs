//! The archives that our channel marks as defective, and what takes their place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use futures_util::{StreamExt as _, stream};
use rattler_conda_types::{PackageName, RepoDataRecord};
use rattler_lock::PypiPackageData;
use rattler_repodata_gateway::RepoData;
use reqwest::redirect::Policy;
use tokio::time::{Instant, timeout_at};
use url::Url;

use crate::error::sanitize_single_line;
use crate::lockfile::strip_url_credentials;
use crate::solve::conda::{CondaSolveInput, R_BASE};
use crate::solve::pypi::pypi_names;
use crate::solve::result::{Corrected, Ecosystem};

/// The contract with the publication.
const MAX_REASON_CHARS: usize = 500;
const MAX_REASON_BYTES: usize = 4 * MAX_REASON_CHARS;
/// For all texts of a solve. A text decides nothing, thus no solve waits long for it.
const REASONS_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_REASONS: usize = 16;

/// The records that a solve prefers to each other record of their names.
pub(super) struct Preferred<'a> {
    /// Without the defective ones.
    pub locked: Vec<&'a RepoDataRecord>,
    /// The ones that count when no archive is defective. The project can have the correction of a
    /// defective archive of the base. Then the two are here, and the solver prefers the last one.
    pub with_defective: Vec<&'a RepoDataRecord>,
    /// The part of `with_defective` that is not in `locked`.
    pub defective: Vec<&'a RepoDataRecord>,
}

impl<'a> Preferred<'a> {
    /// The records of the project, and the ones of the base for the other packages. In the place of a
    /// defective one comes the same version of the base or of our channel. `own` has only our channel:
    /// another channel has its own meaning for the list `removed`, and can give our URLs.
    pub fn new(input: &CondaSolveInput<'a>, own: &'a [RepoData]) -> Self {
        let mut with_defective: Vec<&RepoDataRecord> = input.previous_records.iter().collect();
        let of_project = by_name(input.previous_records);
        let of_base = input.base_records.iter();
        with_defective.extend(of_base.filter(|record| !of_project.contains_key(name_of(record))));

        let marks = marks(own);
        let is_usable = |record: &&RepoDataRecord| !is_marked(&marks, record);
        let (mut locked, mut defective): (Vec<&RepoDataRecord>, Vec<&RepoDataRecord>) =
            with_defective.iter().partition(|record| is_usable(record));
        if !defective.is_empty() {
            let base = input.base_records.iter().filter(is_usable);
            let base: HashMap<&PackageName, &RepoDataRecord> =
                base.map(|record| (name_of(record), record)).collect();
            let corrections = corrections(&defective, own);
            locked.extend(defective.iter().filter_map(|record| {
                let of_base = base.get(name_of(record)).copied();
                let correction = corrections.get(name_of(record)).copied();
                of_base
                    .filter(|of_base| is_same_version(of_base, record))
                    .or(correction)
                    .or(of_base)
            }));
        }
        let hidden = input.base_records.iter().filter(|record| {
            let taken = of_project.get(name_of(record));
            is_marked(&marks, record) && taken.is_some_and(|taken| is_other_build(taken, record))
        });
        let hidden: Vec<&RepoDataRecord> = hidden.collect();
        defective.extend(&hidden);
        with_defective.splice(..0, hidden);
        Self {
            locked,
            with_defective,
            defective,
        }
    }

    /// The defective packages in the version of the base.
    pub fn of_base(&self, input: &CondaSolveInput<'_>) -> HashSet<&'a PackageName> {
        let base = by_name(input.base_records);
        let defective = self
            .defective
            .iter()
            .map(|record| (name_of(record), record));
        let of_base = defective.filter(|(name, record)| {
            let of_base = base.get(name);
            of_base.is_some_and(|of_base| is_same_version(of_base, record))
        });
        of_base.map(|(name, _)| name).collect()
    }

    /// The defects of `lost`, else each one: `lost` can need any of them.
    pub fn defects_of(&self, lost: &Lost) -> Vec<&'a RepoDataRecord> {
        let is_lost = |record: &&&RepoDataRecord| {
            lost.ecosystem == Ecosystem::Conda && name_of(record).as_normalized() == lost.name
        };
        let own: Vec<&RepoDataRecord> = self.defective.iter().filter(is_lost).copied().collect();
        if own.is_empty() {
            self.defective.clone()
        } else {
            own
        }
    }
}

/// A package of the base that a solve does not keep.
pub(super) struct Lost {
    pub ecosystem: Ecosystem,
    pub name: String,
}

/// The packages of an environment.
pub(super) struct Packages<'a> {
    conda: HashMap<&'a PackageName, &'a RepoDataRecord>,
    wheels: HashSet<String>,
}

impl<'a> Packages<'a> {
    pub fn new(conda: &'a [RepoDataRecord], wheels: &[PypiPackageData]) -> Self {
        Self {
            conda: by_name(conda),
            wheels: wheels.iter().map(|of| of.name().to_string()).collect(),
        }
    }

    /// The conda packages in the version of `base`: the ones that `lost` permits in no other version, then
    /// the other ones.
    pub fn stay_first(
        &self,
        base: &Self,
        defective: &HashSet<&PackageName>,
    ) -> [Vec<PackageName>; 2] {
        let is_of_base = |(name, own): &(&&PackageName, &&RepoDataRecord)| {
            let of_base = base.conda.get(**name);
            of_base.is_some_and(|of_base| is_same_version(of_base, own))
        };
        let stay = self.conda.iter().filter(is_of_base);
        let mut names: Vec<PackageName> = stay.map(|(name, _)| (*name).clone()).collect();
        names.sort();
        let (fixed, others) = names
            .into_iter()
            .partition(|name| is_fixed(name, defective));
        [fixed, others]
    }

    /// The names that Python sees. A conda package can take the place of a wheel.
    fn python(&self) -> HashSet<String> {
        let of_conda = self.conda.values().flat_map(|of| pypi_names(of));
        let of_conda = of_conda.map(|name| name.to_string());
        of_conda.chain(self.wheels.iter().cloned()).collect()
    }

    /// A package of the base `base` that `self` has and `solved` does not: it is absent, or it is
    /// `r-base` or one of `defective`, and only `self` has the version of the base. A wheel can take the
    /// place of a conda package.
    pub fn lost(
        &self,
        base: &Self,
        solved: &Self,
        defective: &HashSet<&PackageName>,
    ) -> Option<Lost> {
        let has_wheel = |of: &RepoDataRecord| {
            let mut names = pypi_names(of).into_iter();
            names.any(|name| solved.wheels.contains(name.as_ref()))
        };
        let is_lost = |(name, of_base): &(&PackageName, &RepoDataRecord)| {
            let Some(before) = self.conda.get(*name) else {
                return false;
            };
            match solved.conda.get(*name) {
                Some(now) => {
                    is_fixed(name, defective)
                        && is_same_version(of_base, before)
                        && !is_same_version(of_base, now)
                }
                None => !has_wheel(before),
            }
        };
        let mut of_base: Vec<_> = base.conda.iter().map(|(name, of)| (*name, *of)).collect();
        of_base.sort_by_key(|(name, _)| (!defective.contains(*name), *name));
        if let Some((name, _)) = of_base.into_iter().find(is_lost) {
            return Some(Lost {
                ecosystem: Ecosystem::Conda,
                name: name.as_normalized().to_string(),
            });
        }
        let (before, now) = (self.python(), solved.python());
        let wheels = base.wheels.iter();
        let lost = wheels.filter(|name| before.contains(*name) && !now.contains(*name));
        lost.min().map(|name| Lost {
            ecosystem: Ecosystem::Pypi,
            name: name.clone(),
        })
    }
}

/// Whether another version of the base package `name` is a loss.
fn is_fixed(name: &PackageName, defective: &HashSet<&PackageName>) -> bool {
    defective.contains(name) || name.as_normalized() == R_BASE
}

fn name_of(record: &RepoDataRecord) -> &PackageName {
    &record.package_record.name
}

/// Whether `taken` is another archive of the channel that has `of_base`. A package that the project built
/// has another place, and the defect of the base is not its cause.
fn is_other_build(taken: &RepoDataRecord, of_base: &RepoDataRecord) -> bool {
    let channel = |record: &RepoDataRecord| strip_url_credentials(&record.url).join("..").ok();
    strip_url_credentials(&taken.url) != strip_url_credentials(&of_base.url)
        && channel(taken) == channel(of_base)
}

fn is_same_version(a: &RepoDataRecord, b: &RepoDataRecord) -> bool {
    a.package_record.version == b.package_record.version
}

fn by_name(records: &[RepoDataRecord]) -> HashMap<&PackageName, &RepoDataRecord> {
    records
        .iter()
        .map(|record| (name_of(record), record))
        .collect()
}

/// The archives that our channel marks. A lockfile has no credential.
fn marks(own: &[RepoData]) -> HashSet<Url> {
    let removed = own.iter().flat_map(|of| of.removed().iter());
    removed.map(|of| strip_url_credentials(&of.url)).collect()
}

fn is_marked(marks: &HashSet<Url>, record: &RepoDataRecord) -> bool {
    !marks.is_empty() && marks.contains(&strip_url_credentials(&record.url))
}

/// The archives of the environment that our channel marks, and the ones of `solved` that take their
/// place.
pub(super) fn corrected(
    input: &CondaSolveInput<'_>,
    own: &[RepoData],
    solved: &[RepoDataRecord],
) -> Vec<Corrected> {
    let marks = marks(own);
    let solved = by_name(solved);
    let had = input.had.iter().filter(|record| is_marked(&marks, record));
    let taken = had.filter_map(|from| {
        let to = solved.get(name_of(from))?;
        Some(Corrected {
            name: name_of(from).as_normalized().to_string(),
            environment: input.environment.to_string(),
            platform: input.subdir.to_string(),
            from: strip_url_credentials(&from.url).to_string(),
            to: strip_url_credentials(&to.url).to_string(),
            reason: None,
        })
    });
    taken.collect()
}

/// For each defective record, the highest build of its version in our channel.
fn corrections<'a>(
    defective: &[&RepoDataRecord],
    own: &'a [RepoData],
) -> HashMap<&'a PackageName, &'a RepoDataRecord> {
    let defective: HashMap<&PackageName, &RepoDataRecord> = defective
        .iter()
        .map(|record| (name_of(record), *record))
        .collect();
    let mut found: HashMap<&PackageName, &RepoDataRecord> = HashMap::new();
    let key = |record: &RepoDataRecord| {
        let package = &record.package_record;
        (package.build_number, package.timestamp)
    };
    for record in own.iter().flat_map(RepoData::iter) {
        let of_name = defective.get(name_of(record));
        if of_name.is_some_and(|of| is_same_version(of, record))
            && found
                .get(name_of(record))
                .is_none_or(|other| key(other) < key(record))
        {
            found.insert(name_of(record), record);
        }
    }
    found
}

/// Reads the text of each defect. An error leaves its `reason` empty.
pub(crate) async fn read_reasons(corrected: &mut [Corrected]) {
    let archives: Vec<String> = corrected.iter().map(|of| of.from.clone()).collect();
    let reasons = reasons(&archives, REASONS_TIMEOUT).await;
    for (corrected, reason) in corrected.iter_mut().zip(reasons) {
        corrected.reason = reason;
    }
}

pub(super) async fn reasons_of(records: &[&RepoDataRecord]) -> Vec<Option<String>> {
    let archives: Vec<String> = records.iter().map(|of| of.url.to_string()).collect();
    reasons(&archives, REASONS_TIMEOUT).await
}

/// Reads each text one time, also when environments share its archive.
async fn reasons(archives: &[String], timeout: Duration) -> Vec<Option<String>> {
    if archives.is_empty() {
        return Vec::new();
    }
    // A redirect can go to another host.
    let client = reqwest::Client::builder().redirect(Policy::none());
    let Ok(client) = client.build() else {
        return vec![None; archives.len()];
    };
    let deadline = Instant::now() + timeout;
    let mut seen = HashSet::new();
    let unique = archives.iter().filter(|archive| seen.insert(*archive));
    let texts: BTreeMap<&String, Option<String>> = stream::iter(unique)
        .map(|archive| {
            let read = reason(&client, archive);
            async move { (archive, timeout_at(deadline, read).await.ok().flatten()) }
        })
        .buffered(MAX_CONCURRENT_REASONS)
        .collect()
        .await;
    archives.iter().map(|of| texts[of].clone()).collect()
}

async fn reason(client: &reqwest::Client, archive: &str) -> Option<String> {
    let text = Url::parse(&format!(
        "{}.defective.txt",
        archive.strip_suffix(".conda")?
    ))
    .ok()?;
    let mut response = client.get(text).send().await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let mut bytes = Vec::new();
    while bytes.len() < MAX_REASON_BYTES
        && let Some(chunk) = response.chunk().await.ok()?
    {
        bytes.extend_from_slice(&chunk);
    }
    bytes.truncate(MAX_REASON_BYTES);
    let text = String::from_utf8_lossy(&bytes);
    let line: String = text
        .lines()
        .next()?
        .trim()
        .chars()
        .take(MAX_REASON_CHARS)
        .collect();
    (!line.is_empty()).then(|| sanitize_single_line(&line))
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    /// The address of a server that gives `answer` to one request. Without an answer, it stays silent.
    async fn serve(answer: Option<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut request = [0; 4096];
            let size = stream.read(&mut request).await.expect("read");
            let request = String::from_utf8_lossy(&request[..size]).to_string();
            assert!(
                request.starts_with("GET /linux-64/r-foo-1.0-h0_0.defective.txt "),
                "{request}"
            );
            match answer {
                Some(answer) => {
                    // The client can close the connection before the end of a long text.
                    stream.write_all(&answer).await.ok();
                }
                None => std::future::pending().await,
            }
        });
        format!("http://{address}/linux-64/r-foo-1.0-h0_0.conda")
    }

    fn ok(body: &[u8]) -> Option<Vec<u8>> {
        // Without a length: the end of the connection is the end of the text.
        Some([b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", body].concat())
    }

    #[tokio::test]
    async fn a_reason_is_one_line_with_a_limit() {
        let long = "é".repeat(MAX_REASON_CHARS + 1);
        let cut = "é".repeat(MAX_REASON_CHARS);
        for (answer, expected) in [
            (ok(b"wrong threads\n"), Some("wrong threads")),
            (ok(b"first\nsecond\n"), Some("first")),
            (
                ok("a\u{1b}[31mb\u{202e}c".as_bytes()),
                Some("a\\u{1b}[31mb\\u{202e}c"),
            ),
            (ok(long.as_bytes()), Some(cut.as_str())),
            (ok(&vec![b'\n'; 100_000]), None),
            (ok(b""), None),
            (
                Some(b"HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\n\r\nno\n".to_vec()),
                None,
            ),
        ] {
            let archive = serve(answer).await;
            let reasons = reasons(&[archive], REASONS_TIMEOUT).await;
            assert_eq!(reasons, [expected.map(str::to_string)]);
        }
    }

    /// More silent servers than the requests at the same time.
    #[tokio::test]
    async fn silent_servers_share_one_timeout() {
        let mut archives = vec![serve(ok(b"text")).await];
        for _ in 0..=2 * MAX_CONCURRENT_REASONS {
            archives.push(serve(None).await);
        }
        let timeout = Duration::from_secs(3);
        let started = Instant::now();
        let reasons = reasons(&archives, timeout).await;
        assert!(started.elapsed() < 2 * timeout);
        assert_eq!(reasons[0], Some("text".to_string()));
        assert!(reasons[1..].iter().all(Option::is_none));
    }

    #[tokio::test]
    async fn a_reason_comes_only_from_the_host_of_the_archive() {
        let other = serve(ok(b"text of another host")).await;
        let text = other.replace(".conda", ".defective.txt");
        let answer = format!(
            "HTTP/1.1 302 Found\r\nLocation: {text}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let archive = serve(Some(answer.into_bytes())).await;
        assert_eq!(reasons(&[archive], REASONS_TIMEOUT).await, [None]);
    }
}
