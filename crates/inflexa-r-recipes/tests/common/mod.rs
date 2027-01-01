//! A fake fetch layer that serves the recorded fixtures and synthetic source
//! archives from memory, so that no test reaches CRAN, Bioconductor, or
//! GitHub. A `[[git]]` URL maps to a local git repository.

#![allow(dead_code, reason = "each test binary uses a part of the helpers")]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use flate2::Compression;
use flate2::write::GzEncoder;
use inflexa_r_recipes::fetch::{Fetch, FetchError, MAX_DOCUMENT_BYTES, is_commit_sha};
use inflexa_r_recipes::git::GitRepos;
use inflexa_r_recipes::resolve::Origin;
use rattler_conda_types::{Channel, RepoData, RepoDataRecord};
use tempfile::TempDir;

pub const SEEDMATCHR_COMMIT: &str = "2fc0c4fba31e7306377488ac8b4c81d6445df5e2";

/// The URLs of the indexes of CRAN and of the three Bioconductor repositories.
pub const INDEX_URLS: [&str; 4] = [
    "https://cran.r-project.org/src/contrib/PACKAGES.gz",
    "https://bioconductor.org/packages/3.24/bioc/src/contrib/PACKAGES.gz",
    "https://bioconductor.org/packages/3.24/data/annotation/src/contrib/PACKAGES.gz",
    "https://bioconductor.org/packages/3.24/data/experiment/src/contrib/PACKAGES.gz",
];

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("gzip");
    encoder.finish().expect("gzip finish")
}

pub fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(bytes), &mut out).expect("gunzip");
    out
}

/// The archive `gz` with one more file in front of the others, `<name>/data.bin`, of `count` zeros.
pub fn with_large_file(gz: &[u8], name: &str, count: usize) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_path(format!("{name}/data.bin")).expect("a path");
    header.set_size(count as u64);
    header.set_mode(0o644);
    header.set_cksum();
    let mut out = with_zeros(gzip(header.as_bytes()), count.next_multiple_of(512));
    out.extend(gz);
    out
}

/// `gz` with `count` zeros after its end. The zeros are gzip members of 64 MiB, thus a test makes and
/// holds a few MiB for 8 GiB.
pub fn with_zeros(mut gz: Vec<u8>, count: usize) -> Vec<u8> {
    const PART: usize = 64 << 20;
    let zeros = |count: usize| {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        std::io::copy(
            &mut std::io::Read::take(std::io::repeat(0), count as u64),
            &mut encoder,
        )
        .expect("gzip");
        encoder.finish().expect("gzip finish")
    };
    if count >= PART {
        gz.extend(zeros(PART).repeat(count / PART));
    }
    gz.extend(zeros(count % PART));
    gz
}

/// A `.tar.gz` source archive with one symbolic link `<name>/<path>` to
/// `target`.
pub fn tarball_with_link(name: &str, description: &str, path: &str, target: &Path) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(description.len() as u64);
    header.set_mode(0o644);
    builder
        .append_data(
            &mut header,
            format!("{name}/DESCRIPTION"),
            description.as_bytes(),
        )
        .expect("tar entry");
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    builder
        .append_link(&mut header, format!("{name}/{path}"), target)
        .expect("tar link");
    gzip(&builder.into_inner().expect("tar"))
}

/// A `PACKAGES` text with one record per `(name, version, needs_compilation,
/// md5sum)`, separated by blank lines.
pub fn packages_text(records: &[(&str, &str, bool, &str)]) -> Vec<u8> {
    let mut text = String::new();
    for (name, version, compiled, md5sum) in records {
        text.push_str(&format!(
            "Package: {name}\nVersion: {version}\nLicense: MIT\nMD5sum: {md5sum}\nNeedsCompilation: {}\n\n",
            if *compiled { "yes" } else { "no" }
        ));
    }
    gzip(text.as_bytes())
}

pub fn fixture(path: &str) -> String {
    let path = format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("fixture {path}: {err}"))
}

/// A `.tar.gz` source archive of one R package with the given `DESCRIPTION`
/// and files.
pub fn tarball_gz(name: &str, description: &str, files: &[(&str, &str)]) -> Vec<u8> {
    tarball_gz_bytes(
        name,
        description.as_bytes(),
        &files
            .iter()
            .map(|(path, contents)| (*path, contents.as_bytes()))
            .collect::<Vec<_>>(),
    )
}

/// A `.tar.gz` source archive whose files hold the given bytes, so that a
/// test can plant a file that is not UTF-8 or over a limit.
pub fn tarball_gz_bytes(name: &str, description: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let add = |builder: &mut tar::Builder<Vec<u8>>, path: String, contents: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, path, contents)
            .expect("tar entry");
    };
    add(&mut builder, format!("{name}/DESCRIPTION"), description);
    for (path, contents) in files {
        add(&mut builder, format!("{name}/{path}"), contents);
    }
    let tar = builder.into_inner().expect("tar");
    gzip(&tar)
}

/// One `.tar` entry whose header holds `path` as written and the record
/// type `kind`, so that a test can plant a path that `tar::Builder` would
/// normalize, or a record that it would not write.
pub fn raw_entry(path: &[u8], kind: tar::EntryType, contents: &[u8]) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.as_gnu_mut().expect("a GNU header").name[..path.len()].copy_from_slice(path);
    header.set_entry_type(kind);
    header.set_size(contents.len() as u64);
    if kind.is_gnu_sparse() {
        header
            .as_gnu_mut()
            .expect("a GNU header")
            .set_real_size(contents.len() as u64);
    }
    header.set_mode(0o644);
    header.set_cksum();
    let mut out = header.as_bytes().to_vec();
    out.extend_from_slice(contents);
    out.resize(out.len().div_ceil(512) * 512, 0);
    out
}

/// The end of a `.tar` stream: two blocks of zeros.
pub const TAR_END: [u8; 1024] = [0; 1024];

/// A minimal `DESCRIPTION` with the fields of a `PACKAGES` record that the
/// generator reads, for a package whose real `DESCRIPTION` is not recorded.
pub fn description_from_record(name: &str, record: &str) -> String {
    const KEPT: &[&str] = &[
        "Version",
        "Depends",
        "Imports",
        "LinkingTo",
        "License",
        "NeedsCompilation",
        "URL",
    ];
    let mut out =
        format!("Package: {name}\nTitle: The {name} package\nDescription: The {name} package.\n");
    let mut kept = false;
    for line in record.lines() {
        if line.starts_with([' ', '\t']) {
            if kept {
                out.pop();
                out.push(' ');
                out.push_str(line.trim());
                out.push('\n');
            }
            continue;
        }
        let field = line.split(':').next().unwrap_or(line);
        kept = field != "Package" && KEPT.contains(&field);
        if kept {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

pub fn md5_hex(bytes: &[u8]) -> String {
    use rattler_digest::digest::Digest;
    let mut md5 = rattler_digest::Md5::default();
    md5.update(bytes);
    hex::encode(md5.finalize())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use rattler_digest::digest::Digest;
    let mut sha256 = rattler_digest::Sha256::default();
    sha256.update(bytes);
    hex::encode(sha256.finalize())
}

/// The state of one `PACKAGES` index after the fixtures are loaded.
struct IndexFixture {
    gz: Vec<u8>,
    /// The URLs of the source archives, by lowercase package name.
    tarballs: BTreeMap<String, (String, Vec<u8>)>,
}

/// Build the CRAN and Bioconductor indexes of the SeedMatchR closure: the
/// recorded records, with the `MD5sum` of each synthetic archive.
fn seedmatchr_indexes() -> (IndexFixture, IndexFixture) {
    let build = |path: &str, url_of: &dyn Fn(&str, &str) -> String| -> IndexFixture {
        let text = fixture(path);
        let mut out = String::new();
        let mut tarballs = BTreeMap::new();
        for record in text.split("\n\n").map(str::trim).filter(|r| !r.is_empty()) {
            let name = record
                .lines()
                .find_map(|line| line.strip_prefix("Package: "))
                .expect("Package field")
                .to_string();
            let r_version = record
                .lines()
                .find_map(|line| line.strip_prefix("Version: "))
                .expect("Version field")
                .to_string();
            let real = format!(
                "{}/tests/fixtures/DESCRIPTION/{name}.DESCRIPTION",
                env!("CARGO_MANIFEST_DIR")
            );
            let description = match std::fs::read_to_string(&real) {
                Ok(real) => real,
                Err(_) => description_from_record(&name, record),
            };
            let needs_c = record.contains("NeedsCompilation: yes");
            let mut files: Vec<(&str, &str)> = Vec::new();
            if needs_c {
                files.push(("src/code.c", "int code(void) { return 0; }\n"));
                files.push(("src/code.cpp", "int codexx(void) { return 0; }\n"));
            }
            let bytes = tarball_gz(&name, &description, &files);
            let url = url_of(&name, &r_version);
            tarballs.insert(name.to_ascii_lowercase(), (url, bytes.clone()));
            let record = record
                .lines()
                .map(|line| {
                    line.strip_prefix("MD5sum: ")
                        .map(|_| format!("MD5sum: {}", md5_hex(&bytes)))
                        .unwrap_or_else(|| line.to_string())
                })
                .collect::<Vec<_>>()
                .join("\n");
            out.push_str(&record);
            out.push_str("\n\n");
        }
        IndexFixture {
            gz: gzip(out.as_bytes()),
            tarballs,
        }
    };
    let cran = build("cran.PACKAGES", &|name, version| {
        format!("https://cran.r-project.org/src/contrib/{name}_{version}.tar.gz")
    });
    let bioc = build("bioc.PACKAGES", &|name, version| {
        format!("https://bioconductor.org/packages/3.24/bioc/src/contrib/{name}_{version}.tar.gz")
    });
    (cran, bioc)
}

/// The fake upstream: what each URL serves.
pub struct FakeFetch {
    pub documents: BTreeMap<String, Vec<u8>>,
    /// URL prefixes that answer an error status. A package of GitHub is at
    /// `https://github.com/<owner>/<repo>[/<subdir>]`, a file of it is at `/<file>` below, and the
    /// question for its `src` is at `https://github.com/<owner>/<repo>/has_src`.
    pub failing: Vec<(String, reqwest::StatusCode)>,
    /// GitHub sources by `owner/repo@commit`.
    pub github: BTreeMap<String, GithubSource>,
    pub requests: Mutex<Vec<String>>,
    /// The commit of each `<owner>/<name>`, for the default branch, and of each
    /// `<owner>/<name>@<reference>`.
    pub references: BTreeMap<String, String>,
    /// The files that `source_file` read from GitHub, in order, each as its URL.
    pub files: Mutex<Vec<String>>,
    /// The sources that `has_src` received, in order.
    pub origins: Mutex<Vec<Origin>>,
    /// The largest count of files in the directory of a download, right
    /// after the download.
    pub live_archives: Mutex<usize>,
    /// A local git repository for each `[[git]]` URL.
    pub git_repos: BTreeMap<String, TempDir>,
    pub git: GitRepos,
}

pub struct GithubSource {
    pub files: BTreeMap<String, Vec<u8>>,
    pub has_src: bool,
}

impl FakeFetch {
    /// The upstream with empty indexes and nothing else.
    pub fn empty() -> Self {
        let mut fake = Self {
            documents: BTreeMap::new(),
            failing: Vec::new(),
            github: BTreeMap::new(),
            requests: Mutex::new(Vec::new()),
            files: Mutex::new(Vec::new()),
            origins: Mutex::new(Vec::new()),
            live_archives: Mutex::new(0),
            git_repos: BTreeMap::new(),
            references: BTreeMap::new(),
            git: GitRepos::default(),
        };
        for url in INDEX_URLS {
            fake.documents.insert(url.to_string(), gzip(b""));
        }
        for channel in ["conda-forge", "bioconda"] {
            for subdir in ["linux-64", "noarch"] {
                fake.documents.insert(
                    format!("https://conda.anaconda.org/{channel}/{subdir}/repodata.json.zst"),
                    zstd::encode_all(&br#"{"packages": {}, "packages.conda": {}}"#[..], 1)
                        .expect("zstd"),
                );
            }
        }
        fake
    }

    /// The upstream that the closure of `SeedMatchR` needs: the CRAN and
    /// Bioconductor indexes with their archives, and the GitHub source.
    pub fn seedmatchr() -> Self {
        let mut fake = Self::empty();
        let (cran, bioc) = seedmatchr_indexes();
        fake.documents.insert(
            "https://cran.r-project.org/src/contrib/PACKAGES.gz".to_string(),
            cran.gz,
        );
        fake.documents.insert(
            "https://bioconductor.org/packages/3.24/bioc/src/contrib/PACKAGES.gz".to_string(),
            bioc.gz,
        );
        for (url, bytes) in cran
            .tarballs
            .into_values()
            .chain(bioc.tarballs.into_values())
        {
            fake.documents.insert(url, bytes);
        }
        fake.add_github(
            "tacazares/SeedMatchR",
            SEEDMATCHR_COMMIT,
            &fixture("github/tacazares__SeedMatchR.DESCRIPTION"),
        );
        fake
    }

    /// A GitHub source whose `DESCRIPTION` is `description`, with no `src`.
    /// The returned value sets `has_src`.
    /// `repo` can have a subfolder, as in `owner/repo/pkg`.
    pub fn add_github(&mut self, repo: &str, commit: &str, description: &str) -> &mut GithubSource {
        self.github.insert(
            format!("{repo}@{commit}"),
            GithubSource {
                files: BTreeMap::from([(
                    "DESCRIPTION".to_string(),
                    description.as_bytes().to_vec(),
                )]),
                has_src: false,
            },
        );
        self.github
            .get_mut(&format!("{repo}@{commit}"))
            .expect("just inserted")
    }

    /// Give `place`, `<owner>/<name>` or `<owner>/<name>@<reference>`, its commit.
    pub fn add_reference(&mut self, place: &str, commit: &str) {
        self.references
            .insert(place.to_string(), commit.to_string());
    }

    /// A local git repository for the `[[git]]` source at `url`. Its commit
    /// holds `files`, by path from the root of the repository.
    pub fn add_git_repo(&mut self, url: &str, files: &[(&str, &[u8])]) -> String {
        use std::process::Command;
        let dir = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init", "--quiet", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        for (path, contents) in files {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
            std::fs::write(&full, contents).expect("write");
        }
        git(&["add", "."]);
        git(&["commit", "--quiet", "-s", "-m", "init"]);
        let commit = git(&["rev-parse", "HEAD"]);
        self.git_repos.insert(url.to_string(), dir);
        commit
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }

    pub fn origins(&self) -> Vec<Origin> {
        self.origins.lock().expect("origins").clone()
    }

    pub fn live_archives(&self) -> usize {
        *self.live_archives.lock().expect("live archives")
    }

    fn github_source(&self, origin: &Origin) -> Result<&GithubSource, FetchError> {
        let Origin::GitHub {
            repo,
            subdir,
            commit,
        } = origin
        else {
            return Err(FetchError::NotFound);
        };
        let place = match subdir {
            Some(subdir) => format!("{repo}/{subdir}"),
            None => repo.clone(),
        };
        self.refuse(&format!("https://github.com/{place}"))?;
        self.github
            .get(&format!("{place}@{commit}"))
            .ok_or(FetchError::NotFound)
    }

    fn refuse(&self, url: &str) -> Result<(), FetchError> {
        let mut failing = self.failing.iter();
        match failing.find(|(prefix, _)| url.starts_with(prefix)) {
            Some((_, status)) => Err(FetchError::Status(*status)),
            None => Ok(()),
        }
    }

    /// The local repository of a `[[git]]` URL. Each read records the URL
    /// and the commit as a request.
    fn git_repo(&self, url: &str, commit: &str) -> Result<String, FetchError> {
        self.requests
            .lock()
            .expect("requests")
            .push(format!("{url}@{commit}"));
        let repo = self.git_repos.get(url).ok_or(FetchError::NotFound)?;
        Ok(format!("file://{}", repo.path().display()))
    }
}

#[async_trait]
impl Fetch for FakeFetch {
    async fn get(&self, url: &url::Url, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        self.requests
            .lock()
            .expect("requests")
            .push(url.to_string());
        let key = url.to_string();
        self.refuse(&key)?;
        self.documents
            .get(&key)
            .cloned()
            .ok_or(FetchError::NotFound)
    }

    async fn download(
        &self,
        url: &url::Url,
        _max_bytes: usize,
        dest: &Path,
    ) -> Result<(), FetchError> {
        let bytes = self.get(url, usize::MAX).await?;
        std::fs::write(dest, bytes).map_err(|err| FetchError::Io(err.to_string()))?;
        let live = std::fs::read_dir(dest.parent().expect("a download directory"))
            .expect("the download directory")
            .count();
        {
            let mut most = self.live_archives.lock().expect("live archives");
            *most = (*most).max(live);
        }
        // The other downloads of the run go on while this one waits, as on
        // a network.
        tokio::task::yield_now().await;
        Ok(())
    }

    /// A complete commit needs no request, as in `GitRepos`.
    async fn github_commit(
        &self,
        repo: &str,
        reference: Option<&str>,
    ) -> Result<String, FetchError> {
        if let Some(commit) = reference.filter(|of| is_commit_sha(of)) {
            return Ok(commit.to_string());
        }
        let place = match reference {
            Some(reference) => format!("{repo}@{reference}"),
            None => repo.to_string(),
        };
        let request = format!("the commit of {place}");
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        self.refuse(&request)?;
        let commit = self.references.get(&place).cloned();
        commit.ok_or_else(|| FetchError::NoCommit(format!("{place} is not there")))
    }

    async fn source_file(&self, origin: &Origin, name: &str) -> Result<Vec<u8>, FetchError> {
        match origin {
            Origin::GitHub { repo, subdir, .. } => {
                let place = subdir
                    .iter()
                    .fold(repo.clone(), |repo, of| format!("{repo}/{of}"));
                let file = format!("https://github.com/{place}/{name}");
                self.files.lock().expect("files").push(file.clone());
                self.refuse(&file)?;
                let files = &self.github_source(origin)?.files;
                let bytes = files.get(name).ok_or(FetchError::NotFound)?;
                if bytes.len() > MAX_DOCUMENT_BYTES {
                    let max_bytes = MAX_DOCUMENT_BYTES;
                    return Err(FetchError::TooLarge { max_bytes });
                }
                Ok(bytes.clone())
            }
            Origin::Git { url, commit, .. } => {
                let repo = self.git_repo(url, commit)?;
                self.git.file(&repo, commit, &origin.path_of(name)).await
            }
            Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => Err(FetchError::Api(
                "an index package has no source tree".to_string(),
            )),
        }
    }

    async fn has_src(&self, origin: &Origin) -> Result<bool, FetchError> {
        self.origins.lock().expect("origins").push(origin.clone());
        match origin {
            Origin::GitHub { repo, .. } => {
                self.refuse(&format!("https://github.com/{repo}/has_src"))?;
                Ok(self.github_source(origin)?.has_src)
            }
            Origin::Git { url, commit, .. } => {
                let repo = self.git_repo(url, commit)?;
                self.git.has(&repo, commit, &origin.path_of("src")).await
            }
            Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => Err(FetchError::Api(
                "an index package has no source tree".to_string(),
            )),
        }
    }

    /// The records of the `repodata.json.zst` documents.
    async fn published_records(
        &self,
        channel: &str,
        names: &BTreeSet<String>,
    ) -> Result<Vec<RepoDataRecord>, FetchError> {
        let api = |err: String| FetchError::Api(err);
        let base = format!("https://conda.anaconda.org/{channel}");
        let mut records = Vec::new();
        for subdir in ["linux-64", "noarch"] {
            let index =
                url::Url::parse(&format!("{base}/{subdir}/repodata.json.zst")).expect("a URL");
            let bytes = zstd::decode_all(self.get(&index, usize::MAX).await?.as_slice())
                .map_err(|err| api(err.to_string()))?;
            let repodata: RepoData =
                serde_json::from_slice(&bytes).map_err(|err| api(err.to_string()))?;
            let channel = Channel::from_url(url::Url::parse(&base).expect("a URL"));
            records.extend(repodata.into_repo_data_records(&channel));
        }
        records.retain(|record| names.contains(record.package_record.name.as_normalized()));
        Ok(records)
    }
}
