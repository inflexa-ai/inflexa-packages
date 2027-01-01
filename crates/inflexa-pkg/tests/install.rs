//! `inflexa-pkg install`, step by step through the command line, with local channels of real
//! archives. `inflexa-r-recipes` and `rattler-build` are fakes: `scripts/project-install/test.sh`
//! runs the real ones in the images.
#![cfg(unix)]

#[expect(dead_code, reason = "these tests need only `write_file`")]
mod common;
mod data;
mod from_conda;
#[expect(dead_code, reason = "these tests need only `run_json_in`")]
mod json;
mod licenses;
mod random;
mod repair;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use common::{write_executable, write_file};
use inflexa_pkg::extract::sha256_hex;
use json::{JsonRun, run_json_in};
use random::{Recipe, host_of, recipe, write_recipes};
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_digest::{Sha256, compute_bytes_digest, compute_file_digest};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The source of each recipe of the fake generator.
const SOURCE: &str = "https://cran.test/demo_1.0.tar.gz";

const PLATFORM: &str = "linux-64";
const STARTS: &str = "#!/bin/sh\nexit 0\n";
const CRASHES: &str = "#!/bin/sh\nkill -9 $$\n";
const NEEDS_LIB_1: &str = "#!/bin/sh\nread -r version < \"$(dirname \"$0\")/../share/lib/version\" || :\n[ \"$version\" = 1.0 ] || kill -9 $$\n";
/// `materialize` puts the path of the prefix in its place.
const PLACEHOLDER: &str = "/placeholder_of_the_prefix";

/// A conda package. Its build string is `0`, unless `build` changes it.
#[derive(Clone)]
struct Pkg {
    name: String,
    version: String,
    build: &'static str,
    subdir: &'static str,
    depends: Vec<String>,
    constrains: Vec<String>,
    purls: Vec<String>,
    files: Vec<(String, String)>,
    /// The packages that its build used, as `rattler-build` writes them, or no such file.
    host: Option<Vec<Value>>,
    license: Option<&'static str>,
    /// The files below `info/licenses/`.
    licenses: Vec<(&'static str, String)>,
    /// `info/recipe/meta.yaml`.
    recipe: Option<String>,
}

fn pkg(name: &str, version: &str) -> Pkg {
    Pkg {
        name: name.to_string(),
        version: version.to_string(),
        build: "0",
        subdir: "noarch",
        depends: Vec::new(),
        constrains: Vec::new(),
        purls: Vec::new(),
        files: vec![
            (format!("share/{name}/version"), version.to_string()),
            (
                format!("share/{name}/prefix"),
                format!("{PLACEHOLDER}/bin\n"),
            ),
        ],
        host: Some(vec![used("host-tool", "1.0")]),
        license: Some("MIT"),
        licenses: Vec::new(),
        recipe: None,
    }
}

/// A package that a build used.
fn used(name: &str, version: &str) -> Value {
    json!({ "name": name, "version": version, "build": "0" })
}

impl Pkg {
    fn depends(mut self, depends: &[&str]) -> Self {
        self.depends = depends.iter().map(ToString::to_string).collect();
        self
    }

    fn constrains(mut self, constrains: &[&str]) -> Self {
        self.constrains = constrains.iter().map(ToString::to_string).collect();
        self
    }

    fn program(mut self, script: &str) -> Self {
        self.files
            .push((format!("bin/{}", self.name), script.to_string()));
        self
    }

    fn build(mut self, build: &'static str) -> Self {
        self.build = build;
        self
    }

    /// A file that tells two archives of one version apart.
    fn origin(mut self, origin: &str) -> Self {
        self.files
            .push((format!("share/{}/origin", self.name), origin.to_string()));
        self
    }

    fn license(mut self, license: Option<&'static str>, files: &[(&'static str, &str)]) -> Self {
        self.license = license;
        self.licenses = files
            .iter()
            .map(|(name, text)| (*name, text.to_string()))
            .collect();
        self
    }

    /// The name on PyPI, which is not always the name of the conda package.
    fn pypi_name(mut self, name: &str) -> Self {
        self.purls = vec![format!("pkg:pypi/{name}")];
        self
    }

    fn arch(mut self) -> Self {
        self.subdir = PLATFORM;
        self
    }

    fn stem(&self) -> String {
        format!("{}-{}-{}", self.name, self.version, self.build)
    }

    fn file_name(&self) -> String {
        format!("{}.conda", self.stem())
    }

    /// Write `<dir>/<subdir>/<name>-<version>-<build>.conda`, and give its record.
    fn write(&self, dir: &Path) -> (PathBuf, Value) {
        let tree = TempDir::new().expect("tree tempdir");
        let mut paths = Vec::new();
        let mut entries = Vec::new();
        for (file, content) in &self.files {
            let path = tree.path().join(file);
            let link = content.strip_prefix("link to ");
            if let Some(target) = link {
                fs::create_dir_all(path.parent().expect("folder")).expect("create folder");
                std::os::unix::fs::symlink(target, &path).expect("link");
            } else {
                write_file(&path, content);
            }
            // Another program reads a file with this suffix, thus it has no execute bit.
            if link.is_none() && file.starts_with("bin/") && !file.ends_with(".sh") {
                set_mode(&path, 0o755);
            }
            let mut entry = json!({
                "_path": file,
                "path_type": if link.is_some() { "softlink" } else { "hardlink" },
                "sha256": if link.is_some() { hex(&[0; 32]) } else { hex_of_file(&path) },
                "size_in_bytes": content.len(),
            });
            if content.contains(PLACEHOLDER) {
                entry["file_mode"] = "text".into();
                entry["prefix_placeholder"] = PLACEHOLDER.into();
            }
            entries.push(entry);
            paths.push(path);
        }
        let mut index = json!({
            "name": self.name,
            "version": self.version,
            "build": self.build,
            "build_number": self.build.parse::<u64>().unwrap_or(0),
            "subdir": self.subdir,
            "depends": self.depends,
            "constrains": self.constrains,
            "license": self.license,
            "purls": self.purls,
        });
        if self.subdir == "noarch" {
            // The files of such a package are for each Python.
            let is_python = self
                .files
                .iter()
                .any(|of| of.0.starts_with("site-packages/"));
            index["noarch"] = if is_python { "python" } else { "generic" }.into();
        }
        let mut info = vec![
            ("index.json", index.clone()),
            (
                "paths.json",
                json!({ "paths_version": 1, "paths": entries }),
            ),
        ];
        if let Some(host) = &self.host {
            let rendered = json!({
                "recipe": { "package": { "name": self.name } },
                "finalized_dependencies": { "host": { "resolved": host } },
            });
            info.push(("recipe/rendered_recipe.yaml", rendered));
        }
        for (name, content) in info {
            let path = tree.path().join("info").join(name);
            write_file(&path, content.to_string());
            paths.push(path);
        }
        for (name, text) in &self.licenses {
            let path = tree.path().join("info/licenses").join(name);
            write_file(&path, text);
            paths.push(path);
        }
        if let Some(recipe) = &self.recipe {
            let path = tree.path().join("info/recipe/meta.yaml");
            write_file(&path, recipe);
            paths.push(path);
        }
        let archive = dir.join(self.subdir).join(self.file_name());
        fs::create_dir_all(archive.parent().expect("subdir")).expect("create subdir");
        rattler_package_streaming::write::write_conda_package(
            fs::File::create(&archive).expect("create archive"),
            tree.path(),
            &paths,
            CompressionLevel::Default,
            None,
            &self.stem(),
            None,
            None,
        )
        .expect("write archive");
        index["sha256"] = hex_of_file(&archive).into();
        index["size"] = fs::metadata(&archive).expect("stat archive").len().into();
        (archive, index)
    }
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_of_file(path: &Path) -> String {
    hex(&compute_file_digest::<Sha256>(path).expect("sha256"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("read {}: {err}", dir.display()))
        .map(|entry| {
            let name = entry.expect("entry").file_name();
            name.into_string().expect("UTF-8 name")
        })
        .collect();
    names.sort();
    names
}

/// The content, the mode, and the modification time of each file.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (String, u32, i64, i64)> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .map(|entry| entry.expect("walk"))
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let meta = entry.metadata().expect("stat");
            let state = (
                hex_of_file(entry.path()),
                meta.mode(),
                meta.mtime(),
                meta.mtime_nsec(),
            );
            (entry.into_path(), state)
        })
        .collect()
}

struct World {
    _tmp: TempDir,
    root: PathBuf,
}

impl World {
    /// `forge` has each package of `base` and `forge`, and `tools` is the channel of `/opt/tools`.
    fn new(base: &[Pkg], forge: &[Pkg]) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical tempdir");
        let world = Self { _tmp: tmp, root };
        for dir in ["project", "built", "bin", "cache", "tmp"] {
            fs::create_dir(world.path(dir)).expect("create dir");
        }
        for channel in ["forge", "tools", "own"] {
            for subdir in ["noarch", PLATFORM] {
                world.write_index(channel, subdir, serde_json::Map::new());
            }
        }
        world.set_base(base, &[pkg("base-tool", "1.0")]);
        for package in forge {
            world.publish("forge", package);
        }
        world.write_config("");
        write_file(&world.path("rows.toml"), "exception = []\n");
        world.script(
            "inflexa-r-recipes",
            r#"printf '%s\n' "$@" > "$root/generate.args"
if [ -e "$root/generate.waits" ]; then
  cat "$root/generate.waits" >&2
  n=0
  until [ -e "$root/generate.seen" ]; do
    n=$((n + 1))
    [ $n -lt 100 ] || { echo "no person saw the line" >&2; exit 1; }
    sleep 0.1
  done
fi
if [ -e "$root/generate.fails" ]; then cat "$root/generate.fails" >&2; exit 4; fi
while [ "$1" != --out ]; do shift; done
for name in $(cat "$root/recipes"); do
  mkdir -p "$2/$name"
  echo recipe > "$2/$name/recipe.yaml"
done
cat "$root/answer.json"
"#,
        );
        world.script(
            "rattler-build",
            r#"printf '%s\n' "$@" > "$root/build.args"
echo 'a line of the log'
# One job has no flag.
echo "$(grep -A1 -x -e --parallel-builds "$root/build.args" | tail -n 1) $CPU_COUNT" >> "$root/build.jobs"
if [ -e "$root/build.fails" ]; then cat "$root/build.fails" >&2; exit 1; fi
if [ -e "$root/build.fails-in-parallel" ] && [ "$CPU_COUNT" != 1 ]; then exit 1; fi
while [ "$1" != --output-dir ]; do shift; done
out=$2
while [ "$1" != --recipe ]; do shift; done
name=$(basename "$(dirname "$2")")
echo "$name" >> "$root/build.order"
cd "$root/built"
for archive in */"$name"-[0-9]*; do
  mkdir -p "$out/$(dirname "$archive")"
  cp "$archive" "$out/$archive"
done
"#,
        );
        world
    }

    /// Make the base of a release, without its ready environments.
    fn set_base(&self, default: &[Pkg], tools: &[Pkg]) {
        if self.path("base").exists() {
            fs::remove_dir_all(self.path("base")).expect("delete the old base");
        }
        let publish = |channel: &str, packages: &[Pkg]| -> Vec<(String, Value)> {
            let packages = packages.iter();
            packages.map(|of| self.publish(channel, of)).collect()
        };
        let (default, tools) = (publish("forge", default), publish("tools", tools));
        for (url, _) in default.iter().chain(&tools) {
            let archive = PathBuf::from(url.strip_prefix("file://").expect("file URL"));
            let stem = archive.file_stem().expect("stem");
            rattler_package_streaming::fs::extract(
                &archive,
                &self.path("base/pkg-cache").join(stem),
            )
            .expect("unpack into pkg-cache");
        }
        write_file(
            &self.path("base/base.lock"),
            lock_text(&[("default", &default), ("tools", &tools)]),
        );
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn url(&self, path: &str) -> String {
        format!("file://{}", self.path(path).display())
    }

    /// The address of the PyPI index of `world_with_index`.
    fn index_address(&self) -> String {
        let config = self.text("channels.toml");
        let address = config.split("http://").nth(1).expect("the index");
        address.split('/').next().expect("an address").to_string()
    }

    /// Add a wheel to `default` of the base, with the URL of the index at `address`.
    fn add_base_wheel(&self, address: &str, name: &str, requires: &[&str]) {
        let (file, bytes, _) = wheel(name, "1.0", requires);
        let folder = self
            .path("base/pkg-cache")
            .join(file.trim_end_matches(".whl"));
        zip::ZipArchive::new(std::io::Cursor::new(&bytes))
            .and_then(|mut zip| zip.extract(&folder))
            .expect("unpack into pkg-cache");
        let url = format!("http://{address}/files/{file}");
        let sha256 = hex(&compute_bytes_digest::<Sha256>(&bytes));
        let lock = self.text("base/base.lock").replacen(
            &format!("      {PLATFORM}:\n"),
            &format!("      {PLATFORM}:\n        - pypi: {url}\n"),
            1,
        );
        let requires = json!(requires);
        write_file(
            &self.path("base/base.lock"),
            format!(
                "{lock}  - pypi: {url}\n    name: {name}\n    version: '1.0'\n    sha256: {sha256}\n    requires_dist: {requires}\n"
            ),
        );
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.path("bin").join(name);
        let text = format!("#!/bin/sh\nset -eu\nroot='{}'\n{body}", self.root.display());
        write_executable(&path, &text);
    }

    /// `fields` are more lines of `[default]`.
    fn write_config(&self, fields: &str) {
        write_file(
            &self.path("channels.toml"),
            format!(
                "[default]\nconda_channels = [\"{}\"]\n{fields}\n[tools]\nconda_channels = [\"{}\"]\n",
                self.url("forge"),
                self.url("tools"),
            ),
        );
    }

    fn write_index(&self, channel: &str, subdir: &str, records: serde_json::Map<String, Value>) {
        let index = json!({
            "info": { "subdir": subdir },
            "packages": {},
            "packages.conda": records,
            "repodata_version": 2,
        });
        let path = self.path(channel).join(subdir).join("repodata.json");
        write_file(&path, index.to_string());
    }

    fn change_index(
        &self,
        channel: &str,
        subdir: &str,
        change: impl FnOnce(&mut serde_json::Map<String, Value>),
    ) {
        let index = self.path(channel).join(subdir).join("repodata.json");
        let index: Value =
            serde_json::from_slice(&fs::read(index).expect("read index")).expect("parse index");
        let mut records = index["packages.conda"]
            .as_object()
            .expect("records")
            .clone();
        change(&mut records);
        self.write_index(channel, subdir, records);
    }

    /// Add a package to a channel. The result is its URL and its record.
    fn publish(&self, channel: &str, package: &Pkg) -> (String, Value) {
        let (archive, record) = package.write(&self.path(channel));
        self.change_index(channel, package.subdir, |records| {
            records.insert(package.file_name(), record.clone());
        });
        (format!("file://{}", archive.display()), record)
    }

    /// Take a package out of the index of a channel. Its archive stays.
    fn withdraw(&self, channel: &str, package: &Pkg) {
        self.change_index(channel, package.subdir, |records| {
            assert!(records.remove(&package.file_name()).is_some());
        });
    }

    /// What the two fakes give: the report of `generate`, and the archives of the build.
    fn builds(&self, report: &[(&str, &str, &str, Value)], archives: &[Pkg]) {
        let packages: Vec<Value> = report
            .iter()
            .map(|(name, version, kind, root)| {
                let archive = archives.iter().find(|archive| archive.name == *name);
                let depends = archive.map_or(&[][..], |archive| &archive.depends);
                json!({
                    "name": name, "version": version, "kind": kind, "root": root,
                    "requirements": { "host": depends, "run": depends }, "unmapped": []
                })
            })
            .collect();
        let recipes: Vec<&str> = report
            .iter()
            .filter(|(_, _, kind, _)| ["noarch", "arch"].contains(kind))
            .map(|(name, ..)| *name)
            .collect();
        self.write_report(&packages);
        write_file(&self.path("recipes"), recipes.join("\n"));
        fs::remove_dir_all(self.path("built")).expect("delete built");
        fs::create_dir(self.path("built")).expect("create built");
        for archive in archives {
            archive.write(&self.path("built"));
        }
    }

    /// What `generate` gives.
    fn write_report(&self, packages: &[Value]) {
        let report = json!({ "schema": 1, "packages": packages, "report": ["a line"] });
        write_file(&self.path("report.json"), report.to_string());
    }

    /// The archives of `package` in the first channel that has it: the build of `recipe` can take no
    /// other one.
    fn given(&self, id: &str, recipe: &str, package: &str) -> Vec<String> {
        let input = self.install_dir(id).join("build/in");
        let build = fs::read(input.join("build.json")).expect("read build.json");
        let build: Value = serde_json::from_slice(&build).expect("parse build.json");
        let of = |list: &Value| -> Vec<String> {
            serde_json::from_value(list["channels"].clone()).expect("channels")
        };
        let recipes = build["recipes"].as_array().expect("recipes");
        let recipe = recipes.iter().find(|of| of["name"] == recipe);
        let mut channels = of(recipe.expect("the recipe"));
        channels.extend(of(&build));
        let archives = channels.iter().map(|channel| -> Vec<String> {
            let folder = channel.strip_prefix("file://").map(PathBuf::from);
            let folder = folder.unwrap_or_else(|| input.join(channel));
            let of_subdir = |subdir: &str| -> Vec<String> {
                let index = folder.join(subdir).join("repodata.json");
                let index = fs::read(index).expect("read index");
                let index: Value = serde_json::from_slice(&index).expect("parse index");
                let records = index["packages.conda"].as_object().expect("records");
                let records = records.iter().filter(|(_, of)| of["name"] == package);
                records.map(|(file, _)| file.clone()).collect()
            };
            [of_subdir("noarch"), of_subdir(PLATFORM)].concat()
        });
        let mut archives = archives.filter(|archives| !archives.is_empty());
        archives.next().unwrap_or_default()
    }

    /// The lock of the solve that `plan` took.
    fn planned(&self, id: &str) -> String {
        format!(".install-{id}/planned/project.lock")
    }

    /// Change the report of `generate` for one package.
    fn set_report(&self, name: &str, field: &str, value: Value) {
        let text = self.text("report.json");
        let mut report: Value = serde_json::from_str(&text).expect("parse report");
        let packages = report["packages"].as_array_mut().expect("packages");
        let package = packages.iter_mut().find(|of| of["name"] == name);
        package.expect("the package")[field] = value;
        write_file(&self.path("report.json"), report.to_string());
    }

    fn step(&self, step: &str, args: &[OsString]) -> JsonRun {
        self.step_in(step, args, &[])
    }

    fn step_in(&self, step: &str, args: &[OsString], variables: &[(&str, &str)]) -> JsonRun {
        run_json_in(&format!("install {step}"), args, |command| {
            self.set_up(command);
            command.envs(variables.iter().copied());
        })
    }

    fn set_up(&self, command: &mut Command) {
        let path = std::env::join_paths(std::iter::once(self.path("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .expect("PATH");
        command
            .env("PATH", path)
            .env("TMPDIR", self.path("tmp"))
            .env_remove("CPU_COUNT");
    }

    fn dir_args(&self, id: &str) -> Vec<OsString> {
        vec![
            "--project".into(),
            self.path("project").into(),
            "--id".into(),
            id.into(),
        ]
    }

    fn solve_args(&self, id: &str) -> Vec<OsString> {
        let mut args = self.dir_args(id);
        args.extend([
            "--base-lock".into(),
            self.path("base/base.lock").into(),
            "--cache-dir".into(),
            self.path("cache").into(),
            "--config".into(),
            self.path("channels.toml").into(),
        ]);
        args
    }

    fn plan(&self, id: &str, requests: &[&str]) -> JsonRun {
        let run = self.step("plan", &self.plan_args(id, requests));
        if run.code == 0 {
            self.assert_requests(id, requests, &run.doc);
        }
        run
    }

    fn plan_args(&self, id: &str, requests: &[&str]) -> Vec<OsString> {
        let mut args = self.solve_args(id);
        args.extend(["--platform".into(), PLATFORM.into()]);
        args.extend(["--r-lock".into(), self.path("r-lock.json").into()]);
        args.extend(requests.iter().map(OsString::from));
        self.answer(requests);
        args
    }

    /// Give each root of the report the text of its request, as `generate` does. A `request` of the
    /// report stays. When no name agrees, the root gets the first text of its flag that is left.
    fn answer(&self, requests: &[&str]) {
        let Ok(text) = fs::read_to_string(self.path("report.json")) else {
            return;
        };
        let mut report: Value = serde_json::from_str(&text).expect("parse report");
        let empty = json!({ "libraries": [], "known": [], "reasons": {}, "lost_names": [] });
        add_missing(&mut report, &empty);
        let mut texts = r_requests(requests);
        let packages = report["packages"].as_array_mut().expect("packages");
        for package in packages.iter_mut().filter(|of| of["kind"] != "locked") {
            let empty = json!({
                "libraries": [], "from_published": [], "repairs": [], "unpacked": null,
                "source": SOURCE,
                "license": { "stated": "MIT", "files": [] },
            });
            add_missing(package, &empty);
        }
        for by_name in [true, false] {
            for package in packages.iter_mut().filter(|of| of.get("request").is_none()) {
                let name = package["name"].as_str().expect("name").to_string();
                let found = texts.iter().position(|(flag, text)| {
                    let own = text.split('@').next().and_then(|of| of.split('/').nth(1));
                    let own = format!("r-{}", own.unwrap_or(text).to_lowercase());
                    package["root"] == *flag && (!by_name || own == name)
                });
                if let Some(found) = found {
                    package["request"] = json!(texts.remove(found).1);
                }
            }
        }
        write_file(&self.path("answer.json"), report.to_string());
    }

    /// Each request of the command line has one entry, and the entry is in the new `project.toml`.
    fn assert_requests(&self, id: &str, requests: &[&str], plan: &Value) {
        let entries = plan["requests"].as_array().expect("requests");
        let found: Vec<(&str, &str)> = entries
            .iter()
            .map(|of| (text_of(of, "flag"), text_of(of, "request")))
            .collect();
        let expected: Vec<(&str, &str)> = ["conda", "pypi", "tool", "cran", "bioc", "github"]
            .into_iter()
            .flat_map(|flag| of_flag(requests, flag).map(move |text| (flag, text)))
            .collect();
        assert_eq!(found, expected, "{plan}");
        let project = self.project_file(&format!(".install-{id}/gen"));
        let active = plan["generation"].as_u64().expect("generation") - 1;
        let active = (active > 0).then(|| self.project_file(&format!("gen-{active}")));
        for entry in entries {
            assert_eq!(
                entry["replaces"].as_str().map(ToString::to_string),
                active.as_ref().and_then(|of| replaced_by(of, entry)),
                "{entry}"
            );
            assert_eq!(
                Some(text_of(entry, "value").to_string()),
                request_at(&project, entry),
                "{entry}"
            );
        }
    }

    fn build(&self, id: &str) -> JsonRun {
        self.step("build", &self.build_args(id))
    }

    fn build_args(&self, id: &str) -> [OsString; 4] {
        let build = self.install_dir(id).join("build");
        [
            "--in".into(),
            build.join("in").into(),
            "--out".into(),
            build.join("out").into(),
        ]
    }

    /// Run `build` with this `CPU_COUNT`. The result also has the jobs of each run of the builder:
    /// the ones of its flag, and the ones that it gives to a script.
    fn build_with_jobs(&self, id: &str, asked: Option<&str>) -> (JsonRun, Vec<String>) {
        let log = self.path("build.jobs");
        write_file(&log, "");
        let run = self.step_in(
            "build",
            &self.build_args(id),
            &asked
                .map(|asked| ("CPU_COUNT", asked))
                .into_iter()
                .collect::<Vec<_>>(),
        );
        let jobs = self.text("build.jobs");
        (run, jobs.lines().map(str::to_string).collect())
    }

    fn lock(&self, id: &str) -> JsonRun {
        self.step("lock", &self.solve_args(id))
    }

    /// Run `check`, and write its result to `check-<id>.json`.
    fn check(&self, id: &str) -> JsonRun {
        self.check_with(id, &[])
    }

    /// `ready` are the environments whose prefix is complete.
    fn check_with(&self, id: &str, ready: &[&str]) -> JsonRun {
        let mut args = self.dir_args(id);
        args.extend([
            "--base-lock".into(),
            self.path("base/base.lock").into(),
            "--pkg-cache".into(),
            self.path("base/pkg-cache").into(),
            "--exceptions".into(),
            self.path("rows.toml").into(),
        ]);
        args.extend(self.prefix_args());
        for environment in ready {
            args.extend(["--ready".into(), environment.into()]);
        }
        let run = self.step("check", &args);
        write_file(&self.check_file(id), run.doc.to_string());
        run
    }

    fn prefix_args(&self) -> [OsString; 4] {
        [
            "--env-prefix".into(),
            self.path("env").into(),
            "--tools-prefix".into(),
            self.path("env-tools").into(),
        ]
    }

    /// Make `base-env/`, `base-tools/`, and `manifest.json`, as the build of the base image does.
    fn make_ready(&self) {
        for (environment, prefix, ready) in [
            ("default", "env", "base/base-env"),
            ("tools", "env-tools", "base/base-tools"),
        ] {
            let args = self.materialize_args(environment, "base/base.lock", prefix);
            passed(run_json_in("materialize", args, |_| {}));
            fs::rename(self.path(prefix), self.path(ready)).expect("move the environment");
        }
        let lock = fs::read(self.path("base/base.lock")).expect("read base.lock");
        let manifest = json!({
            "inflexa_pkg_version": env!("CARGO_PKG_VERSION"),
            "base_lock": { "sha256": sha256_hex(&compute_bytes_digest::<Sha256>(&lock)) },
            "environments": {
                "default": { "prefix": self.path("env") },
                "tools": { "prefix": self.path("env-tools") },
            },
        });
        write_file(&self.path("base/manifest.json"), manifest.to_string());
    }

    fn materialize_args(&self, environment: &str, lock: &str, prefix: &str) -> Vec<OsString> {
        vec![
            "--lock".into(),
            self.path(lock).into(),
            "--pkg-cache".into(),
            self.path("base/pkg-cache").into(),
            "--platform".into(),
            PLATFORM.into(),
            "--env".into(),
            environment.into(),
            "--prefix".into(),
            self.path(prefix).into(),
        ]
    }

    fn layer(&self, id: &str) -> JsonRun {
        let mut args = self.dir_args(id);
        args.extend(["--base".into(), self.path("base").into()]);
        args.extend(self.prefix_args());
        self.step("layer", &args)
    }

    /// Put `base-env/` and `base-tools/` below the layers of `environments`, as the mount does.
    fn merge(&self, environments: &[String]) {
        for environment in environments {
            let (prefix, ready) = match environment.as_str() {
                "tools" => ("env-tools", "base/base-tools"),
                _ => ("env", "base/base-env"),
            };
            let layer = self.path(&format!("{prefix}.layer"));
            fs::rename(self.path(prefix), &layer).expect("move the layer");
            for from in [self.path(ready), layer.clone()] {
                copy_into(&from, &self.path(prefix));
            }
            fs::remove_dir_all(layer).expect("delete the layer");
        }
    }

    /// Check the install again on the layers of `layer`: the answer is the one of `complete`, and each
    /// file of the prefixes stays. The result has the environments with a layer.
    fn check_on_ready(&self, id: &str, complete: &JsonRun) -> Vec<String> {
        if !self.path("base/base-env").exists() {
            self.make_ready();
        }
        let layer = passed(self.layer(id));
        let environments = layered(&layer);
        if environments.is_empty() {
            return environments;
        }
        self.merge(&environments);
        let state = || {
            ["env", "env-tools"].map(|prefix| {
                let prefix = self.path(prefix);
                prefix.exists().then(|| snapshot(&prefix))
            })
        };
        let before = state();
        let ready: Vec<&str> = environments.iter().map(String::as_str).collect();
        let run = self.check_with(id, &ready);
        assert!(state() == before, "the check changed a prefix: {}", run.doc);
        assert_eq!(run.code, complete.code, "{}\n{}", run.doc, run.stderr);
        assert_eq!(without_ready(&run.doc), without_ready(&complete.doc));
        for prefix in ["env", "env-tools"].map(|prefix| self.path(prefix)) {
            if prefix.exists() {
                fs::remove_dir_all(prefix).expect("delete the prefix");
            }
        }
        environments
    }

    fn check_file(&self, id: &str) -> PathBuf {
        self.path(&format!("check-{id}.json"))
    }

    fn activate(&self, id: &str) -> JsonRun {
        let mut args = self.dir_args(id);
        args.extend(["--check".into(), self.check_file(id).into()]);
        self.step("activate", &args)
    }

    /// The steps before `activate`, each one with success. The result is the one of `check`.
    fn prepare(&self, id: &str, requests: &[&str]) -> JsonRun {
        passed(self.plan(id, requests));
        passed(self.build(id));
        passed(self.lock(id));
        passed(self.check(id))
    }

    fn install(&self, id: &str, requests: &[&str]) -> JsonRun {
        let check = self.prepare(id, requests);
        passed(self.activate(id));
        check
    }

    fn install_dir(&self, id: &str) -> PathBuf {
        self.path("project").join(format!(".install-{id}"))
    }

    /// `<name> <version>` of each conda package of an environment, from the lockfile at `path`
    /// below the project.
    fn locked(&self, path: &str, environment: &str) -> Vec<String> {
        let lock = rattler_lock::LockFile::from_path(&self.path("project").join(path))
            .expect("read lockfile");
        let environment = lock.environment(environment).expect("environment");
        let platform = environment.platforms().next().expect("platform");
        let mut packages: Vec<String> = environment
            .conda_repodata_records(platform)
            .expect("records")
            .expect("conda packages")
            .iter()
            .map(|record| {
                let package = &record.package_record;
                format!("{} {}", package.name.as_normalized(), package.version)
            })
            .collect();
        packages.sort();
        packages
    }

    /// Each archive that a lockfile of the project names below the project.
    fn own_archives(&self, path: &str) -> Vec<PathBuf> {
        let start = self.path("project");
        self.text(&format!("project/{path}"))
            .lines()
            .filter_map(|line| line.trim().strip_prefix("- conda: "))
            .map(|place| PathBuf::from(place.trim_start_matches("file://")))
            .filter(|path| path.starts_with(&start))
            .collect()
    }

    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
    }

    fn project_file(&self, path: &str) -> toml::Value {
        toml::from_str(&self.text(&format!("project/{path}/project.toml"))).expect("project.toml")
    }
}

/// Add each field of `fields` that `value` does not have.
fn add_missing(value: &mut Value, fields: &Value) {
    let value = value.as_object_mut().expect("an object");
    for (name, field) in fields.as_object().expect("fields") {
        value.entry(name).or_insert(field.clone());
    }
}

fn text_of<'a>(entry: &'a Value, field: &str) -> &'a str {
    entry[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} of {entry}"))
}

/// The texts of `--<flag>`.
fn of_flag<'a>(requests: &[&'a str], flag: &str) -> impl Iterator<Item = &'a str> {
    let flag = format!("--{flag}");
    let pairs = requests.iter().zip(requests.iter().skip(1));
    let texts: Vec<&str> = pairs
        .filter(|(of, _)| **of == flag)
        .map(|(_, text)| *text)
        .collect();
    texts.into_iter()
}

/// The flag and the text of each request for an R package.
fn r_requests<'a>(requests: &[&'a str]) -> Vec<(&'static str, &'a str)> {
    ["cran", "bioc", "github"]
        .into_iter()
        .flat_map(|flag| of_flag(requests, flag).map(move |text| (flag, text)))
        .collect()
}

/// The request of the active project that an entry replaces. A `--pypi` request and the conda request
/// that an install made for one replace each other, and a conda request of a person stays.
fn replaced_by(active: &toml::Value, entry: &Value) -> Option<String> {
    let in_section = |section: &str| {
        let mut entry = entry.clone();
        entry["section"] = json!(section);
        request_at(active, &entry)
    };
    if entry["flag"] != "pypi" {
        return request_at(active, entry);
    }
    let table = match text_of(entry, "environment") {
        "default" => Some(active),
        name => active.get("envs").and_then(|envs| envs.get(name)),
    };
    let from_pypi = table.and_then(|table| table.get("from-pypi"));
    let from_pypi = from_pypi.and_then(toml::Value::as_table);
    let of_request = |text: &str| {
        let end = text.find(|ch: char| "<>=!~[".contains(ch));
        let name = &text[..end.unwrap_or(text.len())];
        name.to_lowercase().replace('_', "-")
    };
    let name = of_request(text_of(entry, "request"));
    let mut of_table = from_pypi.into_iter().flatten();
    let of_table = of_table.find(|(_, of)| of.as_str().map(of_request).as_ref() == Some(&name));
    if let Some((conda_name, _)) = of_table {
        let place = json!({
            "environment": entry["environment"],
            "section": "conda",
            "name": conda_name,
        });
        return request_at(active, &place);
    }
    let mut of_pypi = entry.clone();
    of_pypi["name"] = json!(name);
    of_pypi["section"] = json!("pypi");
    request_at(active, &of_pypi)
        .or_else(|| in_section("conda").filter(|_| entry["section"] == "conda"))
}

/// The request of `project.toml` at the place of an entry, as the text of a command line.
fn request_at(project: &toml::Value, entry: &Value) -> Option<String> {
    let table = match text_of(entry, "environment") {
        "default" => project,
        "tools" => {
            assert_eq!(entry["section"], "tool");
            project.get("tools")?
        }
        name => project.get("envs")?.get(name)?,
    };
    let name = text_of(entry, "name");
    let (section, space) = match text_of(entry, "section") {
        "pypi" => ("pypi-dependencies", ""),
        _ => ("dependencies", " "),
    };
    let request = json!(table.get(section)?.get(name)?);
    let version = request.as_str().or(request["version"].as_str())?;
    let extras: Vec<&str> = request["extras"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let extras = match extras[..] {
        [] => String::new(),
        _ => format!("[{}]", extras.join(",")),
    };
    Some(match version {
        "*" => format!("{name}{extras}"),
        version => format!("{name}{extras}{space}{version}"),
    })
}

fn passed(run: JsonRun) -> JsonRun {
    assert_eq!(run.code, 0, "{}\n{}", run.doc, run.stderr);
    run
}

/// The environments that got a layer.
fn layered(layer: &JsonRun) -> Vec<String> {
    let environments = layer.doc["environments"].as_array().expect("environments");
    let layered = environments
        .iter()
        .filter(|of| of["complete_because"].is_null());
    layered
        .map(|of| of["environment"].as_str().expect("name").to_string())
        .collect()
}

/// A result of `check` without the field that names the way of the check.
fn without_ready(doc: &Value) -> Value {
    let mut doc = doc.clone();
    for environment in doc["environments"].as_array_mut().into_iter().flatten() {
        environment
            .as_object_mut()
            .expect("an environment")
            .remove("ready");
    }
    doc
}

/// Copy a tree over another one, with its modes and its links.
fn copy_into(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.expect("walk");
        let to = to.join(entry.path().strip_prefix(from).expect("below"));
        if entry.file_type().is_char_device() {
            // A whiteout.
            let is_folder = to.symlink_metadata().expect("a hidden path").is_dir();
            let delete = if is_folder {
                fs::remove_dir_all
            } else {
                fs::remove_file
            };
            delete(&to).expect("hide");
        } else if entry.file_type().is_dir() {
            fs::create_dir_all(&to).expect("create folder");
        } else if entry.file_type().is_symlink() {
            symlink(fs::read_link(entry.path()).expect("read link"), &to).expect("link");
        } else {
            fs::copy(entry.path(), &to).expect("copy");
        }
    }
}

/// The message of a run that must end with `code` and the outcome `error`.
fn refused(run: &JsonRun, code: i32) -> &str {
    assert_eq!(run.code, code, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["outcome"], "error");
    run.doc["error"]["message"].as_str().expect("message")
}

fn lock_text(environments: &[(&str, &[(String, Value)])]) -> String {
    let mut text = format!(
        "version: 7\nplatforms:\n  - name: {PLATFORM}\n    virtual-packages:\n      - __unix=0\n      - __linux=4.18\n      - __glibc=2.28\n      - __archspec=0=x86_64\nenvironments:\n"
    );
    for (name, packages) in environments {
        text.push_str(&format!(
            "  {name}:\n    channels:\n      - url: https://conda.anaconda.org/conda-forge/\n    indexes:\n      - https://pypi.org/simple\n    packages:\n      {PLATFORM}:\n"
        ));
        for (url, _) in *packages {
            text.push_str(&format!("        - conda: {url}\n"));
        }
    }
    text.push_str("packages:\n");
    for (url, record) in environments.iter().flat_map(|(_, packages)| *packages) {
        text.push_str(&format!(
            "  - conda: {url}\n    subdir: {}\n{}    sha256: {}\n    depends: {}\n    purls: {}\n",
            record["subdir"].as_str().expect("subdir"),
            if record["noarch"].is_null() {
                ""
            } else {
                "    noarch: generic\n"
            },
            record["sha256"].as_str().expect("sha256"),
            record["depends"],
            record["purls"],
        ));
    }
    text
}

fn base() -> Vec<Pkg> {
    vec![
        pkg("lib", "1.0"),
        pkg("app", "1.0").depends(&["lib"]).program(NEEDS_LIB_1),
        // Its failure is not new, thus no check of an install may report it.
        pkg("bystander", "1.0").program(CRASHES),
    ]
}

#[test]
fn scenario_the_first_install_makes_the_first_generation() {
    let world = World::new(
        &base(),
        &[
            pkg("lib", "2.0"),
            pkg("extra", "1.0").depends(&["lib"]).program(STARTS),
        ],
    );
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("github")),
            ("r-dep", "0.2", "arch", json!(null)),
            ("r-unused", "0.3", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "0.1").depends(&["r-dep"]).program(STARTS),
            pkg("r-dep", "0.2").arch(),
            pkg("r-unused", "0.3"),
        ],
    );
    let requests = [
        "--github",
        "me/Demo@abc",
        "--conda",
        "extra >=1",
        "--tool",
        "seqkit",
    ];

    let plan = passed(world.plan("one", &requests));
    assert_eq!(plan.doc["generation"], 1);
    assert_eq!(
        plan.doc["builds"],
        json!([
            { "name": "r-dep", "version": "0.2", "noarch": false, "source": SOURCE },
            { "name": "r-demo", "version": "0.1", "noarch": true, "source": SOURCE },
        ])
    );
    assert!(world.text("generate.args").contains("--github=me/Demo@abc"));
    let build = passed(world.build("one"));
    assert_eq!(
        build.doc["archives"],
        json!(["r-demo-0.1-0.conda", "r-dep-0.2-0.conda"])
    );
    assert!(
        build.stderr.contains("a line of the log"),
        "{}",
        build.stderr
    );
    let lock = passed(world.lock("one"));
    assert_eq!(lock.doc["moved"], json!([]), "{}", lock.doc);
    let check = passed(world.check("one"));
    let checked: Vec<Value> = check.doc["environments"]
        .as_array()
        .expect("environments")
        .iter()
        .map(|env| json!([env["environment"], env["packages"]]))
        .collect();
    assert_eq!(
        checked,
        [
            json!(["default", ["extra", "r-demo", "r-dep"]]),
            json!(["tools", ["seqkit"]]),
        ]
    );
    assert_eq!(names(&world.path("project")), [".install-one"]);
    let activated = passed(world.activate("one"));
    assert_eq!(activated.doc["generation"], 1);

    assert_eq!(names(&world.path("project")), ["gen-1"]);
    assert_eq!(
        names(&world.path("project/gen-1")),
        ["custom-pkgs", "project.lock", "project.toml"]
    );
    assert_eq!(
        json!(world.project_file("gen-1")["dependencies"]),
        json!({ "extra": ">=1", "r-demo": "==0.1" })
    );
    assert_eq!(
        json!(world.project_file("gen-1")["tools"]["dependencies"]),
        json!({ "seqkit": "*" })
    );
    assert_eq!(
        names(&world.path("project/gen-1/custom-pkgs/default")),
        [
            "extra-1.0-0.conda",
            "r-demo-0.1-0.conda",
            "r-dep-0.2-0.conda"
        ]
    );
    assert_eq!(
        names(&world.path("project/gen-1/custom-pkgs/tools")),
        ["seqkit-2.8-0.conda"]
    );
    let text = world.text("project/gen-1/project.lock");
    let place = world.path("project/gen-1/custom-pkgs/default/r-demo-0.1-0.conda");
    assert!(text.contains(place.to_str().expect("UTF-8")), "{text}");
    assert!(!text.contains(".install-"), "{text}");
}

#[test]
fn scenario_each_other_step_leaves_the_list_of_generations() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("other", "1.0")]);
    world.install("first", &["--conda", "extra"]);
    let before = snapshot(&world.path("project"));
    let steps: [&dyn Fn(&str) -> JsonRun; 4] = [
        &|id| world.plan(id, &["--conda", "other"]),
        &|id| world.build(id),
        &|id| world.lock(id),
        &|id| world.check(id),
    ];
    for count in 1..=steps.len() {
        let id = format!("stop-{count}");
        for step in &steps[..count] {
            passed(step(&id));
        }
        let mut now = snapshot(&world.path("project"));
        now.retain(|path, _| !path.to_string_lossy().contains("/.install-"));
        assert_eq!(now, before, "after {count} steps");
    }
    world.install("last", &["--conda", "other"]);
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        ["extra-1.0-0.conda", "other-1.0-0.conda"]
    );
}

#[test]
fn scenario_a_second_install_keeps_the_first_one() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("lib", "2.0")]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    world.install("one", &["--cran", "demo", "--conda", "extra"]);
    let first = snapshot(&world.path("project/gen-1"));

    // The first archive is gone, and there is a newer version of each package of the first install.
    fs::remove_file(world.path("forge/noarch/extra-1.0-0.conda")).expect("delete archive");
    world.publish("forge", &pkg("extra", "1.1"));
    world.publish("forge", &pkg("r-demo", "0.2"));
    world.publish("forge", &pkg("other", "1.0").depends(&["extra >=1.0"]));
    world.builds(
        &[("r-more", "0.1", "arch", json!("bioc"))],
        &[pkg("r-more", "0.1").depends(&["r-demo"]).arch()],
    );
    passed(world.plan("two", &["--bioc", "more", "--conda", "other"]));

    // The channels of the build: the packages of the project, the lock, the configuration.
    let input = world.install_dir("two").join("build/in");
    let build: Value =
        serde_json::from_slice(&fs::read(input.join("build.json")).expect("read build.json"))
            .expect("parse build.json");
    let channels: Vec<&str> = build["channels"]
        .as_array()
        .expect("channels")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(channels.first(), Some(&"locked/private"));
    assert_eq!(
        channels.last().map(|url| url.trim_end_matches('/')),
        Some(world.url("forge").as_str())
    );
    assert!(
        input
            .join("locked/private/noarch/r-demo-0.1-0.conda")
            .is_file()
    );
    let mut locked = Vec::new();
    for channel in &channels[1..channels.len() - 1] {
        let index = fs::read(input.join(channel).join("noarch/repodata.json")).expect("index");
        let index: Value = serde_json::from_slice(&index).expect("parse index");
        locked.extend(
            index["packages.conda"]
                .as_object()
                .expect("records")
                .keys()
                .cloned(),
        );
    }
    locked.sort();
    assert_eq!(
        locked,
        [
            "app-1.0-0.conda",
            "bystander-1.0-0.conda",
            "extra-1.0-0.conda",
            "lib-1.0-0.conda",
            "other-1.0-0.conda",
        ]
    );

    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    passed(world.activate("two"));
    assert_eq!(snapshot(&world.path("project/gen-1")), first);
    assert_eq!(
        world.locked("gen-2/project.lock", "default"),
        [
            "app 1.0",
            "bystander 1.0",
            "extra 1.0",
            "lib 1.0",
            "other 1.0",
            "r-demo 0.1",
            "r-more 0.1",
        ]
    );
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        [
            "extra-1.0-0.conda",
            "other-1.0-0.conda",
            "r-demo-0.1-0.conda",
            "r-more-0.1-0.conda",
        ]
    );
    assert_eq!(
        json!(world.project_file("gen-2")["dependencies"]),
        json!({ "extra": "*", "other": "*", "r-demo": ">=0.1", "r-more": ">=0.1" })
    );
    let text = world.text("project/gen-2/project.lock");
    let place = world.path("project/gen-2/custom-pkgs/default/r-demo-0.1-0.conda");
    assert!(text.contains(place.to_str().expect("UTF-8")), "{text}");
    assert!(!text.contains("gen-1"), "{text}");

    // A request that needs another version moves it, and the old archive goes.
    world.install("three", &["--conda", "extra >=1.1"]);
    assert_eq!(
        names(&world.path("project/gen-3/custom-pkgs/default")),
        [
            "extra-1.1-0.conda",
            "other-1.0-0.conda",
            "r-demo-0.1-0.conda",
            "r-more-0.1-0.conda",
        ]
    );
}

#[test]
fn scenario_each_kind_of_request_has_its_section() {
    let world = World::new(
        &base(),
        &[pkg("extra", "1.0"), pkg("extra", "2.0"), pkg("lib", "2.0")],
    );
    world.install("one", &["--conda", "extra <2"]);
    world.install("two", &["--conda", "Extra>=2", "--env", "legacy"]);
    let project = world.project_file("gen-2");
    assert_eq!(json!(project["dependencies"]), json!({ "extra": "<2" }));
    assert_eq!(
        json!(project["envs"]["legacy"]["dependencies"]),
        json!({ "extra": ">=2" })
    );
    for (environment, archive) in [
        ("default", "extra-1.0-0.conda"),
        ("legacy", "extra-2.0-0.conda"),
    ] {
        assert_eq!(
            names(&world.path("project/gen-2/custom-pkgs").join(environment)),
            [archive]
        );
    }
    // The same package in the same section: the later request counts.
    world.install("three", &["--conda", "extra ==2.0"]);
    assert_eq!(
        json!(world.project_file("gen-3")["dependencies"]),
        json!({ "extra": "==2.0" })
    );
}

#[test]
fn a_request_that_is_not_possible_writes_nothing() {
    let world = World::new(&base(), &[]);
    for (requests, fragment) in [
        (
            &["--env", "legacy", "--cran", "dbscan"] as &[&str],
            "`--env`",
        ),
        (&["--env", "legacy", "--tool", "seqkit"], "`--env`"),
        (&[], "no request"),
        (&["--conda", ">=2"], "`--conda`"),
        (&["--conda", "lib >=>2"], "lib"),
        (&["--env", "../x", "--conda", "lib"], "../x"),
        (&["--pypi", "demo @ https://x.test/demo.whl"], "a URL"),
        (&["--pypi", "demo; python_version > '3'"], "a marker"),
    ] {
        let run = world.plan("one", requests);
        let message = refused(&run, 2);
        assert!(message.contains(fragment), "{requests:?}: {message}");
        assert!(names(&world.path("project")).is_empty(), "{requests:?}");
    }
    for id in ["", "../x", "a.b"] {
        let run = world.plan(id, &["--conda", "lib"]);
        assert!(refused(&run, 2).contains("`--id`"), "{id:?}");
        assert!(names(&world.path("project")).is_empty(), "{id:?}");
    }
}

#[test]
fn scenario_a_conflict_leaves_the_project_as_it_was() {
    let world = World::new(
        &base(),
        &[
            pkg("lib", "2.0"),
            pkg("old-only", "1.0").depends(&["lib <2"]),
        ],
    );
    world.install("one", &["--conda", "old-only"]);
    let before = snapshot(&world.path("project"));
    let run = world.plan("two", &["--conda", "lib >=2"]);
    assert_eq!(run.code, 3, "{}", run.doc);
    assert_eq!(run.doc["outcome"], "conflict");
    let chain: Vec<&str> = run.doc["conflict"]["chain"]
        .as_array()
        .expect("chain")
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert_eq!(chain, ["lib", "old-only"], "{}", run.doc);
    assert_eq!(snapshot(&world.path("project")), before);
    assert_eq!(names(&world.path("project")), ["gen-1"]);
}

#[test]
fn a_failure_of_a_tool_ends_the_step_with_its_error() {
    let world = World::new(&base(), &[]);
    write_file(&world.path("generate.fails"), "the index does not answer\n");
    let run = world.plan("one", &["--cran", "demo"]);
    assert!(refused(&run, 4).contains("the index does not answer"));
    assert_eq!(run.doc["error"]["class"], "network");
    assert!(names(&world.path("project")).is_empty());

    fs::remove_file(world.path("generate.fails")).expect("delete marker");
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    write_file(&world.path("build.fails"), "");
    passed(world.plan("two", &["--cran", "demo"]));
    let run = world.build("two");
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["outcome"], "not-built");
    assert!(names(&world.install_dir("two").join("build/out")).is_empty());
}

fn planned_build() -> World {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo"]));
    world
}

#[test]
fn scenario_a_value_of_the_user() {
    let world = planned_build();
    let (run, jobs) = world.build_with_jobs("one", Some("3"));
    passed(run);
    assert_eq!(jobs, ["1:3 3"]);

    // An empty value is no value, and a script must not see it: `make -j` has no limit.
    let (run, jobs) = world.build_with_jobs("one", Some(""));
    passed(run);
    let (run, of_machine) = world.build_with_jobs("one", None);
    passed(run);
    assert_eq!(jobs, of_machine);
    assert!(!jobs[0].ends_with(' '), "{jobs:?}");

    for wrong in ["0", "-1", "all", "2.5"] {
        let (run, jobs) = world.build_with_jobs("one", Some(wrong));
        let message = refused(&run, 2);
        assert!(message.contains("`CPU_COUNT`"), "{message}");
        assert!(message.contains(wrong), "{message}");
        assert!(jobs.is_empty(), "{wrong}: {jobs:?}");
    }
}

#[test]
fn scenario_a_build_fails_only_with_parallel_jobs() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-next", "0.1", "noarch", json!("cran")),
        ],
        &[pkg("r-demo", "0.1"), pkg("r-next", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo", "--cran", "next"]));
    write_file(&world.path("build.fails-in-parallel"), "");
    let (run, jobs) = world.build_with_jobs("one", Some("3"));
    assert!(
        run.stderr
            .contains("the build of `r-demo` failed with 3 jobs"),
        "{}",
        run.stderr
    );
    passed(run);
    assert_eq!(jobs, ["1:3 3", " 1", "1:3 3", " 1"]);
    let out = world.install_dir("one").join("build/out");
    assert_eq!(names(&out), ["r-demo-0.1-0.conda", "r-next-0.1-0.conda"]);
}

#[test]
fn scenario_the_disk_is_too_small_for_the_sources() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-git", "0.1", "noarch", json!("github")),
            ("r-more", "0.1", "noarch", json!("bioc")),
        ],
        &[
            pkg("r-demo", "0.1"),
            pkg("r-git", "0.1"),
            pkg("r-more", "0.1"),
        ],
    );
    // 3 PiB for each one of the two PiB, and 4 PiB for the largest one.
    for name in ["r-demo", "r-more"] {
        world.set_report(name, "unpacked", json!(1_u64 << 50));
    }
    let requests = ["--cran", "demo", "--github", "owner/git", "--bioc", "more"];
    passed(world.plan("one", &requests));
    let (run, jobs) = world.build_with_jobs("one", None);
    let message = refused(&run, 1);
    let numbers = "the builds can use 10485760.0 GiB of disk, and the disk of Docker has ";
    assert!(message.contains(numbers), "{message}");
    assert!(jobs.is_empty(), "{jobs:?}");
    assert!(names(&world.install_dir("one").join("build/out")).is_empty());
}

#[test]
fn a_report_without_the_size_of_a_source_is_invalid() {
    let world = World::new(&base(), &[]);
    let demo = ("r-demo", "0.1", "noarch", json!("cran"));
    world.builds(&[demo], &[pkg("r-demo", "0.1")]);
    let args = world.plan_args("one", &["--cran", "demo"]);
    let mut answer: Value = serde_json::from_str(&world.text("answer.json")).expect("answer");
    let package = answer["packages"][0].as_object_mut().expect("a package");
    assert_eq!(package.remove("unpacked"), Some(Value::Null));
    write_file(&world.path("answer.json"), answer.to_string());
    let message = refused(&world.step("plan", &args), 1).to_string();
    assert!(
        message.contains("has no requirements of `r-demo`"),
        "{message}"
    );
}

#[test]
fn scenario_a_build_fails_with_one_job() {
    let world = planned_build();
    write_file(&world.path("build.fails"), "");
    for (asked, expected) in [("3", &["1:3 3", " 1"][..]), ("1", &[" 1"])] {
        let (run, jobs) = world.build_with_jobs("one", Some(asked));
        assert_eq!(run.code, 1);
        assert_eq!(run.doc["outcome"], "not-built");
        assert_eq!(jobs, expected);
    }
    assert!(names(&world.install_dir("one").join("build/out")).is_empty());
}

#[test]
fn a_wait_of_the_recipe_generator_shows_at_once() {
    let world = World::new(&base(), &[]);
    let wait = "example.org answered 429 Too Many Requests. Another attempt comes in about 12 s";
    write_file(&world.path("generate.waits"), format!("{wait}\n"));
    write_file(
        &world.path("generate.fails"),
        "the index\ndoes not answer\n",
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"));
    command
        .args(["install", "plan"])
        .args(world.plan_args("one", &["--cran", "demo"]))
        .stderr(Stdio::piped());
    world.set_up(&mut command);
    let mut plan = command.spawn().expect("run plan");
    let mut lines = BufReader::new(plan.stderr.take().expect("stderr")).lines();
    assert_eq!(lines.next().expect("a line").expect("read stderr"), wait);
    write_file(&world.path("generate.seen"), "");
    let rest: Vec<String> = lines.map(|line| line.expect("read stderr")).collect();
    let rest = rest.join("\n");
    assert_eq!(plan.wait().expect("wait for plan").code(), Some(4));
    assert!(rest.contains("the index\ndoes not answer"), "{rest}");
    assert!(!rest.contains("Another attempt"), "{rest}");
}

#[test]
fn a_recipe_generator_with_much_text_does_not_block() {
    let world = World::new(&base(), &[]);
    let text = format!("{}\nthe index does not answer\n", "x".repeat(3 << 20));
    write_file(&world.path("generate.fails"), text);
    let run = world.plan("one", &["--cran", "demo"]);
    let message = refused(&run, 4);
    assert!(message.ends_with("x\nthe index does not answer"));
    assert!(message.len() < (1 << 20) + 100, "{}", message.len());
}

#[test]
fn scenario_the_lock_of_the_r_packages_does_not_agree_with_the_base() {
    let world = World::new(&[pkg("r-dep", "1.0"), pkg("r-far", "1.0")], &[]);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-dep", "1.1", "locked", json!(null)),
            ("r-far", "1.0", "locked", json!(null)),
        ],
        &[pkg("r-demo", "0.1")],
    );
    let run = world.plan("one", &["--cran", "demo"]);
    let message = refused(&run, 2);
    for fragment in ["`r-dep`", "1.1", "1.0"] {
        assert!(message.contains(fragment), "{message}");
    }
    assert!(!message.contains("r-far"), "{message}");
    assert!(names(&world.path("project")).is_empty());
}

#[test]
fn a_root_that_the_base_has_needs_no_build() {
    let world = World::new(&[pkg("r-dep", "1.0")], &[]);
    world.builds(&[("r-dep", "1.0", "locked", json!("cran"))], &[]);
    world.install("one", &["--cran", "dep"]);
    assert!(!world.path("build.order").exists());
    assert_eq!(
        json!(world.project_file("gen-1")["dependencies"]),
        json!({ "r-dep": ">=1.0" })
    );
}

#[test]
fn scenario_a_build_leaves_an_archive_that_is_not_planned() {
    let world = World::new(&base(), &[]);
    let planned = pkg("r-demo", "0.1");
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        std::slice::from_ref(&planned),
    );
    let archive = |package: &Pkg, out: &Path, name: &str| {
        let dir = TempDir::new().expect("tempdir");
        fs::copy(package.write(dir.path()).0, out.join(name)).expect("copy archive");
    };
    let own = planned.file_name();
    type Leave<'a> = Box<dyn Fn(&Path) + 'a>;
    let cases: [(&str, Leave<'_>, &str); 8] = [
        (
            "another package",
            Box::new(|out| {
                archive(&planned, out, &own);
                archive(&pkg("python", "3.12"), out, "python-3.12-0.conda");
            }),
            "python-3.12-0.conda",
        ),
        (
            "another version",
            Box::new(|out| archive(&pkg("r-demo", "0.2"), out, "r-demo-0.2-0.conda")),
            "r-demo-0.2-0.conda",
        ),
        (
            "another platform",
            Box::new(|out| archive(&planned.clone().arch(), out, &own)),
            "r-demo-0.1-0.conda",
        ),
        (
            "another content under the name of the plan",
            Box::new(|out| archive(&pkg("python", "3.12"), out, &own)),
            "r-demo-0.1-0.conda",
        ),
        (
            "a symbolic link",
            Box::new(|out| {
                archive(&planned, &world.root, "target.conda");
                symlink(world.path("target.conda"), out.join(&own)).expect("symlink");
            }),
            "not a regular file",
        ),
        (
            "a folder",
            Box::new(|out| fs::create_dir(out.join("more")).expect("create folder")),
            "not a regular file",
        ),
        (
            "another file",
            Box::new(|out| {
                archive(&planned, out, &own);
                write_file(&out.join("notes.txt"), "text");
            }),
            "`notes.txt`, which is not in the plan",
        ),
        ("no archive", Box::new(|_| {}), "`r-demo`"),
    ];
    for (index, (case, leave, fragment)) in cases.iter().enumerate() {
        let id = format!("case-{index}");
        passed(world.plan(&id, &["--cran", "demo"]));
        leave(&world.install_dir(&id).join("build/out"));
        let run = world.lock(&id);
        let message = refused(&run, 1);
        assert!(message.contains(fragment), "{case}: {message}");
        let copied = names(&world.install_dir(&id).join("built"));
        assert!(copied.iter().all(|name| *name == own), "{case}: {copied:?}");
        assert_eq!(
            names(&world.install_dir(&id).join("gen")),
            ["project.toml"],
            "{case}"
        );
    }
}

/// `lock` after the build of `r-demo`, whose `host` has `r-dep` 1.0 of the base. The archive says that
/// the build used the packages of `host`.
fn lock_after_a_build_with(host: Option<Vec<Value>>) -> (World, JsonRun) {
    let mut base = base();
    base.push(pkg("r-dep", "1.0"));
    let world = World::new(&base, &[]);
    let demo = Pkg {
        host,
        ..pkg("r-demo", "0.1").depends(&["r-dep"])
    };
    world.builds(&[("r-demo", "0.1", "noarch", json!("cran"))], &[demo]);
    passed(world.plan("one", &["--cran", "demo"]));
    passed(world.build("one"));
    let run = world.lock("one");
    (world, run)
}

#[test]
fn a_build_that_used_another_version_than_the_new_generation_is_refused() {
    let host = vec![used("python", "3.12"), used("r-dep", "2.0")];
    let (_, run) = lock_after_a_build_with(Some(host));
    let message = refused(&run, 1);
    let expected = "the build of `r-demo` used `r-dep` 2.0, and the new generation has 1.0";
    assert!(message.contains(expected), "{message}");
}

/// `host` does not permit `r-dep` 1.0 of the base, thus `plan` gives 2.0 to the build.
#[test]
fn only_the_version_that_the_plan_moved_can_differ_from_the_new_generation() {
    for (dep, low, refused_for) in [
        ("2.0", "1.0", None),
        ("3.0", "1.0", Some("`r-dep` 3.0")),
        ("2.0", "2.0", Some("`r-low` 2.0")),
    ] {
        let mut base = base();
        base.extend([pkg("r-dep", "1.0"), pkg("r-low", "1.0")]);
        let world = World::new(&base, &[pkg("r-dep", "2.0")]);
        let demo = Pkg {
            host: Some(vec![used("r-dep", dep), used("r-low", low)]),
            ..pkg("r-demo", "0.1")
        };
        world.builds(&[("r-demo", "0.1", "noarch", json!("cran"))], &[demo]);
        let requirements = json!({ "host": ["r-dep >=2.0", "r-low"], "run": [] });
        world.set_report("r-demo", "requirements", requirements);
        passed(world.plan("one", &["--cran", "demo"]));
        passed(world.build("one"));
        let run = world.lock("one");
        let Some(package) = refused_for else {
            passed(run);
            continue;
        };
        let message = refused(&run, 1);
        let expected =
            format!("the build of `r-demo` used {package}, and the new generation has 1.0");
        assert!(message.contains(&expected), "{message}");
    }
}

/// A package can add a requirement to each build that uses it (`run_exports`). Only the builder
/// knows it.
#[test]
fn a_build_can_use_a_package_that_the_new_generation_does_not_have() {
    let host = vec![used("r-dep", "1.0"), used("libmore", "3.0")];
    passed(lock_after_a_build_with(Some(host)).1);
}

#[test]
fn an_archive_that_does_not_say_what_its_build_used_is_refused() {
    for (host, detail) in [
        (None, "the archive does not have it"),
        (Some(Vec::new()), "it has no package of `host`"),
    ] {
        let (_, run) = lock_after_a_build_with(host);
        let message = refused(&run, 1);
        for part in ["`r-demo`", "rendered_recipe.yaml", detail] {
            assert!(message.contains(part), "{message}");
        }
    }
}

fn failed_targets(run: &JsonRun) -> Vec<&str> {
    assert_eq!(run.code, 1, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["outcome"], "failed", "{}", run.doc);
    run.doc["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .filter_map(|failure| failure["target"].as_str())
        .collect()
}

#[test]
fn scenario_a_package_that_does_not_load() {
    let world = World::new(&base(), &[pkg("broken", "1.0").program(CRASHES)]);
    for request in [
        &["--conda", "broken"] as &[&str],
        &["--env", "x", "--conda", "broken"],
    ] {
        let id = format!("n{}", request.len());
        passed(world.plan(&id, request));
        passed(world.build(&id));
        passed(world.lock(&id));
        let run = world.check(&id);
        assert_eq!(failed_targets(&run), ["bin/broken (package `broken`)"]);
        let message = world.activate(&id);
        assert!(refused(&message, 1).contains("not a passed check"));
    }
    assert!(!world.path("project/gen-1").exists());
}

fn with_files(mut package: Pkg, files: &[(&str, &str)]) -> Pkg {
    let files = files
        .iter()
        .map(|(f, text)| (f.to_string(), text.to_string()));
    package.files.extend(files);
    package
}

/// As `meme`, whose scripts for `csh` do not start.
#[test]
fn scenario_a_side_part_of_a_request_does_not_load() {
    let site = "lib/python3.12/site-packages";
    let no_shell = "#!/no/such/interpreter\n";
    let tool = with_files(
        pkg("tool", "1.0").program(STARTS),
        &[("bin/tool-a", no_shell), ("bin/tool-b", CRASHES)],
    );
    let library = with_files(
        pkg("py-library", "1.0").pypi_name("My.Library"),
        &[
            (&format!("{site}/my_library/__init__.py"), ""),
            (&format!("{site}/doc/source/conf.py"), ""),
        ],
    );
    let base = [python_without("doc.source.conf")];
    let world = World::new(&base, &[tool.clone(), library]);
    world.publish("tools", &tool);

    let run = passed(check_of(&world, "one", &["--tool", "tool"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    let parts: Vec<_> = warnings
        .iter()
        .map(|of| (&of["target"], &of["packages"], &of["side_part"]))
        .collect();
    let of_tool = (&json!(["tool"]), &json!(true));
    assert_eq!(
        parts,
        [
            (&json!("bin/tool-a (package `tool`)"), of_tool.0, of_tool.1),
            (&json!("bin/tool-b (package `tool`)"), of_tool.0, of_tool.1),
        ]
    );
    let line = format!(
        "warning: in `tools`, these side parts of `tool` do not load, and they do not stop the install: `bin/tool-a`, `bin/tool-b`. The first cause: {}",
        warnings[0]["cause"].as_str().expect("cause")
    );
    let lines: Vec<&str> = run.stderr.lines().collect();
    assert_eq!(lines, [line.as_str(), "checked `tools`: tool"]);
    let active = passed(world.activate("one"));
    assert_eq!(active.doc["warnings"], run.doc["warnings"]);

    let run = passed(check_of(&world, "two", &["--conda", "py-library"]));
    assert_eq!(run.doc["warnings"][0]["target"], "doc.source.conf");
    assert_eq!(run.doc["warnings"][0]["side_part"], true);
    let line = "in `default`, these side parts of `py-library` do not load, and they do not stop the install: `doc.source.conf`. ";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn scenario_the_main_part_of_a_request_does_not_load() {
    let site = "lib/python3.12/site-packages";
    let library = with_files(
        pkg("library", "1.0").program(STARTS),
        &[
            (&format!("{site}/library/__init__.py"), ""),
            (&format!("{site}/more/__init__.py"), ""),
        ],
    );
    let absent = with_files(
        pkg("absent", "1.0"),
        &[("bin/absent", ""), ("bin/more", STARTS)],
    );
    let base = [python_without("library")];
    let world = World::new(&base, &[library, absent]);
    let run = check_of(&world, "one", &["--conda", "library"]);
    assert_eq!(failed_targets(&run), ["library"]);
    let run = check_with_complete(&world, "two", &["--conda", "absent"]);
    assert_eq!(failed_targets(&run), ["bin/absent (package `absent`)"]);
}

/// As `tangram-sc` with the modules `tangram`, `docs`, and `tests`.
#[test]
fn scenario_no_part_has_the_name_of_the_request() {
    let site = "lib/python3.12/site-packages";
    let module = |name: &str| format!("{site}/{name}/__init__.py");
    for (files, broken, stops) in [
        (&["short", "tests"][..], "tests", false),
        (&["short", "tests"], "short", true),
        (&["short", "other"], "other", true),
        (&["tests", "docs"], "tests", true),
    ] {
        let mut long = pkg("long-name", "1.0");
        long.files
            .extend(files.iter().map(|name| (module(name), String::new())));
        let world = World::new(&[python_without(broken)], &[long]);
        let run = check_of(&world, "one", &["--conda", "long-name"]);
        if stops {
            assert_eq!(failed_targets(&run), [broken]);
        } else {
            assert_eq!(passed(run).doc["warnings"][0]["target"], broken);
        }
    }
    let tool = with_files(
        pkg("suite", "1.0"),
        &[("bin/one", STARTS), ("bin/two", CRASHES)],
    );
    let world = World::new(&base(), &[tool]);
    let run = check_of(&world, "one", &["--conda", "suite"]);
    assert_eq!(failed_targets(&run), ["bin/two (package `suite`)"]);
}

/// `long-name` has a program with the name of a request that is not about it.
#[test]
fn the_name_of_another_request_makes_no_side_part() {
    let site = "lib/python3.12/site-packages";
    let long = with_files(
        pkg("long-name", "1.0"),
        &[
            (&format!("{site}/real/__init__.py"), ""),
            ("bin/other", STARTS),
        ],
    );
    let other = with_files(
        pkg("other", "1.0"),
        &[(&format!("{site}/other/__init__.py"), "")],
    );
    let world = World::new(&[python_without("real")], &[long, other]);
    let run = check_of(&world, "one", &["--conda", "long-name", "--conda", "other"]);
    assert_eq!(failed_targets(&run), ["real"]);
}

#[test]
fn the_name_of_a_request_shows_a_main_part_in_each_package() {
    let flow = pkg("flow", "1.0").depends(&["minimal"]);
    let minimal = |of_flow: &str, more: &str| {
        with_files(
            pkg("minimal", "1.0"),
            &[("bin/flow", of_flow), ("bin/more", more)],
        )
    };
    let world = World::new(&base(), &[flow.clone(), minimal(STARTS, CRASHES)]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/more (package `minimal`)"]);

    let named = |of_flow, more| with_files(minimal(of_flow, more), &[("bin/minimal", STARTS)]);
    let world = World::new(&base(), &[flow.clone(), named(CRASHES, STARTS)]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/flow (package `minimal`)"]);
    let world = World::new(&base(), &[flow, named(STARTS, CRASHES)]);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    assert_eq!(
        run.doc["warnings"][0]["target"],
        "bin/more (package `minimal`)"
    );
}

/// `flow` has a file with its name that nothing starts.
#[test]
fn a_file_of_a_request_hides_no_main_part_of_another_package() {
    let flow = with_files(
        pkg("flow", "1.0").depends(&["minimal"]),
        &[("bin/flow", "only data\n")],
    );
    let minimal = with_files(
        pkg("minimal", "1.0").program(STARTS),
        &[("lib/python3.12/site-packages/flow.py", "")],
    );
    let world = World::new(&[python_without("flow")], &[flow, minimal]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["flow"]);
}

/// The check loads R namespaces in one process, thus a crash of it does not show which one is broken.
#[test]
fn an_r_namespace_of_a_request_is_a_main_part() {
    let mut packages = base();
    packages.push(rscript());
    let tool = |namespace: &str| {
        let mut tool = r_package(namespace);
        tool.name = "tool".to_string();
        tool.program(STARTS)
    };
    let world = World::new(&packages, &[tool("bad")]);
    let run = check_of(&world, "one", &["--conda", "tool"]);
    assert_eq!(failed_targets(&run), ["bad"]);

    let forge = [tool("good").depends(&["r-dies"]), r_package("dies")];
    let world = World::new(&packages, &forge);
    let run = passed(check_of(&world, "one", &["--conda", "tool"]));
    assert_eq!(warned_packages(&run), json!([["r-dies"]]));
    assert_eq!(run.doc["warnings"][0]["side_part"], false);
}

#[test]
fn a_dependency_replaces_a_side_part_of_the_base() {
    let more = |script: &str| ("bin/app-more".to_string(), script.to_string());
    let mut packages = base();
    let app = packages.iter_mut().find(|of| of.name == "app");
    app.expect("the base has it").files.push(more(STARTS));
    let mut helper = pkg("helper", "1.0").depends(&["app"]);
    helper.files.push(more(CRASHES));
    let flow = pkg("flow", "1.0").depends(&["helper"]).program(STARTS);
    let world = World::new(&packages, &[flow, helper]);
    let run = passed(check_without_layer(&world, "one", &["--conda", "flow"]));
    assert_eq!(warned_packages(&run), json!([["app", "helper"]]));
    assert_eq!(run.doc["warnings"][0]["side_part"], true);
    let line = "these side parts of `app`, `helper` do not load, and they do not stop the install: `bin/app-more`. ";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

/// A file with no program in it is no part that can load, and a link to a folder is none too.
#[test]
fn a_file_with_the_name_of_the_request_that_nothing_starts_is_not_its_main_part() {
    for content in ["only data\n", "link to ../share/suite"] {
        let files = [
            ("share/suite/part.pm", ""),
            ("bin/suite", content),
            ("bin/run-suite", CRASHES),
        ];
        let world = World::new(&base(), &[with_files(pkg("suite", "1.0"), &files)]);
        let run = check_of(&world, "one", &["--conda", "suite"]);
        assert_eq!(failed_targets(&run), ["bin/run-suite (package `suite`)"]);
    }
}

#[test]
fn scenario_a_moved_package_breaks_a_package_of_the_base() {
    let world = World::new(&base(), &[pkg("lib", "2.0")]);
    world.set_base(&base(), &base());
    world.publish("tools", &pkg("lib", "2.0"));
    for (id, flag) in [("one", "--conda"), ("two", "--tool")] {
        passed(world.plan(id, &[flag, "lib >=2"]));
        passed(world.build(id));
        let lock = passed(world.lock(id));
        assert_eq!(lock.doc["moved"][0]["name"], "lib", "{}", lock.doc);
        let run = world.check(id);
        assert_eq!(failed_targets(&run), ["bin/app (package `app`)"]);
    }
}

fn warned_packages(run: &JsonRun) -> Value {
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    warnings.iter().map(|of| of["packages"].clone()).collect()
}

/// The request requires `app`, and works without it.
#[test]
fn scenario_a_request_of_a_named_environment_breaks_a_package_of_the_base() {
    let mut more = pkg("more", "1.0").depends(&["lib"]).program(NEEDS_LIB_1);
    more.files
        .push(("bin/more-2".to_string(), NEEDS_LIB_1.to_string()));
    let mut packages = base();
    packages.push(more);
    let new = pkg("new", "1.0")
        .depends(&["lib >=2", "app", "helper"])
        .program(STARTS);
    let helper = pkg("helper", "1.0").program(CRASHES);
    let world = World::new(&packages, &[pkg("lib", "2.0"), new, helper]);
    let requests = ["--env", "x", "--conda", "new"];
    let run = passed(check_with_complete(&world, "one", &requests));
    assert_eq!(
        warned_packages(&run),
        json!([["app"], ["helper"], ["more"], ["more"]])
    );
    let lines: Vec<&str> = run.stderr.lines().collect();
    assert_eq!(
        lines,
        [
            "warning: in `x`, a package that no request names does not load: `helper`: bin/helper (package `helper`): terminated by signal 9",
            "warning: in `x`, packages of the base do not load: 2 (`app`, `more`). No request of this environment names them",
            "checked `x`: app, helper, lib, more, new",
        ]
    );
    assert_eq!(
        passed(world.activate("one")).doc["warnings"],
        run.doc["warnings"]
    );

    let requests = ["--env", "x", "--conda", "lib >=2", "--conda", "app"];
    let run = check_with_complete(&world, "two", &requests);
    assert_eq!(failed_targets(&run), ["bin/app (package `app`)"]);
}

#[test]
fn a_package_of_the_inflexa_channel_can_fail_only_when_the_base_has_it() {
    let mut packages = base();
    packages.push(pkg("r-ours", "1.0"));
    let forge = [
        pkg("moves", "1.0").depends(&["r-ours >=2"]).program(STARTS),
        pkg("adds", "1.0").depends(&["r-new"]).program(STARTS),
    ];
    let world = World::new(&packages, &forge);
    world.write_config(&format!("r2_channel = \"{}\"", world.url("own")));
    world.publish("own", &pkg("r-ours", "2.0").program(CRASHES));
    world.publish("own", &pkg("r-new", "1.0").program(CRASHES));

    let run = passed(check_with_complete(
        &world,
        "one",
        &["--env", "x", "--conda", "moves"],
    ));
    assert_eq!(warned_packages(&run), json!([["r-ours"]]));
    let line = "packages of the base do not load: 1 (`r-ours`)";
    assert!(run.stderr.contains(line), "{}", run.stderr);

    let run = check_with_complete(&world, "two", &["--conda", "moves"]);
    assert_eq!(failed_targets(&run), ["bin/r-ours (package `r-ours`)"]);
    let run = check_with_complete(&world, "three", &["--env", "x", "--conda", "adds"]);
    assert_eq!(failed_targets(&run), ["bin/r-new (package `r-new`)"]);
}

/// As `msgpack-python` of conda in place of the wheel `msgpack` of the base.
#[test]
fn a_package_with_another_conda_name_is_the_one_of_the_base() {
    for channel in ["own", "forge"] {
        let base = [python(), pkg("lib", "1.0").pypi_name("lib-on-pypi")];
        let flow = pkg("flow", "1.0").depends(&["py-lib"]).program(STARTS);
        let world = World::new(&base, &[flow]);
        world.write_config(&format!("r2_channel = \"{}\"", world.url("own")));
        let lib = pkg("py-lib", "2.0").pypi_name("lib-on-pypi");
        world.publish(channel, &lib.program(CRASHES));

        let requests = ["--env", "x", "--conda", "flow"];
        let run = passed(check_with_complete(&world, "one", &requests));
        assert_eq!(warned_packages(&run), json!([["py-lib"]]));
        let line = "packages of the base do not load: 1 (`py-lib`)";
        assert!(run.stderr.contains(line), "{}", run.stderr);

        let run = check_with_complete(&world, "two", &["--conda", "flow"]);
        assert_eq!(failed_targets(&run), ["bin/py-lib (package `py-lib`)"]);
    }
}

/// As `scenario_a_request_with_nothing_to_load`, with a request that the base has.
#[test]
fn the_content_of_a_request_that_the_base_has_must_load_in_a_named_environment() {
    let mut packages = base();
    packages.push(pkg("meta", "1.0").depends(&["app"]));
    let world = World::new(&packages, &[pkg("lib", "2.0")]);
    let requests = ["--env", "x", "--conda", "lib >=2", "--conda", "meta"];
    let run = check_with_complete(&world, "one", &requests);
    assert_eq!(failed_targets(&run), ["bin/app (package `app`)"]);
}

/// One package ends the R process, and the check does not know which one.
#[test]
fn a_batch_of_r_packages_of_the_base_is_not_in_the_line_of_the_base() {
    let mut packages = base();
    packages.push(rscript());
    packages.push(r_package("dies").depends(&["lib"]));
    packages.push(r_package("good").depends(&["lib"]));
    let world = World::new(&packages, &[pkg("lib", "2.0")]);
    let requests = ["--env", "x", "--conda", "lib >=2"];
    let run = passed(check_with_complete(&world, "one", &requests));
    assert_eq!(
        warned_packages(&run),
        json!([["app"], ["r-dies", "r-good"]])
    );
    let line = "packages of the base do not load: 1 (`app`)";
    assert!(run.stderr.contains(line), "{}", run.stderr);
    let line = "a package that no request names does not load: `r-dies`, `r-good`: ";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

/// The result of `check` for `requests`, which can fail. The check on the ready base gives the same.
fn check_of(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    let check = check_with_complete(world, id, requests);
    let layered = world.check_on_ready(id, &check);
    assert!(!layered.is_empty(), "no environment has a layer");
    check
}

/// `check_of` for an install that can have no layer.
fn check_without_layer(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    let check = check_with_complete(world, id, requests);
    assert_eq!(world.check_on_ready(id, &check), Vec::<String>::new());
    check
}

/// `check_of` for a conda package of the base that moves. Only Linux has the whiteout for its layer.
fn check_of_move(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    let check = check_with_complete(world, id, requests);
    let layered = world.check_on_ready(id, &check);
    assert_eq!(layered.is_empty(), cfg!(not(target_os = "linux")));
    check
}

/// `check` without the one on the ready base, for a case that has no such one: it breaks the machine or
/// the base, it changes the prefix, or the check stops before it loads a package.
fn check_with_complete(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    passed(world.plan(id, requests));
    passed(world.build(id));
    passed(world.lock(id));
    world.check(id)
}

#[test]
fn scenario_a_dependency_that_nobody_asked_for_does_not_load() {
    let packages = [
        pkg("flow", "1.0").depends(&["helper"]).program(STARTS),
        pkg("helper", "1.0").program(CRASHES),
    ];
    let world = World::new(&base(), &packages);
    for package in &packages {
        world.publish("tools", package);
    }
    for (id, request, environment) in [
        ("one", &["--conda", "flow"] as &[&str], "default"),
        ("two", &["--env", "x", "--conda", "flow"], "x"),
        ("three", &["--tool", "flow"], "tools"),
    ] {
        let check = match environment {
            "x" => check_without_layer(&world, id, request),
            _ => check_of(&world, id, request),
        };
        let check = passed(check);
        let warnings = json!([{
            "environment": environment,
            "packages": ["helper"],
            "target": "bin/helper (package `helper`)",
            "cause": "terminated by signal 9",
            "side_part": false,
        }]);
        assert_eq!(check.doc["warnings"], warnings);
        let warning = format!(
            "warning: in `{environment}`, a package that no request names does not load: `helper`: bin/helper (package `helper`): terminated by signal 9"
        );
        let summary = format!("checked `{environment}`: flow, helper");
        let lines: Vec<&str> = check.stderr.lines().collect();
        assert_eq!(lines, [warning, summary]);
        let active = passed(world.activate(id));
        assert_eq!(active.doc["warnings"], warnings);
    }
    assert!(world.path("project/gen-3").exists());
}

#[test]
fn scenario_the_program_of_a_request_is_in_a_dependency() {
    let mut minimal = pkg("flow-minimal", "1.0");
    minimal
        .files
        .push(("bin/flow".to_string(), CRASHES.to_string()));
    let world = World::new(
        &base(),
        &[pkg("flow", "1.0").depends(&["flow-minimal"]), minimal],
    );
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/flow (package `flow-minimal`)"]);
}

#[test]
fn a_request_must_load_also_when_its_program_is_in_a_dependency() {
    let with = |name: &str, file: &str, script: &str| {
        let mut package = pkg(name, "1.0");
        package.files.push((file.to_string(), script.to_string()));
        package
    };
    let flow = with("flow", "bin/flow-more", CRASHES).depends(&["flow-minimal"]);
    let world = World::new(&base(), &[flow, with("flow-minimal", "bin/flow", STARTS)]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/flow-more (package `flow`)"]);
}

/// The name of the request shows its content, thus the other packages that it requires are only
/// dependencies.
#[test]
fn a_package_that_the_request_requires_next_to_its_program_can_fail() {
    let mut minimal = pkg("flow-minimal", "1.0");
    minimal
        .files
        .push(("bin/flow".to_string(), STARTS.to_string()));
    let flow = pkg("flow", "1.0").depends(&["flow-minimal", "helper"]);
    let helper = pkg("helper", "1.0").program(CRASHES);
    let world = World::new(&base(), &[flow, minimal, helper]);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    assert_eq!(run.doc["warnings"][0]["packages"], json!(["helper"]));
}

#[test]
fn a_module_with_the_name_of_a_request_must_load() {
    let mut core = pkg("big-flow-core", "1.0");
    core.files.push((
        "lib/python3.12/site-packages/big_flow/__init__.py".to_string(),
        String::new(),
    ));
    let world = World::new(
        &[python_without("big_flow")],
        &[
            pkg("big-flow", "1.0")
                .depends(&["big-flow-core"])
                .program(STARTS),
            core,
        ],
    );
    let run = check_of(&world, "one", &["--conda", "big-flow"]);
    assert_eq!(failed_targets(&run), ["big_flow"]);
}

#[test]
fn a_tool_or_a_wheel_that_does_not_load_stops_the_install() {
    let world = World::new(&[python_without("demo")], &[]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    world.publish("tools", &pkg("broken", "1.0").program(CRASHES));
    let run = check_of(&world, "wheel", &["--pypi", "Demo"]);
    assert_eq!(failed_targets(&run), ["demo"]);
    let run = check_of(&world, "tool", &["--tool", "broken"]);
    assert_eq!(failed_targets(&run), ["bin/broken (package `broken`)"]);
}

/// The base has the request, thus its extra adds only a dependency.
#[test]
fn an_install_can_add_only_a_dependency() {
    let mut packages = base();
    packages.push(python());
    let world = World::new(&packages, &[]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    let requires = ["helper ; extra == \"more\""];
    publish_wheels(&routes, "demo", &["1.0"], &requires);
    publish_wheels(&routes, "helper", &["1.0"], &[]);
    world.add_base_wheel(&address, "demo", &requires);
    let run = passed(check_of(&world, "one", &["--pypi", "demo[more]"]));
    let environment = &run.doc["environments"][0];
    assert_eq!(environment["packages"], json!(["helper"]));
    assert_eq!(environment["report"]["python_modules_checked"], 1);
    assert_eq!(environment["report"]["cli_binaries_checked"], 0);
    assert_eq!(run.doc["warnings"], json!([]));
}

#[test]
fn an_error_before_the_check_of_the_dependencies_stops_the_install() {
    let replaces = "#!/bin/sh\nprefix=$(cd \"$(dirname \"$0\")/..\" && pwd)\nmv \"$prefix\" \"$prefix.old\"; ln -s \"$prefix.old\" \"$prefix\"\n";
    let world = World::new(
        &base(),
        &[
            pkg("flow", "1.0").depends(&["helper"]).program(replaces),
            pkg("helper", "1.0").program(CRASHES),
        ],
    );
    let run = check_with_complete(&world, "one", &["--conda", "flow"]);
    let message = refused(&run, 1);
    assert!(message.contains("is not a folder any more"), "{message}");
    assert!(!run.stderr.contains("does not load"), "{}", run.stderr);
    assert!(world.path("env.old/bin/helper").exists());
    assert!(refused(&world.activate("one"), 1).contains("not a passed check"));
}

#[test]
fn a_request_of_an_earlier_install_must_still_load() {
    let app = pkg("mine", "1.0").depends(&["low"]).program(
        "#!/bin/sh\nread -r version < \"$(dirname \"$0\")/../share/low/version\" || :\n[ \"$version\" = 1.0 ] || kill -9 $$\n",
    );
    let world = World::new(&base(), &[app, pkg("low", "1.0")]);
    world.install("one", &["--conda", "mine"]);
    world.publish("forge", &pkg("low", "2.0"));
    let run = check_of(&world, "two", &["--conda", "low >=2"]);
    assert_eq!(failed_targets(&run), ["bin/mine (package `mine`)"]);
    assert!(!world.path("project/gen-2").exists());
}

#[test]
fn scenario_a_later_request_names_a_dependency_that_gave_a_warning() {
    let forge = [
        pkg("flow", "1.0").depends(&["helper"]).program(STARTS),
        pkg("helper", "1.0").program(CRASHES),
    ];
    let world = World::new(&base(), &forge);
    let check = world.install("one", &["--conda", "flow"]);
    assert_eq!(check.doc["warnings"].as_array().map(Vec::len), Some(1));
    let run = check_of(&world, "two", &["--conda", "helper"]);
    assert_eq!(failed_targets(&run), ["bin/helper (package `helper`)"]);
}

/// Nothing imports these files, thus only the search for modules and packages finds them.
#[test]
fn a_file_of_a_dependency_that_the_check_cannot_read_gives_one_warning() {
    let top_level = "lib/python3.12/site-packages/helper-1.0.dist-info/top_level.txt";
    let mut helper = pkg("helper", "1.0");
    helper.files.extend([
        (top_level.to_string(), "helper\n".repeat(1 << 20)),
        // The Python of conda-forge has this link.
        (
            "lib/python3.1".to_string(),
            "link to python3.12".to_string(),
        ),
        ("lib/R/library/x_y/DESCRIPTION".to_string(), String::new()),
        ("lib/R/library/x_y/NAMESPACE".to_string(), String::new()),
    ]);
    let flow = pkg("flow", "1.0").depends(&["helper"]).program(STARTS);
    let world = World::new(&base(), &[flow, helper]);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    let of = |field: &str| -> Vec<&Value> { warnings.iter().map(|of| &of[field]).collect() };
    assert_eq!(of("target"), [top_level, "lib/R/library/x_y"]);
    assert_eq!(of("packages"), [&json!(["helper"]), &json!(["helper"])]);
}

/// The file can hide the main part, thus it is no side part.
#[test]
fn a_file_of_a_request_that_the_check_cannot_read_stops_the_install() {
    let top_level = "lib/python3.12/site-packages/flow-1.0.dist-info/top_level.txt";
    let flow = with_files(
        pkg("flow", "1.0").program(STARTS),
        &[(top_level, &"flow\n".repeat(1 << 20))],
    );
    let world = World::new(&base(), &[flow]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), [top_level]);
}

/// `top_level.txt` names a parent that has no file, and the name of the wheel is not the one of the
/// conda package.
#[test]
fn a_module_belongs_to_the_conda_package_that_has_its_files() {
    let site = "lib/python3.12/site-packages";
    let mut helper = pkg("py-helper", "1.0");
    helper.files.extend([
        (format!("{site}/parent/child.py"), String::new()),
        (
            format!("{site}/helper-1.0.dist-info/top_level.txt"),
            "parent\n".to_string(),
        ),
        (
            format!("{site}/helper-1.0.dist-info/RECORD"),
            "parent/child.py,,\nhelper-1.0.dist-info/RECORD,,\n".to_string(),
        ),
    ]);
    let mut packages = base();
    packages.push(python_without("parent"));
    let flow = pkg("flow", "1.0").depends(&["py-helper"]).program(STARTS);
    let world = World::new(&packages, &[flow, helper]);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{}", run.doc);
    assert_eq!(warnings[0]["target"], "parent");
    assert_eq!(warnings[0]["packages"], json!(["py-helper"]));
}

#[test]
fn scenario_a_dependency_replaces_a_file_of_the_base() {
    let mut helper = pkg("helper", "1.0").depends(&["app"]);
    helper
        .files
        .push(("bin/app".to_string(), CRASHES.to_string()));
    let flow = pkg("flow", "1.0").depends(&["helper"]).program(STARTS);
    let world = World::new(&base(), &[flow, helper]);
    let run = check_without_layer(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/app (package `helper`)"]);
    let requests = ["--env", "x", "--conda", "flow"];
    let run = passed(check_with_complete(&world, "two", &requests));
    assert_eq!(warned_packages(&run), json!([["app", "helper"]]));
    let line = "a package that no request names does not load: `app`, `helper`: bin/app ";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

/// As `opencv-python` and `opencv-python-headless`, which both have the module `cv2`.
#[test]
fn a_wheel_that_replaces_a_module_of_the_base_must_load() {
    let world = World::new(&[python_without("demo")], &[]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    publish_wheels(&routes, "demo-headless", &["1.0"], &[]);
    publish_wheels(&routes, "flow", &["1.0"], &["demo-headless"]);
    world.add_base_wheel(&address, "demo", &[]);
    let run = check_without_layer(&world, "one", &["--pypi", "flow"]);
    assert_eq!(failed_targets(&run), ["demo"]);
}

/// As `tensorflow-gpu`, `tensorflow`, and `tensorflow-base`. The check loads no file of the first two.
#[test]
fn scenario_a_request_with_nothing_to_load() {
    // No package has the name of the last requirement, which is a fact of the machine.
    let mut meta = pkg("meta", "1.0").depends(&["py-meta", "__unix"]);
    meta.files.extend([
        ("bin/.meta-post-link.sh".to_string(), STARTS.to_string()),
        ("bin/meta-functions.sh".to_string(), STARTS.to_string()),
        ("bin/meta.cfg".to_string(), "--sysroot=/x\n".to_string()),
        (
            "lib/R/library/translations/DESCRIPTION".to_string(),
            String::new(),
        ),
    ]);
    let mut content = pkg("py-meta-base", "1.0").depends(&["helper"]);
    content
        .files
        .push(("bin/other".to_string(), CRASHES.to_string()));
    let forge = [
        meta,
        pkg("py-meta", "1.0").depends(&["py-meta-base"]),
        content,
        pkg("helper", "1.0").program(CRASHES),
    ];
    let world = World::new(&base(), &forge);
    let run = check_of(&world, "one", &["--conda", "meta"]);
    assert_eq!(failed_targets(&run), ["bin/other (package `py-meta-base`)"]);
}

/// As `pyqt6-webengine`, whose files are in the folder `PyQt6` of `pyqt6`.
#[test]
fn a_request_below_the_module_of_a_dependency_must_load() {
    let file = |name: &str| format!("lib/python3.12/site-packages/big/{name}");
    let mut big = pkg("big", "1.0");
    big.files.push((file("__init__.py"), String::new()));
    let mut web = pkg("big-web", "1.0").depends(&["big"]);
    web.files.push((file("web.py"), String::new()));
    let world = World::new(&[python_without("big")], &[big, web]);
    let run = check_of(&world, "one", &["--conda", "big-web"]);
    assert_eq!(failed_targets(&run), ["big"]);
}

#[test]
fn a_dependency_of_the_inflexa_channel_must_load() {
    let flow = pkg("flow", "1.0").depends(&["r-low"]).program(STARTS);
    let world = World::new(&base(), &[flow]);
    world.write_config(&format!("r2_channel = \"{}\"", world.url("own")));
    world.publish("own", &pkg("r-low", "0.1").program(CRASHES));
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/r-low (package `r-low`)"]);
}

/// The interpreter is no package that the install checks: it needs `low` only through `mid`.
#[test]
fn scenario_an_interpreter_does_not_start() {
    let needs_low = |script: &str| {
        script.replacen(
            "#!/bin/sh\n",
            "#!/bin/sh\nread -r version < \"$(dirname \"$0\")/../share/low/version\" || :\n[ \"$version\" = 1.0 ] || kill -9 $$\n",
            1,
        )
    };
    let mut module = pkg("helper", "1.0");
    module.files.push((
        "lib/python3.12/site-packages/helper.py".to_string(),
        String::new(),
    ));
    for (interpreter, dependency, target) in [
        (python(), module, "<interpreter>"),
        (rscript(), r_package("good"), "bin/Rscript"),
    ] {
        let mut interpreter = interpreter.depends(&["mid"]);
        for (_, script) in &mut interpreter.files {
            *script = needs_low(script);
        }
        let mid = pkg("mid", "1.0").depends(&["low"]);
        let flow = pkg("flow", "1.0")
            .depends(&["low >=2", &dependency.name])
            .program(STARTS);
        let world = World::new(
            &[interpreter, mid, pkg("low", "1.0")],
            &[pkg("low", "2.0"), flow, dependency],
        );
        let run = check_of_move(&world, "one", &["--conda", "flow"]);
        assert_eq!(failed_targets(&run), [target]);
    }
}

#[test]
fn a_program_that_the_system_cannot_start_is_a_failure_of_its_package() {
    let forge = [
        pkg("flow", "1.0").depends(&["helper"]).program(STARTS),
        pkg("helper", "1.0").program("#!/no/such/interpreter\n"),
    ];
    let world = World::new(&base(), &forge);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    assert_eq!(run.doc["warnings"][0]["packages"], json!(["helper"]));
}

#[test]
fn a_row_of_the_base_accepts_a_target_that_a_dependency_also_has() {
    for (file, target) in [
        ("lib/python3.12/site-packages/docs/conf.py", "docs.conf"),
        ("bin/shared", "bin/shared (package `helper`)"),
    ] {
        let with_file = |mut package: Pkg| {
            package.files.push((file.to_string(), CRASHES.to_string()));
            package
        };
        let world = World::new(
            &[python_without("docs.conf"), with_file(pkg("old", "1.0"))],
            &[
                pkg("flow", "1.0").depends(&["helper"]).program(STARTS),
                with_file(pkg("helper", "1.0")),
            ],
        );
        write_file(
            &world.path("rows.toml"),
            format!(
                "[[exception]]\ncheck = \"load-check\"\nplatform = \"{PLATFORM}\"\nprefix = \"/opt/env\"\npackage = \"old\"\nfile = \"{file}\"\nfailure = \"a text\"\nreason = \"a test\"\n"
            ),
        );
        let run = passed(check_without_layer(&world, "one", &["--conda", "flow"]));
        let accepted = &run.doc["environments"][0]["report"]["accepted"];
        assert_eq!(accepted[0]["target"], target, "{}", run.doc);
        assert_eq!(run.doc["warnings"], json!([]));
    }
}

/// As `jupyter`, which has nothing to load: `jupyter_core` of the base has its name, and
/// `jupyter_console` is new.
#[test]
fn a_package_of_the_base_with_the_name_of_a_request_is_not_its_content() {
    let mut core = pkg("meta-core", "1.0");
    core.files
        .push(("bin/meta".to_string(), STARTS.to_string()));
    let meta = pkg("meta", "1.0").depends(&["meta-core", "meta-console"]);
    let console = pkg("meta-console", "1.0").program(CRASHES);
    let world = World::new(&[core], &[meta, console]);
    let run = check_of(&world, "one", &["--conda", "meta"]);
    assert_eq!(
        failed_targets(&run),
        ["bin/meta-console (package `meta-console`)"]
    );
}

#[test]
fn scenario_a_package_that_the_check_does_not_find() {
    let world = World::new(&[python_without("dash_demo")], &[]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "dash-demo", &["1.0"], &[]);
    let run = check_with_complete(&world, "one", &["--pypi", "dash-demo"]);
    let message = refused(&run, 1);
    assert!(message.contains("`dash-demo`"), "{message}");
    assert!(refused(&world.activate("one"), 1).contains("not a passed check"));
}

/// A file with the prefix of the build is written again, thus `materialize` must read it.
#[test]
fn a_file_of_the_base_that_nobody_can_read_leaves_an_empty_prefix() {
    let world = World::new(&base(), &[pkg("extra", "1.0")]);
    fs::create_dir(world.path("env")).expect("the mount point");
    let package = world.path("base/pkg-cache/bystander-1.0-0");
    let paths = package.join("info/paths.json");
    let text = fs::read_to_string(&paths).expect("read paths.json");
    let mut doc: Value = serde_json::from_str(&text).expect("parse paths.json");
    for entry in doc["paths"].as_array_mut().expect("paths") {
        entry["prefix_placeholder"] = "/build/prefix".into();
        entry["file_mode"] = "text".into();
    }
    write_file(&paths, doc.to_string());
    set_mode(&package.join("bin/bystander"), 0o000);
    let run = check_with_complete(&world, "one", &["--conda", "extra"]);
    let message = refused(&run, 1);
    assert!(message.contains("bystander"), "{message}");
    assert_eq!(names(&world.path("env")), [] as [&str; 0]);
}

#[test]
fn a_check_that_has_no_place_to_work_stops_the_install() {
    let shuts = "#!/bin/sh\nchmod 0555 \"$TMPDIR/../..\"\n";
    let mut python = python();
    for (_, script) in &mut python.files {
        *script = shuts.to_string();
    }
    let mut helper = pkg("helper", "1.0").program(STARTS);
    helper.files.push((
        "lib/python3.12/site-packages/helper.py".to_string(),
        String::new(),
    ));
    let mut packages = base();
    packages.push(python);
    let flow = pkg("flow", "1.0").depends(&["helper"]).program(STARTS);
    let world = World::new(&packages, &[flow, helper]);
    let run = check_with_complete(&world, "one", &["--conda", "flow"]);
    set_mode(&world.path("tmp"), 0o755);
    assert_eq!(failed_targets(&run), ["<worker>", "<worker>"]);
}

/// Each path of a layer, with the content of each file.
fn paths_of(prefix: &Path) -> BTreeMap<PathBuf, String> {
    let entries = walkdir::WalkDir::new(prefix).min_depth(1).into_iter();
    entries
        .map(|entry| {
            let entry = entry.expect("walk");
            let is_file = entry.file_type().is_file();
            let content = is_file.then(|| hex_of_file(entry.path()));
            let path = entry.path().strip_prefix(prefix).expect("below");
            (path.to_path_buf(), content.unwrap_or_default())
        })
        .collect()
}

/// The steps before `check` for `requests`, on a base with its ready environments.
fn locked_on_ready(base: &[Pkg], forge: &[Pkg], requests: &[&str]) -> World {
    let world = World::new(base, forge);
    world.make_ready();
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    passed(world.plan("one", requests));
    passed(world.build("one"));
    passed(world.lock("one"));
    world
}

#[test]
fn scenario_an_install_on_the_ready_base_adds_a_package() {
    let forge = [pkg("extra", "1.0").program(STARTS)];
    let world = locked_on_ready(&base(), &forge, &["--conda", "extra"]);
    let complete = passed(world.check("one"));
    assert_eq!(complete.doc["environments"][0]["ready"], false);
    let before = snapshot(&world.path("project"));

    let layer = passed(world.layer("one"));
    assert_eq!(
        layer.doc["environments"],
        json!([{ "environment": "default", "complete_because": null }])
    );
    assert!(!world.path("env-tools").exists());
    let paths = paths_of(&world.path("env"));
    let files = [
        "bin/extra",
        "share/extra/prefix",
        "share/extra/version",
        "conda-meta/extra-1.0-0.json",
    ];
    let of_each = ["CACHEDIR.TAG", "conda-meta/history"];
    let folders = ["bin", "share", "share/extra", "conda-meta"];
    let mut wanted = [&files[..], &of_each, &folders].concat();
    wanted.sort_by_key(|path| PathBuf::from(path));
    let found: Vec<_> = paths
        .keys()
        .map(|path| path.to_str().expect("UTF-8"))
        .collect();
    assert_eq!(found, wanted);

    world.merge(&["default".to_string()]);
    let ready = passed(world.check_with("one", &["default"]));
    assert_eq!(ready.doc["environments"][0]["ready"], true);
    assert_eq!(without_ready(&ready.doc), without_ready(&complete.doc));
    assert_eq!(snapshot(&world.path("project")), before);

    // Before `activate`, because the record of a package names the path of its archive.
    fs::remove_dir_all(world.path("env")).expect("delete the prefix");
    let generation = "project/.install-one/gen";
    let lock = format!("{generation}/project.lock");
    let mut args = world.materialize_args("default", &lock, "env");
    let custom = world.path(generation).join("custom-pkgs/default");
    args.extend(["--custom-pkgs".into(), custom.into()]);
    args.extend(["--base".into(), world.path("base").into()]);
    let analysis = passed(run_json_in("materialize", args, |_| {}));
    assert_eq!(analysis.doc["layer"], true, "{}", analysis.stderr);
    assert_eq!(paths_of(&world.path("env")), paths);
    passed(world.activate("one"));
}

#[test]
fn scenario_an_install_on_the_ready_base_moves_a_package() {
    let world = locked_on_ready(&base(), &[pkg("lib", "2.0")], &["--conda", "lib >=2"]);
    let complete = world.check("one");
    let layered = world.check_on_ready("one", &complete);
    if cfg!(target_os = "linux") {
        assert_eq!(layered, ["default"]);
    } else {
        // Only Linux has the whiteout.
        assert!(layered.is_empty(), "{layered:?}");
        assert!(paths_of(&world.path("env")).is_empty());
    }
    assert!(!world.path("env-tools").exists());
}

/// A new base changes `default` in an install for another environment.
#[test]
fn scenario_a_named_environment_needs_the_prefix() {
    let world = World::new(&base(), &[pkg("extra", "1.0").program(STARTS)]);
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    world.install("one", &["--conda", "extra", "--tool", "seqkit"]);
    let mut packages = base();
    packages.push(pkg("more", "1.0"));
    world.set_base(&packages, &[pkg("base-tool", "1.1")]);
    // The name is between `default` and `tools`.
    let requests = ["--env", "legacy", "--conda", "extra"];
    let complete = passed(check_with_complete(&world, "two", &requests));
    let environments = complete.doc["environments"]
        .as_array()
        .expect("environments");
    let checked: Vec<_> = environments.iter().map(|of| &of["environment"]).collect();
    assert_eq!(checked, ["default", "tools", "legacy"]);

    world.make_ready();
    let layer = passed(world.layer("two"));
    let environments = layer.doc["environments"].as_array().expect("environments");
    let reason = |at: usize| environments[at]["complete_because"].as_str();
    let of_default = reason(0).expect("a reason for `default`");
    assert!(of_default.contains("a named environment"), "{of_default}");
    assert!(reason(1).is_none() && reason(2).is_some(), "{}", layer.doc);
    assert!(!world.path("env").exists());

    fs::remove_dir_all(world.path("env-tools")).expect("delete the layer of `tools`");
    copy_into(&world.path("base/base-env"), &world.path("env"));
    let run = world.check_with("two", &["default"]);
    assert!(refused(&run, 2).contains("no empty prefix"), "{}", run.doc);
}

#[test]
fn an_install_can_have_a_layer_in_the_two_prefixes() {
    let forge = [pkg("extra", "1.0").program(STARTS)];
    let world = World::new(&base(), &forge);
    world.publish("tools", &pkg("seqkit", "2.8").program(CRASHES));
    let requests = ["--conda", "extra", "--tool", "seqkit"];
    let complete = check_with_complete(&world, "one", &requests);
    assert_eq!(failed_targets(&complete), ["bin/seqkit (package `seqkit`)"]);
    let layered = world.check_on_ready("one", &complete);
    assert_eq!(layered, ["default", "tools"]);
}

/// The program of `name`, and the line of an interpreter that `env` finds in `PATH`.
#[cfg(target_os = "linux")]
fn script_for(name: &str, interpreter: &str) -> Pkg {
    pkg(name, "1.0").program(&format!("#!/usr/bin/env {interpreter}\n"))
}

/// A Python without the module of the tool.
const NO_MODULE: &str = "#!/bin/sh\nprintf '%s\\n' 'Traceback (most recent call last):' '  File \"finder\", line 1, in <module>' \"ModuleNotFoundError: No module named 'rich'\" >&2\nexit 1\n";

// macOS does not start a script whose interpreter is a script, as the ones of these tests are.
#[cfg(target_os = "linux")]
#[test]
fn scenario_a_script_of_a_tool_finds_its_own_interpreter() {
    let mut packages = base();
    packages.push(pkg("py", "1.0").program(NO_MODULE));
    let world = World::new(&packages, &[]);
    world.publish("tools", &pkg("py", "1.0").program(STARTS));
    world.publish("tools", &script_for("finder", "py").depends(&["py"]));
    passed(check_of(&world, "one", &["--tool", "finder"]));

    // Without its own one, the tool gets the one of `default`, which does not have the module.
    world.publish("tools", &script_for("lost", "py"));
    let run = check_of(&world, "two", &["--tool", "lost"]);
    assert_eq!(failed_targets(&run), ["bin/lost (package `lost`)"]);
    let detail = run.doc["failures"][0]["detail"].as_str().expect("detail");
    assert!(detail.contains("No module named 'rich'"), "{detail}");
}

/// The plot scripts of `bcftools` want the Python of the person, and another tool brings its own one.
#[cfg(target_os = "linux")]
#[test]
fn scenario_a_script_keeps_an_interpreter_that_its_package_does_not_name() {
    let mut packages = base();
    packages.push(pkg("py", "1.0").program(STARTS));
    let world = World::new(&packages, &[]);
    // The check starts this interpreter too, with `--help` and no script.
    let other = NO_MODULE.replacen('\n', "\n[ \"$1\" != --help ] || exit 0\n", 1);
    world.publish("tools", &pkg("py", "1.0").program(&other));
    world.publish("tools", &pkg("other", "1.0").depends(&["py"]));
    world.publish("tools", &script_for("plots", "py"));
    passed(check_of(
        &world,
        "one",
        &["--tool", "other", "--tool", "plots"],
    ));
}

/// A session sets no `CONDA_PREFIX`, and the helpers of `orthofinder` use it and the Python of the tool.
#[cfg(target_os = "linux")]
#[test]
fn scenario_a_shell_script_names_the_folder_of_its_tool() {
    let mut packages = base();
    packages.push(pkg("py", "1.0").program(NO_MODULE));
    let world = World::new(&packages, &[]);
    world.publish("tools", &pkg("py", "1.0").program(STARTS));
    let helper = "#!/bin/sh\n[ -f \"$CONDA_PREFIX/share/helper/version\" ] || exit 127\nexec py\n";
    let helper = pkg("helper", "1.0").depends(&["py"]).program(helper);
    world.publish("tools", &helper);
    passed(check_of(&world, "one", &["--tool", "helper"]));
}

/// `krona` has links whose target a script of the person makes.
#[test]
fn scenario_the_system_cannot_start_a_program_of_a_tool() {
    let world = World::new(&base(), &[]);
    let kit = |version: &str, first: &str| {
        let mut tool = pkg("kit", version);
        let files = [
            ("bin/one", first),
            ("bin/two", "#!/absent/perl\n"),
            ("bin/up", "link to ../share/absent"),
        ];
        let files = files.map(|(path, text)| (path.to_string(), text.to_string()));
        tool.files.extend(files);
        tool
    };
    world.publish("tools", &kit("1.0", STARTS));
    let run = passed(check_of(&world, "one", &["--tool", "kit"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    let targets: Vec<_> = warnings.iter().map(|of| &of["target"]).collect();
    let [two, up] = ["bin/two (package `kit`)", "bin/up (package `kit`)"];
    assert_eq!(targets, [two, up]);

    world.publish("tools", &kit("2.0", "#!/absent/python\n"));
    let run = check_of(&world, "two", &["--tool", "kit ==2.0"]);
    assert_eq!(failed_targets(&run), ["bin/one (package `kit`)", two, up]);
}

/// The check has `default` of the new generation, also when an earlier install changed it.
#[cfg(target_os = "linux")]
#[test]
fn scenario_a_tool_uses_an_interpreter_of_default() {
    let world = World::new(&base(), &[pkg("rs", "1.0").program(STARTS)]);
    world.publish("tools", &script_for("finder", "rs"));
    let run = check_of(&world, "one", &["--tool", "finder"]);
    assert_eq!(failed_targets(&run), ["bin/finder (package `finder`)"]);
    for (id, requests) in [
        ("two", &["--conda", "rs", "--tool", "finder"][..]),
        ("three", &["--conda", "rs"]),
        ("four", &["--tool", "finder"]),
    ] {
        passed(check_of(&world, id, requests));
        if id != "two" {
            passed(world.activate(id));
        }
    }
}

/// A program of the check has another working directory than the check.
#[test]
fn a_tool_finds_a_default_with_a_relative_path() {
    let mut packages = base();
    packages.push(pkg("of-default", "1.0").program(STARTS));
    let world = World::new(&packages, &[]);
    world.publish(
        "tools",
        &pkg("finder", "1.0").program("#!/bin/sh\nexec of-default\n"),
    );
    passed(check_of(&world, "one", &["--tool", "finder"]));
    let mut args = world.dir_args("one");
    for (flag, path) in [
        ("--base-lock", world.path("base/base.lock")),
        ("--pkg-cache", world.path("base/pkg-cache")),
        ("--exceptions", world.path("rows.toml")),
        ("--env-prefix", "env".into()),
        ("--tools-prefix", world.path("env-tools")),
    ] {
        args.extend([flag.into(), path.into()]);
    }
    passed(run_json_in("install check", args, |command| {
        world.set_up(command);
        command.current_dir(world.path(""));
    }));
}

#[test]
fn scenario_only_the_main_program_of_a_tool_must_start() {
    let mut tool = pkg("finder", "1.0").program(STARTS);
    let broken = ("bin/finder-utils".to_string(), NO_MODULE.to_string());
    tool.files.push(broken.clone());
    let world = World::new(&base(), &[pkg("library", "1.0").program(NO_MODULE)]);
    world.publish("tools", &tool);
    let run = passed(check_of(&world, "one", &["--tool", "finder"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["target"], "bin/finder-utils (package `finder`)");
    assert_eq!(
        warnings[0]["cause"],
        "ModuleNotFoundError: No module named 'rich'"
    );
    // A program of `default` can need a part that is a choice of the person.
    passed(check_of(&world, "two", &["--conda", "library"]));
}

/// `entrez-direct` has no program with its name, and one of its scripts needs a program that no package
/// has.
#[test]
fn scenario_one_program_of_a_tool_without_its_name_does_not_start() {
    let world = World::new(&base(), &[]);
    let kit = |version: &str, scripts: [&str; 2]| {
        let mut tool = pkg("kit", version);
        for (name, script) in ["bin/one", "bin/two"].into_iter().zip(scripts) {
            tool.files.push((name.to_string(), script.to_string()));
        }
        tool
    };
    world.publish("tools", &kit("1.0", [STARTS, NO_MODULE]));
    let run = passed(check_of(&world, "one", &["--tool", "kit"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["target"], "bin/two (package `kit`)");
    assert_eq!(warnings[0]["side_part"], true);

    for (version, scripts, failed) in [
        ("2.0", [NO_MODULE; 2], &["bin/one", "bin/two"][..]),
        // A crash stays a failure.
        ("3.0", [STARTS, CRASHES], &["bin/two"]),
    ] {
        world.publish("tools", &kit(version, scripts));
        let request = format!("kit =={version}");
        let run = check_of(&world, &version.replace('.', "-"), &["--tool", &request]);
        let wanted: Vec<_> = failed
            .iter()
            .map(|of| format!("{of} (package `kit`)"))
            .collect();
        assert_eq!(failed_targets(&run), wanted, "{version}");
        let detail = run.doc["failures"][0]["detail"].as_str().expect("detail");
        let has_next_step = detail.contains("one more `--tool <package>`");
        assert_eq!(has_next_step, scripts[0] == NO_MODULE, "{detail}");
    }
}

/// Each case changes the prefix of a correct mount.
#[test]
fn scenario_the_prefix_has_not_the_packages_of_the_lockfile() {
    const SITE: &str = "env/lib/python3.12/site-packages";
    let record = |world: &World, from: &str, to: &str, change: &dyn Fn(&mut Value)| {
        let text = world.text(&format!("env/conda-meta/{from}-1.0-0.json"));
        let mut record: Value = serde_json::from_str(&text).expect("parse the record");
        change(&mut record);
        let to = world.path(&format!("env/conda-meta/{to}.json"));
        write_file(&to, record.to_string());
    };
    type Change<'a> = &'a dyn Fn(&World);
    let cases: [(&str, Change<'_>); 6] = [
        ("`extra` has two records", &|world| {
            record(world, "extra", "extra-copy", &|_| {});
        }),
        ("`stranger` is no package of the lockfile", &|world| {
            record(world, "extra", "stranger-1.0-0", &|record| {
                record["name"] = "stranger".into();
                record["sha256"] = "0".repeat(64).into();
            });
        }),
        ("the archive of `extra` is not there", &|world| {
            record(world, "extra", "extra-1.0-0", &|record| {
                record["sha256"] = "0".repeat(64).into();
            });
        }),
        ("`stranger` is no package of the lockfile", &|world| {
            let folder = world.path(SITE).join("stranger-1.0.dist-info");
            fs::create_dir_all(folder).expect("a wheel more");
        }),
        ("the wheel `demo 1.0` is not there", &|world| {
            let site = world.path(SITE);
            fs::rename(
                site.join("demo-1.0.dist-info"),
                site.join("demo-1.1.dist-info"),
            )
            .expect("another version");
        }),
        ("the wheel `demo 1.0` is not there", &|world| {
            fs::remove_dir_all(world.path(SITE).join("demo-1.0.dist-info")).expect("delete");
        }),
    ];
    let mut packages = base();
    packages.push(python());
    let world = World::new(&packages, &[pkg("extra", "1.0").program(STARTS)]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    let complete = check_of(&world, "one", &["--conda", "extra", "--pypi", "demo"]);
    passed(complete);
    for (reason, change) in cases {
        passed(world.layer("one"));
        world.merge(&["default".to_string()]);
        change(&world);
        let run = world.check_with("one", &["default"]);
        let message = refused(&run, 2);
        assert!(message.contains(reason), "{reason}: {message}");
        fs::remove_dir_all(world.path("env")).expect("delete the prefix");
    }
}

#[test]
fn scenario_a_record_that_the_check_cannot_read_gives_the_reason() {
    let forge = [pkg("extra", "1.0").program(STARTS)];
    let world = locked_on_ready(&base(), &forge, &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let record = world.path("env/conda-meta/extra-1.0-0.json");
    let name = "`conda-meta/extra-1.0-0.json` in the environment `default`";
    let refuses = |reason: &str| {
        let run = world.check_with("one", &["default"]);
        let message = refused(&run, 1);
        let reason = format!("the check cannot read {name}: {reason}");
        assert!(message.contains(&reason), "{message}");
        assert!(message.len() < 1000, "{} bytes", message.len());
    };
    write_file(&record, "{");
    refuses("parse conda PrefixRecord: ");
    // The error of the parser has the complete text.
    write_file(&record, format!("\"{}\"", "x".repeat(10_000)));
    refuses("parse conda PrefixRecord: ");
    fs::remove_file(&record).expect("delete the record");
    fs::create_dir(&record).expect("make a folder");
    refuses("read file: not a file");
}

/// `check` without `--ready` permits the links of `materialize` into `pkg-cache/`.
#[test]
fn a_link_out_of_a_ready_prefix_is_a_failure() {
    let forge = [pkg("extra", "1.0").program(STARTS)];
    let world = locked_on_ready(&base(), &forge, &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let program = world.path("env/bin/extra");
    let outside = world.path("base/pkg-cache/extra");
    fs::rename(&program, &outside).expect("move the program");
    symlink(&outside, &program).expect("link");
    let run = world.check_with("one", &["default"]);
    assert_eq!(failed_targets(&run), ["bin/extra (package `extra`)"]);
}

/// A file that nothing starts is no part, and it is no side part.
#[test]
fn a_link_out_of_a_ready_prefix_to_a_file_that_nothing_starts_is_a_failure() {
    let extra = with_files(
        pkg("extra", "1.0").program(STARTS),
        &[("bin/more", "only data\n")],
    );
    let world = locked_on_ready(&base(), &[extra], &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let more = world.path("env/bin/more");
    let outside = world.path("base/pkg-cache/more");
    fs::rename(&more, &outside).expect("move the file");
    symlink(&outside, &more).expect("link");
    let run = world.check_with("one", &["default"]);
    assert_eq!(failed_targets(&run), ["bin/more (package `extra`)"]);
}

#[test]
fn a_side_part_that_is_a_link_with_no_target_is_a_warning() {
    let extra = with_files(pkg("extra", "1.0").program(STARTS), &[("bin/more", STARTS)]);
    let world = locked_on_ready(&base(), &[extra], &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let more = world.path("env/bin/more");
    fs::remove_file(&more).expect("delete the program");
    symlink("absent", &more).expect("link");
    let run = passed(world.check_with("one", &["default"]));
    let warning = &run.doc["warnings"][0];
    assert_eq!(warning["target"], "bin/more (package `extra`)");
    assert_eq!(warning["side_part"], true);
    let line = "these side parts of `extra` do not load, and they do not stop the install: `bin/more`. The first cause: read metadata: dangling symlink on the path";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

/// The program would stop the install, thus a pass shows that nothing was loaded.
#[test]
fn scenario_a_ready_prefix_is_a_link() {
    let forge = [pkg("extra", "1.0").program(CRASHES)];
    let world = locked_on_ready(&base(), &forge, &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let run = world.check_with("one", &["default"]);
    assert_eq!(failed_targets(&run), ["bin/extra (package `extra`)"]);
    fs::rename(world.path("env"), world.path("real")).expect("move the prefix");
    symlink(world.path("real"), world.path("env")).expect("link");
    let run = world.check_with("one", &["default"]);
    assert!(refused(&run, 2).contains("is not a folder"), "{}", run.doc);
}

#[test]
fn the_code_of_a_package_replaces_a_ready_prefix() {
    let replaces = "#!/bin/sh\nprefix=$(cd \"$(dirname \"$0\")/..\" && pwd)\nmv \"$prefix\" \"$prefix.old\"; ln -s \"$prefix.old\" \"$prefix\"\n";
    let forge = [
        pkg("flow", "1.0").depends(&["helper"]).program(replaces),
        pkg("helper", "1.0").program(CRASHES),
    ];
    let world = locked_on_ready(&base(), &forge, &["--conda", "flow"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    let run = world.check_with("one", &["default"]);
    let message = refused(&run, 1);
    assert!(message.contains("is not a folder any more"), "{message}");
}

#[test]
fn scenario_a_ready_environment_has_nothing_to_check() {
    let world = locked_on_ready(&base(), &[pkg("extra", "1.0")], &["--conda", "extra"]);
    passed(world.layer("one"));
    world.merge(&["default".to_string()]);
    write_file(&world.path("env-tools").join("file"), "");
    let run = world.check_with("one", &["default", "tools"]);
    let message = refused(&run, 2);
    assert!(message.contains("has nothing to check"), "{message}");
}

#[test]
fn a_layer_needs_two_empty_prefixes() {
    let world = locked_on_ready(&base(), &[pkg("extra", "1.0")], &["--conda", "extra"]);
    for prefix in ["env", "env-tools"] {
        let file = world.path(prefix).join("file");
        write_file(&file, "");
        let run = world.layer("one");
        assert!(refused(&run, 2).contains(prefix), "{}", run.doc);
        assert_eq!(names(&world.path(prefix)), ["file"]);
        fs::remove_dir_all(world.path(prefix)).expect("delete the prefix");
    }
}

#[test]
fn scenario_the_mount_shows_only_one_layer() {
    let ran = "#!/bin/sh\ntouch \"$(dirname \"$0\")/../../ran\"\n";
    let forge = [pkg("extra", "1.0").program(ran)];
    let world = locked_on_ready(&base(), &forge, &["--conda", "extra"]);
    passed(world.layer("one"));
    let run = world.check_with("one", &["default"]);
    let message = refused(&run, 2);
    assert!(message.contains("the archive of `"), "{message}");

    fs::remove_dir_all(world.path("env")).expect("delete the layer");
    copy_into(&world.path("base/base-env"), &world.path("env"));
    let run = world.check_with("one", &["default"]);
    let message = refused(&run, 2);
    assert!(
        message.contains("the archive of `extra` is not there"),
        "{message}"
    );
    assert!(!world.path("ran").exists(), "the check ran the program");
}

/// The check of only `tools` starts its programs with the `default` at `--env-prefix`.
#[test]
fn scenario_the_ready_default_of_a_tool_is_another_environment() {
    let ran = "#!/bin/sh\ntouch \"$(dirname \"$0\")/../../ran\"\n";
    let world = World::new(&base(), &[]);
    world.publish("tools", &pkg("tool", "1.0").program(ran));
    world.make_ready();
    passed(world.plan("one", &["--tool", "tool"]));
    passed(world.build("one"));
    passed(world.lock("one"));
    passed(world.layer("one"));
    world.merge(&["tools".to_string()]);
    let run = world.check_with("one", &["default", "tools"]);
    let message = refused(&run, 2);
    assert!(
        message.contains("is not the ready environment `default`"),
        "{message}"
    );
    assert!(!world.path("ran").exists(), "the check ran the program");

    fs::remove_dir_all(world.path("env")).expect("delete the layer");
    passed(world.check_with("one", &["tools"]));
    assert!(world.path("ran").exists());
    assert_eq!(names(&world.path("env")), Vec::<String>::new());
}

#[test]
fn the_program_of_a_tool_replaces_the_ready_default() {
    let moves = "#!/bin/sh\ncd \"$(dirname \"$0\")/../..\"\nmv env gone\nln -s gone env\n";
    let world = World::new(&base(), &[]);
    world.publish("tools", &pkg("tool", "1.0").program(moves));
    world.make_ready();
    passed(world.plan("one", &["--tool", "tool"]));
    passed(world.build("one"));
    passed(world.lock("one"));
    passed(world.layer("one"));
    world.merge(&["default".to_string(), "tools".to_string()]);
    let run = world.check_with("one", &["default", "tools"]);
    let message = refused(&run, 1);
    assert!(message.contains("is not a folder any more"), "{message}");
}

#[test]
fn a_row_accepts_no_failure_of_another_package() {
    let module = "lib/python3.12/site-packages/demo.py";
    let mut broken = pkg("broken", "1.0");
    broken.files.push((module.to_string(), String::new()));
    let world = World::new(&[python_without("demo")], &[broken, pkg("fixed", "1.0")]);
    write_file(
        &world.path("rows.toml"),
        format!(
            "[[exception]]\ncheck = \"load-check\"\nplatform = \"{PLATFORM}\"\nprefix = \"/opt/env\"\npackage = \"fixed\"\nfile = \"{module}\"\nfailure = \"a text\"\nreason = \"a test\"\n"
        ),
    );
    let run = check_of(&world, "one", &["--conda", "broken", "--conda", "fixed"]);
    assert_eq!(failed_targets(&run), ["demo"]);
}

#[test]
fn a_package_that_an_earlier_install_built_must_still_load() {
    let needs_low = "#!/bin/sh\nread -r version < \"$(dirname \"$0\")/../share/low/version\" || :\n[ \"$version\" = 1.0 ] || kill -9 $$\n";
    let world = World::new(&base(), &[pkg("low", "1.0")]);
    world.builds(
        &[
            ("r-dep", "0.1", "noarch", json!(null)),
            ("r-demo", "0.1", "noarch", json!("cran")),
        ],
        &[
            pkg("r-dep", "0.1").depends(&["low"]).program(needs_low),
            pkg("r-demo", "0.1").depends(&["r-dep"]).program(STARTS),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    world.install("two", &["--env", "x", "--conda", "r-demo"]);
    world.publish("forge", &pkg("low", "2.0"));
    for (id, request) in [
        ("three", &["--conda", "low >=2"] as &[&str]),
        ("four", &["--env", "x", "--conda", "low >=2"]),
    ] {
        let run = match id {
            "three" => check_of(&world, id, request),
            _ => check_without_layer(&world, id, request),
        };
        assert_eq!(failed_targets(&run), ["bin/r-dep (package `r-dep`)"]);
    }
}

#[test]
fn a_package_of_the_base_that_the_project_built_must_load_in_a_named_environment() {
    let mut packages = base();
    packages.push(pkg("r-dep", "0.1"));
    let world = World::new(&packages, &[]);
    let dep = pkg("r-dep", "0.2").depends(&["lib"]).program(NEEDS_LIB_1);
    let demo = pkg("r-demo", "0.1").depends(&["r-dep >=0.2"]);
    world.builds(
        &[
            ("r-dep", "0.2", "noarch", json!(null)),
            ("r-demo", "0.1", "noarch", json!("cran")),
        ],
        &[dep, demo.program(STARTS)],
    );
    world.install("one", &["--cran", "demo"]);
    world.publish("forge", &pkg("lib", "2.0"));
    let requests = ["--env", "x", "--conda", "r-demo", "--conda", "lib >=2"];
    let run = check_with_complete(&world, "two", &requests);
    assert_eq!(failed_targets(&run), ["bin/r-dep (package `r-dep`)"]);
}

#[test]
fn a_package_with_the_pypi_name_of_a_package_of_the_base_must_load() {
    let mut lib = pkg("py-lib", "2.0").pypi_name("lib-on-pypi");
    lib.files
        .push(("bin/other".to_string(), CRASHES.to_string()));
    let world = World::new(
        &[python(), pkg("lib", "1.0").pypi_name("lib-on-pypi")],
        &[pkg("flow", "1.0").depends(&["py-lib"]).program(STARTS), lib],
    );
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/other (package `py-lib`)"]);
}

#[test]
fn a_dependency_that_the_project_built_must_load() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[
            ("r-low", "0.1", "noarch", json!(null)),
            ("r-demo", "0.1", "noarch", json!("cran")),
        ],
        &[
            pkg("r-low", "0.1").program(CRASHES),
            pkg("r-demo", "0.1").depends(&["r-low"]),
        ],
    );
    let run = check_of(&world, "one", &["--cran", "demo"]);
    assert_eq!(failed_targets(&run), ["bin/r-low (package `r-low`)"]);
}

#[test]
fn a_moved_package_of_the_base_must_load() {
    let world = World::new(
        &[pkg("lib", "1.0")],
        &[
            pkg("lib", "2.0").program(CRASHES),
            pkg("new", "1.0").depends(&["lib >=2"]),
        ],
    );
    let run = check_of_move(&world, "one", &["--conda", "new"]);
    assert_eq!(failed_targets(&run), ["bin/lib (package `lib`)"]);
}

#[test]
fn scenario_a_failure_that_belongs_to_no_package() {
    let mut r = pkg("r-base", "4.6.2");
    let script = "#!/bin/sh\nn=0\nwhile read -r _; do n=1; done\n[ $n = 0 ] || printf '\\nLOAD_CHECK_R_FAIL\\tghost\\tno symbol\\n' >&2\nprintf '\\nLOAD_CHECK_R_DONE\\t%s\\n' $n >&2\nexit $n\n";
    r.files
        .push(("bin/Rscript".to_string(), script.to_string()));
    let flow = pkg("flow", "1.0").depends(&["r-good"]).program(STARTS);
    let world = World::new(&[r], &[flow, r_package("good")]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["ghost"]);
}

/// The base has no R, thus R is a dependency too. Nothing shows then that `r-good` loads.
#[test]
fn an_interpreter_that_is_a_dependency_must_start() {
    let mut r = pkg("r-base", "4.6.2");
    r.files
        .push(("bin/Rscript".to_string(), CRASHES.to_string()));
    let flow = pkg("flow", "1.0")
        .depends(&["r-good", "r-base"])
        .program(STARTS);
    let world = World::new(&base(), &[r, flow, r_package("good")]);
    let run = check_of(&world, "one", &["--conda", "flow"]);
    assert_eq!(failed_targets(&run), ["bin/Rscript"]);
}

/// A package of R with a namespace, and an `r-base` whose `Rscript` crashes for `dies` and does not
/// load `bad`.
fn r_package(name: &str) -> Pkg {
    let mut package = pkg(&format!("r-{name}"), "1.0");
    for file in ["DESCRIPTION", "NAMESPACE"] {
        let path = format!("lib/R/library/{name}/{file}");
        package.files.push((path, format!("Package: {name}\n")));
    }
    package
}

fn rscript() -> Pkg {
    let mut r = pkg("r-base", "4.6.2");
    let script = r#"#!/bin/sh
count=0
while read -r name; do
  [ "$name" != dies ] || kill -9 $$
  [ "$name" != bad ] || { printf '\nLOAD_CHECK_R_FAIL\tbad\tno symbol\n' >&2; failed=1; }
  count=$((count + 1))
done
printf '\nLOAD_CHECK_R_DONE\t%s\n' "$count" >&2
exit "${failed:-0}"
"#;
    r.files
        .push(("bin/Rscript".to_string(), script.to_string()));
    r
}

#[test]
fn scenario_a_dependency_stops_r() {
    let mut packages = base();
    packages.push(rscript());
    // A module of the base with the name of the R package has nothing to do with it.
    let mut module = pkg("py-bad", "1.0");
    module.files.push((
        "lib/python3.12/site-packages/bad.py".to_string(),
        String::new(),
    ));
    packages.push(module);
    let forge = [
        r_package("dies"),
        r_package("good").depends(&["r-dies"]),
        r_package("bad").depends(&["r-dies"]),
    ];
    let world = World::new(&packages, &forge);
    let run = check_of(&world, "bad", &["--conda", "r-bad"]);
    assert_eq!(failed_targets(&run), ["bad"]);
    // The check of the dependencies did not start.
    assert_eq!(run.doc["prefixes"][0]["r_namespaces_checked"], 1);
    assert!(!run.stderr.contains("warning: "), "{}", run.stderr);

    let run = passed(check_of(&world, "good", &["--conda", "r-good"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{}", run.doc);
    assert_eq!(warnings[0]["packages"], json!(["r-dies"]));

    world.publish("forge", &r_package("other").depends(&["r-bad"]));
    let run = passed(check_of(&world, "other", &["--conda", "r-other"]));
    let warnings = run.doc["warnings"].as_array().expect("warnings");
    let packages: Vec<&Value> = warnings.iter().map(|of| &of["packages"]).collect();
    assert_eq!(packages, [&json!(["r-bad"]), &json!(["r-bad", "r-dies"])]);
}

#[test]
fn a_warning_has_the_last_error_of_a_traceback_in_one_line() {
    let mut python = pkg("python", "3.12.16").arch();
    let script = r#"#!/bin/sh
for module; do :; done
[ "$module" != git ] || { cat "$(dirname "$0")/../share/python/traceback" >&2; exit 1; }
"#;
    for file in ["bin/python3.12", "bin/python"] {
        python.files.push((file.to_string(), script.to_string()));
    }
    // The text of GitPython without the program `git`, with a shorter middle.
    python.files.push((
        "share/python/traceback".to_string(),
        r#"Traceback (most recent call last):
  File "/opt/tools/lib/python3.12/site-packages/git/cmd.py", line 926, in refresh
    raise ImportError(err)
ImportError: Bad git executable.
The git executable must be specified in one of the following ways:
    - be included in your $PATH

The above exception was the direct cause of the following exception:

Traceback (most recent call last):
  File "<string>", line 4, in <module>
  File "/opt/tools/lib/python3.12/site-packages/git/__init__.py", line 298, in <module>
    raise ImportError(f"Failed to initialize: {_exc}") from _exc
ImportError: Failed to initialize: Bad git executable.
The git executable must be specified in one of the following ways:
    - be included in your $PATH

Example:
    export GIT_PYTHON_REFRESH=quiet
"#
        .to_string(),
    ));
    let mut gitpython = pkg("gitpython", "3.1");
    gitpython.files.push((
        "lib/python3.12/site-packages/git/__init__.py".to_string(),
        String::new(),
    ));
    let mut packages = base();
    packages.push(python);
    let flow = pkg("flow", "1.0").depends(&["gitpython"]).program(STARTS);
    let world = World::new(&packages, &[flow, gitpython]);
    let run = passed(check_of(&world, "one", &["--conda", "flow"]));
    assert_eq!(
        run.doc["warnings"],
        json!([{
            "environment": "default",
            "packages": ["gitpython"],
            "target": "git",
            "cause": "ImportError: Failed to initialize: Bad git executable.",
            "side_part": false,
        }])
    );
    assert!(!run.stderr.contains("Traceback"), "{}", run.stderr);
    assert_eq!(run.stderr.lines().count(), 2, "{}", run.stderr);
}

#[test]
fn only_an_environment_with_a_new_lock_is_checked() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("other", "1.0")]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    world.install("one", &["--conda", "extra", "--cran", "demo"]);
    let check = world.install("two", &["--env", "legacy", "--conda", "other"]);
    let environments = check.doc["environments"].as_array().expect("environments");
    assert_eq!(environments.len(), 1, "{}", check.doc);
    assert_eq!(environments[0]["environment"], "legacy");
    assert_eq!(environments[0]["packages"], json!(["other"]));
}

#[test]
fn a_named_environment_can_have_a_package_that_an_earlier_install_built() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    world.install("one", &["--cran", "demo"]);
    world.install("two", &["--env", "legacy", "--conda", "r-demo"]);
    for environment in ["default", "legacy"] {
        assert_eq!(
            names(&world.path("project/gen-2/custom-pkgs").join(environment)),
            ["r-demo-0.1-0.conda"]
        );
    }
}

/// The sha256 of an archive below the project.
fn archive_digest(world: &World, path: &str) -> String {
    hex_of_file(&world.path("project").join(path))
}

#[test]
fn a_dependency_does_not_replace_the_commit_of_an_earlier_install() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("github"))],
        &[pkg("r-demo", "0.1").origin("the fork of the user")],
    );
    world.install("one", &["--github", "me/demo@c1"]);
    // The closure of `more` has the release of CRAN, with the same version and file name.
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[
            pkg("r-demo", "0.1").origin("the release of CRAN"),
            pkg("r-more", "1.0").depends(&["r-demo"]),
        ],
    );
    let plan = passed(world.plan("two", &["--cran", "more"]));
    assert_eq!(
        plan.doc["builds"],
        json!([{ "name": "r-more", "version": "1.0", "noarch": true, "source": SOURCE }])
    );
    let recipes = world.install_dir("two").join("build/in/recipes");
    assert_eq!(names(&recipes), ["r-more"]);
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    passed(world.activate("two"));
    let archive = "custom-pkgs/default/r-demo-0.1-0.conda";
    assert_eq!(
        archive_digest(&world, &format!("gen-2/{archive}")),
        archive_digest(&world, &format!("gen-1/{archive}"))
    );
}

#[test]
fn a_new_commit_of_the_same_version_replaces_the_old_one() {
    for build in ["0", "h1_0"] {
        let world = World::new(&base(), &[pkg("dep", "1.0"), pkg("dep", "2.0")]);
        world.builds(
            &[("r-demo", "0.1", "noarch", json!("github"))],
            &[pkg("r-demo", "0.1").depends(&["dep <2"])],
        );
        world.install("one", &["--github", "me/demo@c1"]);
        let second = pkg("r-demo", "0.1").build(build).depends(&["dep >=2"]);
        world.builds(
            &[("r-demo", "0.1", "noarch", json!("github"))],
            std::slice::from_ref(&second),
        );
        // The first commit does not permit this request, and the second one does.
        world.install("two", &["--github", "me/demo@c2", "--conda", "dep >=2"]);
        assert_eq!(
            names(&world.path("project/gen-2/custom-pkgs/default")),
            ["dep-2.0-0.conda".to_string(), second.file_name()]
        );
        assert_eq!(
            archive_digest(
                &world,
                &format!("gen-2/custom-pkgs/default/{}", second.file_name())
            ),
            hex_of_file(&world.path("built/noarch").join(second.file_name()))
        );
    }
}

#[test]
fn a_fork_in_the_version_of_the_base_replaces_the_package_of_the_base() {
    let mut packages = base();
    packages.push(pkg("r-demo", "1.0"));
    let world = World::new(&packages, &[]);
    world.builds(
        &[("r-demo", "1.0", "noarch", json!("github"))],
        &[pkg("r-demo", "1.0").origin("the fork")],
    );
    let check = world.install("one", &["--github", "me/demo@c1"]);
    assert_eq!(
        archive_digest(&world, "gen-1/custom-pkgs/default/r-demo-1.0-0.conda"),
        hex_of_file(&world.path("built/noarch/r-demo-1.0-0.conda"))
    );
    assert_eq!(check.doc["environments"][0]["packages"], json!(["r-demo"]));
}

#[test]
fn a_request_takes_its_source_also_when_the_project_has_a_higher_version_of_a_fork() {
    for (request, kind) in [
        (&["--build", "--cran", "demo"][..], Some("noarch")),
        (&["--cran", "demo"], Some("noarch channel")),
        (&["--cran", "demo"], Some("locked")),
        (&["--conda", "r-demo"], None),
    ] {
        let world = World::new(&r_base(), &[demo(OUR_R, &[])]);
        world.builds(
            &[("r-demo", "2.0", "noarch", json!("github"))],
            &[pkg("r-demo", "2.0").origin("the fork")],
        );
        world.install("one", &["--github", "me/demo@c1"]);
        let release = pkg("r-demo", "1.0").origin("the release");
        let is_built = kind == Some("noarch");
        world.builds(
            &[(
                "r-demo",
                "1.0",
                kind.and_then(|kind| kind.split(' ').next())
                    .unwrap_or("noarch"),
                json!("cran"),
            )],
            if is_built {
                std::slice::from_ref(&release)
            } else {
                &[]
            },
        );
        world.install("two", request);
        let source = if is_built { "built" } else { "forge" };
        assert_eq!(
            archive_digest(&world, "gen-2/custom-pkgs/default/r-demo-1.0-0.conda"),
            hex_of_file(&world.path(&format!("{source}/noarch/r-demo-1.0-0.conda"))),
            "{request:?} {kind:?}"
        );
        assert_eq!(
            names(&world.path("project/gen-2/custom-pkgs/default")),
            ["r-demo-1.0-0.conda"]
        );
    }
}

#[test]
fn a_dependency_that_this_run_builds_is_the_one_of_the_new_generation() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    world.install("one", &["--cran", "demo"]);
    // The builder takes a package of its own output first, thus `more` saw version 0.2.
    world.builds(
        &[
            ("r-demo", "0.2", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[
            pkg("r-demo", "0.2"),
            pkg("r-more", "1.0").depends(&["r-demo >=0.2"]),
        ],
    );
    world.install("two", &["--cran", "more"]);
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        ["r-demo-0.2-0.conda", "r-more-1.0-0.conda"]
    );
}

#[test]
fn a_conda_request_wins_over_the_recipe_of_a_dependency() {
    for (request, channel) in [
        ("r-demo", "1.0"),
        ("r-demo ==0.9", "0.9"),
        ("r-demo >=2.0", "2.0"),
    ] {
        let world = World::new(&base(), &[pkg("r-demo", channel).origin("the channel")]);
        world.builds(
            &[
                ("r-demo", "1.0", "noarch", json!(null)),
                ("r-more", "1.0", "noarch", json!("cran")),
            ],
            &[pkg("r-more", "1.0").depends(&["r-demo"])],
        );
        let plan = passed(world.plan("look", &["--conda", request, "--cran", "more"]));
        assert_eq!(
            plan.doc["builds"].as_array().map(Vec::len),
            Some(1),
            "{request}: {}",
            plan.doc
        );
        world.install("one", &["--conda", request, "--cran", "more"]);
        assert_eq!(
            archive_digest(
                &world,
                &format!("gen-1/custom-pkgs/default/r-demo-{channel}-0.conda")
            ),
            hex_of_file(&world.path(&format!("forge/noarch/r-demo-{channel}-0.conda"))),
            "{request}"
        );
    }
}

#[test]
fn a_dependency_of_a_channel_that_the_project_has_is_not_built() {
    let world = World::new(&base(), &[pkg("r-demo", "1.0").origin("the channel")]);
    world.install("one", &["--conda", "r-demo"]);
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-more", "1.0").depends(&["r-demo"])],
    );
    let plan = passed(world.plan("two", &["--cran", "more"]));
    assert_eq!(
        plan.doc["builds"].as_array().map(Vec::len),
        Some(1),
        "{}",
        plan.doc
    );
}

#[test]
fn a_dependency_without_a_recipe_keeps_its_version_in_the_build() {
    for old in [None, Some("1.0")] {
        let mut packages = base();
        packages.extend(old.map(|version| pkg("r-dep", version)));
        let more = pkg("r-more", "1.0").depends(&["r-dep >=1.1"]);
        let world = World::new(&packages, &[pkg("r-dep", "1.1"), more.clone()]);
        world.install("one", &["--conda", "r-more"]);
        world.publish("forge", &pkg("r-dep", "2.0"));
        world.builds(
            &[
                ("r-dep", "1.1", "noarch", json!(null)),
                ("r-more", "1.0", "noarch", json!("cran")),
            ],
            &[more],
        );
        passed(world.plan("two", &["--build", "--cran", "more"]));
        let versions = world.given("two", "r-more", "r-dep");
        assert_eq!(versions, ["r-dep-1.1-0.conda"], "base: {old:?}");
    }
}

#[test]
fn a_dependency_without_a_recipe_moves_when_a_request_needs_another_version() {
    let more = pkg("r-more", "1.0").depends(&["r-dep", "r-other >=1.1"]);
    let mut packages = base();
    packages.push(pkg("r-other", "1.0"));
    let world = World::new(
        &packages,
        &[
            pkg("libfoo", "1.0"),
            pkg("libfoo", "2.0"),
            pkg("r-dep", "1.0").depends(&["libfoo ==1.0"]),
            pkg("r-dep", "1.1").depends(&["libfoo ==2.0"]),
            pkg("r-other", "1.1"),
            more.clone(),
            pkg("tool", "1.0").depends(&["libfoo ==1.0"]),
        ],
    );
    world.install("one", &["--conda", "r-more"]);
    world.builds(
        &[
            ("r-dep", "1.1", "noarch", json!(null)),
            ("r-other", "1.1", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[more],
    );
    let requests = ["--cran", "more", "--conda", "tool"];
    passed(world.plan("two", &requests));
    // Only the package of the conflict gives way.
    let planned = world.locked(&world.planned("two"), "default");
    let has = |package: &str| planned.iter().any(|of| of == package);
    assert!(has("r-other 1.1") && !has("r-dep 1.1"), "{planned:?}");
    world.install("three", &requests);
    let locked = world.locked("gen-2/project.lock", "default");
    assert!(locked.iter().any(|of| of == "r-dep 1.0"), "{locked:?}");
}

#[test]
fn a_conflict_names_only_requests_of_the_user() {
    let world = World::new(
        &base(),
        &[
            pkg("r-dep", "1.1"),
            pkg("r-dep", "2.0"),
            pkg("r-new", "1.0").depends(&["r-dep >=2.0"]),
        ],
    );
    world.install("one", &["--conda", "r-dep ==1.1"]);
    world.builds(
        &[
            ("r-dep", "1.1", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-more", "1.0").depends(&["r-dep"])],
    );
    let plan = world.plan("two", &["--cran", "more", "--conda", "r-new"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let chain = plan.doc["conflict"]["chain"].as_array().expect("chain");
    let links: Vec<(&str, &str)> = chain
        .iter()
        .filter(|link| link["source"] == "project")
        .map(|link| {
            let text = |field: &str| link[field].as_str().expect("text");
            (text("name"), text("specifier"))
        })
        .collect();
    assert_eq!(links, [("r-dep", "==1.1"), ("r-new", "*")]);
}

#[test]
fn a_build_comes_after_a_build_that_it_needs_through_a_package_of_a_channel() {
    let through = pkg("r-through", "1.0").depends(&["r-zdep", "r-base >=4.6,<4.7"]);
    let world = World::new(&r_base(), std::slice::from_ref(&through));
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!("cran")),
            ("r-through", "1.0", "noarch", json!(null)),
            ("r-zdep", "1.0", "noarch", json!("cran")),
        ],
        &[
            pkg("r-demo", "1.0").depends(&["r-through"]),
            through,
            pkg("r-zdep", "1.0"),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "zdep"]));
    assert_eq!(built(&plan), ["r-zdep", "r-demo"]);
    let input = world.install_dir("one").join("build/in");
    let files: Vec<PathBuf> = snapshot(&input).into_keys().collect();
    assert!(files.iter().any(|file| file.ends_with("repodata.json")));
    for file in files.iter().filter(|file| file.ends_with("repodata.json")) {
        let text = fs::read_to_string(file).expect("read index");
        // The archive of a planned package does not exist.
        assert!(
            !text.contains("r-zdep-") && !text.contains("planned"),
            "{text}"
        );
    }
    passed(world.build("one"));
    assert_eq!(world.text("build.order"), "r-zdep\nr-demo\n");
    passed(world.lock("one"));
}

#[test]
fn two_packages_that_need_each_other_stop_the_plan() {
    let world = World::new(
        &base(),
        &[pkg("r-old", "1.0").depends(&["r-new"]), pkg("r-new", "1.0")],
    );
    world.install("one", &["--conda", "r-old"]);
    let before = snapshot(&world.path("project"));
    world.builds(
        &[("r-new", "2.0", "noarch", json!("cran"))],
        &[pkg("r-new", "2.0").depends(&["r-old"])],
    );
    let run = world.plan("two", &["--cran", "new"]);
    let message = refused(&run, 1);
    assert!(
        message.contains("cannot build `r-new` 2.0: it needs `r-old`, and `r-old` needs `r-new`"),
        "{message}"
    );
    assert_eq!(snapshot(&world.path("project")), before);
}

#[test]
fn a_recipe_that_the_install_does_not_use_asks_for_no_build() {
    let world = World::new(
        &base(),
        &[pkg("r-dep", "1.0").depends(&["r-low"]), pkg("r-low", "1.0")],
    );
    world.install("one", &["--conda", "r-dep", "--conda", "r-low ==1.0"]);
    // The project has `r-dep`, thus the requirements of the new version of `r-dep` do not count.
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
            ("r-low", "2.0", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "1.0").depends(&["r-dep"]),
            pkg("r-dep", "2.0").depends(&["r-low >=2.0", "r-more"]),
            pkg("r-low", "2.0"),
            pkg("r-more", "1.0"),
        ],
    );
    let plan = passed(world.plan("two", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
}

/// `LinkingTo` is only in `host`.
fn linking(host: &[&str]) -> Value {
    json!({ "host": host, "run": [] })
}

#[test]
fn a_package_of_a_channel_asks_for_no_build() {
    // `r-headers` is `LinkingTo` of `r-demo`, and the channel has `r-dep` in an older version.
    let world = World::new(&r_base(), &[demo(OUR_R, &["r-dep"]), pkg("r-dep", "1.0")]);
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
            ("r-headers", "1.0", "arch", json!(null)),
        ],
        &[],
    );
    let needs = json!({ "host": ["r-dep", "r-headers"], "run": ["r-dep"] });
    world.set_report("r-demo", "requirements", needs);
    world.set_report("r-headers", "unmapped", json!(["rust"]));
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), [] as [&str; 0]);
    passed(world.build("one"));
    passed(world.lock("one"));
    let locked = world.locked(".install-one/gen/project.lock", "default");
    assert!(locked.iter().any(|of| of == "r-dep 1.0"), "{locked:?}");
}

/// `r-demo` comes from the channel, and only its `host` names `r-lib` 2.0, `r-new`, and `r-tool`.
fn a_package_of_a_channel_with_a_host() -> World {
    let of_channel = |package: Pkg| package.depends(&["r-base >=4.6,<4.7"]);
    let world = World::new(
        &r_base(),
        &[
            demo(OUR_R, &[]),
            of_channel(pkg("r-dep", "2.0")),
            of_channel(pkg("r-lib", "2.0")),
        ],
    );
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0")],
    );
    world.install("one", &["--github", "me/dep"]);
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
            ("r-lib", "2.0", "arch", json!(null)),
            ("r-new", "1.0", "arch", json!(null)),
            ("r-tool", "1.0", "noarch", json!("github")),
        ],
        &[pkg("r-tool", "1.0")],
    );
    let host = linking(&["r-lib >=2.0", "r-new", "r-tool"]);
    world.set_report("r-demo", "requirements", host);
    for name in ["r-lib", "r-new"] {
        let needs = json!({ "host": [], "run": ["r-dep >=2.0"] });
        world.set_report(name, "requirements", needs);
    }
    let needs = json!({ "host": ["r-demo", "r-lib"], "run": ["r-demo", "r-lib"] });
    world.set_report("r-tool", "requirements", needs);
    world
}

#[test]
fn host_of_a_package_of_a_channel_does_not_count() {
    let world = a_package_of_a_channel_with_a_host();
    let plan = passed(world.plan("two", &["--cran", "demo", "--github", "me/tool"]));
    // `r-demo` is not built, thus no build must come before it.
    assert_eq!(built(&plan), ["r-tool"]);
    let locked = world.locked(&world.planned("two"), "default");
    for kept in ["r-dep 1.0", "r-lib 1.0"] {
        assert!(locked.iter().any(|of| of == kept), "{kept}: {locked:?}");
    }
    // The build sees the versions of the new generation.
    let input = snapshot(&world.install_dir("two").join("build/in"));
    let index = input.keys().filter(|file| file.ends_with("repodata.json"));
    let index: String = index
        .map(|file| fs::read_to_string(file).expect("read index"))
        .collect();
    for seen in ["r-dep-1.0", "r-lib-1.0"] {
        assert!(index.contains(seen), "{seen}: {index}");
    }
}

#[test]
fn a_package_that_only_host_of_a_package_of_a_channel_needs_has_no_recipe_that_counts() {
    // The channel has `r-headers` also at run time, with a lower limit for `r-lib` than CRAN.
    let world = World::new(
        &r_base(),
        &[
            demo(OUR_R, &["r-headers"]),
            for_our_r(pkg("r-headers", "2.0").depends(&["r-lib"])),
            for_our_r(pkg("r-lib", "2.0")),
        ],
    );
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-headers", "2.0", "arch", json!(null)),
            ("r-lib", "2.0", "noarch", json!(null)),
        ],
        &[],
    );
    world.set_report("r-demo", "requirements", linking(&["r-headers"]));
    let needs = json!({ "host": [], "run": ["r-lib >=2.0"] });
    world.set_report("r-headers", "requirements", needs);
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), [] as [&str; 0]);
    let locked = world.locked(&world.planned("one"), "default");
    for package in ["r-headers 2.0", "r-lib 1.0"] {
        assert!(
            locked.iter().any(|of| of == package),
            "{package}: {locked:?}"
        );
    }
}

#[test]
fn a_commit_that_only_host_does_not_permit_stays() {
    let of_channel = |version| {
        let package = pkg("r-dep", version).depends(&["r-base >=4.6,<4.7"]);
        package.origin("the channel")
    };
    let world = World::new(&r_base(), &[of_channel("1.0"), of_channel("2.0")]);
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0").origin("the commit")],
    );
    world.install("one", &["--github", "me/dep"]);
    let archive = "custom-pkgs/default/r-dep-1.0-0.conda";
    let commit = archive_digest(&world, &format!("gen-1/{archive}"));
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
        ],
        &[pkg("r-demo", "1.0").arch()],
    );
    world.set_report("r-demo", "requirements", linking(&["r-dep >=2.0"]));
    world.install("two", &["--cran", "demo"]);
    assert_eq!(archive_digest(&world, &format!("gen-2/{archive}")), commit);
}

#[test]
fn an_old_build_does_not_hide_the_package_of_a_channel() {
    let dep = |version| {
        let package = pkg("r-dep", version).depends(&["r-base >=4.6,<4.7"]);
        package.origin("the channel")
    };
    // A package of conda-forge often has no lower limit of CRAN. Then the solver keeps the old version,
    // and only a build has the requirement.
    for (of_channel, builds) in [
        (None, &["r-demo"][..]),
        (Some("r-dep >=2.0"), &[]),
        (Some("r-dep"), &["r-dep", "r-demo"]),
    ] {
        let world = World::new(&r_base(), &[]);
        world.builds(
            &[("r-dep", "1.0", "noarch", json!("cran"))],
            &[pkg("r-dep", "1.0")],
        );
        world.install("one", &["--cran", "dep"]);
        world.publish("forge", &dep("2.0"));
        if let Some(need) = of_channel {
            world.publish("forge", &demo(OUR_R, &[need]));
        }
        world.builds(
            &[
                ("r-demo", "1.0", "noarch", json!("cran")),
                ("r-dep", "2.0", "noarch", json!(null)),
            ],
            &[
                pkg("r-demo", "1.0").depends(&["r-dep >=2.0"]),
                pkg("r-dep", "2.0"),
            ],
        );
        world.set_report("r-dep", "requirements", linking(&[]));
        let plan = passed(world.plan("two", &["--cran", "demo"]));
        assert_eq!(built(&plan), builds);
        passed(world.build("two"));
        passed(world.lock("two"));
        let locked = world.locked(".install-two/gen/project.lock", "default");
        assert!(locked.iter().any(|of| of == "r-dep 2.0"), "{locked:?}");
    }
}

#[test]
fn a_build_comes_after_a_build_that_only_its_host_needs() {
    let through = pkg("r-through", "1.0").depends(&["r-zdep", "r-base >=4.6,<4.7"]);
    let world = World::new(&r_base(), &[through]);
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-through", "1.0", "noarch", json!(null)),
            ("r-zdep", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-demo", "1.0").arch(), pkg("r-zdep", "1.0")],
    );
    world.set_report("r-demo", "requirements", linking(&["r-through"]));
    let needs = json!({ "host": ["r-zdep"], "run": ["r-zdep"] });
    world.set_report("r-through", "requirements", needs);
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "zdep"]));
    assert_eq!(built(&plan), ["r-zdep", "r-demo"]);
}

#[test]
fn a_version_of_the_base_that_a_host_does_not_permit_hides_no_package_of_a_channel() {
    let newer = pkg("r-lib", "2.0").depends(&["r-base >=4.6,<4.7"]);
    let world = World::new(&r_base(), &[newer]);
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-lib", "2.0", "arch", json!(null)),
        ],
        &[pkg("r-demo", "1.0").arch()],
    );
    world.set_report("r-demo", "requirements", linking(&["r-lib >=2.0"]));
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
    let locked = world.locked(&world.planned("one"), "default");
    assert!(locked.iter().any(|of| of == "r-lib 1.0"), "{locked:?}");
    assert_eq!(world.given("one", "r-demo", "r-lib"), ["r-lib-2.0-0.conda"]);
}

#[test]
fn a_package_that_leaves_the_project_is_in_the_build_that_needs_it() {
    let world = World::new(&r_base(), &[]);
    let report = |version| {
        [
            ("r-demo", version, "arch", json!("cran")),
            ("r-dep", "1.0", "noarch", json!(null)),
        ]
    };
    let demo = |version| pkg("r-demo", version).arch();
    world.builds(
        &report("1.0"),
        &[demo("1.0").depends(&["r-dep"]), pkg("r-dep", "1.0")],
    );
    world.install("one", &["--cran", "demo"]);
    world.builds(&report("2.0"), &[demo("2.0")]);
    world.set_report("r-demo", "requirements", linking(&["r-dep"]));
    let plan = passed(world.plan("two", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
    let locked = world.locked(&world.planned("two"), "default");
    assert!(!locked.iter().any(|of| of == "r-dep 1.0"), "{locked:?}");
    assert_eq!(world.given("two", "r-demo", "r-dep"), ["r-dep-1.0-0.conda"]);
}

#[test]
fn a_dependency_in_a_sufficient_version_of_the_base_is_not_built() {
    let world = World::new(&r_base(), &[pkg("r-mid", "1.0")]);
    // The new version of `r-mid` needs `r-lib` 2.0, and the install takes the old one from conda.
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!("cran")),
            ("r-mid", "2.0", "noarch", json!(null)),
            ("r-lib", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "1.0").depends(&["r-mid", "r-lib"]),
            pkg("r-mid", "2.0").depends(&["r-lib >=2.0"]),
            pkg("r-lib", "2.0"),
        ],
    );
    let plan = passed(world.plan("one", &["--build", "--cran", "demo", "--conda", "r-mid"]));
    assert_eq!(built(&plan), ["r-demo"]);
}

#[test]
fn a_recipe_with_no_requirements_in_the_report_is_refused() {
    for field in ["requirements", "unmapped"] {
        let world = World::new(&base(), &[]);
        world.builds(&[("r-demo", "1.0", "arch", json!("cran"))], &[]);
        let text = world.text("report.json");
        let mut report: Value = serde_json::from_str(&text).expect("parse report");
        let package = report["packages"][0].as_object_mut().expect("a package");
        package.remove(field);
        write_file(&world.path("report.json"), report.to_string());
        let run = world.plan("one", &["--cran", "demo"]);
        let message = refused(&run, 1);
        assert!(
            message.contains("has no requirements of `r-demo`"),
            "{message}"
        );
        assert!(names(&world.path("project")).is_empty());
    }
}

#[test]
fn a_package_of_a_channel_moves_no_package_for_a_recipe_that_the_install_does_not_use() {
    // `r-dep` 2.0 of CRAN needs a newer `r-lib`. The channel has `r-dep` 1.0 only.
    let world = World::new(
        &r_base(),
        &[
            demo(OUR_R, &["r-dep", "r-lib >=2.0"]),
            pkg("r-dep", "1.0"),
            pkg("r-lib", "2.0"),
        ],
    );
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
            ("r-lib", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "1.0").depends(&["r-dep"]),
            pkg("r-dep", "2.0"),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo", "--conda", "r-dep ==1.0"]));
    assert_eq!(built(&plan), ["r-demo"]);
    let locked = world.locked(&world.planned("one"), "default");
    assert!(locked.iter().any(|of| of == "r-lib 1.0"), "{locked:?}");
}

#[test]
fn a_move_of_another_request_starts_no_build() {
    let other = pkg("other", "1.0").depends(&["r-lib >=2.0"]);
    for unmapped in [json!([]), json!(["rust"])] {
        let world = World::new(
            &r_base(),
            &[demo(OUR_R, &[]), pkg("r-lib", "2.0"), other.clone()],
        );
        world.builds(&[("r-demo", "1.0", "arch", json!("cran"))], &[]);
        world.set_report("r-demo", "unmapped", unmapped);
        let plan = passed(world.plan("one", &["--cran", "demo", "--conda", "other"]));
        assert_eq!(built(&plan), [] as [&str; 0]);
        let locked = world.locked(&world.planned("one"), "default");
        assert!(locked.iter().any(|of| of == "r-lib 2.0"), "{locked:?}");
    }
}

/// The names of the builds of a plan, in their order.
fn built(plan: &JsonRun) -> Vec<&str> {
    let builds = plan.doc["builds"].as_array().expect("builds");
    builds
        .iter()
        .map(|build| build["name"].as_str().expect("name"))
        .collect()
}

/// `r-demo` 1.0 of a channel, for the R of `r_base`.
fn demo(r: &str, depends: &[&str]) -> Pkg {
    let mut package = pkg("r-demo", "1.0").depends(depends).origin("the channel");
    package.depends.push(format!("r-base {r}"));
    package
}

fn r_base() -> Vec<Pkg> {
    let mut packages = base();
    packages.extend([
        pkg("r-base", "4.6.2"),
        pkg("libz", "1.0"),
        pkg("r-lib", "1.0").depends(&["libz ==1.0"]),
    ]);
    packages
}

const OUR_R: &str = ">=4.6,<4.7";

#[test]
fn a_package_of_cran_comes_from_a_channel_that_has_the_same_one() {
    let newer = || {
        let mut package = demo(OUR_R, &[]);
        package.version = "1.1".to_string();
        package
    };
    let older = || {
        let mut package = demo(OUR_R, &[]);
        package.version = "0.9".to_string();
        package
    };
    let other_platform = || {
        let mut package = demo(OUR_R, &[]);
        package.subdir = "linux-aarch64";
        package
    };
    let more = |package: Pkg| vec![package, pkg("libz", "2.0"), pkg("r-lib", "2.0")];
    let cran = ["--cran", "demo"].as_slice();
    let cases: Vec<(&str, Vec<Pkg>, &[&str], bool)> = vec![
        ("our R", vec![demo(OUR_R, &[])], cran, false),
        (
            "our R and an older one",
            vec![demo(OUR_R, &[]), demo(">=4.5,<4.6", &[]).build("1")],
            cran,
            false,
        ),
        (
            "a newer version for another R",
            vec![demo(OUR_R, &[]), {
                let mut package = demo(">=4.7,<4.8", &[]);
                package.version = "1.1".to_string();
                package
            }],
            cran,
            false,
        ),
        ("an older R", vec![demo(">=4.5,<4.6", &[])], cran, true),
        ("no R", vec![pkg("r-demo", "1.0")], cran, true),
        ("no package", vec![], cran, true),
        ("an older version", vec![older()], cran, true),
        (
            "a newer version too",
            vec![demo(OUR_R, &[]), newer()],
            cran,
            true,
        ),
        ("another platform", vec![other_platform()], cran, true),
        (
            "a move of the base",
            more(demo(OUR_R, &["r-lib >=2.0"])),
            cran,
            true,
        ),
        (
            "a drop of the base",
            vec![demo(OUR_R, &["libz ==2.0"]), pkg("libz", "2.0")],
            cran,
            true,
        ),
        ("a conflict", vec![demo(OUR_R, &["absent"])], cran, true),
        (
            "--build",
            vec![demo(OUR_R, &[])],
            &["--build", "--cran", "demo"],
            true,
        ),
        (
            "GitHub",
            vec![demo(OUR_R, &[])],
            &["--github", "me/demo"],
            true,
        ),
    ];
    for (case, channel, requests, is_built) in cases {
        let world = World::new(&r_base(), &[]);
        world.write_index("forge", "linux-aarch64", serde_json::Map::new());
        for package in &channel {
            world.publish("forge", package);
        }
        let root = if case == "GitHub" { "github" } else { "cran" };
        world.builds(
            &[("r-demo", "1.0", "noarch", json!(root))],
            &[pkg("r-demo", "1.0").depends(&["r-base ==4.6.2"])],
        );
        let plan = passed(world.plan("one", requests));
        assert_eq!(!built(&plan).is_empty(), is_built, "{case}: {}", plan.doc);
        let lock = {
            passed(world.build("one"));
            passed(world.lock("one"))
        };
        assert_eq!(lock.doc["moved"], json!([]), "{case}");
        assert_eq!(lock.doc["dropped"], json!([]), "{case}");
        let archive = "gen/custom-pkgs/default/r-demo-1.0-0.conda";
        let is_of_channel = hex_of_file(&world.install_dir("one").join(archive))
            == hex_of_file(&demo(OUR_R, &[]).write(&world.path("other")).0);
        assert_eq!(is_of_channel, !is_built, "{case}");
    }
}

/// The channel has a correction of `r-demo` 1.0 beside the first build.
#[test]
fn a_corrected_package_of_a_channel_is_not_built_and_its_highest_number_wins() {
    let world = World::new(&r_base(), &[]);
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0")));
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0").build("1")));
    world.builds(
        &[("r-demo", "1.0", "noarch", json!("cran"))],
        &[pkg("r-demo", "1.0")],
    );
    let plan = passed(world.plan("look", &["--cran", "demo"]));
    assert!(built(&plan).is_empty(), "{}", plan.doc);
    world.install("one", &["--cran", "demo"]);
    assert_eq!(
        names(&world.path("project/gen-1/custom-pkgs/default")),
        ["r-demo-1.0-1.conda"]
    );
}

#[test]
fn the_first_channel_with_a_package_hides_the_other_ones() {
    for (version, r, is_built) in [
        ("0.9", OUR_R, true),
        ("1.0", ">=4.5,<4.6", true),
        ("1.0", OUR_R, false),
    ] {
        let world = World::new(&r_base(), &[demo(OUR_R, &[])]);
        for subdir in ["noarch", PLATFORM] {
            world.write_index("first", subdir, serde_json::Map::new());
        }
        let mut package = demo(r, &[]);
        package.version = version.to_string();
        world.publish("first", &package);
        let config = world.text("channels.toml");
        let forge = format!("[\"{}\"]", world.url("forge"));
        let both = format!("[\"{}\", \"{}\"]", world.url("first"), world.url("forge"));
        write_file(
            &world.path("channels.toml"),
            config.replacen(&forge, &both, 1),
        );
        world.builds(
            &[("r-demo", "1.0", "noarch", json!("cran"))],
            &[pkg("r-demo", "1.0")],
        );
        let plan = passed(world.plan("one", &["--cran", "demo"]));
        assert_eq!(
            !built(&plan).is_empty(),
            is_built,
            "{version} for {r}: {}",
            plan.doc
        );
    }
}

#[test]
fn a_package_that_no_request_needs_any_more_starts_no_build() {
    let old = {
        let mut package = demo(OUR_R, &["r-gone"]);
        package.version = "0.9".to_string();
        package
    };
    let world = World::new(&r_base(), &[pkg("r-gone", "1.0"), old]);
    world.install("one", &["--conda", "r-demo"]);
    world.publish("forge", &demo(OUR_R, &[]));
    world.builds(&[("r-demo", "1.0", "noarch", json!("cran"))], &[]);
    let plan = passed(world.plan("two", &["--cran", "demo"]));
    assert_eq!(built(&plan), [] as [&str; 0]);
    let locked = world.locked(&world.planned("two"), "default");
    assert!(
        !locked.iter().any(|of| of.starts_with("r-gone")),
        "{locked:?}"
    );
    // It is no move, thus one solve is sufficient.
    assert!(!world.install_dir("two").join("planned-builds").exists());
}

#[test]
fn a_package_that_goes_back_to_the_version_of_the_base_starts_no_build() {
    let old = pkg("r-old", "1.0").depends(&["r-lib >=2.0"]);
    let world = World::new(&r_base(), &[pkg("r-lib", "2.0"), old, demo(OUR_R, &[])]);
    world.install("one", &["--conda", "r-old"]);
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!("cran")),
            ("r-old", "2.0", "noarch", json!("github")),
        ],
        &[pkg("r-old", "2.0")],
    );
    let plan = passed(world.plan("two", &["--cran", "demo", "--github", "me/old"]));
    assert_eq!(built(&plan), ["r-old"]);
    let locked = world.locked(&world.planned("two"), "default");
    assert!(locked.iter().any(|of| of == "r-lib 1.0"), "{locked:?}");
    // It is no move, thus one solve is sufficient.
    assert!(!world.install_dir("two").join("planned-builds").exists());
}

/// `r-demo` stays, and its build used the version that goes away.
#[test]
fn a_package_that_goes_below_the_version_of_the_active_generation_is_named() {
    let mut base = r_base();
    base.push(pkg("r-dep", "1.0"));
    let world = World::new(&base, &[pkg("r-dep", "2.0"), pkg("r-more", "1.0")]);
    let any = &["r-dep"][..];
    let newer = &["r-dep >=2.0"][..];
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), any, any),
            recipe("r-more", "1.0", Some("github"), newer, newer),
        ],
    );
    let lock = |id: &str, requests: &[&str]| {
        passed(world.plan(id, requests));
        passed(world.build(id));
        let lock = passed(world.lock(id));
        passed(world.check(id));
        passed(world.activate(id));
        lock
    };
    let one = lock("one", &["--cran", "demo", "--github", "me/more"]);
    assert_eq!(one.doc["lowered"], json!([]));
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);

    write_recipes(&world, &[recipe("r-more", "2.0", Some("github"), &[], &[])]);
    let two = lock("two", &["--github", "me/more"]);
    let locked = world.locked("gen-2/project.lock", "default");
    assert_has(&locked, &["r-dep 1.0", "r-demo 1.0"]);
    let lowered =
        json!([{ "name": "r-dep", "from": "2.0", "to": "1.0", "environment": "default" }]);
    assert_eq!(two.doc["lowered"], lowered);
    let line = "`r-dep` goes from 2.0 to 1.0 in `default`";
    assert!(two.stderr.contains(line), "{}", two.stderr);

    world.install("three", &["--conda", "r-dep >=2.0"]);
    let locked = world.locked("gen-3/project.lock", "default");
    assert_has(&locked, &["r-dep 2.0", "r-demo 1.0"]);
}

#[test]
fn a_conflict_is_not_hidden_by_a_build_that_cannot_work() {
    let world = World::new(&r_base(), &[demo(OUR_R, &[])]);
    world.builds(&[("r-demo", "1.0", "arch", json!("cran"))], &[]);
    let mut report: Value = serde_json::from_str(&world.text("report.json")).expect("report");
    report["packages"][0]["unmapped"] = json!(["rust"]);
    write_file(&world.path("report.json"), report.to_string());
    let run = world.plan("one", &["--cran", "demo", "--conda", "lib ==9.0"]);
    assert_eq!(run.code, 3, "{}", run.doc);
    let chain = run.doc["conflict"]["chain"].as_array().expect("chain");
    assert_eq!(chain[0]["name"], "lib", "{}", run.doc);
}

#[test]
fn scenario_a_compiled_package_needs_an_unknown_library() {
    let requests = ["--cran", "demo"];
    for (kind, in_channel, code) in [("arch", false, 2), ("arch", true, 0), ("noarch", false, 0)] {
        let world = World::new(&r_base(), &[]);
        if in_channel {
            world.publish("forge", &demo(OUR_R, &[]));
        }
        let archive = match kind {
            "arch" => pkg("r-demo", "1.0").arch(),
            _ => pkg("r-demo", "1.0"),
        };
        let more = if code == 2 { "arch" } else { "noarch" };
        world.builds(
            &[
                ("r-demo", "1.0", kind, json!("cran")),
                ("r-more", "1.0", more, json!(null)),
            ],
            &[archive.depends(&["r-more"]), pkg("r-more", "1.0")],
        );
        world.set_report("r-demo", "unmapped", json!(["rust", "java"]));
        world.set_report("r-more", "unmapped", json!(["perl"]));
        let mut report: Value = serde_json::from_str(&world.text("report.json")).expect("report");
        report["reasons"] = json!({ "java": "it is a server" });
        report["report"] = json!(["r-demo: `java` has no known package"]);
        write_file(&world.path("report.json"), report.to_string());

        let run = world.plan("one", &requests);
        if code == 0 {
            let run = passed(run);
            assert!(
                run.stderr.contains("`java` has no known package"),
                "{}",
                run.stderr
            );
            continue;
        }
        let message = refused(&run, code);
        for needs in [
            "`r-demo` 1.0 needs rust, java (it is a server)",
            "`r-more` 1.0 needs perl",
            "with `--github <owner/repo@ref>`",
        ] {
            assert!(message.contains(needs), "{message}");
        }
        assert!(names(&world.path("project")).is_empty());
    }
}

/// The package of the channel is not sufficient, and no build can work. Each solve writes its lock
/// through a link, thus the lock stays when `plan` deletes its folder.
#[test]
fn a_build_that_cannot_work_is_refused_before_a_solve_with_the_builds() {
    let world = World::new(
        &r_base(),
        &[demo(OUR_R, &["r-lib"]), for_our_r(pkg("r-lib", "2.0"))],
    );
    world.builds(
        &[
            ("r-demo", "1.0", "arch", json!("cran")),
            ("r-lib", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "1.0").depends(&["r-lib >=2.0"]),
            pkg("r-lib", "2.0"),
        ],
    );
    world.set_report("r-demo", "unmapped", json!(["rust"]));
    world.script(
        "inflexa-r-recipes",
        r#"for name in planned-channels planned-builds; do
  mkdir "$root/$name"
  ln -s "$root/$name" "$root/project/.install-one/$name"
done
cat "$root/answer.json"
"#,
    );
    let plan = world.plan("one", &["--cran", "demo"]);
    let message = refused(&plan, 2);
    assert!(message.contains("`r-demo` 1.0 needs rust"), "{message}");
    assert!(names(&world.path("project")).is_empty());
    let has_lock = |folder: &str| world.path(folder).join("project.lock").exists();
    assert!(has_lock("planned-channels"));
    assert!(!has_lock("planned-builds"));
}

#[test]
fn a_recipe_that_excludes_a_request_stops_in_the_plan() {
    // The channel has the package too, thus the last solve and not the first one gives the error.
    for channel in [vec![], vec![demo(OUR_R, &["r-dep >=1.1", "r-only-there"])]] {
        let world = World::new(&r_base(), &[pkg("r-dep", "1.0"), pkg("r-dep", "1.1")]);
        world.publish("forge", &pkg("r-only-there", "1.0"));
        for package in &channel {
            world.publish("forge", package);
        }
        world.builds(
            &[("r-demo", "1.0", "noarch", json!("cran"))],
            &[pkg("r-demo", "1.0").depends(&["r-dep >=1.1"])],
        );
        let run = world.plan("one", &["--conda", "r-dep ==1.0", "--cran", "demo"]);
        assert_eq!(run.code, 3, "{}", run.doc);
        let chain = run.doc["conflict"]["chain"].as_array().expect("chain");
        let links: Vec<&str> = chain
            .iter()
            .filter(|link| link["source"] == "project")
            .map(|link| link["name"].as_str().expect("name"))
            .collect();
        assert_eq!(links, ["r-demo", "r-dep"], "{}", run.doc);
        assert!(!run.doc.to_string().contains("r-only-there"), "{}", run.doc);
        assert!(names(&world.path("project")).is_empty());
    }
}

#[test]
fn scenario_only_a_planned_package_permits_a_request() {
    let world = World::new(&r_base(), &[pkg("tool", "1.0").depends(&["r-new >=2.0"])]);
    world.builds(
        &[("r-new", "2.0", "noarch", json!("cran"))],
        &[pkg("r-new", "2.0")],
    );
    world.install("one", &["--cran", "new", "--conda", "tool"]);
    let locked = world.locked("gen-1/project.lock", "default");
    for package in ["r-new 2.0", "tool 1.0"] {
        assert!(locked.iter().any(|of| of == package), "{locked:?}");
    }
}

#[test]
fn a_dependency_is_built_only_when_a_recipe_needs_a_newer_one() {
    for (requirement, version) in [("r-dep", "1.0"), ("r-dep >=1.1", "1.1")] {
        let world = World::new(&base(), &[]);
        world.builds(
            &[("r-dep", "1.0", "noarch", json!("github"))],
            &[pkg("r-dep", "1.0")],
        );
        world.install("one", &["--github", "me/dep"]);
        let project = world.path("project/gen-1/project.toml");
        let text = fs::read_to_string(&project).expect("read project");
        // The request of the first install permits each version.
        write_file(&project, text.replace("==1.0", "*"));
        world.builds(
            &[
                ("r-dep", "1.1", "noarch", json!(null)),
                ("r-demo", "1.0", "noarch", json!("cran")),
            ],
            &[
                pkg("r-dep", "1.1"),
                pkg("r-demo", "1.0").depends(&[requirement]),
            ],
        );
        world.install("two", &["--cran", "demo"]);
        let archives = names(&world.path("project/gen-2/custom-pkgs/default"));
        assert_eq!(
            archives,
            [
                "r-demo-1.0-0.conda".to_string(),
                format!("r-dep-{version}-0.conda")
            ]
        );
    }
}

#[test]
fn each_lock_names_the_archives_of_its_own_folder() {
    let world = World::new(&base(), &[pkg("other", "1.0")]);
    let demo = |version| {
        world.builds(
            &[("r-demo", version, "noarch", json!("cran"))],
            &[pkg("r-demo", version)],
        );
    };
    demo("0.1");
    world.install("one", &["--cran", "demo"]);
    world.install("two", &["--env", "legacy", "--conda", "r-demo"]);
    demo("0.2");
    // `legacy` keeps version 0.1, which `default` does not have any more.
    world.install("three", &["--cran", "demo"]);
    world.install("four", &["--conda", "other"]);
    for (generation, version) in [(2, "0.1"), (3, "0.2"), (4, "0.2")] {
        let place = |environment: &str, version: &str| {
            world.path(&format!(
                "project/gen-{generation}/custom-pkgs/{environment}/r-demo-{version}-0.conda"
            ))
        };
        for (lock, archive) in [
            ("project.lock", place("default", version)),
            ("envs/legacy.lock", place("legacy", "0.1")),
        ] {
            assert!(archive.is_file(), "{}", archive.display());
            let found = world.own_archives(&format!("gen-{generation}/{lock}"));
            assert!(!found.is_empty(), "gen-{generation}/{lock}");
            assert!(found.iter().all(|path| *path == archive), "{found:?}");
        }
    }
}

#[test]
fn a_package_of_a_channel_with_the_name_of_a_built_archive_stays() {
    let world = World::new(&base(), &[pkg("r-demo", "0.1").origin("the channel")]);
    world.install("one", &["--env", "legacy", "--conda", "r-demo"]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("github"))],
        &[pkg("r-demo", "0.1").origin("the fork")],
    );
    world.install("two", &["--github", "me/demo@c1"]);
    let archive = "custom-pkgs/legacy/r-demo-0.1-0.conda";
    assert_eq!(
        archive_digest(&world, &format!("gen-2/{archive}")),
        archive_digest(&world, &format!("gen-1/{archive}"))
    );
    assert_eq!(
        world.own_archives("gen-2/envs/legacy.lock"),
        [] as [PathBuf; 0]
    );
}

#[test]
fn a_copy_of_a_project_without_its_empty_folders_takes_an_install() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("other", "1.0")]);
    world.install("one", &["--conda", "extra"]);
    fs::remove_dir(world.path("project/gen-1/custom-pkgs/tools")).expect("an empty folder");
    world.install("two", &["--conda", "other"]);
}

#[test]
fn the_rows_of_the_base_do_not_stop_an_install() {
    let row = |package: &str, file: &str| {
        format!(
            "[[exception]]\ncheck = \"load-check\"\nplatform = \"{PLATFORM}\"\nprefix = \"/opt/env\"\npackage = \"{package}\"\nfile = \"{file}\"\nfailure = \"the text of another version\"\nreason = \"a test\"\n\n"
        )
    };
    let world = World::new(&base(), &[pkg("broken", "1.0").program(CRASHES)]);
    world.publish(
        "forge",
        &pkg("flow", "1.0").depends(&["broken"]).program(STARTS),
    );
    world.publish("forge", &pkg("fixed", "2.0").program(STARTS));
    write_file(
        &world.path("rows.toml"),
        [
            row("broken", "bin/broken"),
            row("fixed", "bin/fixed"),
            row("fixed", "lib/python3.12/site-packages/fixed/conf.py"),
        ]
        .concat(),
    );
    let request: &[&str] = &["--conda", "broken", "--conda", "fixed"];
    let dependency: &[&str] = &["--env", "x", "--conda", "flow", "--conda", "fixed"];
    for (id, requests) in [("one", request), ("two", dependency)] {
        let check = world.install(id, requests);
        assert!(
            check.stderr.contains("known failure") && check.stderr.contains("bin/broken"),
            "{}",
            check.stderr
        );
        let accepted = &check.doc["environments"][0]["report"]["accepted"];
        assert_eq!(accepted.as_array().map(Vec::len), Some(1), "{}", check.doc);
        assert_eq!(accepted[0]["target"], "bin/broken (package `broken`)");
        assert_eq!(check.doc["warnings"], json!([]));
    }
}

#[test]
fn the_check_refuses_a_prefix_that_has_files() {
    let world = World::new(&base(), &[pkg("extra", "1.0")]);
    write_file(&world.path("env/my-data/results.csv"), "1\n");
    passed(world.plan("one", &["--conda", "extra"]));
    passed(world.build("one"));
    passed(world.lock("one"));
    let run = world.check("one");
    let message = refused(&run, 2);
    assert!(message.contains("not an empty directory"), "{message}");
    assert_eq!(world.text("env/my-data/results.csv"), "1\n");

    // The place of an environment that has nothing to check is examined too.
    fs::remove_dir_all(world.path("env")).expect("delete env");
    write_file(&world.path("env-tools/bin/tool"), "1\n");
    let run = world.check("one");
    assert!(refused(&run, 2).contains("not an empty directory"));
}

#[test]
fn a_failed_check_names_the_environment() {
    let world = World::new(&base(), &[pkg("broken", "1.0").program(CRASHES)]);
    passed(world.plan("one", &["--env", "legacy", "--conda", "broken"]));
    passed(world.build("one"));
    passed(world.lock("one"));
    let run = world.check("one");
    assert_eq!(run.code, 1, "{}", run.doc);
    let detail = run.doc["failures"][0]["detail"].as_str().expect("detail");
    assert!(detail.contains("`legacy`"), "{detail}");
    assert!(run.stderr.contains("`legacy`"), "{}", run.stderr);
}

#[test]
fn two_requests_for_one_package_are_a_usage_error() {
    let world = World::new(&base(), &[]);
    world.builds(&[("r-demo", "0.1", "noarch", json!("cran"))], &[]);
    for requests in [
        ["--conda", "lib >=1", "--conda", "LIB <1"],
        ["--pypi", "demo-pkg>=1", "--pypi", "demo_pkg<1"],
        ["--tool", "base-tool", "--tool", "base-tool >=1"],
        ["--conda", "r-demo", "--cran", "demo"],
    ] {
        let run = world.plan("one", &requests);
        let message = refused(&run, 2);
        assert!(message.contains("two requests"), "{message}");
        assert_eq!(names(&world.path("project")), [] as [&str; 0]);
    }
}

#[test]
fn scenario_a_result_that_is_not_for_these_bytes() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("other", "1.0")]);
    world.prepare("one", &["--conda", "extra"]);
    world.prepare("other", &["--conda", "other"]);
    let result = fs::read(world.check_file("one")).expect("read result");
    let mut of_another_outcome: Value = serde_json::from_slice(&result).expect("parse result");
    of_another_outcome["outcome"] = "failed".into();

    let refuse = |bytes: &[u8]| {
        write_file(&world.check_file("one"), bytes);
        let run = world.activate("one");
        let message = refused(&run, 1).to_string();
        assert_eq!(run.doc["error"]["class"], "io");
        assert_eq!(
            names(&world.path("project")),
            [".install-one", ".install-other"]
        );
        message
    };
    let other = fs::read(world.check_file("other")).expect("read result");
    assert!(refuse(&other).contains("not a passed check"));
    assert!(refuse(of_another_outcome.to_string().as_bytes()).contains("not a passed check"));
    assert!(refuse(b"").contains("invalid"));

    let generation = world.install_dir("one").join("gen");
    let archive = generation.join("custom-pkgs/default/extra-1.0-0.conda");
    let bytes = fs::read(&archive).expect("read archive");
    let mut changed = bytes.clone();
    changed[0] ^= 1;
    fs::remove_file(&archive).expect("delete archive");
    fs::write(&archive, changed).expect("change one byte");
    assert!(refuse(&result).contains("not a passed check"));
    fs::write(&archive, bytes).expect("write archive");

    let more = generation.join("more");
    symlink("/etc/hosts", &more).expect("symlink");
    assert!(refuse(&result).contains("not a regular file"));
    fs::remove_file(more).expect("delete symlink");

    write_file(&world.check_file("one"), &result);
    passed(world.activate("one"));
}

#[test]
fn scenario_two_installs_from_one_generation() {
    let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("other", "1.0")]);
    world.prepare("one", &["--conda", "extra"]);
    world.prepare("two", &["--conda", "other"]);
    passed(world.activate("two"));
    let before = snapshot(&world.path("project"));
    let run = world.activate("one");
    let message = refused(&run, 1);
    assert!(message.contains("run this install again"), "{message}");
    assert_eq!(run.doc["error"]["class"], "project-changed");
    assert_eq!(snapshot(&world.path("project")), before);

    world.install("again", &["--conda", "extra"]);
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        ["extra-1.0-0.conda", "other-1.0-0.conda"]
    );
}

/// The entry without the facts that `assert_requests` compares for each plan.
fn places(plan: &JsonRun) -> Vec<[Value; 5]> {
    let entries = plan.doc["requests"].as_array().expect("requests");
    entries
        .iter()
        .map(|of| {
            ["environment", "section", "name", "value", "replaces"].map(|key| of[key].clone())
        })
        .collect()
}

#[test]
fn scenario_each_kind_of_request() {
    let mut packages = base();
    packages.push(python());
    let (world, routes) = world_with_index(&packages, &[pkg("extra", "1.0")]);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &[]);
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    world.builds(
        &[
            ("r-bio", "3.0", "noarch", json!("bioc")),
            ("r-demo", "0.1", "noarch", json!("github")),
            ("r-lme", "2.0", "noarch", json!("cran")),
        ],
        &[
            pkg("r-bio", "3.0"),
            pkg("r-demo", "0.1"),
            pkg("r-lme", "2.0"),
        ],
    );
    let requests = [
        "--github",
        "me/Demo@abc",
        "--bioc",
        "Bio",
        "--cran",
        "lme",
        "--tool",
        "SeqKit >=2",
        "--pypi",
        "Demo_Pkg[Fast_Mode]>=1",
        "--conda",
        " Extra>=1 ",
    ];
    let plan = passed(world.plan("one", &requests));
    assert_eq!(
        plan.doc["requests"][0],
        json!({
            "flag": "conda", "request": " Extra>=1 ", "environment": "default", "section": "conda",
            "name": "extra", "value": "extra >=1", "replaces": null
        })
    );
    let pypi = "demo-pkg[fast-mode]>=1";
    assert_eq!(
        places(&plan)[1..],
        [
            ["default", "pypi", "demo-pkg", pypi].map(Value::from),
            ["tools", "tool", "seqkit", "seqkit >=2"].map(Value::from),
            ["default", "conda", "r-lme", "r-lme >=2.0"].map(Value::from),
            ["default", "conda", "r-bio", "r-bio >=3.0"].map(Value::from),
            ["default", "conda", "r-demo", "r-demo ==0.1"].map(Value::from),
        ]
        .map(|[environment, section, name, value]| [
            environment,
            section,
            name,
            value,
            Value::Null
        ])
    );
    assert!(
        plan.stderr
            .contains("`--github me/Demo@abc` is `r-demo ==0.1` of `default`"),
        "{}",
        plan.stderr
    );

    let requests = ["--env", "legacy", "--conda", "extra", "--pypi", "demo-pkg"];
    let plan = passed(world.plan("two", &requests));
    assert_eq!(
        places(&plan),
        [
            [
                json!("legacy"),
                json!("conda"),
                json!("extra"),
                json!("extra"),
                Value::Null
            ],
            [
                json!("legacy"),
                json!("pypi"),
                json!("demo-pkg"),
                json!("demo-pkg"),
                Value::Null
            ],
        ]
    );
}

#[test]
fn scenario_two_repositories() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[
            ("r-apple", "1.0", "noarch", json!("github")),
            ("r-pear", "2.0", "noarch", json!("github")),
        ],
        &[pkg("r-apple", "1.0"), pkg("r-pear", "2.0")],
    );
    world.set_report("r-apple", "request", json!("me/second"));
    world.set_report("r-pear", "request", json!("me/first"));
    let requests = ["--github", "me/first", "--github", "me/second"];
    let plan = passed(world.plan("one", &requests));
    let names: Vec<Value> = places(&plan)
        .into_iter()
        .map(|[_, _, name, ..]| name)
        .collect();
    assert_eq!(names, ["r-pear", "r-apple"]);
}

#[test]
fn scenario_a_report_that_does_not_name_each_request() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "1.0", "noarch", json!("cran"))],
        &[pkg("r-demo", "1.0")],
    );
    for (request, fragment) in [
        (Value::Null, "no request for `r-demo`"),
        (json!("other"), "`--cran demo`"),
    ] {
        world.set_report("r-demo", "request", request);
        let run = world.plan("one", &["--cran", "demo"]);
        assert!(refused(&run, 1).contains(fragment), "{}", run.doc);
        assert_eq!(names(&world.path("project")), [] as [&str; 0]);
    }

    let two = [
        ("r-demo", "1.0", "noarch", json!("cran")),
        ("r-more", "1.0", "noarch", json!("cran")),
    ];
    world.builds(&two, &[pkg("r-demo", "1.0"), pkg("r-more", "1.0")]);
    world.set_report("r-demo", "request", json!("demo"));
    for (request, fragment) in [
        (json!("other"), "`r-more` for no request"),
        (json!("demo"), "`r-demo` and `r-more` for one request"),
    ] {
        world.set_report("r-more", "request", request);
        let run = world.plan("one", &["--cran", "demo"]);
        assert!(refused(&run, 1).contains(fragment), "{}", run.doc);
        assert_eq!(names(&world.path("project")), [] as [&str; 0]);
    }

    // The report of an older generator.
    for name in ["r-demo", "r-more"] {
        world.set_report(name, "request", Value::Null);
    }
    let run = world.plan("one", &["--cran", "demo", "--cran", "more"]);
    let message = refused(&run, 1);
    assert!(message.contains("no request for `r-demo`"), "{message}");
    assert!(
        message.contains("the two programs of one release"),
        "{message}"
    );
}

#[test]
fn scenario_a_request_replaces_an_earlier_one() {
    let world = World::new(&base(), &[pkg("dep", "1.0"), pkg("dep", "2.0")]);
    world.install("one", &["--conda", "dep >=1"]);
    world.install("legacy", &["--env", "legacy", "--conda", "dep <2"]);
    let before = names(&world.path("project"));
    let replaces = |id: &str, requests: &[&str]| {
        let plan = passed(world.plan(id, requests));
        fs::remove_dir_all(world.install_dir(id)).expect("stop the install");
        assert_eq!(names(&world.path("project")), before);
        plan.doc["requests"][0]["replaces"].clone()
    };
    assert_eq!(replaces("other", &["--conda", "dep >=2"]), "dep >=1");
    assert_eq!(replaces("equal", &["--conda", "dep >=1"]), "dep >=1");
    let of_legacy = ["--env", "legacy", "--conda", "dep"];
    assert_eq!(replaces("legacy", &of_legacy), "dep <2");
    let of_new = ["--env", "new", "--conda", "dep"];
    assert_eq!(replaces("new", &of_new), Value::Null);
    let after_removal = ["--remove", "dep", "--conda", "dep >=2"];
    assert_eq!(replaces("removal", &after_removal), "dep >=1");
}

#[test]
fn a_request_for_another_section_replaces_nothing() {
    let mut packages = base();
    packages.push(python());
    let demo = pkg("demo-pkg", "1.0").pypi_name("demo-pkg");
    let (world, routes) = world_with_index(&packages, &[demo]);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &[]);
    world.install("one", &["--conda", "demo-pkg"]);
    let requests = ["--remove", "demo-pkg", "--pypi", "demo-pkg"];
    let plan = passed(world.plan("two", &requests));
    assert_eq!(plan.doc["requests"][0]["replaces"], Value::Null);
}

#[test]
fn a_pypi_request_and_a_tool_replace_the_earlier_ones() {
    let mut packages = base();
    packages.push(python());
    let (world, routes) = world_with_index(&packages, &[pkg("both", "1.0")]);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &[]);
    world.publish("tools", &pkg("both", "1.0").program(STARTS));
    let requests = ["--pypi", "demo-pkg[fast]>=1", "--tool", "both >=1"];
    world.install("one", &requests);
    let requests = ["--conda", "both", "--pypi", "Demo_Pkg", "--tool", "both"];
    let plan = passed(world.plan("two", &requests));
    let replaces = places(&plan).into_iter().map(|[.., replaces]| replaces);
    assert_eq!(
        replaces.collect::<Vec<_>>(),
        [Value::Null, json!("demo-pkg[fast]>=1"), json!("both >=1")]
    );
}

#[test]
fn another_source_of_an_r_package_replaces_the_earlier_request() {
    let world = World::new(&base(), &[]);
    let builds = |version: &str, root: &str| {
        world.builds(
            &[("r-demo", version, "noarch", json!(root))],
            &[pkg("r-demo", version)],
        );
    };
    builds("1.0", "cran");
    world.install("one", &["--cran", "demo"]);
    builds("1.1", "github");
    let plan = passed(world.plan("two", &["--github", "me/demo"]));
    assert_eq!(plan.doc["requests"][0]["replaces"], "r-demo >=1.0");
    assert!(
        plan.stderr.contains("in place of `r-demo >=1.0`"),
        "{}",
        plan.stderr
    );
}

type Routes = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// A path with this body gives HTTP 500.
const SERVER_ERROR: &[u8] = b"server error";
const NOT_IMPLEMENTED: &[u8] = b"not implemented";
/// A path with this body redirects to itself.
const REDIRECT: &[u8] = b"redirect";

/// An HTTP server that gives HTTP 404 for a path that `routes` does not have.
fn serve(routes: &Routes) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let address = listener.local_addr().expect("local addr").to_string();
    let routes = Arc::clone(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default();
            let body = routes.lock().expect("routes").get(path).cloned();
            let status = match body.as_deref() {
                Some(SERVER_ERROR) => "500 Internal Server Error",
                Some(NOT_IMPLEMENTED) => "501 Not Implemented",
                Some(REDIRECT) => &format!("302 Found\r\nLocation: {path}"),
                Some(_) => "200 OK",
                None => "404 Not Found",
            };
            let body = body.unwrap_or_default();
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/vnd.pypi.simple.v1+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // A client can close a connection that it does not need.
            stream
                .write_all(header.as_bytes())
                .and_then(|()| stream.write_all(&body))
                .ok();
        }
    });
    address
}

/// The file name and the bytes of a wheel with one empty module, and its `METADATA`. `<name>-headless`
/// has the module of `<name>`. The metadata folder of `dash-<name>` keeps the `-`, which the installer
/// permits.
fn wheel(name: &str, version: &str, requires: &[&str]) -> (String, Vec<u8>, String) {
    wheel_with(name, version, requires, "License: MIT\n", "")
}

/// `license` has the lines of `METADATA`, and `text` is the license file, or empty for no such file.
fn wheel_with(
    name: &str,
    version: &str,
    requires: &[&str],
    license: &str,
    text: &str,
) -> (String, Vec<u8>, String) {
    let distribution = name.replace('-', "_");
    let module = distribution.trim_end_matches("_headless");
    let folder = if name.starts_with("dash-") {
        name
    } else {
        &distribution
    };
    let info = format!("{folder}-{version}.dist-info");
    let mut metadata = format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n");
    for requirement in requires {
        metadata.push_str(&format!("Requires-Dist: {requirement}\n"));
    }
    metadata.push_str(license);
    let license_file = format!("{info}/licenses/LICENSE");
    let (file, row) = if text.is_empty() {
        (None, String::new())
    } else {
        (
            Some((license_file.clone(), text.to_string())),
            format!("{license_file},,\n"),
        )
    };
    // The same bytes for a version in each call.
    let options =
        zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default());
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, content) in [
        (format!("{module}.py"), String::new()),
        (format!("{info}/METADATA"), metadata.clone()),
        (
            format!("{info}/WHEEL"),
            "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
                .to_string(),
        ),
        (
            format!("{info}/RECORD"),
            format!("{module}.py,,\n{info}/METADATA,,\n{info}/WHEEL,,\n{row}{info}/RECORD,,\n"),
        ),
    ]
    .into_iter()
    .chain(file)
    {
        zip.start_file(path, options).expect("start file");
        zip.write_all(content.as_bytes()).expect("write file");
    }
    let bytes = zip.finish().expect("finish wheel").into_inner();
    (
        format!("{distribution}-{version}-py3-none-any.whl"),
        bytes,
        metadata,
    )
}

/// Publish the versions of a wheel in the index of `routes`.
fn publish_wheels(routes: &Routes, project: &str, versions: &[&str], requires: &[&str]) {
    let wheels = versions
        .iter()
        .map(|version| wheel(project, version, requires));
    publish_files(routes, project, wheels.collect());
}

fn publish_files(routes: &Routes, project: &str, wheels: Vec<(String, Vec<u8>, String)>) {
    let mut routes = routes.lock().expect("routes");
    let mut files = Vec::new();
    for (name, bytes, metadata) in wheels {
        let digest = |bytes: &[u8]| hex(&compute_bytes_digest::<Sha256>(bytes));
        files.push(json!({
            "filename": name,
            "url": format!("/files/{name}"),
            "hashes": { "sha256": digest(&bytes) },
            "core-metadata": { "sha256": digest(metadata.as_bytes()) },
        }));
        routes.insert(format!("/files/{name}.metadata"), metadata.into_bytes());
        routes.insert(format!("/files/{name}"), bytes);
    }
    let index = json!({ "meta": { "api-version": "1.1" }, "name": project, "files": files });
    routes.insert(
        format!("/simple/{project}/"),
        index.to_string().into_bytes(),
    );
}

/// A Python that starts, and does not import a module.
fn python() -> Pkg {
    let mut python = pkg("python", "3.12.16").arch();
    for file in ["bin/python3.12", "bin/python"] {
        python.files.push((file.to_string(), STARTS.to_string()));
    }
    python
}

/// A Python that crashes when it imports `module`.
fn python_without(module: &str) -> Pkg {
    let mut python = python();
    for (_, script) in python
        .files
        .iter_mut()
        .filter(|(file, _)| file.starts_with("bin/"))
    {
        *script = format!(
            "#!/bin/sh\nfor module; do :; done\n[ \"$module\" != {module} ] || kill -9 $$\n"
        );
    }
    python
}

#[test]
fn a_wheel_of_the_first_install_keeps_its_version() {
    let mut packages = base();
    packages.push(python());
    let world = World::new(&packages, &[pkg("extra", "1.0")]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    let check = world.install("one", &["--pypi", "Demo[fast]>=1"]);
    assert_eq!(check.doc["environments"][0]["packages"], json!(["demo"]));
    assert_eq!(
        json!(world.project_file("gen-1")["pypi-dependencies"]),
        json!({ "demo": { "version": ">=1", "extras": ["fast"] } })
    );

    publish_wheels(&routes, "demo", &["1.0", "2.0"], &[]);
    routes
        .lock()
        .expect("routes")
        .remove("/files/demo-1.0-py3-none-any.whl");
    fs::remove_dir_all(world.path("cache")).expect("delete cache");
    world.install("two", &["--conda", "extra"]);
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        ["demo-1.0-py3-none-any.whl", "extra-1.0-0.conda"]
    );
}

#[test]
fn a_wheel_that_requires_a_moved_conda_package_is_checked() {
    let lib = |version| pkg("lib", version).pypi_name("lib-on-pypi");
    let world = World::new(&[python(), lib("1.0")], &[lib("2.0")]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    for (name, requires) in [
        ("needs-lib", "lib-on-pypi>=1"),
        ("tests-with-lib", "lib-on-pypi>=1 ; extra == \"dev\""),
    ] {
        publish_wheels(&routes, name, &["1.0"], &[requires]);
        world.add_base_wheel(&address, name, &[requires]);
    }
    let check = world.install("one", &["--conda", "lib >=2"]);
    assert_eq!(
        check.doc["environments"][0]["packages"],
        json!(["lib", "needs-lib", "tests-with-lib"])
    );
}

#[test]
fn scenario_an_install_replaces_a_wheel_of_the_base() {
    let demo = pkg("demo", "0.9").pypi_name("demo");
    let world = World::new(&[python()], &[demo, pkg("user", "1.0").depends(&["demo"])]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    world.add_base_wheel(&address, "demo", &[]);
    passed(world.plan("one", &["--conda", "user"]));
    passed(world.build("one"));
    let lock = passed(world.lock("one"));
    let warning =
        format!("`demo` goes to a lower major version in `default` ({PLATFORM}): 1.0 -> 0.9");
    let moved = &lock.doc["moved"];
    assert_eq!(moved.as_array().map(Vec::len), Some(1), "{moved}");
    assert_eq!(moved[0]["to_ecosystem"], "conda");
    assert_eq!(moved[0]["warning"], warning);
    for line in [
        format!(
            "moved pypi base package `demo` in `default` ({PLATFORM}): 1.0 -> 0.9 of conda `demo`, needed by user\n"
        ),
        format!("warning: {warning}\n"),
    ] {
        assert!(lock.stderr.contains(&line), "{}", lock.stderr);
    }
}

#[test]
fn a_conda_package_with_a_dist_info_without_a_record_is_installed() {
    let mut owner = pkg("vtk-base", "1.0");
    owner.files.push((
        "lib/python3.12/site-packages/vtk-1.0.dist-info/METADATA".to_string(),
        "Name: vtk\n".to_string(),
    ));
    let world = World::new(&base(), &[owner, pkg("vtk", "1.0").depends(&["vtk-base"])]);
    let check = world.install("one", &["--conda", "vtk"]);
    assert_eq!(
        check.doc["environments"][0]["packages"],
        json!(["vtk", "vtk-base"])
    );
}

#[test]
fn the_archive_of_a_build_is_readable_with_each_mode_that_the_build_gave() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo"]));
    passed(world.build("one"));
    let out = world.install_dir("one").join("build/out");
    set_mode(&out.join("r-demo-0.1-0.conda"), 0o600);
    passed(world.lock("one"));
    passed(world.check("one"));
    passed(world.activate("one"));
    let archive = world.path("project/gen-1/custom-pkgs/default/r-demo-0.1-0.conda");
    assert_eq!(fs::metadata(archive).expect("stat").mode() & 0o777, 0o644);
}

#[test]
fn a_file_of_a_build_that_is_too_large_is_refused_before_the_copy() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo"]));
    let install = world.install_dir("one");
    // A sparse file, thus the test uses no disk.
    fs::File::create(install.join("build/out/r-demo-0.1-0.conda"))
        .and_then(|file| file.set_len((1 << 30) + 1))
        .expect("make the file");
    let run = world.lock("one");
    let message = refused(&run, 1);
    assert!(message.contains("more than 1073741824 bytes"), "{message}");
    assert_eq!(names(&install.join("built")), [] as [&str; 0]);
}

#[test]
fn the_input_of_the_build_has_no_credential() {
    let world = World::new(&base(), &[]);
    let address = serve(&Routes::default());
    world.write_config(&format!(
        "r2_channel = \"http://alice:s3cret@{address}/own\""
    ));
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo"]));
    let input = world.install_dir("one").join("build/in");
    let text: String = snapshot(&input)
        .keys()
        .map(|path| fs::read_to_string(path).expect("read input"))
        .collect();
    assert!(text.contains(&format!("http://{address}/own")), "{text}");
    assert!(
        !text.contains("s3cret") && !text.contains("alice"),
        "{text}"
    );
    assert_eq!(
        fs::metadata(&input).expect("stat").permissions().mode() & 0o777,
        0o755
    );
    let plan = world.text("project/.install-one/plan.json");
    assert!(plan.contains(&format!("http://{address}/own")), "{plan}");
    assert!(
        !plan.contains("s3cret") && !plan.contains("alice"),
        "{plan}"
    );
}

/// The project `one` with a program that runs `code`: `$prefix` is its prefix, and `$outside` is a shut
/// folder that the check must not touch.
fn world_with_code(code: &str, more: &[&str]) -> World {
    let world = World::new(&base(), &[]);
    let outside = world.path("outside");
    let program = format!(
        "#!/bin/sh\nprefix=$(cd \"$(dirname \"$0\")/..\" && pwd)\noutside='{}'\n{code}\n",
        outside.display()
    );
    world.publish("forge", &pkg("shuts", "1.0").program(&program));
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    passed(world.plan("one", &[&["--conda", "shuts"], more].concat()));
    passed(world.build("one"));
    passed(world.lock("one"));
    write_file(&outside.join("in/file"), "1\n");
    for path in ["in/file", "in", ""] {
        set_mode(&outside.join(path), 0o555);
    }
    let forbidden = fs::write(outside.join("new"), "");
    assert!(
        forbidden.is_err(),
        "root ignores the modes: run the tests as another user"
    );
    world
}

/// The modes and the content of the folder `$outside`. It is open after this call, thus a failed
/// assertion leaves no folder that nobody can delete.
fn outside_of(world: &World) -> (Vec<u32>, Vec<String>) {
    let outside = world.path("outside");
    let paths = ["", "in", "in/file"].map(|path| outside.join(path));
    let modes = paths.iter().filter_map(|path| fs::metadata(path).ok());
    let modes = modes.map(|of| of.permissions().mode() & 0o777).collect();
    set_mode(&outside, 0o755);
    set_mode(&outside.join("in"), 0o755);
    (modes, names(&outside.join("in")))
}

fn untouched() -> (Vec<u32>, Vec<String>) {
    (vec![0o555; 3], vec!["file".to_string()])
}

const BROKEN: [&str; 1] = ["bin/shuts (package `shuts`)"];

/// Code of a package can shut the folders that it writes, and the prefix.
fn check_clears_the_prefix_after(shut: &str) {
    const MAKE: &str = r#"mkdir -p "$prefix/shut/in"; echo 1 > "$prefix/shut/in/file""#;
    for (end, is_broken) in [("exit 0", false), ("kill -9 $$", true)] {
        let world = world_with_code(&format!("{MAKE}\n{shut}\n{end}"), &[]);
        // The second run gets the same place, as the next environment does.
        let runs = [world.check("one"), world.check("one")];
        assert_eq!(outside_of(&world), untouched());
        for run in runs {
            if is_broken {
                assert_eq!(failed_targets(&run), BROKEN);
            } else {
                passed(run);
            }
        }
        let env = world.path("env");
        assert_eq!(names(&env), [] as [&str; 0]);
        let mode = fs::metadata(&env).expect("stat").permissions().mode();
        assert_eq!(mode & 0o700, 0o700);
    }
}

#[test]
fn the_check_clears_a_read_only_folder() {
    check_clears_the_prefix_after(r#"chmod 0555 "$prefix/shut/in" "$prefix/shut""#);
}

#[test]
fn the_check_clears_a_folder_without_permissions() {
    check_clears_the_prefix_after(r#"chmod 0000 "$prefix/shut/in"; chmod 0000 "$prefix/shut""#);
}

#[test]
fn the_check_clears_a_folder_that_nobody_can_list() {
    check_clears_the_prefix_after(r#"chmod 0333 "$prefix/shut/in""#);
}

/// Longer than the longest path that a system call takes.
#[test]
fn the_check_clears_a_path_without_a_limit() {
    check_clears_the_prefix_after(
        r#"name=$(printf '%0200d' 0); cd "$prefix/shut"
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
  mkdir "$name" && cd -P "$name" 2>/dev/null
done"#,
    );
}

#[test]
fn the_check_deletes_nothing_when_the_code_replaces_the_prefix() {
    const REPLACE: &str = r#"mv "$prefix" "$prefix.old"; ln -s "$outside" "$prefix""#;
    let world = world_with_code(REPLACE, &[]);
    let run = world.check("one");
    assert_eq!(outside_of(&world), untouched());
    let message = refused(&run, 1);
    assert!(message.contains("is not a folder any more"), "{message}");

    let world = world_with_code(&format!("{REPLACE}\nkill -9 $$"), &[]);
    let run = world.check("one");
    assert_eq!(outside_of(&world), untouched());
    assert_eq!(failed_targets(&run), BROKEN);
}

#[test]
fn a_failed_check_stays_when_the_next_environment_has_no_place() {
    let code = r#"mkdir -p "$prefix-tools"; chmod 0000 "$prefix-tools"; kill -9 $$"#;
    let world = world_with_code(code, &["--tool", "seqkit"]);
    let run = world.check("one");
    outside_of(&world);
    set_mode(&world.path("env-tools"), 0o755);
    assert_eq!(failed_targets(&run), BROKEN);
    let warning = "warning: the check stopped before its end: ";
    let warning = run.stderr.lines().find(|line| line.starts_with(warning));
    assert!(
        warning.is_some_and(|of| of.contains("env-tools")),
        "{}",
        run.stderr
    );
}

#[test]
fn the_check_clears_a_read_only_prefix() {
    check_clears_the_prefix_after(r#"chmod 0555 "$prefix""#);
}

#[test]
fn the_check_clears_a_prefix_without_permissions() {
    check_clears_the_prefix_after(r#"chmod 0000 "$prefix""#);
}

#[test]
fn the_check_opens_a_prefix_that_the_code_made_empty() {
    check_clears_the_prefix_after(
        r#"mkdir "$prefix.old-$$"; mv "${prefix:?}"/* "$prefix.old-$$"; chmod 0555 "$prefix""#,
    );
}

#[test]
fn the_check_clears_a_link_and_not_its_target() {
    check_clears_the_prefix_after(
        r#"ln "$outside/in/file" "$prefix/shut/hard"; ln -s "$outside" "$prefix/link"; ln -s "$outside" "$prefix/shut/link"; chmod 0555 "$prefix/shut""#,
    );
}

#[test]
fn the_input_folder_of_a_build_can_have_special_characters() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    passed(world.plan("one", &["--cran", "demo"]));
    let mut wrong = Vec::new();
    for name in ["a b", "a#b", "a?b", "a%41b"] {
        let input = world.path(name);
        fs::rename(world.install_dir("one").join("build/in"), &input).expect("move the input");
        let out = world.install_dir("one").join("build/out");
        passed(world.step(
            "build",
            &[
                "--in".into(),
                input.clone().into(),
                "--out".into(),
                out.into(),
            ],
        ));
        let args = world.text("build.args");
        let channels: Vec<PathBuf> = args
            .lines()
            .filter(|line| line.starts_with("file://"))
            .map(|line| url::Url::parse(line).expect("parse URL"))
            .map(|url| url.to_file_path().expect("a local path"))
            .filter(|path| !path.starts_with(world.path("forge")))
            .collect();
        assert!(!channels.is_empty(), "{args}");
        let is_found =
            |of: &PathBuf| of.starts_with(&input) && of.join("noarch/repodata.json").exists();
        if !channels.iter().all(is_found) {
            wrong.push((name, channels));
        }
        fs::rename(&input, world.install_dir("one").join("build/in")).expect("move back");
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

fn for_our_r(package: Pkg) -> Pkg {
    let mut package = package.origin("the channel");
    package.depends.push(format!("r-base {OUR_R}"));
    package
}

/// A project with the commit `r-dep` 1.0 of GitHub, and the digest of its archive.
fn project_with_a_commit(forge: &[Pkg]) -> (World, String) {
    let world = World::new(&r_base(), forge);
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0").origin("the commit")],
    );
    world.install("one", &["--github", "me/dep"]);
    let digest = archive_digest(&world, "gen-1/custom-pkgs/default/r-dep-1.0-0.conda");
    (world, digest)
}

#[test]
fn a_commit_stays_when_the_solver_takes_an_older_package_than_the_recipe() {
    for in_channel in [true, false] {
        let mut forge = vec![
            for_our_r(pkg("r-through", "1.0").depends(&["r-dep"])),
            for_our_r(pkg("r-through", "3.0").depends(&["r-dep >=2.0"])),
        ];
        if in_channel {
            forge.extend(["1.0", "3.0"].map(|version| for_our_r(pkg("r-dep", version))));
        }
        let (world, commit) = project_with_a_commit(&forge);
        write_recipes(
            &world,
            &[
                recipe(
                    "r-demo",
                    "1.0",
                    Some("cran"),
                    &["r-through"],
                    &["r-through"],
                ),
                recipe("r-dep", "3.0", None, &[], &[]),
                recipe("r-through", "3.0", None, &["r-dep >=2.0"], &["r-dep >=2.0"]),
            ],
        );
        world.install("two", &["--cran", "demo"]);
        let archive = "gen-2/custom-pkgs/default/r-dep-1.0-0.conda";
        assert_eq!(archive_digest(&world, archive), commit, "{in_channel}");
        let host = host_of(&world, "r-demo");
        assert!(host.iter().any(|of| of == "r-dep 1.0"), "{host:?}");
    }
}

#[test]
fn a_commit_that_only_the_chain_of_a_host_does_not_permit_stays() {
    let (world, commit) = project_with_a_commit(&[
        for_our_r(pkg("r-dep", "1.0")),
        for_our_r(pkg("r-dep", "2.0")),
        for_our_r(pkg("r-headers", "1.0").depends(&["r-dep >=2.0"])),
    ]);
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-dep", "2.0", None, &[], &[]),
            recipe("r-headers", "1.0", None, &["r-dep >=2.0"], &["r-dep >=2.0"]),
        ],
    );
    world.install("two", &["--cran", "demo"]);
    let archive = "gen-2/custom-pkgs/default/r-dep-1.0-0.conda";
    assert_eq!(archive_digest(&world, archive), commit);
}

#[test]
fn a_build_comes_after_a_build_that_a_package_that_leaves_needs() {
    let world = World::new(&r_base(), &[for_our_r(pkg("r-zdep", "1.0"))]);
    let report = |version| {
        [
            ("r-demo", version, "arch", json!("cran")),
            ("r-dep", "1.0", "noarch", json!(null)),
            ("r-zdep", version, "noarch", json!("cran")),
        ]
    };
    world.builds(
        &report("1.0"),
        &[
            pkg("r-demo", "1.0").arch().depends(&["r-dep"]),
            pkg("r-dep", "1.0").depends(&["r-zdep"]),
            pkg("r-zdep", "1.0"),
        ],
    );
    world.install("one", &["--build", "--cran", "demo", "--cran", "zdep"]);
    world.builds(
        &report("2.0"),
        &[pkg("r-demo", "2.0").arch(), pkg("r-zdep", "2.0")],
    );
    world.set_report("r-demo", "requirements", linking(&["r-dep"]));
    let plan = passed(world.plan("two", &["--cran", "demo", "--cran", "zdep"]));
    assert_eq!(built(&plan), ["r-zdep", "r-demo"]);
}

#[test]
fn a_version_that_the_build_does_not_get_makes_no_cycle() {
    let mut base = r_base();
    base.push(pkg("r-zdep", "1.0"));
    base.push(pkg("r-headers", "1.0").depends(&["r-zdep"]));
    let world = World::new(&base, &[for_our_r(pkg("r-headers", "2.0"))]);
    world.builds(
        &[
            ("r-headers", "2.0", "arch", json!(null)),
            ("r-zdep", "2.0", "arch", json!("cran")),
        ],
        &[pkg("r-zdep", "2.0").arch()],
    );
    world.set_report("r-zdep", "requirements", linking(&["r-headers >=2.0"]));
    let plan = passed(world.plan("one", &["--cran", "zdep"]));
    assert_eq!(built(&plan), ["r-zdep"]);
}

#[test]
fn a_package_of_a_channel_with_a_looser_requirement_than_cran_gets_no_old_dependency() {
    // conda normalizes `1.02` to `1.2`.
    for version in ["1.0", "1.02"] {
        let mut loose = demo(OUR_R, &["r-lib"]);
        loose.version = version.to_string();
        let world = World::new(&r_base(), &[loose, for_our_r(pkg("r-lib", "2.0"))]);
        world.builds(
            &[
                ("r-demo", version, "noarch", json!("cran")),
                ("r-lib", "2.0", "noarch", json!(null)),
            ],
            &[
                pkg("r-demo", version).depends(&["r-lib >=2.0"]),
                pkg("r-lib", "2.0"),
            ],
        );
        world.set_report("r-lib", "requirements", linking(&[]));
        passed(world.plan("one", &["--cran", "demo"]));
        let locked = world.locked(&world.planned("one"), "default");
        assert!(locked.iter().any(|of| of == "r-lib 2.0"), "{locked:?}");
    }
}

#[test]
fn a_locked_version_with_a_leading_zero_is_the_one_of_the_base() {
    let mut base = r_base();
    base.push(pkg("r-dated", "2026.03.11"));
    let world = World::new(&base, &[]);
    world.builds(
        &[
            ("r-dated", "2026.03.11", "locked", json!(null)),
            ("r-demo", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-demo", "1.0").depends(&["r-dated"])],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
}

#[test]
fn a_commit_that_a_request_does_not_permit_is_not_replaced_by_the_same_version_of_a_channel() {
    let world = World::new(
        &r_base(),
        &[for_our_r(pkg("r-dep", "1.0")), pkg("r-lib", "2.0")],
    );
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0")
            .depends(&["r-lib <2.0"])
            .origin("the commit")],
    );
    world.install("one", &["--github", "me/dep"]);
    let run = world.plan("two", &["--conda", "r-lib >=2.0"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["outcome"], "conflict");
}

/// The requests of the project that the chain of a conflict names.
fn requests_of_the_chain(run: &JsonRun) -> Vec<String> {
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let chain = run.doc["conflict"]["chain"].as_array().expect("chain");
    let links = chain.iter().filter(|link| link["source"] == "project");
    let text = |link: &Value, field: &str| link[field].as_str().expect("text").to_string();
    links
        .map(|link| format!("{} {}", text(link, "name"), text(link, "specifier")))
        .collect()
}

/// The channels of `[default]` become `first` and `forge`, with these versions of `r-dep`.
fn publish_dep_in_two_channels(world: &World, first: &[&str], forge: &[&str]) {
    hide_behind_first(world, "forge");
    for (channel, versions) in [("first", first), ("forge", forge)] {
        for version in versions {
            world.publish(channel, &pkg("r-dep", version).origin("the channel"));
        }
    }
}

/// The channels of the environment of `channel` become `first`, which is empty, and `channel`.
fn hide_behind_first(world: &World, channel: &str) {
    for subdir in ["noarch", PLATFORM] {
        world.write_index("first", subdir, serde_json::Map::new());
    }
    let config = world.text("channels.toml");
    let only = format!("[\"{}\"]", world.url(channel));
    let both = format!("[\"{}\", \"{}\"]", world.url("first"), world.url(channel));
    write_file(
        &world.path("channels.toml"),
        config.replacen(&only, &both, 1),
    );
}

/// `r-new` needs `r-dep >=2.0`. The chain has the request of the commit, and the hint names it,
/// exactly when the same project without this request can have `r-new`.
#[test]
fn a_chain_has_the_request_of_a_commit_that_the_project_keeps() {
    for (first, forge, is_possible_without) in [
        (&[][..], &["2.0"][..], true),
        (&[], &[], false),
        (&[], &["1.0", "2.0"], true),
        (&["1.0"], &["2.0"], true),
        (&["2.0"], &["1.0", "3.0"], true),
        // The first channel with the package hides the other one.
        (&["1.5"], &["2.0"], false),
        (&["1.0", "1.5"], &["2.0"], false),
    ] {
        let case = format!("{first:?}, {forge:?}");
        let world = World::new(&r_base(), &[pkg("r-new", "1.0").depends(&["r-dep >=2.0"])]);
        publish_dep_in_two_channels(&world, first, forge);
        world.builds(
            &[("r-dep", "1.0", "noarch", json!("github"))],
            &[pkg("r-dep", "1.0").origin("the commit")],
        );
        world.install("one", &["--github", "me/dep"]);
        let plan = world.plan("two", &["--conda", "r-new"]);
        let expected = match is_possible_without {
            true => &["r-dep ==1.0", "r-new *"][..],
            false => &["r-new *"],
        };
        assert_eq!(requests_of_the_chain(&plan), expected, "{case}");
        let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
        for part in ["`r-dep ==1.0`", "`[envs.<name>.dependencies]`"] {
            assert_eq!(hint.contains(part), is_possible_without, "{case}: {hint}");
        }

        let project = world.text("project/gen-1/project.toml");
        let without = project.lines().filter(|line| !line.contains("r-dep"));
        let obeyed: Vec<&str> = without
            .chain(["[envs.old.dependencies]", "r-dep = \"==1.0\""])
            .collect();
        write_file(&world.path("project/gen-1/project.toml"), obeyed.join("\n"));
        if !is_possible_without {
            let run = world.plan("three", &["--conda", "r-new"]);
            assert_eq!(requests_of_the_chain(&run), ["r-new *"], "{case}");
            continue;
        }
        world.install("three", &["--conda", "r-new"]);
        let locked = world.locked("gen-2/project.lock", "default");
        assert_has(&locked, &["r-dep 2.0", "r-new 1.0"]);
        assert_has(&world.locked("gen-2/envs/old.lock", "old"), &["r-dep 1.0"]);
    }
}

/// The request of a build of CRAN permits the newer version of the second channel. Thus the request
/// is not in the chain.
#[test]
fn a_chain_does_not_have_the_request_of_a_build_that_permits_the_newer_version() {
    let world = World::new(
        &r_base(),
        &[
            pkg("top-new", "1.0").depends(&["r-dep >=2.0"]),
            pkg("top-old", "1.0").depends(&["r-dep <2.0"]),
        ],
    );
    publish_dep_in_two_channels(&world, &["0.9"], &["2.0"]);
    write_recipes(&world, &[recipe("r-dep", "1.0", Some("cran"), &[], &[])]);
    world.install("one", &["--build", "--cran", "dep"]);
    let project = world.text("project/gen-1/project.toml");
    assert!(project.contains("r-dep = \">=1.0\""), "{project}");
    let plan = world.plan("two", &["--conda", "top-new", "--conda", "top-old"]);
    assert_eq!(requests_of_the_chain(&plan), ["top-new *", "top-old *"]);
}

#[test]
fn another_build_of_a_package_of_a_channel_can_replace_the_one_of_the_project() {
    let of_lib = |build, need: &str| pkg("app-tool", "1.0").depends(&[need]).build(build);
    let world = World::new(
        &r_base(),
        &[
            of_lib("old_0", "r-lib <2.0"),
            of_lib("new_0", "r-lib >=2.0"),
            pkg("r-lib", "2.0"),
        ],
    );
    world.install(
        "one",
        &["--conda", "app-tool ==1.0", "--conda", "r-lib <2.0"],
    );
    assert!(world.text("project/gen-1/project.lock").contains("old_0"));
    passed(world.plan("two", &["--conda", "r-lib >=2.0"]));
    let lock = world.text(&format!("project/{}", world.planned("two")));
    assert!(lock.contains("app-tool-1.0-new_0"), "{lock}");
}

#[test]
fn a_recipe_of_another_version_than_the_lock_changes_no_build() {
    let mut base = r_base();
    base.push(pkg("r-low", "1.0"));
    let world = World::new(
        &base,
        &[
            demo(OUR_R, &["r-dep"]),
            for_our_r(pkg("r-dep", "1.0").depends(&["r-low"])),
            for_our_r(pkg("r-low", "2.0")),
        ],
    );
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-dep"], &["r-dep"]),
            recipe("r-dep", "2.0", None, &["r-low >=2.0"], &["r-low >=2.0"]),
            recipe("r-low", "2.0", None, &[], &[]),
            recipe("r-other", "1.0", Some("cran"), &["r-low"], &["r-low"]),
        ],
    );
    world.install("one", &["--cran", "demo", "--cran", "other"]);
    let locked = world.locked("gen-1/project.lock", "default");
    assert!(locked.iter().any(|of| of == "r-low 1.0"), "{locked:?}");
    let host = host_of(&world, "r-other");
    assert!(host.iter().any(|of| of == "r-low 1.0"), "{host:?}");
}

#[test]
fn a_build_comes_after_a_build_that_a_package_of_a_channel_that_leaves_needs() {
    let world = World::new(
        &r_base(),
        &[
            for_our_r(pkg("r-dep", "1.0").depends(&["r-zdep"])),
            for_our_r(pkg("r-zdep", "1.0")),
        ],
    );
    let dep = || recipe("r-dep", "1.0", None, &["r-zdep"], &["r-zdep"]);
    let demo = |version, run| recipe("r-demo", version, Some("cran"), &["r-dep"], run);
    let zdep = |version, root| recipe("r-zdep", version, root, &[], &[]);
    let first = [demo("1.0", &["r-dep"]), dep(), zdep("1.0", None)];
    write_recipes(&world, &first);
    world.install("one", &["--cran", "demo"]);
    let second = [demo("2.0", &[]), dep(), zdep("2.0", Some("cran"))];
    write_recipes(&world, &second);
    world.install("two", &["--cran", "demo", "--cran", "zdep"]);
    let host = host_of(&world, "r-demo");
    assert!(host.iter().any(|of| of == "r-zdep 2.0"), "{host:?}");
}

#[test]
fn a_dependency_that_the_project_built_goes_to_no_older_version_when_a_channel_has_its_version() {
    let world = World::new(
        &r_base(),
        &[for_our_r(pkg("r-dep", "0.9")), pkg("r-lib", "2.0")],
    );
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-dep >=1.0"], &["r-dep"]),
            recipe("r-dep", "1.0", None, &["r-lib"], &["r-lib <2.0"]),
        ],
    );
    world.install("one", &["--build", "--cran", "demo"]);
    let locked = world.locked("gen-1/project.lock", "default");
    assert!(locked.iter().any(|of| of == "r-dep 1.0"), "{locked:?}");
    let archive = "custom-pkgs/default/r-dep-1.0-0.conda";
    let own = archive_digest(&world, &format!("gen-1/{archive}"));
    world.publish("forge", &for_our_r(pkg("r-dep", "1.0")));
    world.publish("forge", &pkg("r-more", "1.0"));
    world.install("two", &["--conda", "r-more"]);
    assert_eq!(archive_digest(&world, &format!("gen-2/{archive}")), own);
    let plan = world.plan("three", &["--conda", "r-lib >=2.0"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().expect("a hint");
    assert!(hint.contains("`--conda r-dep`"), "{hint}");
    world.install("four", &["--conda", "r-lib >=2.0", "--conda", "r-dep"]);
    let locked = world.locked("gen-3/project.lock", "default");
    assert_has(&locked, &["r-dep 1.0", "r-lib 2.0"]);
}

#[test]
fn a_hint_names_no_package_that_the_install_requests() {
    let world = World::new(&r_base(), &[pkg("r-lib", "1.0"), pkg("r-lib", "2.0")]);
    let needs = &["r-lib <2.0"][..];
    let of_cran = |name| recipe(name, "1.0", Some("cran"), needs, needs);
    write_recipes(&world, &[of_cran("r-dep"), of_cran("r-more")]);
    world.install("one", &["--build", "--cran", "dep", "--cran", "more"]);
    for name in ["r-dep", "r-more"] {
        world.publish("forge", &for_our_r(pkg(name, "1.0")));
    }
    let requests = ["--conda", "r-lib >=2.0", "--conda", "r-more"];
    let plan = world.plan("two", &requests);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().expect("a hint");
    assert!(hint.contains("add `--conda r-dep` to"), "{hint}");
}

/// The package of the channel solves the conflict, and a build needs the one of the project.
#[test]
fn a_request_that_stops_a_build_is_no_hint() {
    let forge = [
        pkg("r-lib", "1.0"),
        pkg("r-lib", "2.0"),
        for_our_r(pkg("r-dep", "1.0")),
    ];
    let world = World::new(&r_base(), &forge);
    let needs = &["r-lib <2.0"][..];
    let dep = || recipe("r-dep", "2.0", None, needs, needs);
    let more = recipe("r-more", "1.0", Some("cran"), &["r-dep"], &["r-dep"]);
    write_recipes(&world, &[more, dep()]);
    world.install("one", &["--build", "--cran", "more"]);
    let demo = recipe("r-demo", "1.0", Some("cran"), &["r-dep >=2.0"], &[]);
    write_recipes(&world, &[demo, dep()]);
    let plan = world.plan("two", &["--cran", "demo", "--conda", "r-lib >=2.0"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(!hint.contains("--conda r-dep"), "{hint}");
}

/// A channel has the package that the project built, and it does not solve the conflict.
#[test]
fn a_conflict_that_no_package_of_a_channel_solves_has_no_hint_for_one() {
    let world = World::new(&r_base(), &[pkg("r-lib", "1.0"), pkg("r-lib", "2.0")]);
    let needs = &["r-lib <2.0"][..];
    write_recipes(
        &world,
        &[recipe("r-dep", "1.0", Some("cran"), needs, needs)],
    );
    world.install("one", &["--build", "--cran", "dep"]);
    world.publish("forge", &for_our_r(pkg("r-dep", "1.0").depends(needs)));
    let plan = world.plan("two", &["--conda", "r-lib >=2.0"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(!hint.contains("--conda"), "{hint}");
}

/// The base of the project has a new version, which the package that the project built does not permit.
#[test]
fn a_conflict_of_default_has_no_hint_for_an_install_into_a_named_environment() {
    let world = World::new(&r_base(), &[pkg("tiny", "1.0")]);
    let needs = &["r-lib <2.0"][..];
    let dep = recipe("r-dep", "1.0", Some("cran"), needs, needs);
    write_recipes(&world, &[dep]);
    world.install("one", &["--build", "--cran", "dep"]);
    world.publish("forge", &for_our_r(pkg("r-dep", "1.0")));
    let mut base = r_base();
    base.retain(|of| of.name != "r-lib");
    base.push(pkg("r-lib", "2.0"));
    world.set_base(&base, &[pkg("base-tool", "1.0")]);
    world.withdraw("forge", &pkg("r-lib", "1.0"));
    for (id, environment, is_hint) in [("a", &[][..], true), ("b", &["--env", "x"][..], false)] {
        let requests = [&["--conda", "tiny"][..], environment].concat();
        let plan = world.plan(id, &requests);
        assert_eq!(plan.code, 3, "{}", plan.doc);
        assert_eq!(plan.doc["conflict"]["root"]["environment"], "default");
        let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
        assert_eq!(hint.contains("add `--conda r-dep` to"), is_hint, "{hint}");
    }
}

/// The package of the channel solves the conflict, and then no build can be the first one.
#[test]
fn an_install_with_builds_in_a_cycle_is_no_hint() {
    for in_cycle in [false, true] {
        let world = World::new(&r_base(), &[pkg("r-lib", "2.0")]);
        let needs = &["r-lib <2.0"][..];
        let dep = || recipe("r-dep", "1.0", Some("cran"), needs, needs);
        write_recipes(&world, &[dep()]);
        world.install("one", &["--build", "--cran", "dep"]);
        world.publish("forge", &for_our_r(pkg("r-dep", "1.0")));
        let of_other = if in_cycle { &["r-demo"][..] } else { &[] };
        let recipes = [
            recipe("r-demo", "1.0", Some("cran"), &["r-other"], &[]),
            recipe("r-other", "1.0", None, of_other, &[]),
        ];
        write_recipes(&world, &recipes);
        let plan = world.plan("two", &["--cran", "demo", "--conda", "r-lib >=2.0"]);
        assert_eq!(plan.code, 3, "{}", plan.doc);
        let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
        assert_eq!(hint.contains("`--conda r-dep`"), !in_cycle, "{hint}");
    }
}

#[test]
fn a_package_that_only_a_recipe_of_another_version_needs_changes_no_build() {
    let mut base = r_base();
    base.push(pkg("r-low", "1.0"));
    let world = World::new(
        &base,
        &[
            demo(OUR_R, &["r-dep"]),
            for_our_r(pkg("r-dep", "1.0")),
            for_our_r(pkg("r-low", "2.0")),
        ],
    );
    let same = |name, version, root, needs| recipe(name, version, root, needs, needs);
    write_recipes(
        &world,
        &[
            same("r-demo", "1.0", Some("cran"), &["r-dep"]),
            same("r-dep", "2.0", None, &["r-new"]),
            same("r-low", "2.0", None, &[]),
            same("r-new", "1.0", None, &["r-low >=2.0"]),
            same("r-other", "1.0", Some("cran"), &["r-low"]),
        ],
    );
    world.install("one", &["--cran", "demo", "--cran", "other"]);
    let host = host_of(&world, "r-other");
    assert!(host.iter().any(|of| of == "r-low 1.0"), "{host:?}");
}

#[test]
fn a_package_that_the_build_gets_in_a_newer_version_has_its_needs_in_the_build() {
    let mut base = r_base();
    base.push(pkg("r-low", "1.0"));
    base.push(pkg("r-headers", "1.0").depends(&["r-low"]));
    base.push(pkg("r-tool", "1.0"));
    let world = World::new(
        &base,
        &[
            for_our_r(pkg("r-headers", "2.0").depends(&["r-low >=2.0"])),
            for_our_r(pkg("r-low", "2.0")),
            for_our_r(pkg("r-tool", "2.0")),
        ],
    );
    let need = &["r-low >=2.0"][..];
    let host = &["r-low >=2.0", "r-tool >=2.0"][..];
    write_recipes(
        &world,
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers >=2.0", "r-tool"],
                &[],
            ),
            recipe("r-headers", "2.0", None, host, need),
            recipe("r-low", "2.0", None, &[], &[]),
            recipe("r-tool", "2.0", None, &[], &[]),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    let host = host_of(&world, "r-demo");
    let locked = world.locked("gen-1/project.lock", "default");
    // Nobody builds `r-headers`, thus its `host` does not count.
    assert!(host.iter().any(|of| of == "r-tool 1.0"), "{host:?}");
    for name in ["r-headers", "r-low"] {
        assert!(host.contains(&format!("{name} 2.0")), "{name}: {host:?}");
        assert!(
            locked.contains(&format!("{name} 1.0")),
            "{name}: {locked:?}"
        );
    }
}

/// The base has `r-low` 1.0, and the channel has the version 2.0 and `more`.
fn world_with_two_lows(more: &[Pkg]) -> World {
    let mut base = r_base();
    base.push(pkg("r-low", "1.0"));
    let mut forge = vec![for_our_r(pkg("r-low", "2.0"))];
    forge.extend(more.iter().cloned().map(for_our_r));
    World::new(&base, &forge)
}

fn assert_has(packages: &[String], wanted: &[&str]) {
    for of in wanted {
        assert!(packages.iter().any(|has| has == of), "{of}: {packages:?}");
    }
}

#[test]
fn a_build_sees_the_version_of_the_project_when_a_channel_has_an_older_package_than_its_recipe() {
    let world = world_with_two_lows(&[
        pkg("r-headers", "2.0").depends(&["r-x"]),
        pkg("r-x", "1.0").depends(&["r-low"]),
    ]);
    write_recipes(
        &world,
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-low"],
                &["r-low"],
            ),
            recipe("r-headers", "2.0", None, &["r-x"], &["r-x"]),
            recipe("r-low", "2.0", None, &[], &[]),
            recipe("r-x", "2.0", None, &["r-low >=2.0"], &["r-low >=2.0"]),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["r-low 1.0"],
    );
    let host = host_of(&world, "r-demo");
    assert_has(&host, &["r-headers 2.0", "r-x 1.0", "r-low 1.0"]);
}

/// The newest package of a channel needs another `r-low` than the project has, and an older one
/// does not. The solver prefers the newest one.
#[test]
fn a_build_sees_the_version_of_the_project_when_an_older_package_of_a_channel_permits_it() {
    let world = world_with_two_lows(&[
        pkg("r-headers", "2.0").depends(&["r-low"]),
        pkg("r-headers", "3.0").depends(&["r-low >=2.0"]),
    ]);
    write_recipes(
        &world,
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-low"],
                &["r-low"],
            ),
            recipe("r-headers", "3.0", None, &["r-low >=2.0"], &["r-low >=2.0"]),
            recipe("r-low", "2.0", None, &[], &[]),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-headers 2.0", "r-low 1.0"]);
}

/// `r-low` must move, and only the newest `r-dep` needs another `r-tool` too.
#[test]
fn a_build_sees_each_other_version_of_the_project_when_one_must_move() {
    let mut base = r_base();
    base.push(pkg("r-low", "1.0"));
    base.push(pkg("r-tool", "1.0"));
    let each = &["r-low >=2.0", "r-tool >=2.0"][..];
    let forge = [
        pkg("r-low", "2.0"),
        pkg("r-tool", "2.0"),
        pkg("r-dep", "2.0").depends(&["r-low >=2.0", "r-tool"]),
        pkg("r-dep", "3.0").depends(each),
    ];
    let world = World::new(&base, &forge.map(for_our_r));
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-dep >=2.0"], &[]),
            recipe("r-dep", "3.0", None, each, each),
            recipe("r-low", "2.0", None, &[], &[]),
            recipe("r-tool", "2.0", None, &[], &[]),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    let host = host_of(&world, "r-demo");
    assert_has(&host, &["r-dep 2.0", "r-low 2.0", "r-tool 1.0"]);
}

#[test]
fn a_package_of_a_channel_that_only_host_needs_brings_its_needs() {
    let dep = pkg("r-dep", "2.0").depends(&["r-low >=2.0"]);
    let recipes = |version, host, run| {
        [
            recipe("r-demo", version, Some("cran"), host, run),
            recipe("r-dep", "2.0", None, &["r-low >=2.0"], &["r-low >=2.0"]),
            recipe("r-low", "2.0", None, &[], &[]),
        ]
    };
    // An earlier install has the package.
    let world = world_with_two_lows(std::slice::from_ref(&dep));
    write_recipes(&world, &recipes("1.0", &["r-dep"], &["r-dep"]));
    world.install("one", &["--cran", "demo"]);
    write_recipes(&world, &recipes("2.0", &["r-dep >=2.0"], &[]));
    world.install("two", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0", "r-low 2.0"]);
    assert_has(
        &world.locked("gen-2/project.lock", "default"),
        &["r-low 1.0"],
    );

    // A request of the install is for an older version of it.
    let world = world_with_two_lows(&[pkg("r-dep", "1.0"), dep]);
    write_recipes(&world, &recipes("1.0", &["r-dep >=2.0"], &[]));
    world.install("one", &["--cran", "demo", "--conda", "r-dep <2.0"]);
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0", "r-low 2.0"]);
    let locked = world.locked("gen-1/project.lock", "default");
    assert_has(&locked, &["r-dep 1.0", "r-low 1.0"]);
}

#[test]
fn a_package_of_the_project_that_leaves_brings_its_needs_to_the_build() {
    let world = world_with_two_lows(&[]);
    let dep = || recipe("r-dep", "1.0", None, &["r-low >=2.0"], &["r-low >=2.0"]);
    let low = || recipe("r-low", "2.0", None, &[], &[]);
    let demo = |version, run| recipe("r-demo", version, Some("cran"), &["r-dep"], run);
    write_recipes(&world, &[demo("1.0", &["r-dep"]), dep(), low()]);
    world.install("one", &["--cran", "demo"]);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["r-low 2.0"],
    );
    write_recipes(&world, &[demo("2.0", &[]), dep(), low()]);
    world.install("two", &["--cran", "demo"]);
    assert_has(
        &world.locked("gen-2/project.lock", "default"),
        &["r-low 1.0"],
    );
    assert_has(&host_of(&world, "r-demo"), &["r-dep 1.0", "r-low 2.0"]);
}

#[test]
fn a_build_gets_the_newer_package_that_the_project_built_when_the_lock_has_the_one_of_the_base() {
    let mut base = r_base();
    base.push(pkg("r-dep", "1.0"));
    let world = World::new(&base, &[]);
    let dep = || recipe("r-dep", "2.0", None, &[], &[]);
    let demo = |version, run| recipe("r-demo", version, Some("cran"), &["r-dep >=2.0"], run);
    write_recipes(&world, &[demo("1.0", &["r-dep >=2.0"]), dep()]);
    world.install("one", &["--cran", "demo"]);
    write_recipes(&world, &[demo("2.0", &[]), dep()]);
    world.install("two", &["--cran", "demo"]);
    assert_has(
        &world.locked("gen-2/project.lock", "default"),
        &["r-dep 1.0"],
    );
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);
}

/// `r-demo` is before `r-zdep` by name.
#[test]
fn a_build_gets_the_package_that_the_same_install_builds_and_not_a_newer_one_of_a_channel() {
    let world = World::new(&r_base(), &[for_our_r(pkg("r-zdep", "2.0"))]);
    let needs = &["r-zdep"][..];
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), needs, needs),
            recipe("r-zdep", "1.0", Some("github"), &[], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo", "--github", "me/zdep"]));
    assert_eq!(built(&plan), ["r-zdep", "r-demo"]);
    passed(world.build("one"));
    passed(world.lock("one"));
    assert_has(&host_of(&world, "r-demo"), &["r-zdep 1.0"]);
}

/// The generation keeps the version that `r-old` needs, and `rattler-build` gives the package that the
/// install builds to each build.
#[test]
fn a_build_that_permits_the_version_of_the_lock_does_not_get_another_one_of_the_install() {
    for (kept, need) in [("1.0", "r-dep >=2.0"), ("3.0", "r-dep <3.0")] {
        let old = pkg("r-old", "1.0").depends(&[&format!("r-dep =={kept}")]);
        let world = World::new(&r_base(), &[for_our_r(old)]);
        let same = |name, version, root, needs| recipe(name, version, root, needs, needs);
        write_recipes(
            &world,
            &[
                same("r-dep", kept, None, &[]),
                same("r-more", "1.0", Some("cran"), &["r-dep"]),
            ],
        );
        world.install("one", &["--cran", "more"]);
        let any = || recipe("r-any", "1.0", Some("cran"), &["r-dep"], &[]);
        let demo = || recipe("r-demo", "1.0", Some("cran"), &[need], &[]);
        let dep = || same("r-dep", "2.0", None, &[]);
        write_recipes(&world, &[any(), demo(), dep()]);
        let before = snapshot(&world.path("project"));
        let of_two = ["--cran", "any", "--cran", "demo", "--conda", "r-old"];
        let plan = world.plan("two", &of_two);
        let message = refused(&plan, 1);
        for part in [
            "`r-any` 1.0".to_string(),
            format!("`r-dep` {kept}"),
            "builds 2.0".to_string(),
        ] {
            assert!(message.contains(&part), "{part}: {message}");
        }
        assert_eq!(snapshot(&world.path("project")), before);

        write_recipes(&world, &[any(), dep()]);
        world.install("three", &["--cran", "any", "--conda", "r-old"]);
        assert_has(&host_of(&world, "r-any"), &[&format!("r-dep {kept}")]);
        write_recipes(&world, &[demo(), dep()]);
        world.install("four", &["--cran", "demo"]);
        assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);
        let locked = world.locked("gen-3/project.lock", "default");
        assert_has(&locked, &[&format!("r-dep {kept}"), "r-any 1.0"]);
    }
}

/// `lock` solves again, thus it can take another version than the one that `plan` gave to the build.
#[test]
fn a_package_that_a_channel_gets_after_the_plan_does_not_replace_the_one_of_a_build() {
    let world = World::new(&r_base(), &[for_our_r(pkg("r-dep", "1.0"))]);
    let demo = || recipe("r-demo", "1.0", Some("cran"), &["r-dep"], &["r-dep"]);
    let dep = |version| recipe("r-dep", version, None, &[], &[]);
    write_recipes(&world, &[demo(), dep("1.0")]);
    passed(world.plan("one", &["--cran", "demo"]));
    passed(world.build("one"));
    assert_has(&host_of(&world, "r-demo"), &["r-dep 1.0"]);
    world.publish("forge", &for_our_r(pkg("r-dep", "2.0")));
    let lock = world.lock("one");
    let message = refused(&lock, 1);
    let expected = "the build of `r-demo` used `r-dep` 1.0, and the new generation has 2.0";
    assert!(message.contains(expected), "{message}");

    write_recipes(&world, &[demo(), dep("2.0")]);
    world.install("two", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["r-dep 2.0"],
    );
}

/// The archive of `r-demo` needs more than its recipe says.
fn lock_after_a_build_that_adds(
    need: &str,
    host: &str,
    forge: &[Pkg],
    later: &[Pkg],
) -> (World, JsonRun) {
    let mut base = r_base();
    base.push(pkg("r-dep", "1.0"));
    let world = World::new(&base, forge);
    let (host, need) = ([host], [need]);
    let demo = |run| recipe("r-demo", "1.0", Some("cran"), &host, run);
    write_recipes(&world, &[demo(&need)]);
    let archive = world.text("recipes.d/r-demo/recipe.yaml");
    write_recipes(&world, &[demo(&[])]);
    write_file(&world.path("recipes.d/r-demo/recipe.yaml"), archive);
    passed(world.plan("one", &["--cran", "demo"]));
    passed(world.build("one"));
    for package in later {
        world.publish("forge", package);
    }
    let run = world.lock("one");
    (world, run)
}

#[test]
fn an_archive_with_a_pin_that_its_recipe_does_not_have_moves_no_package_of_its_build() {
    let (world, run) =
        lock_after_a_build_that_adds("r-dep >=2.0", "r-dep", &[pkg("r-dep", "2.0")], &[]);
    let message = refused(&run, 1);
    let expected = "the build of `r-demo` used `r-dep` 1.0, and the new generation has 2.0";
    assert!(message.contains(expected), "{message}");
    world.install("two", &["--cran", "demo", "--conda", "r-dep >=2.0"]);
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);
}

/// `plan` gave another version than the one of the lock to the build, because `host` does not permit
/// the one of the lock. It permits the one of the new generation.
#[test]
fn a_package_that_the_plan_moved_for_a_build_is_compared_with_a_lock_that_changed() {
    let (_, run) = lock_after_a_build_that_adds(
        "r-dep >=3.0",
        "r-dep >=2.0",
        &[pkg("r-dep", "2.0")],
        &[pkg("r-dep", "3.0")],
    );
    let message = refused(&run, 1);
    let expected = "the build of `r-demo` used `r-dep` 2.0, and the new generation has 3.0";
    assert!(message.contains(expected), "{message}");
}

#[test]
fn a_build_gets_the_archive_of_the_project_and_not_the_same_version_of_a_channel() {
    let world = World::new(&r_base(), &[]);
    let demo = |version, run| recipe("r-demo", version, Some("cran"), &["r-dep"], run);
    let dep = || recipe("r-dep", "1.0", None, &[], &[]);
    write_recipes(&world, &[demo("1.0", &["r-dep"]), dep()]);
    world.install("one", &["--cran", "demo"]);
    let of_channel = pkg("r-dep", "1.0").build("z");
    world.publish("forge", &for_our_r(of_channel));
    write_recipes(&world, &[demo("2.0", &[]), dep()]);
    passed(world.plan("two", &["--cran", "demo"]));
    assert_eq!(world.given("two", "r-demo", "r-dep"), ["r-dep-1.0-0.conda"]);
}

#[test]
fn a_build_comes_after_a_build_that_only_the_host_of_another_build_needs() {
    let world = World::new(&r_base(), &[]);
    write_recipes(
        &world,
        &[
            recipe("r-a", "1.0", Some("cran"), &["r-b"], &["r-b"]),
            recipe("r-b", "1.0", None, &["r-c"], &[]),
            recipe("r-c", "1.0", None, &[], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "a"]));
    assert_eq!(built(&plan), ["r-c", "r-b", "r-a"]);
}

/// The user asked for another source of `r-dep`, thus a build must not take the old one with no
/// message.
#[test]
fn a_build_does_not_get_a_package_of_the_project_that_a_request_replaces() {
    let world = World::new(&r_base(), &[for_our_r(pkg("r-dep", "1.0"))]);
    let dep = |root| recipe("r-dep", "2.0", root, &[], &[]);
    write_recipes(&world, &[dep(Some("cran"))]);
    world.install("one", &["--cran", "dep"]);
    let demo = recipe("r-demo", "1.0", Some("cran"), &["r-dep >=2.0"], &[]);
    write_recipes(&world, &[demo, dep(None)]);
    let plan = world.plan("two", &["--cran", "demo", "--conda", "r-dep <2.0"]);
    let message = refused(&plan, 1);
    for part in ["cannot build `r-demo` 1.0", "r-dep >=2.0"] {
        assert!(message.contains(part), "{message}");
    }
    world.install("three", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-dep 2.0"]);
}

/// `r-headers` 2.0 of a channel needs `libz >=2.0`, and the base has 1.0.
fn world_with_newer_headers(host_of_headers: &[&str]) -> World {
    let mut base = r_base();
    base.push(pkg("libz", "1.0"));
    let headers = for_our_r(pkg("r-headers", "2.0").depends(&["libz >=2.0"]));
    let world = World::new(&base, &[headers, pkg("libz", "2.0")]);
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-headers", "2.0", None, host_of_headers, &[]),
        ],
    );
    world
}

fn assert_that_headers_come_from_the_channel(world: &World) {
    world.install("one", &["--cran", "demo"]);
    assert_has(&host_of(world, "r-demo"), &["r-headers 2.0", "libz 2.0"]);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["libz 1.0"],
    );
}

#[test]
fn a_package_of_a_channel_that_nothing_can_build_stays_in_host() {
    let world = world_with_newer_headers(&[]);
    world.set_report("r-headers", "unmapped", json!(["cuda"]));
    assert_that_headers_come_from_the_channel(&world);
}

#[test]
fn a_package_of_a_channel_whose_build_needs_the_build_after_it_stays_in_host() {
    assert_that_headers_come_from_the_channel(&world_with_newer_headers(&["r-demo"]));
}

/// As `mvabund` with `r-rcppgsl` of conda-forge, which needs an older GSL than `r-base` has: the
/// build of `mvabund` linked the older one, and the package did not load.
#[test]
fn a_build_links_the_library_of_the_project() {
    let mut base = r_base();
    base.push(pkg("libgsl", "2.8"));
    let headers = for_our_r(pkg("r-headers", "1.0").depends(&["libgsl >=2.7,<2.8"]));
    let other = for_our_r(pkg("r-other", "1.0"));
    let world = World::new(&base, &[headers, other, pkg("libgsl", "2.7")]);
    let host = &["r-headers", "r-other", "libgsl"][..];
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), host, &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-other", "1.0", None, &[], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
    world.install("two", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-headers 1.0", "libgsl 2.8"]);
}

/// As `BayesChange`: no `r-base` has the libraries of the two packages of the channel.
#[test]
fn a_host_without_a_solution_takes_a_package_from_its_recipe() {
    let mut base = r_base();
    base.push(pkg("libgsl", "2.8"));
    let headers = for_our_r(pkg("r-headers", "1.0").depends(&["libgsl >=2.7,<2.8"]));
    let other = for_our_r(pkg("r-other", "1.0").depends(&["libgsl >=2.8"]));
    let world = World::new(&base, &[headers, other, pkg("libgsl", "2.7")]);
    write_recipes(
        &world,
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-other"],
                &[],
            ),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-other", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
}

/// A world whose project has `libgsl` 2.8. The channel has 2.7 and `packages`.
fn world_with_gsl(packages: &[Pkg], recipes: &[Recipe<'_>]) -> World {
    let mut base = r_base();
    base.push(pkg("libgsl", "2.8"));
    let packages = packages.iter().cloned().map(for_our_r);
    let channel: Vec<Pkg> = packages.chain([pkg("libgsl", "2.7")]).collect();
    let world = World::new(&base, &channel);
    write_recipes(&world, recipes);
    world
}

const OLD_GSL: &[&str] = &["libgsl >=2.7,<2.8"];

#[test]
fn a_package_that_only_a_package_of_a_channel_needs_comes_from_its_recipe() {
    let world = world_with_gsl(
        &[
            pkg("r-mid", "1.0").depends(&["r-headers"]),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-mid"], &[]),
            recipe("r-mid", "1.0", None, &[], &["r-headers"]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
    world.install("two", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["r-mid 1.0", "libgsl 2.8"]);
}

/// The build of `r-headers` gets the older library too, through `r-tool`.
#[test]
fn a_build_that_a_host_adds_links_the_library_of_the_project_too() {
    let world = world_with_gsl(
        &[
            pkg("r-headers", "1.0").depends(OLD_GSL),
            pkg("r-tool", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-headers", "1.0", None, &["r-tool"], &["libgsl"]),
            recipe("r-tool", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-tool", "r-headers", "r-demo"]);
}

#[test]
fn a_package_of_a_channel_can_exclude_a_library_that_it_does_not_need() {
    let world = world_with_gsl(
        &[pkg("r-headers", "1.0").constrains(&["libgsl <2.8"])],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers", "libgsl"], &[]),
            recipe("r-headers", "1.0", None, &[], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
}

/// The `host` of `r-demo` has an older `r-other`, which uses the library of the project.
#[test]
fn a_host_with_the_library_of_the_project_keeps_its_packages_when_another_one_changes() {
    let world = world_with_gsl(
        &[
            pkg("r-other", "1.0").depends(&["libgsl >=2.8"]),
            pkg("r-other", "2.0").depends(OLD_GSL),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-other"], &[]),
            recipe("r-second", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-other", "2.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "second"]));
    let names: BTreeSet<&str> = built(&plan).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["r-demo", "r-headers", "r-second"]));
}

/// The recipe of `r-headers` needs `r-demo`, thus nothing can build it before `r-demo`.
#[test]
fn the_message_is_about_the_request_when_no_recipe_can_help() {
    let world = world_with_gsl(
        &[
            pkg("r-headers", "1.0").depends(OLD_GSL),
            pkg("r-other", "1.0").depends(&["libgsl >=2.8"]),
        ],
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-other"],
                &[],
            ),
            recipe("r-headers", "1.0", None, &["r-demo"], &["libgsl"]),
            recipe("r-other", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let run = world.plan("one", &["--cran", "demo"]);
    let message = refused(&run, 1);
    assert!(
        message.contains("cannot build `r-demo` 1.0: no packages satisfy its `host`"),
        "{message}"
    );
}

/// An older package of the channel uses the library of the project, thus no other build is
/// necessary.
#[test]
fn a_host_with_the_library_of_the_project_adds_no_build() {
    let mut base = r_base();
    base.push(pkg("libgsl", "2.8"));
    let world = World::new(
        &base,
        &[
            for_our_r(pkg("r-headers", "1.0").depends(&["libgsl >=2.8"])),
            for_our_r(pkg("r-headers", "2.0").depends(&["libgsl >=2.7,<2.8"])),
            pkg("libgsl", "2.7"),
        ],
    );
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-headers", "2.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
}

/// `r-other` of the channel fits. The solver prefers its recipe, which permits a newer `r-dep`.
#[test]
fn a_host_adds_no_build_of_a_package_that_the_channel_gives() {
    let world = world_with_gsl(
        &[
            pkg("r-headers", "1.0").depends(OLD_GSL),
            pkg("r-other", "1.0").depends(&["r-dep <2.0"]),
            pkg("r-dep", "1.0"),
            pkg("r-dep", "2.0"),
        ],
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-other"],
                &[],
            ),
            recipe("r-other", "1.0", None, &[], &["r-dep"]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
}

/// `r-other` excludes a library that is in no solution, thus its build changes nothing.
#[test]
fn a_constraint_that_does_not_apply_adds_no_build() {
    let world = world_with_gsl(
        &[
            pkg("r-headers", "1.0").depends(OLD_GSL),
            pkg("r-other", "1.0").constrains(&["libabsent <1.0"]),
        ],
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-headers", "r-other"],
                &[],
            ),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-other", "1.0", None, &["r-demo"], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
}

/// Nothing builds `r-first` with the library of the project, because `r-tool` needs the older one and
/// its recipe has a system requirement with no known package. The `host` of `r-second` keeps its own solution.
#[test]
fn a_recipe_that_cannot_link_the_library_of_the_project_does_not_stop_another_host() {
    let world = world_with_gsl(
        &[
            pkg("r-first", "1.0").depends(OLD_GSL),
            pkg("r-tool", "1.0").depends(OLD_GSL),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-first"], &[]),
            recipe("r-second", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-first", "1.0", None, &["r-tool"], &["libgsl"]),
            recipe("r-tool", "1.0", None, &[], &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    world.set_report("r-tool", "unmapped", json!(["cuda"]));
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "second"]));
    let names: BTreeSet<&str> = built(&plan).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["r-demo", "r-headers", "r-second"]));
}

#[test]
fn a_recipe_with_an_unknown_requirement_does_not_stop_another_host() {
    let world = world_with_gsl(
        &[
            pkg("r-first", "1.0").depends(OLD_GSL),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-first"], &[]),
            recipe("r-second", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-first", "1.0", None, &[], &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    world.set_report("r-first", "unmapped", json!(["cuda"]));
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "second"]));
    let names: BTreeSet<&str> = built(&plan).into_iter().collect();
    assert_eq!(names, BTreeSet::from(["r-demo", "r-headers", "r-second"]));
}

/// Only the package of the channel of `r-mid` needs `r-headers`, and only the recipe of `r-headers`
/// needs `r-extra`.
#[test]
fn a_recipe_behind_a_package_of_a_channel_gets_its_own_requirements() {
    let world = world_with_gsl(
        &[
            pkg("r-mid", "1.0").depends(&["r-headers"]),
            pkg("r-headers", "1.0").depends(OLD_GSL),
            pkg("r-extra", "1.0"),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-mid"], &[]),
            recipe("r-mid", "1.0", None, &[], &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["r-extra"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
}

/// The build of `r-first` 2.0 hides the package of the channel that `r-second` needs.
#[test]
fn a_recipe_that_stops_another_host_does_not_take_a_good_recipe_away() {
    let world = world_with_gsl(
        &[
            pkg("r-first", "2.0").depends(OLD_GSL),
            pkg("r-first", "1.0"),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-first >=2.0"], &[]),
            recipe("r-second", "1.0", Some("cran"), &["r-first <2.0"], &[]),
            recipe("r-third", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-first", "2.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let requests = &["--cran", "demo", "--cran", "second", "--cran", "third"];
    let plan = passed(world.plan("one", requests));
    let names: BTreeSet<&str> = built(&plan).into_iter().collect();
    assert_eq!(
        names,
        BTreeSet::from(["r-demo", "r-headers", "r-second", "r-third"])
    );
}

/// The channel has the `r-tool` that the build of `r-first` needs, and nothing can build a newer one.
#[test]
fn a_build_that_a_host_adds_takes_its_own_needs_from_the_channel() {
    let world = world_with_gsl(
        &[
            pkg("r-first", "1.0").depends(OLD_GSL),
            pkg("r-tool", "1.0"),
            pkg("r-headers", "1.0").depends(OLD_GSL),
        ],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-first"], &[]),
            recipe("r-second", "1.0", Some("cran"), &["r-headers"], &[]),
            recipe("r-first", "1.0", None, &["r-tool"], &["libgsl"]),
            recipe("r-tool", "2.0", None, &[], &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    world.set_report("r-tool", "unmapped", json!(["cuda"]));
    let plan = passed(world.plan("one", &["--cran", "demo", "--cran", "second"]));
    let names: BTreeSet<&str> = built(&plan).into_iter().collect();
    assert_eq!(
        names,
        BTreeSet::from(["r-demo", "r-first", "r-headers", "r-second"])
    );
}

#[test]
fn a_build_that_a_host_adds_moves_no_package_of_the_project() {
    let newer = &["r-x >=2.0"][..];
    for (host, run) in [(newer, &[][..]), (&[][..], newer)] {
        let mut base = r_base();
        base.extend([pkg("libgsl", "2.8"), for_our_r(pkg("r-x", "1.0"))]);
        let headers = for_our_r(pkg("r-headers", "1.0").depends(OLD_GSL));
        let newer = for_our_r(pkg("r-x", "2.0"));
        let world = World::new(&base, &[headers, newer, pkg("libgsl", "2.7")]);
        write_recipes(
            &world,
            &[
                recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
                recipe("r-headers", "1.0", None, host, run),
                recipe("r-x", "2.1", None, &[], &[]),
            ],
        );
        let plan = passed(world.plan("one", &["--cran", "demo"]));
        assert_eq!(built(&plan), ["r-headers", "r-demo"]);
        world.install("two", &["--cran", "demo"]);
        assert_has(&world.locked("gen-1/project.lock", "default"), &["r-x 1.0"]);
    }
}

/// The build of `r-headers` fits the library of the project, thus `r-y` 2.0 could go into the project
/// after it. The plan has `r-y` 1.0.
#[test]
fn the_project_does_not_get_a_build_that_only_a_host_needs() {
    for host in [&["r-headers", "r-y"][..], &["r-headers"]] {
        let world = world_with_gsl(
            &[
                pkg("r-headers", "1.0").depends(OLD_GSL),
                pkg("r-y", "1.0"),
                pkg("r-y", "2.0").depends(&["r-headers"]),
            ],
            &[
                recipe("r-demo", "1.0", Some("cran"), host, &["r-y"]),
                recipe("r-y", "2.0", None, &["r-headers"], &["r-headers"]),
                recipe("r-headers", "1.0", None, &["libgsl"], &[]),
            ],
        );
        world.install("one", &["--cran", "demo"]);
        assert_has(&host_of(&world, "r-demo"), &["r-headers 1.0"]);
        let locked = world.locked("gen-1/project.lock", "default");
        assert_has(&locked, &["r-y 1.0"]);
        assert!(!locked.contains(&"r-headers 1.0".to_string()), "{locked:?}");
    }
}

/// The generator writes a library into `host` only. Nothing can build `r-other`, which needs the
/// older `libgsl`, thus a build of `r-headers` with the newer one does not go beside it.
#[test]
fn a_host_does_not_mix_a_build_with_another_version_of_its_library() {
    let mut base = r_base();
    base.extend([pkg("libgsl", "2.8"), pkg("libicu", "75")]);
    let old = &["libgsl >=2.7,<2.8", "libicu <74"][..];
    let headers = for_our_r(pkg("r-headers", "1.0").depends(old));
    let other = for_our_r(pkg("r-other", "1.0").depends(OLD_GSL));
    let older = [pkg("libgsl", "2.7"), pkg("libicu", "73")];
    let world = World::new(&base, &[&[headers, other][..], &older].concat());
    let host = &["r-headers", "r-other", "libgsl", "libicu"][..];
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), host, &[]),
            recipe("r-headers", "1.0", None, &["libgsl", "libicu"], &[]),
            recipe("r-other", "1.0", None, &[], &[]),
        ],
    );
    world.set_report("r-other", "unmapped", json!(["cuda"]));
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
}

/// `r-other` needs an older `libicu`, and nothing can build it. `libgsl` stays all the same.
#[test]
fn a_library_that_must_move_does_not_move_another_one() {
    let mut base = r_base();
    base.extend([pkg("libgsl", "2.8"), pkg("libicu", "75")]);
    let headers = for_our_r(pkg("r-headers", "1.0").depends(OLD_GSL));
    let other = for_our_r(pkg("r-other", "1.0").depends(&["libicu <74"]));
    let older = [pkg("libgsl", "2.7"), pkg("libicu", "73")];
    let world = World::new(&base, &[&[headers, other][..], &older].concat());
    let host = &["r-headers", "r-other", "libgsl"][..];
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), host, &[]),
            recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]),
            recipe("r-other", "1.0", None, &[], &[]),
        ],
    );
    world.set_report("r-other", "unmapped", json!(["cuda"]));
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-headers", "r-demo"]);
    world.install("two", &["--cran", "demo"]);
    assert_has(&host_of(&world, "r-demo"), &["libgsl 2.8", "libicu 73"]);
}

#[test]
fn a_later_install_can_need_the_package_that_a_host_added() {
    let headers = || recipe("r-headers", "1.0", None, &["libgsl"], &["libgsl"]);
    let world = world_with_gsl(
        &[pkg("r-headers", "1.0").depends(OLD_GSL)],
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers"], &[]),
            headers(),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    write_recipes(
        &world,
        &[
            recipe("r-second", "1.0", Some("cran"), &["r-headers"], &[]),
            headers(),
        ],
    );
    world.install("two", &["--cran", "second"]);
    assert_has(
        &host_of(&world, "r-second"),
        &["r-headers 1.0", "libgsl 2.8"],
    );
}

/// The build of `r-headers` 2.0 could take the place of the package of the project.
#[test]
fn a_host_does_not_build_a_package_that_the_project_has() {
    let mut base = r_base();
    base.extend([pkg("libgsl", "2.8"), pkg("r-headers", "1.0")]);
    let headers = for_our_r(pkg("r-headers", "2.0").depends(OLD_GSL));
    let world = World::new(&base, &[headers, pkg("libgsl", "2.7")]);
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-headers >=2.0"], &[]),
            recipe("r-headers", "2.0", None, &["libgsl"], &["libgsl"]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-demo"]);
    world.install("two", &["--cran", "demo"]);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["r-headers 1.0"],
    );
}

/// The channel has `r-mid` and not `r-dep`, which only `r-mid` needs.
#[test]
fn a_package_that_no_channel_has_comes_from_its_recipe() {
    let world = World::new(
        &r_base(),
        &[for_our_r(pkg("r-mid", "1.0").depends(&["r-dep"]))],
    );
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("cran"), &["r-mid"], &[]),
            recipe("r-mid", "1.0", None, &["r-dep"], &["r-dep"]),
            recipe("r-dep", "1.0", None, &[], &[]),
        ],
    );
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(built(&plan), ["r-dep", "r-demo"]);
}

/// `generate` does not say that a package of `Remotes:` is a commit.
#[test]
fn a_commit_of_a_remote_is_not_replaced_by_the_same_version_of_a_channel() {
    let world = World::new(&r_base(), &[pkg("r-lib", "1.0"), pkg("r-lib", "2.0")]);
    write_recipes(
        &world,
        &[
            recipe("r-demo", "1.0", Some("github"), &["r-dep"], &["r-dep"]),
            recipe("r-dep", "1.0", None, &["r-lib <2.0"], &["r-lib <2.0"]),
        ],
    );
    world.install("one", &["--github", "me/demo"]);
    let before = snapshot(&world.path("project"));
    world.publish("forge", &for_our_r(pkg("r-dep", "1.0")));
    let plan = world.plan("two", &["--conda", "r-lib >=2.0"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    assert_eq!(snapshot(&world.path("project")), before);
}

/// The requests of a generation, by the section of `project.toml`.
fn requests_in(world: &World, generation: &str, section: &[&str]) -> Vec<String> {
    let project = world.project_file(generation);
    let section = section.iter().try_fold(&project, |of, key| of.get(key));
    let section = section.and_then(toml::Value::as_table).expect("section");
    section.keys().cloned().collect()
}

/// The file names of the archives in each environment of the lockfiles of `folder`.
fn locked_archives(folder: &Path) -> BTreeMap<String, Vec<String>> {
    let mut locks = vec![folder.join("project.lock")];
    let named = folder.join("envs");
    if named.is_dir() {
        locks.extend(names(&named).into_iter().map(|name| named.join(name)));
    }
    let mut archives = BTreeMap::new();
    for path in locks {
        let lock = rattler_lock::LockFile::from_path(&path).expect("read lockfile");
        for (name, environment) in lock.environments() {
            let platform = environment.platforms().next().expect("platform");
            let packages = environment.packages(platform).expect("packages");
            let mut names: Vec<String> = packages
                .map(|package| {
                    let location = package.location().to_string();
                    location.rsplit('/').next().expect("name").to_string()
                })
                .collect();
            names.sort();
            archives.insert(name.to_string(), names);
        }
    }
    archives
}

/// The same archives in the locks of `plan` and in the ones of `lock`. Without a new request, they are
/// the ones of the solve of the removals.
fn assert_same_locks(world: &World, id: &str, requests: &[&str]) {
    let install = world.install_dir(id);
    let planned = locked_archives(&install.join("planned"));
    let locked = locked_archives(&install.join("gen"));
    // The archive of a build has no build string before the build.
    let is_same = |(planned, built): (&String, &String)| {
        let stem = planned.strip_suffix("-planned.conda");
        stem.map_or(planned == built, |stem| built.starts_with(stem))
    };
    for (environment, locked) in &locked {
        let planned = &planned[environment];
        assert!(
            planned.len() == locked.len() && planned.iter().zip(locked).all(is_same),
            "{environment}: {planned:?}\n{locked:?}"
        );
    }
    if requests
        .chunks(2)
        .all(|of| ["--remove", "--env"].contains(&of[0]))
    {
        assert_eq!(locked_archives(&install.join("removals")), locked);
    }
}

type Files = BTreeMap<PathBuf, String>;

/// Each file of `folder` with its content, without the number of the generation and the name of the
/// install.
fn files(folder: &Path, generation: &str, id: &str) -> Files {
    let plain = |text: &str| {
        let text = text.replace(&format!("/{generation}/"), "/gen/");
        text.replace(&format!("/.install-{id}/"), "/.install/")
    };
    let files = snapshot(folder).into_keys().map(|path| {
        let content = fs::read(&path).expect("read");
        let place = path.strip_prefix(folder).expect("below the folder");
        let text = std::str::from_utf8(&content).map_or_else(|_| hex_of_file(&path), plain);
        (place.into(), text)
    });
    files.collect()
}

/// An install whose two locks are equal: the result of `activate`, what its builds got, and its
/// generation. The error is a `plan` that refuses the install.
fn installed(world: &World, id: &str, requests: &[&str]) -> Result<(JsonRun, [Files; 2]), JsonRun> {
    let plan = world.plan(id, requests);
    if plan.code != 0 {
        return Err(plan);
    }
    passed(world.build(id));
    passed(world.lock(id));
    passed(world.check(id));
    assert_same_locks(world, id, requests);
    let build_in = world.install_dir(id).join("build/in");
    let plan: Value = serde_json::from_slice(
        &fs::read(world.install_dir(id).join("plan.json")).expect("read plan.json"),
    )
    .expect("parse plan.json");
    let generation = format!("gen-{}", plan["generation"]);
    let of_builds = files(&build_in, &generation, id);
    let run = passed(world.activate(id));
    let folder = world.path("project").join(&generation);
    Ok((run, [of_builds, files(&folder, &generation, id)]))
}

/// What the new requests give in an install after the one with the removals. The project is as before.
fn after_two_installs(
    world: &World,
    id: &str,
    removals: &[&str],
    new: &[&str],
) -> Result<[Files; 2], JsonRun> {
    let outcome = undone(world, || {
        installed(world, &format!("{id}-removal"), removals)
            .and_then(|_| installed(world, &format!("{id}-new"), new))
    });
    outcome.map(|(_, files)| files)
}

/// The result of `installs`. The project is as before.
fn undone<T>(world: &World, installs: impl FnOnce() -> T) -> T {
    let project = world.path("project");
    let before = names(&project);
    let outcome = installs();
    for name in names(&project) {
        if !before.contains(&name) {
            fs::remove_dir_all(project.join(name)).expect("delete a generation");
        }
    }
    outcome
}

/// An install whose two locks are equal. With removals and new requests, it gives the same as two
/// installs, also when `plan` refuses it. The result is the one of `activate`.
fn as_two_installs(world: &World, id: &str, requests: &[&str]) -> Result<JsonRun, JsonRun> {
    let (mut removals, mut new) = (Vec::new(), Vec::new());
    let mut environment = Vec::new();
    for request in requests.chunks(2) {
        let place = match request[0] {
            "--env" => &mut environment,
            "--remove" => &mut removals,
            _ => &mut new,
        };
        place.extend(request);
    }
    if removals.is_empty() || new.is_empty() {
        return installed(world, id, requests).map(|(run, _)| run);
    }
    removals.extend(&environment);
    new.extend(&environment);
    let two = after_two_installs(world, id, &removals, &new);
    let one = installed(world, id, requests);
    let ((run, one), two) = match (one, two) {
        (Ok(one), Ok(two)) => (one, two),
        (Err(one), Err(_)) => return Err(one),
        (Err(run), Ok(_)) => panic!("only two installs pass: {}\n{}", run.doc, run.stderr),
        (Ok(_), Err(run)) => panic!("only one install passes: {}\n{}", run.doc, run.stderr),
    };
    for (one, two) in one.iter().zip(&two) {
        assert_same_files(one, two);
    }
    Ok(run)
}

fn assert_same_files(one: &Files, two: &Files) {
    let places = |files: &Files| files.keys().cloned().collect::<Vec<_>>();
    assert_eq!(places(one), places(two));
    for (place, text) in one {
        let other = &two[place];
        assert!(text == other, "{}:\n{text}\n{other}", place.display());
    }
}

fn activated(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    as_two_installs(world, id, requests).unwrap_or_else(|run| panic!("{}\n{}", run.doc, run.stderr))
}

/// `value` without each `sha256`, which another test compares.
fn without_digests(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(without_digests).collect(),
        Value::Object(fields) => {
            let fields = fields.iter().filter(|(key, _)| *key != "sha256");
            fields
                .map(|(key, value)| (key.clone(), without_digests(value)))
                .collect()
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

fn default_archives(world: &World, generation: &str) -> Vec<String> {
    names(&world.path(&format!("project/{generation}/custom-pkgs/default")))
}

fn world_with_index(base: &[Pkg], forge: &[Pkg]) -> (World, Routes) {
    let world = World::new(base, forge);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    (world, routes)
}

#[test]
fn scenario_a_request_leaves_the_project() {
    let world = World::new(&base(), &[pkg("lib-a", "1.0"), pkg("lib-b", "1.0")]);
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    let requests = [
        "--conda",
        "lib-a",
        "--conda",
        "lib-b >=1",
        "--tool",
        "seqkit",
    ];
    world.install("one", &requests);
    let first = snapshot(&world.path("project/gen-1"));

    let two = activated(&world, "two", &["--remove", "Lib-A"]);
    assert_eq!(two.doc["generation"], 2);
    assert_eq!(
        json!(world.project_file("gen-2")["dependencies"]),
        json!({ "lib-b": ">=1" })
    );
    assert_eq!(
        world.locked("gen-2/project.lock", "default"),
        ["app 1.0", "bystander 1.0", "lib 1.0", "lib-b 1.0"]
    );
    assert_eq!(default_archives(&world, "gen-2"), ["lib-b-1.0-0.conda"]);
    assert_eq!(snapshot(&world.path("project/gen-1")), first);

    // More than one name, with a new request.
    activated(
        &world,
        "three",
        &[
            "--remove", "lib-b", "--remove", "seqkit", "--conda", "lib-a",
        ],
    );
    assert_eq!(requests_in(&world, "gen-3", &["dependencies"]), ["lib-a"]);
    assert_eq!(
        world.locked("gen-3/project.lock", "tools"),
        ["base-tool 1.0"]
    );
    assert_eq!(default_archives(&world, "gen-3"), ["lib-a-1.0-0.conda"]);
}

#[test]
fn scenario_a_request_leaves_a_named_environment() {
    let world = World::new(&base(), &[pkg("lib-a", "1.0")]);
    world.install("one", &["--conda", "lib-a"]);
    world.install("two", &["--env", "legacy", "--conda", "lib-a"]);
    let run = activated(&world, "three", &["--env", "legacy", "--remove", "lib-a"]);
    assert_eq!(run.doc["removed"][0]["environment"], "legacy");
    assert_eq!(requests_in(&world, "gen-3", &["dependencies"]), ["lib-a"]);
    // The environment stays, with the packages of the base.
    let requests = requests_in(&world, "gen-3", &["envs", "legacy", "dependencies"]);
    assert_eq!(requests, [] as [&str; 0]);
    assert_eq!(
        world.locked("gen-3/envs/legacy.lock", "legacy"),
        ["app 1.0", "bystander 1.0", "lib 1.0"]
    );
    assert_eq!(default_archives(&world, "gen-3"), ["lib-a-1.0-0.conda"]);
}

#[test]
fn scenario_another_source_for_a_package() {
    let mut packages = base();
    packages.push(python());
    let demo = pkg("demo-pkg", "1.0").pypi_name("demo-pkg");
    let (world, routes) = world_with_index(&packages, &[demo]);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &[]);
    world.install("one", &["--conda", "demo-pkg"]);
    assert_eq!(default_archives(&world, "gen-1"), ["demo-pkg-1.0-0.conda"]);

    let requests = ["--remove", "demo-pkg", "--pypi", "demo-pkg"];
    let two = activated(&world, "two", &requests);
    assert_eq!(
        requests_in(&world, "gen-2", &["dependencies"]),
        [] as [&str; 0]
    );
    assert_eq!(
        requests_in(&world, "gen-2", &["pypi-dependencies"]),
        ["demo-pkg"]
    );
    let wheel = "demo_pkg-1.0-py3-none-any.whl";
    assert_eq!(default_archives(&world, "gen-2"), [wheel]);
    assert_eq!(two.doc["removed"][0]["section"], "conda");
    let package = &two.doc["removed"][0]["package"];
    assert_eq!(
        (&package["section"], &package["archive"]),
        (&json!("pypi"), &json!(wheel))
    );

    // And back.
    activated(
        &world,
        "three",
        &["--remove", "Demo_Pkg", "--conda", "demo-pkg"],
    );
    assert_eq!(default_archives(&world, "gen-3"), ["demo-pkg-1.0-0.conda"]);
}

#[test]
fn scenario_a_name_that_is_no_request() {
    let world = World::new(
        &base(),
        &[
            pkg("lib-a", "1.0").depends(&["dep"]),
            pkg("dep", "1.0"),
            pkg("lib-b", "1.0"),
        ],
    );
    let message = refused(&world.plan("none", &["--remove", "lib-a"]), 2).to_string();
    assert!(message.contains("The project has no request"), "{message}");

    world.publish("tools", &pkg("seqkit", "2.8"));
    world.install("one", &["--conda", "lib-a >=1", "--tool", "seqkit"]);
    world.install("two", &["--env", "legacy", "--conda", "lib-b"]);
    let before = snapshot(&world.path("project"));
    for requests in [
        &["--remove", "dep"][..],
        &["--remove", "lib-b"],
        &["--remove", "absent"],
        &["--remove", "app"],
        &["--remove", "pypi:lib-a"],
        &["--remove", "lib-a", "--remove", "absent"],
        &["--env", "legacy", "--remove", "lib-a"],
        &["--env", "legacy", "--remove", "tool:seqkit"],
        &["--env", "other", "--remove", "lib-b"],
        &["--env", "default", "--remove", "lib-a"],
    ] {
        let message = refused(&world.plan("no", requests), 2).to_string();
        for request in [
            "--conda 'lib-a >=1'",
            "--tool seqkit",
            "--env legacy --conda lib-b",
        ] {
            assert!(message.contains(request), "{requests:?}: {message}");
        }
    }
    for (name, text) in [
        ("lib-a >=1", "only the name"),
        ("", "only the name"),
        ("me/Lib.a", "--conda 'lib-a >=1'"),
        ("me/Lib.a", "`r-<name>`"),
        ("cran:lib-a", "`conda:`, `pypi:`, or `tool:`"),
        ("cran:lib-a", "--conda 'lib-a >=1'"),
        ("https://github.com/me/lib-a", "`r-<name>`"),
    ] {
        let message = refused(&world.plan("no", &["--remove", name]), 2).to_string();
        assert!(message.contains(text), "{message}");
    }
    let run = world.plan(
        "no",
        &["--env", "legacy", "--remove", "lib-b", "--cran", "demo"],
    );
    let message = refused(&run, 2);
    assert!(message.contains("`--env` goes with"), "{message}");
    assert_eq!(names(&world.path("project")), ["gen-1", "gen-2"]);
    assert_eq!(snapshot(&world.path("project")), before);
}

#[test]
fn scenario_a_name_in_two_sections() {
    let mut packages = base();
    packages.push(python());
    let both = pkg("both", "1.0").pypi_name("both");
    let (world, routes) = world_with_index(&packages, &[both]);
    publish_wheels(&routes, "both", &["1.0"], &[]);
    world.publish("tools", &pkg("both", "1.0"));
    world.install(
        "one",
        &["--conda", "both", "--pypi", "both", "--tool", "both"],
    );

    let before = snapshot(&world.path("project"));
    let message = refused(&world.plan("no", &["--remove", "both"]), 2).to_string();
    for way_out in ["conda:both", "pypi:both", "tool:both"] {
        let way_out = format!("`--remove {way_out}`");
        assert!(message.contains(&way_out), "{message}");
    }
    assert_eq!(names(&world.path("project")), ["gen-1"]);
    assert_eq!(snapshot(&world.path("project")), before);

    let run = activated(&world, "two", &["--remove", "conda:both"]);
    let line = "the request for `both` left, and `default` has `both` 1.0 of PyPI, for `pypi:both`";
    assert!(run.stderr.contains(line), "{}", run.stderr);
    assert_eq!(
        requests_in(&world, "gen-2", &["dependencies"]),
        [] as [&str; 0]
    );
    assert_eq!(
        requests_in(&world, "gen-2", &["pypi-dependencies"]),
        ["both"]
    );
    let of_tools = ["tools", "dependencies"];
    assert_eq!(requests_in(&world, "gen-2", &of_tools), ["both"]);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["both-1.0-py3-none-any.whl"]
    );
    activated(
        &world,
        "three",
        &["--remove", "tool:both", "--remove", "pypi:both"],
    );
    assert_eq!(requests_in(&world, "gen-3", &of_tools), [] as [&str; 0]);
    assert_eq!(default_archives(&world, "gen-3"), [] as [&str; 0]);
}

#[test]
fn scenario_the_last_request_leaves() {
    for r2_channel in [false, true] {
        let world = World::new(&base(), &[pkg("extra", "1.0"), pkg("lib", "2.0")]);
        if r2_channel {
            world.write_config(&format!("r2_channel = \"{}\"", world.url("own")));
        }
        // `app` of the base does not start with `lib` 2.0, thus the request is for `extra` only.
        world.install("one", &["--conda", "extra"]);
        let run = activated(&world, "two", &["--remove", "extra"]);
        assert_eq!(run.doc["left"], json!([]));
        assert_eq!(
            world.locked("gen-2/project.lock", "default"),
            ["app 1.0", "bystander 1.0", "lib 1.0"]
        );
        assert_eq!(default_archives(&world, "gen-2"), [] as [&str; 0]);
        // The project without a request takes the next install.
        world.install("three", &["--conda", "extra"]);
        assert_eq!(default_archives(&world, "gen-3"), ["extra-1.0-0.conda"]);
    }
}

#[test]
fn scenario_a_built_package_leaves() {
    let world = World::new(&base(), &[pkg("extra", "1.0")]);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-dep", "0.2", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "0.1").depends(&["r-dep"]),
            pkg("r-dep", "0.2"),
        ],
    );
    world.install("one", &["--cran", "demo", "--conda", "extra"]);
    let first = snapshot(&world.path("project/gen-1"));
    assert_eq!(
        default_archives(&world, "gen-1"),
        [
            "extra-1.0-0.conda",
            "r-demo-0.1-0.conda",
            "r-dep-0.2-0.conda"
        ]
    );

    let two = activated(&world, "two", &["--remove", "r-demo"]);
    assert_eq!(
        two.doc["removed"],
        json!([{
            "name": "r-demo", "section": "conda", "environment": "default",
            "package": null, "is_of_base": false, "is_built": false, "needed_by": [],
        }])
    );
    assert_eq!(two.doc["changed"], json!([]));
    assert_eq!(requests_in(&world, "gen-2", &["dependencies"]), ["extra"]);
    assert_eq!(default_archives(&world, "gen-2"), ["extra-1.0-0.conda"]);
    assert!(!world.text("project/gen-2/project.lock").contains("r-de"));
    assert_eq!(
        without_digests(&two.doc["left"]),
        json!([{
            "name": "r-dep", "version": "0.2", "section": "conda", "environment": "default",
            "archive": "r-dep-0.2-0.conda",
        }])
    );
    let line = "not in `default`: `r-dep` 0.2";
    assert!(two.stderr.contains(line), "{}", two.stderr);
    assert_eq!(snapshot(&world.path("project/gen-1")), first);
}

#[test]
fn scenario_another_request_needs_the_package() {
    let world = World::new(&base(), &[]);
    world.builds(
        &[
            ("r-more", "1.0", "noarch", json!("cran")),
            ("r-dep", "0.2", "noarch", json!("cran")),
        ],
        &[
            pkg("r-more", "1.0").depends(&["r-dep"]),
            pkg("r-dep", "0.2"),
        ],
    );
    world.install("one", &["--cran", "more", "--cran", "dep"]);
    // A channel gets a newer version, and the package keeps the one of the project.
    world.publish("forge", &pkg("r-dep", "0.9"));
    let run = activated(&world, "two", &["--remove", "r-dep"]);
    assert_eq!(requests_in(&world, "gen-2", &["dependencies"]), ["r-more"]);
    let archive = "custom-pkgs/default/r-dep-0.2-0.conda";
    assert_eq!(
        archive_digest(&world, &format!("gen-2/{archive}")),
        archive_digest(&world, &format!("gen-1/{archive}"))
    );
    assert_eq!(
        without_digests(&run.doc["removed"]),
        json!([{
            "name": "r-dep", "section": "conda", "environment": "default",
            "package": {
                "name": "r-dep", "section": "conda", "version": "0.2",
                "archive": "r-dep-0.2-0.conda",
            },
            "is_of_base": false, "is_built": true, "needed_by": ["conda:r-more"],
        }])
    );
    assert_eq!(run.doc["left"], json!([]));
    let line = "`default` has `r-dep` 0.2 of conda, the package that the project built, for `conda:r-more`";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn scenario_a_package_of_the_base_comes_back() {
    let packages = [
        pkg("lib", "1.0"),
        pkg("reads-lib", "1.0").depends(&["lib"]),
        pkg("old", "1.0").depends(&["lib <2"]),
    ];
    let forge = [
        pkg("lib", "2.0"),
        pkg("wants", "1.0").depends(&["lib >=2"]),
        pkg("any-lib", "1.0").depends(&["lib"]),
    ];
    let world = World::new(&packages, &forge);
    // `wants` moves `lib` and drops `old`.
    world.install("one", &["--conda", "wants", "--conda", "any-lib"]);
    assert_eq!(
        world.locked("gen-1/project.lock", "default"),
        ["any-lib 1.0", "lib 2.0", "reads-lib 1.0", "wants 1.0"]
    );
    let run = activated(&world, "two", &["--remove", "wants"]);
    assert_eq!(
        world.locked("gen-2/project.lock", "default"),
        ["any-lib 1.0", "lib 1.0", "old 1.0", "reads-lib 1.0"]
    );
    assert_eq!(default_archives(&world, "gen-2"), ["any-lib-1.0-0.conda"]);
    assert_eq!(run.doc["left"], json!([]));

    // The request itself has the name of a package of the base.
    world.install("three", &["--conda", "lib >=2"]);
    let run = activated(&world, "four", &["--remove", "lib"]);
    let removed = &run.doc["removed"][0];
    assert_eq!(
        (&removed["package"]["version"], &removed["is_of_base"]),
        (&json!("1.0"), &json!(true))
    );
    let line = "`default` has `lib` 1.0 of conda, the package of the base, for `conda:any-lib`";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn a_wheel_of_the_base_comes_back() {
    let (world, routes) = world_with_index(&[python()], &[pkg("tiny", "1.0")]);
    world.add_base_wheel(&world.index_address(), "demo", &[]);
    publish_wheels(&routes, "demo", &["1.0", "2.0"], &[]);
    world.install("one", &["--pypi", "demo>=2", "--conda", "tiny"]);
    assert_eq!(
        default_archives(&world, "gen-1"),
        ["demo-2.0-py3-none-any.whl", "tiny-1.0-0.conda"]
    );
    let run = activated(&world, "two", &["--remove", "demo"]);
    assert_eq!(default_archives(&world, "gen-2"), ["tiny-1.0-0.conda"]);
    let removed = &run.doc["removed"][0];
    assert_eq!(
        (&removed["package"]["version"], &removed["is_of_base"]),
        (&json!("1.0"), &json!(true))
    );
}

#[test]
fn an_install_replaces_a_conda_package_with_a_wheel_and_gives_it_back() {
    // `matplotlib-base` of conda gives the Python package `matplotlib`.
    for conda_name in ["lib", "lib-base"] {
        let lib = pkg(conda_name, "2.0").pypi_name("lib").depends(&["python"]);
        let user = pkg("user", "1.0").depends(&["python", &format!("{conda_name} >=1.0")]);
        let (world, routes) = world_with_index(&[python(), lib, user], &[]);
        publish_wheels(&routes, "lib", &["1.0"], &[]);
        let check = world.install("one", &["--pypi", "lib<2"]);
        assert_eq!(
            default_archives(&world, "gen-1"),
            ["lib-1.0-py3-none-any.whl"]
        );
        // `user` gets the wheel, thus it must load again.
        assert_eq!(
            check.doc["environments"][0]["packages"],
            json!(["lib", "user"]),
            "{conda_name}"
        );
        let run = activated(&world, "two", &["--remove", "lib"]);
        assert_eq!(default_archives(&world, "gen-2"), Vec::<String>::new());
        let removed = &run.doc["removed"][0];
        assert_eq!(
            (
                &removed["package"]["version"],
                &removed["package"]["section"],
                &removed["is_of_base"]
            ),
            (&json!("2.0"), &json!("conda"), &json!(true)),
            "{conda_name}"
        );
    }
}

/// `libblas` stands between a request that stays and the package with two builds, as in conda-forge.
fn blas_packages() -> Vec<Pkg> {
    vec![
        pkg("openblas", "1.0").build("pthreads_0"),
        pkg("libblas", "1.0").depends(&["openblas"]),
        pkg("r-fork", "1.0"),
    ]
}

fn blas_world() -> World {
    let forge = [
        pkg("openblas", "1.0").build("openmp_0"),
        pkg("torch", "1.0").depends(&["openblas * openmp*"]),
        pkg("light", "1.0").depends(&["openblas * openmp*"]),
        pkg("sci", "1.0").depends(&["libblas"]),
    ];
    World::new(&blas_packages(), &forge)
}

#[test]
fn scenario_an_archive_with_the_version_of_the_base() {
    let world = blas_world();
    let requests = ["--conda", "torch", "--conda", "light", "--conda", "sci"];
    world.install("one", &requests);
    world.install("legacy", &["--env", "legacy", "--conda", "torch"]);
    let openmp = "openblas-1.0-openmp_0.conda".to_string();
    assert!(default_archives(&world, "gen-2").contains(&openmp));

    // `light` still needs the build.
    activated(&world, "two", &["--remove", "torch"]);
    assert!(default_archives(&world, "gen-3").contains(&openmp));
    activated(&world, "three", &["--remove", "light"]);
    assert_eq!(default_archives(&world, "gen-4"), ["sci-1.0-0.conda"]);
    let of_legacy = world.path("project/gen-4/custom-pkgs/legacy");
    assert!(names(&of_legacy).contains(&openmp));
    activated(&world, "four", &["--env", "legacy", "--remove", "torch"]);
    let of_legacy = world.path("project/gen-5/custom-pkgs/legacy");
    assert_eq!(names(&of_legacy), [] as [&str; 0]);

    // A fork of the user.
    world.builds(
        &[("r-fork", "1.0", "noarch", json!("github"))],
        &[pkg("r-fork", "1.0").origin("the fork")],
    );
    world.install("fork", &["--github", "me/fork@c1"]);
    let fork = "r-fork-1.0-0.conda".to_string();
    assert!(default_archives(&world, "gen-6").contains(&fork));
    let run = activated(&world, "five", &["--remove", "r-fork"]);
    assert_eq!(default_archives(&world, "gen-7"), ["sci-1.0-0.conda"]);
    assert_eq!(run.doc["removed"][0]["is_of_base"], true);
}

#[test]
fn scenario_a_fork_that_no_removal_names() {
    let world = blas_world();
    world.builds(
        &[
            ("r-more", "1.0", "noarch", json!("cran")),
            ("r-fork", "1.0", "noarch", json!("github")),
        ],
        &[
            pkg("r-more", "1.0").depends(&["r-fork"]),
            pkg("r-fork", "1.0").origin("the fork"),
        ],
    );
    let requests = ["--cran", "more", "--github", "me/fork@c1", "--conda", "sci"];
    world.install("one", &requests);
    let fork = "custom-pkgs/default/r-fork-1.0-0.conda";
    let of_first = archive_digest(&world, &format!("gen-1/{fork}"));
    activated(&world, "two", &["--remove", "sci"]);
    assert_eq!(archive_digest(&world, &format!("gen-2/{fork}")), of_first);

    // The base permits `r-more`, thus the fork leaves with its own request.
    let run = activated(&world, "three", &["--remove", "r-fork"]);
    assert_eq!(default_archives(&world, "gen-3"), ["r-more-1.0-0.conda"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["conda:r-more"]));
}

#[test]
fn scenario_a_conda_package_stays_for_another_one() {
    let mut packages = base();
    packages.push(python());
    let demo = pkg("demo-pkg", "1.0").pypi_name("demo-pkg");
    let more = pkg("more", "1.0").depends(&["demo-pkg"]);
    let (world, routes) = world_with_index(&packages, &[demo, more]);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &[]);
    world.install("one", &["--conda", "demo-pkg", "--conda", "more"]);
    let run = activated(
        &world,
        "two",
        &["--remove", "demo-pkg", "--pypi", "demo-pkg"],
    );
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["demo-pkg-1.0-0.conda", "more-1.0-0.conda"]
    );
    let line = "`default` has `demo-pkg` 1.0 of conda, for `conda:more`, `pypi:demo-pkg`";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn scenario_a_request_needs_the_package_through_an_extra() {
    for (tests, needed_by) in [
        ("tests", json!(["pypi:needs"])),
        ("tests[dev]", json!(["pypi:needs", "pypi:tests"])),
    ] {
        let (world, routes) = world_with_index(&[python()], &[]);
        publish_wheels(&routes, "dep", &["1.0"], &[]);
        publish_wheels(&routes, "needs", &["1.0"], &["dep"]);
        publish_wheels(&routes, "tests", &["1.0"], &["dep ; extra == \"dev\""]);
        world.install(
            "one",
            &["--pypi", "dep", "--pypi", "needs", "--pypi", tests],
        );
        let run = activated(&world, "two", &["--remove", "dep"]);
        assert_eq!(run.doc["removed"][0]["package"]["version"], "1.0");
        assert_eq!(run.doc["removed"][0]["needed_by"], needed_by);
    }
}

#[test]
fn a_request_for_a_wheel_needs_python() {
    let (world, routes) = world_with_index(&[python()], &[]);
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    world.install("one", &["--conda", "python", "--pypi", "demo"]);
    let run = activated(&world, "two", &["--remove", "python"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["pypi:demo"]));
}

#[test]
fn a_removed_package_does_not_block_a_new_request() {
    // The project built a version that the channel does not have, or another archive of the same one.
    for (built, wanted, of_channel) in [
        ("2.0", "r-fork <2", pkg("r-fork", "1.0")),
        (
            "1.0",
            "r-fork * other*",
            pkg("r-fork", "1.0").build("other_0"),
        ),
    ] {
        let archive = of_channel.file_name();
        let needs = pkg("needs-old", "1.0").depends(&[wanted]);
        let world = World::new(&base(), &[of_channel, needs]);
        world.builds(
            &[("r-fork", built, "noarch", json!("github"))],
            &[pkg("r-fork", built).origin("the fork")],
        );
        world.install("one", &["--github", "me/fork@c1"]);
        let requests = ["--remove", "r-fork", "--conda", "needs-old"];
        activated(&world, "two", &requests);
        assert_eq!(
            default_archives(&world, "gen-2"),
            ["needs-old-1.0-0.conda".to_string(), archive]
        );
    }
}

#[test]
fn a_dependency_that_the_project_built_for_a_removed_package_does_not_block() {
    let forge = [
        pkg("r-dep", "1.0"),
        pkg("needs-old", "1.0").depends(&["r-dep <2"]),
    ];
    let world = World::new(&base(), &forge);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "0.1").depends(&["r-dep"]),
            pkg("r-dep", "2.0"),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    let requests = ["--remove", "r-demo", "--conda", "needs-old"];
    activated(&world, "two", &requests);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["needs-old-1.0-0.conda", "r-dep-1.0-0.conda"]
    );
}

/// `r-one` and `r-demo` with its dependency `r-two`, and a channel with older ones.
fn world_with_two_built_packages(more: Pkg) -> World {
    let world = World::new(&base(), &[pkg("r-one", "1.0"), pkg("r-two", "1.0"), more]);
    world.builds(
        &[
            ("r-one", "2.0", "noarch", json!("github")),
            ("r-demo", "2.0", "noarch", json!("github")),
            ("r-two", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-one", "2.0"),
            pkg("r-demo", "2.0").depends(&["r-two"]),
            pkg("r-two", "2.0"),
        ],
    );
    world.install("one", &["--github", "me/one", "--github", "me/demo"]);
    world
}

#[test]
fn a_removal_that_does_not_solve_changes_nothing() {
    let world = world_with_two_built_packages(pkg("needs-old", "1.0").depends(&["r-two <2"]));
    let before = snapshot(&world.path("project"));
    let run = world.plan("two", &["--remove", "r-one", "--conda", "needs-old"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    assert_eq!(snapshot(&world.path("project")), before);
    assert_eq!(names(&world.path("project")), ["gen-1"]);
}

#[test]
fn a_hint_does_not_name_a_removed_package() {
    let world =
        world_with_two_built_packages(pkg("needs-old", "1.0").depends(&["r-one <2", "r-two <2"]));
    let run = world.plan("two", &["--remove", "r-one", "--conda", "needs-old"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(hint.contains("add `--conda r-two` to"), "{hint}");
}

/// A channel has the version of the fork, thus the fork leaves although the new request permits it.
#[test]
fn a_removed_fork_that_a_new_request_permits_leaves() {
    let needs = pkg("needs-old", "1.0").depends(&["r-fork 1.0"]);
    let world = World::new(&base(), &[pkg("r-fork", "1.0").origin("forge"), needs]);
    world.builds(
        &[("r-fork", "1.0", "noarch", json!("github"))],
        &[pkg("r-fork", "1.0").origin("the fork")],
    );
    world.install("one", &["--github", "me/fork@c1"]);
    let requests = ["--remove", "r-fork", "--conda", "needs-old"];
    let run = activated(&world, "two", &requests);
    let archive = "custom-pkgs/default/r-fork-1.0-0.conda";
    let digests = ["gen-1", "gen-2"].map(|of| archive_digest(&world, &format!("{of}/{archive}")));
    assert_ne!(digests[0], digests[1]);
    let changed = &run.doc["changed"][0];
    assert_eq!(
        [&changed["from"]["sha256"], &changed["to"]["sha256"]],
        [&json!(digests[0]), &json!(digests[1])]
    );
}

#[test]
fn a_request_of_another_environment_does_not_keep_a_built_dependency() {
    let forge = [
        pkg("r-dep", "1.0"),
        pkg("needs-old", "1.0").depends(&["r-dep <2"]),
    ];
    let world = World::new(&base(), &forge);
    world.builds(
        &[
            ("r-demo", "0.1", "noarch", json!("cran")),
            ("r-dep", "2.0", "noarch", json!(null)),
        ],
        &[
            pkg("r-demo", "0.1").depends(&["r-dep"]),
            pkg("r-dep", "2.0"),
        ],
    );
    world.install("one", &["--cran", "demo"]);
    world.install("two", &["--env", "legacy", "--conda", "r-dep >=2"]);
    let requests = ["--remove", "r-demo", "--conda", "needs-old"];
    activated(&world, "three", &requests);
    assert_eq!(
        default_archives(&world, "gen-3"),
        ["needs-old-1.0-0.conda", "r-dep-1.0-0.conda"]
    );
    let of_legacy = world.path("project/gen-3/custom-pkgs/legacy");
    assert_eq!(names(&of_legacy), ["r-dep-2.0-0.conda"]);
}

/// The package of the channel has a limit that its recipe does not have, and the script knows no
/// package for a system requirement of the recipe.
#[test]
fn a_channel_replaces_a_removed_package_for_a_package_that_the_project_cannot_build() {
    let forge = [
        pkg("r-sf", "1.0"),
        pkg("r-map", "1.0").depends(&["r-sf <2", "r-base >=4.6,<4.7"]),
    ];
    let world = World::new(&r_base(), &forge);
    world.builds(
        &[("r-sf", "2.0", "noarch", json!("cran"))],
        &[pkg("r-sf", "2.0")],
    );
    world.install("one", &["--cran", "sf"]);
    world.builds(
        &[("r-map", "1.0", "arch", json!("cran"))],
        &[pkg("r-map", "1.0").depends(&["r-sf"])],
    );
    let requests = ["--remove", "r-sf", "--cran", "map"];
    assert_eq!(
        built(&passed(world.plan("dry", &requests))),
        [] as [&str; 0]
    );
    world.set_report("r-map", "unmapped", json!(["libclang"]));
    activated(&world, "two", &requests);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["r-map-1.0-0.conda", "r-sf-1.0-0.conda"]
    );
}

#[test]
fn a_channel_gives_the_package_that_a_recipe_needs_in_place_of_a_removed_one() {
    let forge = [
        pkg("r-sf", "1.0"),
        pkg("r-map", "1.0").depends(&["r-sf <2", "r-base >=4.6,<4.7"]),
    ];
    let world = World::new(&r_base(), &forge);
    world.builds(
        &[("r-sf", "2.0", "noarch", json!("cran"))],
        &[pkg("r-sf", "2.0")],
    );
    world.install("one", &["--cran", "sf"]);
    world.builds(
        &[("r-map", "1.0", "noarch", json!("cran"))],
        &[pkg("r-map", "1.0").depends(&["r-sf <2"])],
    );
    let requests = ["--remove", "r-sf", "--cran", "map"];
    assert_eq!(
        built(&passed(world.plan("dry", &requests))),
        [] as [&str; 0]
    );
    activated(&world, "two", &requests);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["r-map-1.0-0.conda", "r-sf-1.0-0.conda"]
    );
}

#[test]
fn a_build_gets_the_archive_of_a_removed_package_that_stays() {
    let world = World::new(&base(), &[pkg("r-dep", "0.1")]);
    world.builds(
        &[
            ("r-more", "1.0", "noarch", json!("cran")),
            ("r-dep", "0.2", "noarch", json!("cran")),
        ],
        &[
            pkg("r-more", "1.0").depends(&["r-dep"]),
            pkg("r-dep", "0.2"),
        ],
    );
    world.install("one", &["--cran", "more", "--cran", "dep"]);
    world.builds(
        &[("r-new", "1.0", "noarch", json!("cran"))],
        &[pkg("r-new", "1.0").depends(&["r-dep"])],
    );
    let requests = ["--remove", "r-dep", "--cran", "new"];
    passed(world.plan("two", &requests));
    assert_eq!(world.given("two", "r-new", "r-dep"), ["r-dep-0.2-0.conda"]);
    let given = world
        .install_dir("two")
        .join("build/in/hosts/r-new/private");
    assert_eq!(
        names(&given.join("noarch")),
        ["r-dep-0.2-0.conda", "repodata.json"]
    );
    activated(&world, "three", &requests);
}

/// `outliertree` of CRAN has `Rcereal` only in `LinkingTo`, and conda-forge does not have it.
#[test]
fn a_build_gets_a_removed_package_that_only_its_host_needs() {
    let world = World::new(&base(), &[]);
    let rcereal = pkg("r-rcereal", "1.3.2");
    world.builds(
        &[("r-rcereal", "1.3.2", "noarch", json!("cran"))],
        std::slice::from_ref(&rcereal),
    );
    world.install("one", &["--cran", "Rcereal"]);
    let outliertree = pkg("r-outliertree", "1.10.0").arch();
    world.builds(
        &[
            ("r-outliertree", "1.10.0", "arch", json!("cran")),
            ("r-rcereal", "1.3.2", "noarch", json!(null)),
        ],
        &[outliertree, rcereal],
    );
    world.set_report("r-outliertree", "requirements", linking(&["r-rcereal"]));
    let requests = ["--remove", "r-rcereal", "--cran", "outliertree"];
    assert_eq!(
        built(&passed(world.plan("dry", &requests))),
        ["r-rcereal", "r-outliertree"]
    );
    activated(&world, "two", &requests);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["r-outliertree-1.10.0-0.conda"]
    );
}

/// `ANN2` of CRAN has `testthat` only in `LinkingTo`, and conda-forge has `testthat`.
#[test]
fn a_build_gets_the_package_of_a_channel_and_not_a_removed_fork() {
    for (fork, depends, of_new) in [
        ("1.0", &[][..], &["r-fork"][..]),
        ("1.0.1", &[], &["r-fork"]),
        // The fork itself does not fit into the build.
        ("1.0", &["x-lib >=2"], &["r-fork", "x-lib <2"]),
    ] {
        let forge = [
            pkg("r-fork", "1.0"),
            pkg("x-lib", "1.0"),
            pkg("x-lib", "2.0"),
        ];
        let world = World::new(&base(), &forge);
        world.builds(
            &[("r-fork", fork, "noarch", json!("github"))],
            &[pkg("r-fork", fork).depends(depends).origin("the fork")],
        );
        world.install("one", &["--github", "me/fork@c1"]);
        world.builds(
            &[("r-new", "1.0", "noarch", json!("cran"))],
            &[pkg("r-new", "1.0")],
        );
        world.set_report("r-new", "requirements", linking(of_new));
        let requests = ["--remove", "r-fork", "--cran", "new"];
        passed(world.plan("dry", &requests));
        let host = world.install_dir("dry").join("build/in/hosts/r-new");
        assert!(!names(&host).contains(&"private".to_string()));
        let given = world.given("dry", "r-new", "r-fork");
        assert_eq!(given, ["r-fork-1.0-0.conda"]);
        activated(&world, "two", &requests);
    }
}

#[test]
fn a_removed_package_of_a_channel_does_not_block_a_new_request() {
    let forge = [
        pkg("r-sf", "1.0"),
        pkg("r-sf", "2.0"),
        pkg("r-map", "1.0").depends(&["r-sf <2", "r-base >=4.6,<4.7"]),
    ];
    let world = World::new(&r_base(), &forge);
    world.install("one", &["--conda", "r-sf"]);
    world.builds(
        &[("r-map", "1.0", "arch", json!("cran"))],
        &[pkg("r-map", "1.0").depends(&["r-sf"])],
    );
    world.set_report("r-map", "unmapped", json!(["libclang"]));
    activated(&world, "two", &["--remove", "r-sf", "--cran", "map"]);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["r-map-1.0-0.conda", "r-sf-1.0-0.conda"]
    );
}

#[test]
fn a_package_of_the_base_stays_after_the_removal_of_its_fork() {
    let mut packages = r_base();
    packages.push(pkg("r-dep", "1.0"));
    let forge = [
        pkg("r-dep", "1.5"),
        pkg("r-map", "1.0").depends(&["r-dep >=1.5,<2", "r-base >=4.6,<4.7"]),
    ];
    let world = World::new(&packages, &forge);
    world.builds(
        &[("r-dep", "2.0", "noarch", json!("github"))],
        &[pkg("r-dep", "2.0")],
    );
    world.install("one", &["--github", "me/dep@c1"]);
    world.builds(
        &[("r-map", "1.0", "noarch", json!("cran"))],
        &[pkg("r-map", "1.0").depends(&["r-dep"])],
    );
    activated(&world, "two", &["--remove", "r-dep", "--cran", "map"]);
    assert_eq!(default_archives(&world, "gen-2"), ["r-map-1.0-0.conda"]);
    assert!(
        world
            .locked("gen-2/project.lock", "default")
            .contains(&"r-dep 1.0".to_string())
    );
}

#[test]
fn a_package_that_the_base_lost_before_a_removal_explains_no_build() {
    let forge = [
        pkg("libz", "2.0"),
        pkg("wants", "1.0").depends(&["libz ==2.0"]),
        pkg("extra", "1.0"),
        demo(OUR_R, &[]),
    ];
    let world = World::new(&r_base(), &forge);
    // `wants` drops `r-lib` of the base.
    world.install("one", &["--conda", "wants", "--conda", "extra"]);
    world.builds(
        &[("r-demo", "1.0", "noarch", json!("cran"))],
        &[pkg("r-demo", "1.0").depends(&["absent"])],
    );
    let requests = ["--remove", "extra", "--cran", "demo"];
    assert_eq!(
        built(&passed(world.plan("dry", &requests))),
        [] as [&str; 0]
    );
    activated(&world, "two", &requests);
}

/// A project with `uses`, which needs `shared`, in one environment.
struct SharedArchive {
    world: World,
    environment: &'static str,
}

impl SharedArchive {
    fn in_each_environment() -> [Self; 3] {
        ["default", "legacy", "tools"].map(|environment| {
            let shared = Self {
                world: World::new(&base(), &[]),
                environment,
            };
            shared.publish(&pkg("shared", "1.0"));
            shared.publish(&pkg("uses", "1.0").depends(&["shared"]));
            shared.publish(&pkg("extra", "1.0"));
            shared
        })
    }

    fn publish(&self, package: &Pkg) {
        let is_tool = self.environment == "tools";
        self.world
            .publish(if is_tool { "tools" } else { "forge" }, package);
    }

    /// Only the environment of the base that the project does not use has `shared` 1.0.
    fn give_to_the_other_environment(&self) {
        let shared = pkg("shared", "1.0");
        if self.environment == "tools" {
            self.world.set_base(&[base(), vec![shared]].concat(), &[]);
        } else {
            self.world.set_base(&base(), &[shared]);
        }
    }

    fn requests(&self, removals: &[&'static str], new: &[&'static str]) -> Vec<&'static str> {
        let flag = if self.environment == "tools" {
            "--tool"
        } else {
            "--conda"
        };
        let removals = removals.iter().flat_map(|name| ["--remove", name]);
        let mut requests: Vec<&str> = removals
            .chain(new.iter().flat_map(|spec| [flag, spec]))
            .collect();
        if self.environment == "legacy" {
            requests.extend(["--env", "legacy"]);
        }
        requests
    }

    fn assert_keeps_the_version(&self, generation: &str) {
        let lock = if self.environment == "legacy" {
            "envs/legacy.lock"
        } else {
            "project.lock"
        };
        let locked = self
            .world
            .locked(&format!("{generation}/{lock}"), self.environment);
        assert!(locked.contains(&"shared 1.0".to_string()), "{locked:?}");
    }
}

#[test]
fn a_later_install_keeps_a_package_that_the_base_has_for_another_environment() {
    for project in SharedArchive::in_each_environment() {
        project.give_to_the_other_environment();
        project
            .world
            .install("one", &project.requests(&[], &["uses"]));
        project.publish(&pkg("shared", "2.0"));
        project.publish(&pkg("more", "1.0"));
        activated(&project.world, "two", &project.requests(&[], &["extra"]));
        project.assert_keeps_the_version("gen-2");
        activated(&project.world, "three", &project.requests(&[], &["more"]));
        project.assert_keeps_the_version("gen-3");
    }
}

#[test]
fn a_removal_keeps_a_package_that_a_new_base_has_for_another_environment() {
    for project in SharedArchive::in_each_environment() {
        let requests = project.requests(&[], &["uses", "extra"]);
        project.world.install("one", &requests);
        project.publish(&pkg("shared", "2.0"));
        project.give_to_the_other_environment();
        activated(&project.world, "two", &project.requests(&["extra"], &[]));
        project.assert_keeps_the_version("gen-2");
    }
}

#[test]
fn a_removed_request_leaves_its_version_to_the_package_that_needs_it() {
    for project in SharedArchive::in_each_environment() {
        project.give_to_the_other_environment();
        project.publish(&pkg("shared", "2.0"));
        let requests = project.requests(&[], &["uses", "shared ==1.0"]);
        project.world.install("one", &requests);
        activated(&project.world, "two", &project.requests(&["shared"], &[]));
        project.assert_keeps_the_version("gen-2");
    }
}

/// A project with `lib` 2.0 for a request, where the base has `lib` 1.0.
fn world_with_a_moved_package() -> World {
    let forge = [
        pkg("lib", "2.0"),
        pkg("extra", "1.0"),
        pkg("needs-old", "1.0").depends(&["lib <2"]),
    ];
    let world = World::new(&[pkg("lib", "1.0")], &forge);
    world.install("one", &["--conda", "lib >=2", "--conda", "extra"]);
    world
}

#[test]
fn scenario_the_channel_does_not_have_the_version_of_the_base() {
    let world = world_with_a_moved_package();
    world.withdraw("forge", &pkg("lib", "1.0"));
    world.install("two", &["--remove", "lib"]);
    assert_eq!(default_archives(&world, "gen-2"), ["extra-1.0-0.conda"]);
}

#[test]
fn a_new_request_can_need_the_version_of_the_base_that_no_channel_has() {
    let world = world_with_a_moved_package();
    world.withdraw("forge", &pkg("lib", "1.0"));
    world.install("two", &["--remove", "lib", "--conda", "needs-old"]);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["extra-1.0-0.conda", "needs-old-1.0-0.conda"]
    );
}

#[test]
fn scenario_the_channel_withdraws_the_version_of_a_request() {
    let world = world_with_a_moved_package();
    world.withdraw("forge", &pkg("lib", "2.0"));
    world.install("two", &["--remove", "extra"]);
    assert_eq!(default_archives(&world, "gen-2"), ["lib-2.0-0.conda"]);
}

/// The request needs another build of the version of the base.
#[test]
fn scenario_the_channel_withdraws_the_build_of_a_request() {
    for (environment, channel, name) in [
        ("default", "forge", "lib"),
        ("legacy", "forge", "lib"),
        ("tools", "tools", "base-tool"),
    ] {
        let world = World::new(&[pkg("lib", "1.0")], &[]);
        let other = pkg(name, "1.0").build("other");
        for package in [&other, &pkg("extra", "1.0")] {
            world.publish(channel, package);
        }
        let request = format!("{name} ==1.0 other");
        let flag = if channel == "tools" {
            "--tool"
        } else {
            "--conda"
        };
        let env = if environment == "legacy" {
            &["--env", "legacy"][..]
        } else {
            &[]
        };
        world.install("one", &[&[flag, &request, flag, "extra"], env].concat());
        world.withdraw(channel, &other);
        world.install("two", &[&["--remove", "extra"], env].concat());
        let archives = format!("project/gen-2/custom-pkgs/{environment}");
        assert_eq!(
            names(&world.path(&archives)),
            [other.file_name()],
            "{environment}"
        );
    }
}

/// In a named environment, a package that the project built for `default` comes before a channel.
#[test]
fn a_built_package_comes_before_a_version_of_the_base_that_no_channel_has() {
    for is_withdrawn in [false, true] {
        let old = for_our_r(pkg("r-dep", "1.0"));
        let mut packages = r_base();
        packages.push(old.clone());
        let world = World::new(&packages, &[pkg("extra", "1.0")]);
        world.builds(
            &[("r-dep", "2.0", "noarch", json!("github"))],
            &[pkg("r-dep", "2.0")],
        );
        world.install("one", &["--github", "me/dep"]);
        let requests = [
            "--conda",
            "r-dep >=2",
            "--conda",
            "extra",
            "--env",
            "legacy",
        ];
        world.install("two", &requests);
        if is_withdrawn {
            world.withdraw("forge", &old);
        }
        world.install("three", &["--remove", "r-dep", "--env", "legacy"]);
        let archives = names(&world.path("project/gen-3/custom-pkgs/legacy"));
        assert_eq!(
            archives,
            ["extra-1.0-0.conda", "r-dep-2.0-0.conda"],
            "{is_withdrawn}"
        );
    }
}

/// Only the fork has the version of the base and accepts `dep` 2.0.
#[test]
fn a_removed_fork_in_the_version_of_the_base_does_not_stay_for_a_request() {
    let of_base = for_our_r(pkg("r-dep", "1.0").depends(&["dep <2"]));
    let mut packages = r_base();
    packages.extend([of_base, pkg("dep", "1.0")]);
    let newer = for_our_r(pkg("r-dep", "3.0").depends(&["dep >=2"]));
    let world = World::new(&packages, &[pkg("dep", "2.0"), newer]);
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0").origin("the commit")],
    );
    world.install("one", &["--github", "me/dep", "--conda", "dep >=2"]);
    let of = |generation| default_archives(&world, generation);
    assert_eq!(of("gen-1"), ["dep-2.0-0.conda", "r-dep-1.0-0.conda"]);
    world.install("two", &["--remove", "r-dep"]);
    assert_eq!(of("gen-2"), ["dep-2.0-0.conda", "r-dep-3.0-0.conda"]);
}

/// The archive of the base accepts `dep` 2.0, and the fork does not.
#[test]
fn the_base_does_not_replace_a_fork_with_an_archive_that_no_channel_has() {
    let of_base = for_our_r(pkg("r-dep", "1.0"));
    let mut packages = r_base();
    packages.extend([of_base.clone(), pkg("dep", "1.0")]);
    let world = World::new(&packages, &[pkg("dep", "2.0")]);
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0")
            .origin("the commit")
            .depends(&["dep <2"])],
    );
    world.install("one", &["--github", "me/dep"]);
    let request = ["--conda", "dep >=2"];
    for is_withdrawn in [false, true] {
        if is_withdrawn {
            world.withdraw("forge", &of_base);
        }
        let run = world.plan("two", &request);
        let mut chain = requests_of_the_chain(&run);
        chain.sort();
        assert_eq!(chain, ["dep >=2", "r-dep ==1.0"], "{is_withdrawn}");
    }
}

/// A channel corrects the requirements of an archive in its index only. `mirror` is the same channel at
/// another URL than the one in the lock of the base.
#[test]
fn the_index_of_the_channel_wins_over_the_lock_of_the_base() {
    for channel in ["forge", "mirror"] {
        let lib = pkg("lib", "1.0");
        let forge = [pkg("lib", "2.0"), pkg("helper", "2.0")];
        let world = World::new(std::slice::from_ref(&lib), &forge);
        for package in forge.iter().chain([&lib]) {
            if !world.path("mirror").join(package.subdir).exists() {
                world.write_index("mirror", package.subdir, serde_json::Map::new());
            }
            world.publish("mirror", package);
        }
        let config = world.text("channels.toml");
        let config = config.replacen(&world.url("forge"), &world.url(channel), 1);
        write_file(&world.path("channels.toml"), config);
        world.install("one", &["--conda", "lib >=2", "--conda", "helper >=2"]);
        world.change_index(channel, lib.subdir, |records| {
            records[&lib.file_name()]["constrains"] = json!(["helper <2"]);
        });
        world.install("two", &["--remove", "lib"]);
        assert_eq!(
            default_archives(&world, "gen-2"),
            ["helper-2.0-0.conda", "lib-2.0-0.conda"],
            "{channel}"
        );
    }
}

/// No archive of the channel needs `helper` now, and `other` only constrains it.
#[test]
fn scenario_only_a_withdrawn_archive_needs_a_package_of_the_channel() {
    let tool = pkg("tool", "2.0").depends(&["helper"]);
    let other = pkg("other", "1.0");
    let forge = [
        pkg("tool", "1.0"),
        tool.clone(),
        pkg("helper", "1.0"),
        pkg("helper", "3.0"),
        other.clone(),
    ];
    let world = World::new(&[pkg("lib", "1.0")], &forge);
    world.change_index("forge", other.subdir, |records| {
        records[&other.file_name()]["constrains"] = json!(["helper <3"]);
    });
    world.install("one", &["--conda", "tool"]);
    world.withdraw("forge", &tool);
    world.install("two", &["--conda", "other"]);
    assert_eq!(
        default_archives(&world, "gen-2"),
        [
            "helper-1.0-0.conda",
            "other-1.0-0.conda",
            "tool-2.0-0.conda"
        ]
    );
}

/// Strict channel priority hides the archive of the base, because `first` has the name too.
#[test]
fn scenario_another_channel_hides_the_version_of_the_base() {
    for (environment, channel, name, flag) in [
        ("default", "forge", "lib", "--conda"),
        ("tools", "tools", "base-tool", "--tool"),
    ] {
        for is_withdrawn in [false, true] {
            let case = format!("{environment}, {is_withdrawn}");
            let world = World::new(&[pkg("lib", "1.0")], &[]);
            hide_behind_first(&world, channel);
            let old = format!("{name} <2");
            world.publish(channel, &pkg("needs-old", "1.0").depends(&[&old]));
            world.publish(channel, &pkg("extra", "1.0"));
            world.publish("first", &pkg(name, "3.0"));
            // Without a request that stays, the install takes the base and does not solve.
            world.install("one", &[flag, &format!("{name} >=2"), flag, "extra"]);
            if is_withdrawn {
                world.withdraw(channel, &pkg(name, "1.0"));
            }
            let requests = ["--remove", name, flag, "needs-old"];
            let run = activated(&world, "two", &requests);
            let removed = &run.doc["removed"][0];
            assert_eq!(removed["package"]["version"], "1.0", "{case}");
            assert_eq!(removed["is_of_base"], true, "{case}");
            let archives = format!("project/gen-2/custom-pkgs/{environment}");
            let archives = names(&world.path(&archives));
            let expected = ["extra-1.0-0.conda", "needs-old-1.0-0.conda"];
            assert_eq!(archives, expected, "{case}");
        }
    }
}

/// The request permits no `lib` of `first`, thus `forge` is the channel of `lib`.
#[test]
fn a_conflict_has_the_withdrawn_archive_that_the_solve_had() {
    let conflict = |is_withdrawn: bool| {
        let needs_new = pkg("needs-new", "1.0").depends(&["lib >=2"]);
        let world = World::new(&[pkg("lib", "1.0")], &[needs_new]);
        hide_behind_first(&world, "forge");
        world.publish("first", &pkg("lib", "3.0"));
        if is_withdrawn {
            world.withdraw("forge", &pkg("lib", "1.0"));
        }
        let run = world.plan("one", &["--conda", "lib <2", "--conda", "needs-new"]);
        assert_eq!(requests_of_the_chain(&run), ["needs-new *"]);
        run.doc["conflict"].clone()
    };
    assert_eq!(conflict(true), conflict(false));
}

/// The lock of the base has the URL of an archive without the credentials of its channel. The channel
/// has `lib` 2.0 too, thus each of the two requests alone can have its `lib`.
#[test]
fn a_conflict_has_the_other_versions_of_a_channel_with_credentials() {
    for is_withdrawn in [false, true] {
        let needs_new = pkg("needs-new", "1.0").depends(&["lib >=2"]);
        let old = pkg("lib", "1.0");
        let world = World::new(std::slice::from_ref(&old), &[pkg("lib", "2.0"), needs_new]);
        if is_withdrawn {
            world.withdraw("forge", &old);
        }
        let routes = Routes::default();
        for subdir in ["noarch", PLATFORM] {
            let path = format!("forge/{subdir}/repodata.json");
            let index = world.text(&path).into_bytes();
            let mut routes = routes.lock().expect("routes");
            routes.insert(format!("/{path}"), index);
        }
        let address = serve(&routes);
        for (file, channel) in [
            ("base/base.lock", format!("http://{address}/forge")),
            (
                "channels.toml",
                format!("http://alice:s3cret@{address}/forge"),
            ),
        ] {
            let text = world.text(file).replace(&world.url("forge"), &channel);
            write_file(&world.path(file), text);
        }
        let run = world.plan("one", &["--conda", "lib <2", "--conda", "needs-new"]);
        let mut chain = requests_of_the_chain(&run);
        chain.sort();
        assert_eq!(chain, ["lib <2", "needs-new *"], "{is_withdrawn}");
    }
}

/// The project built `r-dep` 2.0 for `default`, and `legacy` has it too.
#[test]
fn a_conflict_beside_a_built_package_has_the_withdrawn_archive() {
    for is_withdrawn in [false, true] {
        let old = for_our_r(pkg("r-dep", "1.0"));
        let mut packages = r_base();
        packages.push(old.clone());
        let needs_new = pkg("needs-new", "1.0").depends(&["r-dep >=2"]);
        let world = World::new(&packages, &[needs_new]);
        world.builds(
            &[("r-dep", "2.0", "noarch", json!("github"))],
            &[pkg("r-dep", "2.0")],
        );
        world.install("one", &["--github", "me/dep"]);
        world.install("two", &["--conda", "r-dep >=2", "--env", "legacy"]);
        if is_withdrawn {
            world.withdraw("forge", &old);
        }
        let requests = ["--conda", "r-dep <2", "--env", "legacy"];
        let run = world.plan("possible", &requests);
        assert_eq!(run.code, 0, "{}\n{}", run.doc, run.stderr);
        let requests = [&requests[..], &["--conda", "needs-new"]].concat();
        let run = world.plan("conflict", &requests);
        let mut chain = requests_of_the_chain(&run);
        chain.sort();
        assert_eq!(chain, ["needs-new *", "r-dep <2"], "{is_withdrawn}");
    }
}

/// The base of the next release has no `helper`, and the project has it only from the old base.
#[test]
fn a_withdrawn_archive_can_need_a_package_that_left_the_base() {
    let tool = pkg("tool", "2.0").depends(&["helper"]);
    let forge = [pkg("tool", "1.0"), tool.clone(), pkg("other", "1.0")];
    let world = World::new(&[pkg("lib", "1.0"), pkg("helper", "1.0")], &forge);
    world.install("one", &["--conda", "tool"]);
    world.withdraw("forge", &tool);
    world.set_base(&[pkg("lib", "1.0")], &[pkg("base-tool", "1.0")]);
    world.install("two", &["--conda", "other"]);
    assert_eq!(
        default_archives(&world, "gen-2"),
        [
            "helper-1.0-0.conda",
            "other-1.0-0.conda",
            "tool-2.0-0.conda"
        ]
    );
}

#[test]
fn a_conflict_knows_the_version_of_the_base_that_no_channel_has() {
    let world = world_with_a_moved_package();
    world.withdraw("forge", &pkg("lib", "1.0"));
    let run = world.plan("two", &["--conda", "needs-old"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let reason = run.doc["conflict"]["reason"].as_str().expect("reason");
    assert!(
        reason.contains("lib 1.0, which conflicts with lib >=2"),
        "{reason}"
    );
}

#[test]
fn an_archive_of_the_other_environment_of_the_base_is_as_after_two_installs() {
    for project in SharedArchive::in_each_environment() {
        project.give_to_the_other_environment();
        let requests = project.requests(&[], &["uses ==1.0", "extra"]);
        project.world.install("one", &requests);
        project.publish(&pkg("shared", "2.0"));
        project.publish(&pkg("uses", "2.0").depends(&["shared"]));
        let requests = project.requests(&["extra"], &["uses ==2.0"]);
        activated(&project.world, "two", &requests);
        project.assert_keeps_the_version("gen-2");
    }
}

/// The base of a new release that refuses the requests `old-a` and `old-b` of `gen-1`.
fn world_with_two_refused_requests() -> World {
    let forge = [
        pkg("old-a", "1.0").depends(&["lib <2"]),
        pkg("old-b", "1.0").depends(&["lib <2"]),
        pkg("old-b", "2.0"),
        pkg("tiny", "1.0"),
        pkg("other", "1.0"),
    ];
    let world = World::new(&[pkg("lib", "1.0")], &forge);
    let requests = [
        "--conda", "old-a", "--conda", "old-b <2", "--conda", "other",
    ];
    world.install("one", &requests);
    let new = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    world.set_base(&new, &[]);
    world.withdraw("forge", &pkg("lib", "1.0"));
    world
}

/// One removal after the other would stop at the first one.
#[test]
fn all_removals_of_an_install_leave_in_one_solve() {
    let world = world_with_two_refused_requests();
    for name in ["old-a", "old-b"] {
        assert_eq!(world.plan(name, &["--remove", name]).code, 3);
    }
    let requests = ["--remove", "old-a", "--remove", "old-b", "--conda", "tiny"];
    activated(&world, "two", &requests);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["other-1.0-0.conda", "tiny-1.0-0.conda"]
    );
}

#[test]
fn a_refused_request_that_a_new_one_replaces_must_leave_too() {
    let world = world_with_two_refused_requests();
    let before = snapshot(&world.path("project"));
    let requests = ["--remove", "old-a", "--conda", "old-b >=2"];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("add `--remove conda:old-b` to the install"),
        "{hint}"
    );
    assert_eq!(snapshot(&world.path("project")), before);
    let command = [&requests[..], &["--remove", "conda:old-b"]].concat();
    activated(&world, "two", &command);
    assert_eq!(
        default_archives(&world, "gen-2"),
        ["old-b-2.0-0.conda", "other-1.0-0.conda"]
    );

    // A new release can refuse an old request before the solve.
    let world = world_with_two_refused_requests();
    let project = world.text("project/gen-1/project.toml");
    let project = project.replace("old-b = \"<2\"", "old-b = \"one or two\"");
    write_file(&world.path("project/gen-1/project.toml"), project);
    let run = world.plan("no", &requests);
    let message = refused(&run, 2);
    for text in ["one or two", "add `--remove conda:old-b` to the install"] {
        assert!(message.contains(text), "{message}");
    }

    // No hint, when the install does not solve with it.
    let world = world_with_two_refused_requests();
    let run = world.plan("no", &["--remove", "old-a", "--conda", "old-b >=3"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(!hint.contains("--remove"), "{hint}");
}

#[test]
fn the_hint_names_only_the_old_requests_that_the_base_refuses() {
    let world = world_with_two_refused_requests();
    let requests = [
        "--remove",
        "old-a",
        "--conda",
        "old-b >=2",
        "--conda",
        "other",
    ];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("add `--remove conda:old-b` to the install"),
        "{hint}"
    );
    activated(
        &world,
        "two",
        &[&requests[..], &["--remove", "conda:old-b"]].concat(),
    );
}

#[test]
fn the_hint_names_the_old_request_in_each_place() {
    for (flag, environment, place) in [
        ("--tool", &[][..], "tool:old"),
        ("--pypi", &[], "pypi:old"),
        ("--conda", &["--env", "legacy"], "conda:old"),
        ("--pypi", &["--env", "legacy"], "pypi:old"),
    ] {
        let (world, routes) = world_with_index(&[python()], &[]);
        publish_wheels(&routes, "old", &["1.0"], &[]);
        publish_wheels(&routes, "extra", &["1.0"], &[]);
        for package in [pkg("old", "1.0"), pkg("extra", "1.0")] {
            world.publish("forge", &package);
            world.publish("tools", &package);
        }
        let old = [&[flag, "old <2", flag, "extra"][..], environment].concat();
        world.install("one", &old);
        let project = world.text("project/gen-1/project.toml");
        let refused_now = project.replace("\"<2\"", "\"one or two\"");
        assert_ne!(refused_now, project);
        write_file(&world.path("project/gen-1/project.toml"), refused_now);
        let requests = [&["--remove", "extra", flag, "old"][..], environment].concat();
        let run = world.plan("no", &requests);
        let hint = format!("add `--remove {place}` to the install");
        let message = refused(&run, 2);
        assert!(message.contains(&hint), "{message}");
    }
}

/// `old` 2.0 needs `lib <2`, and the base has `lib` 2.0. The versions of `more` are in the channel too.
fn world_with_an_old_version(more: &[&str]) -> World {
    let forge = || {
        let more = more
            .iter()
            .map(|version| pkg("old", version).depends(&["absent"]));
        [
            pkg("old", "1.0"),
            pkg("old", "2.0").depends(&["lib <2"]),
            pkg("lib", "1.0"),
            pkg("tiny", "1.0"),
        ]
        .into_iter()
        .chain(more)
        .collect::<Vec<_>>()
    };
    let world = World::new(&[pkg("lib", "2.0")], &forge());
    world.set_base(&[pkg("lib", "2.0")], &[pkg("lib", "2.0")]);
    for package in forge() {
        world.publish("tools", &package);
    }
    world
}

#[test]
fn an_older_version_of_a_request_names_the_newest_one_and_its_request() {
    for (more, newest) in [(&[][..], "2.0"), (&["3.0"][..], "3.0")] {
        for (arguments, environment) in [
            (&["--tool"][..], "tools"),
            (&["--conda"], "default"),
            (&["--env", "x", "--conda"], "x"),
        ] {
            let world = world_with_an_old_version(more);
            let locked = |generation: &str| {
                let named = format!("{generation}/envs/x.lock");
                let primary = format!("{generation}/project.lock");
                let lock = if environment == "x" { named } else { primary };
                world.locked(&lock, environment)
            };
            let plan = passed(world.plan("one", &[arguments, &["old"]].concat()));
            let expected = json!([{
                "name": "old",
                "version": "1.0",
                "newest": newest,
                "ecosystem": "conda",
                "environment": environment,
                "platform": PLATFORM,
                "request": { "name": "old", "specifier": ">=2.0", "source": "project" },
                "searched": true,
                "hint": null,
                "because": null,
            }]);
            assert_eq!(plan.doc["older"], expected, "{}", plan.doc);
            passed(world.build("one"));
            passed(world.lock("one"));
            passed(world.check("one"));
            let active = passed(world.activate("one"));
            assert_eq!(active.doc["older"], expected, "{}", active.doc);
            let line = format!(
                "`old` in `{environment}` ({PLATFORM}) has the version 1.0, and the channel has {newest}. Request `old >=2.0` for a newer one."
            );
            for run in [&plan, &active] {
                assert_eq!(run.stderr.lines().next(), Some(line.as_str()));
            }
            assert_has(&locked("gen-1"), &["old 1.0", "lib 2.0"]);

            let requests = [arguments, &["old >=2.0"]].concat();
            world.prepare("two", &requests);
            let active = passed(world.activate("two"));
            assert_has(&locked("gen-2"), &["old 2.0", "lib 1.0"]);
            // A request with a version has no entry.
            assert_eq!(active.doc["older"], json!([]));
        }
    }
}

#[test]
fn a_newer_version_that_drops_a_package_of_the_base_has_no_request() {
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let more = [
        pkg("old", "1.0"),
        pkg("old", "2.0").depends(&["lib <2"]),
        pkg("lib", "1.0"),
    ];
    for (flag, channel) in [("--conda", "forge"), ("--tool", "tools")] {
        let world = World::new(&base, &[]);
        world.set_base(&base, &base);
        for package in &more {
            world.publish(channel, package);
        }
        let plan = passed(world.plan("one", &[flag, "old"]));
        let older = plan.doc["older"].as_array().expect("older");
        assert_eq!(older.len(), 1, "{older:?}");
        assert_eq!(older[0]["newest"], "2.0");
        assert!(older[0]["request"].is_null(), "{older:?}");
        assert_eq!(older[0]["searched"], true, "{older:?}");
    }
}

#[test]
fn only_the_first_older_versions_get_a_search() {
    let names: Vec<String> = (10..21).map(|number| format!("old-{number}")).collect();
    let mut forge = vec![pkg("lib", "1.0")];
    for name in &names {
        forge.extend([pkg(name, "1.0"), pkg(name, "2.0").depends(&["lib <2"])]);
    }
    let world = World::new(&[pkg("lib", "2.0")], &forge);
    let requests = names.iter().flat_map(|name| ["--conda", name.as_str()]);
    let plan = passed(world.plan("one", &requests.collect::<Vec<_>>()));
    let older = plan.doc["older"].as_array().expect("older");
    let searched: Vec<bool> = older.iter().map(|of| !of["request"].is_null()).collect();
    assert_eq!(searched, [&[true; 10][..], &[false]].concat());
}

#[test]
fn a_prerelease_is_newer_only_for_a_prerelease() {
    for (version, newest) in [("1.0", None), ("1.0rc1", Some("2.0rc1"))] {
        let forge = [
            pkg("old", version),
            pkg("old", "2.0rc1").depends(&["lib <2"]),
            pkg("lib", "1.0"),
        ];
        let world = World::new(&[pkg("lib", "2.0")], &forge);
        let plan = passed(world.plan("one", &["--conda", "old"]));
        let older = &plan.doc["older"][0]["newest"];
        assert_eq!(older.as_str(), newest, "{}", plan.doc);
    }
}

/// `r-demo` of the channel has no limit, and its release on CRAN needs `lib >=2`. The solve of a trial
/// has only the first one.
#[test]
fn an_older_version_has_no_request_in_an_install_with_an_r_package() {
    let mut base = r_base();
    base.retain(|of| of.name != "lib");
    base.push(pkg("lib", "2.0"));
    let forge = [
        pkg("old", "1.0"),
        pkg("old", "2.0").depends(&["lib <2"]),
        pkg("lib", "1.0"),
        for_our_r(pkg("r-demo", "1.0")),
    ];
    let world = World::new(&base, &forge);
    let needs = &["lib >=2"][..];
    write_recipes(
        &world,
        &[recipe("r-demo", "1.0", Some("cran"), needs, needs)],
    );
    let plan = passed(world.plan("one", &["--cran", "demo", "--conda", "old"]));
    assert_eq!(plan.doc["older"][0]["newest"], "2.0", "{}", plan.doc);
    assert!(plan.doc["older"][0]["request"].is_null(), "{}", plan.doc);
    assert_eq!(plan.doc["older"][0]["searched"], false, "{}", plan.doc);
    let plan = world.plan("two", &["--cran", "demo", "--conda", "old >=2.0"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
}

#[test]
fn a_request_for_a_newer_version_gives_no_prerelease() {
    let lib = &["lib <2"][..];
    for (of_2, more, specifier) in [
        (lib, "3.0rc1", json!(">=2.0,<=2.0")),
        (&["absent"], "2.0rc1", Value::Null),
    ] {
        let forge = [
            pkg("old", "1.0"),
            pkg("old", "2.0").depends(of_2),
            pkg("old", more).depends(lib),
            pkg("lib", "1.0"),
        ];
        let world = World::new(&[pkg("lib", "2.0")], &forge);
        let plan = passed(world.plan("one", &["--conda", "old"]));
        let older = &plan.doc["older"][0];
        assert_eq!(older["newest"], "2.0", "{}", plan.doc);
        assert_eq!(older["request"]["specifier"], specifier, "{}", plan.doc);
        if let Some(specifier) = specifier.as_str() {
            world.install("two", &["--conda", &format!("old {specifier}")]);
            assert_has(&world.locked("gen-1/project.lock", "default"), &["old 2.0"]);
        }
    }
}

#[test]
fn another_spelling_of_a_version_is_not_newer() {
    let forge = [
        pkg("old", "1.0"),
        pkg("old", "1.0.0").depends(&["lib <2"]),
        pkg("lib", "1.0"),
    ];
    let world = World::new(&[pkg("lib", "2.0")], &forge);
    let plan = passed(world.plan("one", &["--conda", "old"]));
    assert_eq!(plan.doc["older"], json!([]));
}

#[test]
fn a_request_for_a_build_of_each_version_can_have_an_older_version() {
    let world = world_with_an_old_version(&[]);
    let plan = passed(world.plan("one", &["--conda", "old * 0"]));
    assert_eq!(plan.doc["older"][0]["newest"], "2.0", "{}", plan.doc);
    let request = &plan.doc["older"][0]["request"];
    let request = format!(
        "{} {}",
        text_of(request, "name"),
        text_of(request, "specifier")
    );
    world.install("two", &["--conda", &request]);
    assert_has(&world.locked("gen-1/project.lock", "default"), &["old 2.0"]);
}

/// The old request has an exact version, which comes first between two requests of the install.
#[test]
fn a_hint_for_an_environment_names_the_request_of_the_install() {
    let forge = [
        pkg("one", "1.0").depends(&["part ==1.0"]),
        pkg("two", "1.0").depends(&["part ==2.0"]),
        pkg("part", "1.0"),
        pkg("part", "2.0"),
    ];
    let world = World::new(&base(), &forge);
    world.install("one", &["--conda", "one ==1.0"]);
    let plan = world.plan("two", &["--conda", "two"]);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(hint.starts_with("`two` solves alone"), "{hint}");
}

/// `a-user` solves only with the build of the project, which leaves with the request `r-fork`. Only the
/// request `old-c` must leave, and `plan` learns that `r-fork` can stay after it looked at `a-user`.
#[test]
fn the_hint_looks_again_at_a_request_after_another_one_can_stay() {
    let base = |more: Vec<Pkg>| {
        let mut base = r_base();
        base.retain(|of| of.name != "lib");
        base.push(for_our_r(pkg("r-fork", "1.0").depends(&["mark ==1.0"])));
        base.push(pkg("mark", "1.0"));
        base.extend(more);
        base
    };
    let forge = [
        pkg("a-user", "1.0").depends(&["r-fork", "mark >=2"]),
        pkg("mark", "2.0"),
        pkg("old-c", "1.0").depends(&["lib <2"]),
        pkg("old-c", "2.0"),
        pkg("tiny", "1.0"),
    ];
    let world = World::new(&base(vec![pkg("lib", "1.0")]), &forge);
    write_recipes(&world, &[recipe("r-fork", "1.0", Some("cran"), &[], &[])]);
    let same = ["--build", "--cran", "fork", "--conda", "a-user"];
    let one = [&same[..], &["--conda", "old-c <2", "--conda", "tiny"]].concat();
    world.install("one", &one);
    let new = vec![pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    world.set_base(&base(new), &[]);
    world.withdraw("forge", &pkg("lib", "1.0"));
    let two = [&same[..], &["--conda", "old-c >=2", "--remove", "tiny"]].concat();
    let plan = world.plan("two", &two);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains("add `--remove conda:old-c` to the install"),
        "{hint}"
    );
    passed(world.plan("three", &[&two[..], &["--remove", "conda:old-c"]].concat()));
}

/// Each step to a smaller hint is a solve, and a command line has no limit for its requests.
#[test]
fn a_long_hint_stops_to_shrink_and_stays_true() {
    let names: Vec<String> = (10..22).map(|number| format!("ok-{number}")).collect();
    let mut forge: Vec<Pkg> = names.iter().map(|name| pkg(name, "1.0")).collect();
    forge.extend([
        pkg("old", "1.0").depends(&["lib <2"]),
        pkg("old", "2.0"),
        pkg("tiny", "1.0"),
    ]);
    let world = World::new(&[pkg("lib", "1.0")], &forge);
    let same: Vec<&str> = names.iter().flat_map(|of| ["--conda", of]).collect();
    let one = [&same[..], &["--conda", "old <2", "--conda", "tiny"]].concat();
    world.install("one", &one);
    let new = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    world.set_base(&new, &[]);
    world.withdraw("forge", &pkg("lib", "1.0"));
    let two = [&same[..], &["--conda", "old >=2", "--remove", "tiny"]].concat();
    let plan = world.plan("two", &two);
    assert_eq!(plan.code, 3, "{}", plan.doc);
    let hint = plan.doc["conflict"]["hint"].as_str().expect("hint");
    assert!(
        hint.contains(
            "add `--remove conda:ok-20 --remove conda:ok-21 --remove conda:old` to the install"
        ),
        "{hint}"
    );
}

/// Strict channel priority: no request can give a version of the second channel.
#[test]
fn the_newest_version_is_the_one_of_the_channel_that_gives_the_package() {
    for (first, older) in [(&["1.0"][..], json!([])), (&[], json!(["2.0"]))] {
        let world = world_with_an_old_version(&[]);
        hide_behind_first(&world, "forge");
        for version in first {
            world.publish("first", &pkg("old", version));
        }
        let plan = passed(world.plan("one", &["--conda", "old"]));
        let entries = plan.doc["older"].as_array().expect("older").iter();
        let newest: Vec<&str> = entries.map(|of| text_of(of, "newest")).collect();
        assert_eq!(json!(newest), older);
    }
}

#[test]
fn only_a_request_of_the_install_names_a_newer_version() {
    let world = world_with_an_old_version(&[]);
    world.install("one", &["--conda", "old"]);
    let plan = passed(world.plan("two", &["--conda", "tiny"]));
    assert_eq!(plan.doc["older"], json!([]));
    let plan = passed(world.plan("three", &["--conda", "old"]));
    assert_eq!(plan.doc["older"][0]["newest"], "2.0", "{}", plan.doc);
}

/// The project built `r-one` and `r-two`, and a new release has another minor version of R.
#[test]
fn a_request_with_the_same_text_as_the_old_one_must_leave_too() {
    let built_for = |name: &str, r: &str| pkg(name, "1.0").depends(&[r]);
    let world = World::new(&[pkg("r-base", "4.6.2")], &[]);
    let report = ["r-one", "r-two"].map(|name| (name, "1.0", "noarch", json!("cran")));
    let archives = ["r-one", "r-two"].map(|name| built_for(name, "r-base >=4.6,<4.7"));
    world.builds(&report, &archives);
    world.install("one", &["--cran", "one", "--cran", "two"]);
    world.set_base(&[pkg("r-base", "4.7.1")], &[]);
    world.withdraw("forge", &pkg("r-base", "4.6.2"));
    world.builds(&report[1..], &[built_for("r-two", "r-base >=4.7,<4.8")]);
    let requests = ["--remove", "r-one", "--cran", "two"];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("add `--remove conda:r-two` to the install"),
        "{hint}"
    );
    let command = [&requests[..], &["--remove", "conda:r-two"]].concat();
    activated(&world, "two", &command);
    assert_eq!(default_archives(&world, "gen-2"), ["r-two-1.0-0.conda"]);
}

#[test]
fn a_dependency_that_comes_from_another_source_did_not_leave() {
    let mut packages = base();
    packages.push(python());
    let forge = [
        pkg("demo-pkg", "1.0")
            .pypi_name("demo-pkg")
            .depends(&["six-pkg"]),
        pkg("six-pkg", "1.0").pypi_name("six-pkg"),
    ];
    let (world, routes) = world_with_index(&packages, &forge);
    publish_wheels(&routes, "demo-pkg", &["1.0"], &["six-pkg"]);
    publish_wheels(&routes, "six-pkg", &["1.0"], &[]);
    world.install("one", &["--conda", "demo-pkg"]);
    let requests = ["--remove", "demo-pkg", "--pypi", "demo-pkg"];
    let run = activated(&world, "two", &requests);
    assert_eq!(run.doc["left"], json!([]));
    let changed = &run.doc["changed"];
    assert_eq!(changed[1]["from"]["section"], "conda");
    assert_eq!(
        without_digests(&changed[1]["to"]),
        json!({
            "name": "six-pkg", "version": "1.0", "section": "pypi",
            "archive": "six_pkg-1.0-py3-none-any.whl",
        })
    );
    let line = "changed in `default`: `demo-pkg` 1.0 of conda -> 1.0 of PyPI, `six-pkg` 1.0 of conda -> 1.0 of PyPI";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

/// `matplotlib` of conda-forge needs `matplotlib-base`, and the two give one PyPI name.
#[test]
fn a_package_that_left_did_not_change_into_another_one_that_was_there() {
    let small = pkg("matplotlib-base", "3.10.0").pypi_name("matplotlib");
    let forge = [
        pkg("matplotlib", "3.10.0")
            .pypi_name("matplotlib")
            .depends(&["matplotlib-base", "pyside6"]),
        pkg("pyside6", "6.9.0"),
        pkg("plots", "1.0").depends(&["matplotlib"]),
    ];
    let world = World::new(&[python(), small], &forge);
    world.install("one", &["--conda", "plots"]);
    let run = activated(&world, "two", &["--remove", "plots"]);
    let line = "not in `default`: `matplotlib` 3.10.0, `pyside6` 6.9.0\n";
    assert!(run.stderr.contains(line), "{}", run.stderr);
    assert_eq!(run.doc["changed"], json!([]));
}

/// `ray-core` and `ray-default` of conda-forge give one PyPI name.
#[test]
fn a_package_of_the_base_still_gives_the_name_of_a_request_that_left() {
    let core = pkg("ray-core", "2.0").pypi_name("ray");
    let forge = [pkg("ray-default", "2.0")
        .pypi_name("ray")
        .depends(&["ray-core"])];
    let (world, _) = world_with_index(&[python(), core], &forge);
    world.install("one", &["--conda", "ray-default", "--pypi", "ray"]);
    let requests = ["--remove", "ray-default", "--remove", "ray"];
    let run = activated(&world, "two", &requests);
    let line = "the request for `ray` left, and `default` has `ray-core` 2.0 of conda, the package of the base";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn the_text_names_the_new_package_when_its_name_is_another_one() {
    let mut packages = base();
    packages.push(python());
    let pytorch = pkg("pytorch", "1.0").pypi_name("torch");
    let (world, routes) = world_with_index(&packages, &[pytorch]);
    publish_wheels(&routes, "torch", &["1.0"], &[]);
    world.install("one", &["--conda", "pytorch"]);
    let run = activated(&world, "two", &["--remove", "pytorch", "--pypi", "torch"]);
    let line = "changed in `default`: `pytorch` 1.0 of conda -> `torch` 1.0 of PyPI\n";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn scenario_two_conda_packages_give_the_removed_pypi_package() {
    let of = |name: &str, version: &str| pkg(name, version).pypi_name("demo");
    let mut packages = base();
    packages.push(python());
    for (first, second) in [("1.0", "2.0"), ("2.0", "1.0")] {
        let forge = [of("demo", first), of("demo-base", second)];
        let (world, _) = world_with_index(&packages, &forge);
        // Only a solver that takes `demo` of conda accepts this request.
        let request = format!("demo =={first}");
        let requests = [
            "--conda",
            "demo",
            "--conda",
            "demo-base",
            "--pypi",
            &request,
        ];
        world.install("one", &requests);
        let run = activated(&world, "two", &["--remove", "pypi:demo"]);
        let package = &run.doc["removed"][0]["package"];
        assert_eq!(
            (&package["name"], &package["version"]),
            (&json!("demo"), &json!(first))
        );
    }
}

#[test]
fn a_package_that_is_not_the_provider_is_not_needed_by_the_wheel() {
    let mut packages = base();
    packages.push(python());
    let forge = [
        pkg("demo", "1.0").pypi_name("demo"),
        pkg("demo-base", "2.0").pypi_name("demo"),
        pkg("more", "1.0").depends(&["demo-base"]),
    ];
    let (world, routes) = world_with_index(&packages, &forge);
    publish_wheels(&routes, "needs", &["1.0"], &["demo"]);
    let requests = [
        "--conda",
        "demo",
        "--conda",
        "demo-base",
        "--conda",
        "more",
        "--pypi",
        "needs",
    ];
    world.install("one", &requests);
    let run = activated(&world, "two", &["--remove", "demo-base"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["conda:more"]));
    let run = activated(&world, "three", &["--remove", "conda:demo"]);
    let package = &run.doc["removed"][0]["package"];
    assert_eq!(package, &Value::Null, "{}", run.doc);
}

/// As `librosa`, which needs `msgpack-python`: the base has the wheel `msgpack`.
#[test]
fn scenario_a_conda_package_needs_a_wheel() {
    let conda = pkg("msgpack-python", "1.0")
        .pypi_name("msgpack")
        .depends(&["python"]);
    let sound = pkg("sound", "1.0").depends(&["python", "msgpack-python"]);
    let world = World::new(&[python()], &[conda, sound]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "msgpack", &["1.0"], &[]);
    world.add_base_wheel(&address, "msgpack", &[]);
    world.install("one", &["--conda", "sound", "--pypi", "msgpack"]);
    let run = activated(&world, "two", &["--remove", "pypi:msgpack"]);
    let removed = &run.doc["removed"][0];
    assert_eq!(removed["package"]["name"], "msgpack");
    assert_eq!(removed["needed_by"], json!(["conda:sound"]));
}

/// `tool` of PyPI brings the wheel `docs` 1.0 into the project, and conda has 2.0.
#[test]
fn scenario_a_conda_package_uses_a_wheel_of_an_earlier_install() {
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let snake = pkg("snake", "1.0").depends(&["python", "docs"]);
    let (world, routes) = world_with_index(&[python()], &[docs, snake]);
    publish_wheels(&routes, "docs", &["1.0"], &[]);
    publish_wheels(&routes, "tool", &["1.0"], &["docs"]);
    world.install("one", &["--pypi", "tool"]);
    activated(&world, "two", &["--conda", "snake"]);
    let conda = world.locked("gen-2/project.lock", "default");
    assert_eq!(conda, ["python 3.12.16", "snake 1.0"]);
    let lock = world.text("project/gen-2/project.lock");
    assert!(lock.contains("docs-1.0-py3-none-any.whl"), "{lock}");
}

/// No request of PyPI is left, and the base has no wheel.
#[test]
fn scenario_a_removal_keeps_a_wheel_that_a_conda_package_uses() {
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let snake = pkg("snake", "1.0").depends(&["python", "docs"]);
    let (world, routes) = world_with_index(&[python()], &[docs, snake]);
    publish_wheels(&routes, "docs", &["1.0"], &[]);
    publish_wheels(&routes, "tool", &["1.0"], &["docs"]);
    world.install("one", &["--pypi", "tool"]);
    world.install("two", &["--conda", "snake"]);
    activated(&world, "three", &["--remove", "pypi:tool"]);
    let conda = world.locked("gen-3/project.lock", "default");
    let lock = world.text("project/gen-3/project.lock");
    assert_eq!(conda, ["python 3.12.16", "snake 1.0"]);
    assert!(lock.contains("docs-1.0-py3-none-any.whl"), "{lock}");
}

/// A PyPI request replaced `hmm` of the base, which comes back. No rule selects a wheel then, and the
/// solution without the wheels counts.
#[test]
fn scenario_a_conda_package_of_the_base_comes_back_in_place_of_a_wheel() {
    let hmm = pkg("hmm", "1.0").pypi_name("hmm").depends(&["python"]);
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let snake = pkg("snake", "1.0").depends(&["python", "docs"]);
    let world = World::new(&[python(), hmm], &[docs, snake]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "docs", &["1.0"], &[]);
    publish_wheels(&routes, "hmm", &["0.9"], &[]);
    world.add_base_wheel(&address, "docs", &[]);
    world.install("one", &["--conda", "snake", "--pypi", "hmm ==0.9"]);
    let run = activated(&world, "two", &["--remove", "pypi:hmm"]);
    let conda = world.locked("gen-2/project.lock", "default");
    assert_eq!(
        conda,
        ["docs 2.0", "hmm 1.0", "python 3.12.16", "snake 1.0"]
    );
    let changed = run.doc["changed"].as_array().expect("changed");
    let names: Vec<&Value> = changed.iter().map(|of| &of["to"]["name"]).collect();
    assert_eq!(names, ["docs", "hmm"], "{changed:?}");
}

#[test]
fn scenario_a_pypi_request_names_the_wheel_of_an_earlier_conda_request() {
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let snake = pkg("snake", "1.0").depends(&["python", "docs"]);
    let world = World::new(&[python()], &[docs, snake]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "docs", &["1.0", "2.0"], &[]);
    world.add_base_wheel(&address, "docs", &[]);
    world.install("one", &["--conda", "snake"]);
    let run = activated(&world, "two", &["--pypi", "docs"]);
    let conda = world.locked("gen-2/project.lock", "default");
    let lock = world.text("project/gen-2/project.lock");
    assert_eq!(conda, ["python 3.12.16", "snake 1.0"]);
    assert!(lock.contains("docs-1.0-py3-none-any.whl"), "{lock}");
    assert_eq!(run.doc["changed"], json!([]));
    assert_eq!(run.doc["older"][0]["newest"], "2.0");
}

/// As `igraph`, a C library in conda and a Python package in PyPI.
#[test]
fn scenario_a_removed_library_has_the_name_of_a_wheel() {
    let world = World::new(&[python()], &[pkg("graph", "2.0")]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "graph", &["1.0"], &[]);
    world.add_base_wheel(&address, "graph", &[]);
    world.install("one", &["--conda", "graph"]);
    let run = activated(&world, "two", &["--remove", "conda:graph"]);
    assert_eq!(run.doc["removed"][0]["package"], Value::Null);
    assert_eq!(run.doc["changed"], json!([]));
}

/// As `boto3`, whose newest version excludes the wheel `botocore` of the base.
#[test]
fn scenario_a_package_that_is_older_because_of_a_wheel_is_named() {
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let forge = [
        docs,
        pkg("boto", "2.0").depends(&["python", "docs >=2"]),
        pkg("boto", "1.0").depends(&["python", "docs"]),
        pkg("snake", "1.0").depends(&["python", "boto"]),
    ];
    let world = World::new(&[python()], &forge);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    publish_wheels(&routes, "docs", &["1.0"], &[]);
    world.add_base_wheel(&address, "docs", &[]);
    let line = format!(
        "`boto` in `default` ({PLATFORM}) has the version 1.0 and not 2.0, because the environment keeps `docs` 1.0.\n"
    );
    let plan = passed(world.plan("one", &["--conda", "snake"]));
    passed(world.build("one"));
    passed(world.lock("one"));
    passed(world.check("one"));
    for run in [plan, passed(world.activate("one"))] {
        let older = &run.doc["older"];
        assert_eq!(
            older[0]["because"],
            json!([{ "name": "docs", "version": "1.0" }])
        );
        assert_eq!(older.as_array().map(Vec::len), Some(1));
        assert!(run.stderr.starts_with(&line), "{}", run.stderr);
    }
}

/// An earlier request put `docs` of conda in the place of the wheel of the base.
#[test]
fn scenario_a_conda_package_of_an_earlier_install_stays_in_place_of_a_wheel() {
    let docs = pkg("docs", "2.0").pypi_name("docs").depends(&["python"]);
    let snake = pkg("snake", "1.0").depends(&["python", "docs"]);
    let book = pkg("book", "2.0").pypi_name("book").depends(&["python"]);
    let shelf = pkg("shelf", "1.0").depends(&["python", "book"]);
    let world = World::new(&[python()], &[docs, snake, book, shelf]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    for name in ["docs", "book"] {
        publish_wheels(&routes, name, &["1.0"], &[]);
        world.add_base_wheel(&address, name, &[]);
    }
    world.install("one", &["--conda", "docs", "--conda", "snake"]);
    activated(&world, "two", &["--remove", "docs", "--conda", "shelf"]);
    let conda = world.locked("gen-2/project.lock", "default");
    let expected = ["docs 2.0", "python 3.12.16", "shelf 1.0", "snake 1.0"];
    assert_eq!(conda, expected);
}

/// The solver takes the wheel, because `9e` is no version of a Python package.
#[test]
fn scenario_a_conda_package_without_a_python_version_is_not_the_pypi_package() {
    let mut packages = base();
    packages.push(python());
    let conda = pkg("demo", "9e").pypi_name("demo");
    let (world, routes) = world_with_index(&packages, &[conda]);
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    world.install("one", &["--conda", "demo", "--pypi", "demo"]);
    let run = activated(&world, "two", &["--remove", "pypi:demo"]);
    assert_eq!(run.doc["removed"][0]["package"], Value::Null);
    assert_eq!(run.doc["left"], json!([]));
}

/// `demo` 1.0 was the PyPI package, and the new version of it is no version of a Python package.
#[test]
fn a_conda_package_that_stops_to_be_the_pypi_package_is_not_the_successor() {
    let mut packages = base();
    packages.push(python());
    let forge = ["1.0", "9e"].map(|version| pkg("demo", version).pypi_name("demo"));
    let (world, _) = world_with_index(&packages, &forge);
    world.install("one", &["--conda", "demo <2", "--pypi", "demo"]);
    let requests = ["--remove", "pypi:demo", "--conda", "demo >2"];
    let run = activated(&world, "two", &requests);
    assert_eq!(run.doc["removed"][0]["section"], "pypi");
    assert_eq!(run.doc["removed"][0]["package"], Value::Null, "{}", run.doc);
}

/// `demo` was the provider, thus the wheel is not the successor of `demo-base`.
#[test]
fn only_the_provider_changes_to_the_wheel() {
    let mut packages = base();
    packages.push(python());
    let forge = ["demo", "demo-base"].map(|name| pkg(name, "1.0").pypi_name("demo"));
    let (world, routes) = world_with_index(&packages, &forge);
    publish_wheels(&routes, "demo", &["3.0"], &[]);
    world.install("one", &["--conda", "demo", "--conda", "demo-base"]);
    let removals = ["--remove", "conda:demo", "--remove", "demo-base"];
    let run = activated(
        &world,
        "two",
        &[&removals[..], &["--pypi", "demo"]].concat(),
    );
    let changed = &run.doc["changed"];
    assert_eq!(changed.as_array().map(Vec::len), Some(1), "{changed}");
    assert_eq!(changed[0]["from"]["name"], "demo");
    assert_eq!(changed[0]["to"]["version"], "3.0");
}

#[test]
fn another_commit_with_the_same_version_is_a_change() {
    let (world, _) = project_with_a_commit(&[]);
    world.builds(
        &[("r-dep", "1.0", "noarch", json!("github"))],
        &[pkg("r-dep", "1.0").origin("the second commit")],
    );
    world.prepare("commit", &["--github", "me/dep@c2"]);
    let run = passed(world.activate("commit"));
    let changed = &run.doc["changed"][0];
    assert_eq!(changed["from"]["archive"], changed["to"]["archive"]);
    for (side, generation) in [("from", "gen-1"), ("to", "gen-2")] {
        let archive = format!("{generation}/custom-pkgs/default/r-dep-1.0-0.conda");
        assert_eq!(changed[side]["sha256"], archive_digest(&world, &archive));
    }
    assert!(
        run.stderr.contains("`r-dep` 1.0 (another archive)"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_conda_package_of_the_base_comes_back_for_a_wheel() {
    let num = pkg("num", "1.0").pypi_name("num").depends(&["python"]);
    let (world, routes) = world_with_index(&[python(), num], &[pkg("tiny", "1.0")]);
    publish_wheels(&routes, "num", &["1.0", "2.0"], &[]);
    world.install("one", &["--pypi", "num", "--conda", "tiny"]);
    let run = activated(&world, "two", &["--remove", "num"]);
    let removed = &run.doc["removed"][0];
    assert_eq!(
        (&removed["package"]["section"], &removed["is_of_base"]),
        (&json!("conda"), &json!(true))
    );
    let line =
        "the request for `num` left, and `default` has `num` 1.0 of conda, the package of the base";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn a_package_that_goes_back_to_the_base_is_named() {
    let mut packages = blas_packages();
    packages.extend([python(), pkg("lib", "2.0")]);
    let forge = [
        pkg("openblas", "1.0").build("openmp_0"),
        pkg("torch", "1.0").depends(&["openblas * openmp*"]),
        pkg("lib", "1.0"),
        pkg("oldtool", "1.0").depends(&["lib <2"]),
    ];
    let (world, routes) = world_with_index(&packages, &forge);
    world.add_base_wheel(&world.index_address(), "dep", &[]);
    publish_wheels(&routes, "dep", &["1.0", "2.0"], &[]);
    publish_wheels(&routes, "needs", &["1.0"], &["dep>=2"]);
    let requests = ["--conda", "torch", "--conda", "oldtool", "--pypi", "needs"];
    world.install("one", &requests);
    let run = activated(
        &world,
        "two",
        &[
            "--remove", "torch", "--remove", "oldtool", "--remove", "needs",
        ],
    );
    let line = "changed in `default`: `lib` 1.0 -> 2.0, `openblas` 1.0 (openblas-1.0-openmp_0.conda -> openblas-1.0-pthreads_0.conda), `dep` 2.0 -> 1.0\n";
    assert!(run.stderr.contains(line), "{}", run.stderr);
    assert_eq!(run.doc["changed"].as_array().expect("changed").len(), 3);
}

#[test]
fn a_new_environment_names_what_changed_from_the_base() {
    let forge = [
        pkg("lib", "2.0"),
        pkg("needs-two", "1.0").depends(&["lib >=2"]),
        pkg("tiny", "1.0"),
    ];
    let world = World::new(&[pkg("lib", "1.0"), pkg("other", "1.0")], &forge);
    world.publish("tools", &pkg("base-tool", "2.0"));
    let needs = pkg("seqkit", "2.8").depends(&["base-tool >=2"]);
    world.publish("tools", &needs.program(STARTS));

    let requests = ["--conda", "needs-two", "--tool", "seqkit"];
    let first = activated(&world, "one", &requests);
    let changes = ["default lib 1.0 2.0", "tools base-tool 1.0 2.0"];
    assert_eq!(changes_of(&first), changes);
    let line = "changed in `default`: `lib` 1.0 -> 2.0\n";
    assert!(first.stderr.contains(line), "{}", first.stderr);
    assert_eq!(first.doc["left"], json!([]));

    let named = activated(&world, "two", &["--env", "x", "--conda", "needs-two"]);
    assert_eq!(changes_of(&named), ["x lib 1.0 2.0"]);
    let same = activated(&world, "three", &["--env", "y", "--conda", "tiny"]);
    assert_eq!(changes_of(&same), [""; 0]);
}

/// `<environment> <name> <version> <version>` of each package in `changed`.
fn changes_of(run: &JsonRun) -> Vec<String> {
    let changed = run.doc["changed"].as_array().expect("changed").iter();
    changed
        .map(|of| {
            let [from, to] = ["from", "to"].map(|side| text_of(&of[side], "version"));
            let environment = text_of(of, "environment");
            format!("{environment} {} {from} {to}", text_of(&of["from"], "name"))
        })
        .collect()
}

#[test]
fn a_first_install_names_the_wheel_of_the_base_that_moved() {
    let (world, routes) = world_with_index(&[python()], &[]);
    world.add_base_wheel(&world.index_address(), "demo", &[]);
    publish_wheels(&routes, "demo", &["1.0", "2.0"], &[]);
    let run = activated(&world, "one", &["--pypi", "demo>=2"]);
    assert_eq!(changes_of(&run), ["default demo 1.0 2.0"]);
}

#[test]
fn a_first_install_names_the_package_of_the_base_that_left() {
    let forge = [
        pkg("lib", "2.0"),
        pkg("needs-two", "1.0").depends(&["lib >=2"]),
    ];
    let old = pkg("old", "1.0").depends(&["lib <2"]);
    let world = World::new(&[pkg("lib", "1.0"), old], &forge);
    let run = activated(&world, "one", &["--conda", "needs-two"]);
    let left = &run.doc["left"];
    assert_eq!(left.as_array().map(Vec::len), Some(1), "{left}");
    assert_eq!(left[0]["name"], "old");
    assert_eq!(left[0]["version"], "1.0");
}

#[test]
fn a_conda_package_and_a_wheel_with_one_name_are_two_packages() {
    let forge = [
        pkg("graphviz", "1.0"),
        pkg("ctool", "1.0").depends(&["graphviz"]),
    ];
    let (world, routes) = world_with_index(&[python()], &forge);
    publish_wheels(&routes, "graphviz", &["1.0"], &[]);
    publish_wheels(&routes, "needs", &["1.0"], &["graphviz"]);
    let requests = [
        "--conda", "graphviz", "--conda", "ctool", "--pypi", "graphviz", "--pypi", "needs",
    ];
    world.install("one", &requests);
    let run = activated(&world, "two", &["--remove", "pypi:graphviz"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["pypi:needs"]));
    let run = activated(&world, "three", &["--remove", "conda:graphviz"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["conda:ctool"]));
}

#[test]
fn a_requirement_for_another_platform_or_python_does_not_count() {
    let (world, routes) = world_with_index(&[python()], &[]);
    publish_wheels(&routes, "dep", &["1.0"], &[]);
    let of = |name: &str, requirement: &str| {
        publish_wheels(&routes, name, &["1.0"], &[requirement]);
    };
    of("windows", "dep ; sys_platform == \"win32\"");
    of("old", "dep ; python_version < \"3.8\"");
    of(
        "linux",
        "dep ; sys_platform == \"linux\" and python_version >= \"3.8\"",
    );
    let requests = [
        "--pypi", "dep", "--pypi", "windows", "--pypi", "old", "--pypi", "linux",
    ];
    world.install("one", &requests);
    let run = activated(&world, "two", &["--remove", "dep"]);
    assert_eq!(run.doc["removed"][0]["needed_by"], json!(["pypi:linux"]));
}

#[test]
fn the_last_tool_leaves_when_the_base_has_no_tools() {
    let world = World::new(&base(), &[]);
    let (url, record) = pkg("lib", "1.0").write(&world.path("forge"));
    let url = format!("file://{}", url.display());
    write_file(
        &world.path("base/base.lock"),
        lock_text(&[("default", &[(url, record)])]),
    );
    world.publish("tools", &pkg("seqkit", "2.8").program(STARTS));
    world.install("one", &["--tool", "seqkit"]);
    world.prepare("two", &["--remove", "seqkit"]);
    let run = passed(world.activate("two"));
    assert_eq!(run.doc["removed"][0]["package"], Value::Null);
    assert_eq!(run.doc["left"], json!([]));
}

#[test]
fn a_removal_changes_only_its_environment() {
    let world = blas_world();
    // The request permits each build now, but the environment keeps the one that it has.
    world.install("one", &["--conda", "openblas * openmp*"]);
    world.install("two", &["--conda", "openblas"]);
    world.install("three", &["--env", "legacy", "--conda", "sci"]);
    let openmp = "openblas-1.0-openmp_0.conda";
    assert_eq!(default_archives(&world, "gen-3"), [openmp]);
    activated(&world, "four", &["--env", "legacy", "--remove", "sci"]);
    assert_eq!(default_archives(&world, "gen-4"), [openmp]);
}

#[test]
fn an_archive_of_the_tools_comes_back() {
    let world = World::new(&base(), &[]);
    world.publish("tools", &pkg("base-tool", "1.0").build("other_0"));
    let needs = pkg("seqkit", "2.8").depends(&["base-tool * other*"]);
    world.publish("tools", &needs.program(STARTS));
    world.publish("tools", &pkg("tiny", "1.0").program(STARTS));
    // Without a request, the solver gives the base as it is.
    world.install("one", &["--tool", "seqkit", "--tool", "tiny"]);
    let of_tools =
        |generation: &str| names(&world.path(&format!("project/{generation}/custom-pkgs/tools")));
    assert_eq!(
        of_tools("gen-1"),
        [
            "base-tool-1.0-other_0.conda",
            "seqkit-2.8-0.conda",
            "tiny-1.0-0.conda"
        ]
    );
    activated(&world, "two", &["--remove", "seqkit"]);
    assert_eq!(of_tools("gen-2"), ["tiny-1.0-0.conda"]);
}

#[test]
fn the_removal_of_a_wheel_does_not_replace_a_fork_with_its_name() {
    let mut packages = blas_packages();
    packages.push(python());
    let (world, routes) = world_with_index(&packages, &[]);
    publish_wheels(&routes, "r-fork", &["1.0"], &[]);
    world.builds(
        &[("r-fork", "1.0", "noarch", json!("github"))],
        &[pkg("r-fork", "1.0").origin("the fork")],
    );
    world.install("one", &["--github", "me/fork@c1", "--pypi", "r-fork"]);
    activated(&world, "two", &["--remove", "pypi:r-fork"]);
    assert_eq!(default_archives(&world, "gen-2"), ["r-fork-1.0-0.conda"]);
}

#[test]
fn a_removal_is_the_way_out_when_a_new_base_refuses_an_old_request() {
    let lib = pkg("lib", "1.0");
    let openblas = pkg("libopenblas", "1.0");
    let forge = [
        openblas.clone().build("openmp_0"),
        pkg("torch", "1.0").depends(&["libopenblas * openmp*"]),
        pkg("tiny", "1.0"),
    ];
    let openblas = openblas.build("pthreads_0");
    let world = World::new(std::slice::from_ref(&lib), &forge);
    world.install("one", &["--conda", "torch"]);

    world.set_base(&[lib, openblas], &[]);
    let run = world.plan("no", &["--conda", "tiny"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["conflict"]["chain"][0]["name"], "torch");
    activated(&world, "two", &["--remove", "torch", "--conda", "tiny"]);
    assert_eq!(default_archives(&world, "gen-2"), ["tiny-1.0-0.conda"]);
}

#[test]
fn a_request_that_drops_many_r_packages_names_no_flag() {
    let mut base = r_base();
    base.push(pkg("geos", "1.0"));
    base.extend(
        ('a'..='u').map(|name| {
            pkg(&format!("r-many-{name}"), "1.0").depends(&["r-base ==4.6.2", "geos <2"])
        }),
    );
    let forge = [
        pkg("geos", "2.0"),
        for_our_r(pkg("r-new", "1.0").depends(&["geos >=2"])),
    ];
    let world = World::new(&base, &forge);
    for requests in [
        &["--conda", "r-new"][..],
        &["--env", "x", "--conda", "r-new"],
    ] {
        let run = world.plan("no", requests);
        assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
        let reason = run.doc["conflict"]["reason"].as_str().expect("reason");
        assert!(reason.contains("drops at most 20 R packages"), "{reason}");
        assert!(!reason.contains("--"), "{reason}");
    }
}
