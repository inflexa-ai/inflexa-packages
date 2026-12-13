use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;

use inflexa_pkg::error::{EXIT_CONFLICT, EXIT_OK};
use pep440_rs::Version;
use rattler_lock::LockFile;
use tempfile::TempDir;
use url::Url;

fn live_base_lock_yaml() -> &'static str {
    r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: https://conda.anaconda.org/conda-forge/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2026e-h5d301ff_0.conda
        - pypi: https://files.pythonhosted.org/packages/96/ff/067e197be5557941f92a384f878cf4e41986891d0e5e4665c3b5598a6f7f/numpy-2.2.0-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl
  tools:
    channels:
      - url: https://conda.anaconda.org/conda-forge/
      - url: https://conda.anaconda.org/bioconda/
    packages:
      linux-64:
        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2
packages:
  - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2026e-h5d301ff_0.conda
    sha256: 2b7ca858879f183ce2dcc65b300f48a0133d5430550f35b23d80d405a0788dbf
    md5: abccc3810d2b97e570dee487f2b46e38
    license: LicenseRef-Public-Domain
    size: 119208
    timestamp: 1792758382821
  - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2
    sha256: 9cc71617773a5d12e696d707b8bfa8934984b59e75913a32b65ea3c2121669a7
    md5: cb68d74b5a5ca94b745ce168b1043dfd
    depends:
      - htslib >=1.9
    license: MIT
    size: 6062
    timestamp: 1619076843104
  - pypi: https://files.pythonhosted.org/packages/96/ff/067e197be5557941f92a384f878cf4e41986891d0e5e4665c3b5598a6f7f/numpy-2.2.0-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl
    name: numpy
    version: "2.2.0"
    requires_python: ">=3.10"
"#
}

fn read_versions(
    lock_path: &Path,
    env_name: &str,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let raw = fs::read_to_string(lock_path).expect("read solved lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse solved lockfile");
    let env = lock.environment(env_name).expect("environment exists");
    let platform = lock.platform("linux-64").expect("linux-64 platform");

    let mut conda = BTreeMap::new();
    for pkg in env.conda_packages(platform).expect("conda packages") {
        let ver = pkg.record().expect("binary record").version.to_string();
        conda.insert(pkg.name().as_normalized().to_string(), ver);
    }

    let mut pypi = BTreeMap::new();
    for pkg in env.pypi_packages(platform).expect("pypi packages") {
        pypi.insert(pkg.name().to_string(), pkg.version_string());
    }

    (conda, pypi)
}

#[test]
fn live_conda_forge_bioconda_pypi_absent_and_empty_r2_and_tier4() {
    let tmp = TempDir::new().expect("tempdir");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, live_base_lock_yaml()).expect("write live base.lock");
    let cache_dir = tmp.path().join("cache");

    // 1. Live Tier 1 with NO R2 channel: adds `polars >=1.0` from live PyPI, keeps locked `numpy == 2.2.0`,
    //    solves `default` (`conda-forge`) and `tools` (`conda-forge` + `bioconda`) separately.
    let project_t1 = tmp.path().join("project-t1.toml");
    fs::write(
        &project_t1,
        r#"
[dependencies]
ca-certificates = "*"

[pypi-dependencies]
polars = ">=1.0"

[tools.dependencies]
tabix = "*"
"#,
    )
    .expect("write project-t1.toml");

    let out_t1 = tmp.path().join("t1.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_t1)
        .args(["--output"])
        .arg(&out_t1)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run live Tier 1 solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "live Tier 1 failed, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let (def_conda, def_pypi) = read_versions(&out_t1, "default");
    assert!(def_conda.contains_key("tzdata"));
    assert!(def_conda.contains_key("ca-certificates"));
    assert!(
        !def_conda.contains_key("tabix"),
        "bioconda package must stay out of default"
    );
    assert_eq!(def_pypi.get("numpy").map(String::as_str), Some("2.2.0"));
    assert!(def_pypi.contains_key("polars"));

    let (tools_conda, tools_pypi) = read_versions(&out_t1, "tools");
    assert!(tools_conda.contains_key("tabix"));
    assert!(tools_conda.contains_key("htslib"));
    assert!(
        tools_pypi.is_empty(),
        "tools must contain zero PyPI packages"
    );

    // 2. Live solve with an EMPTY local `file://` R2 channel (no repodata.json) + `polars` with a newer `numpy >=2.4`.
    let empty_r2_dir = tmp.path().join("empty-r2");
    fs::create_dir_all(&empty_r2_dir).expect("create empty r2 dir");
    let empty_r2_url = Url::from_directory_path(&empty_r2_dir)
        .expect("file:// URL")
        .to_string();
    let cfg_empty_r2 = tmp.path().join("cfg-empty-r2.toml");
    fs::write(
        &cfg_empty_r2,
        format!(
            r#"
[default]
conda_channels = ["https://conda.anaconda.org/conda-forge"]
r2_channel = "{empty_r2_url}"
pypi_indexes = ["https://pypi.org/simple"]

[tools]
conda_channels = [
  "https://conda.anaconda.org/conda-forge",
  "https://conda.anaconda.org/bioconda",
]
"#
        ),
    )
    .expect("write empty R2 config");

    let project_newer = tmp.path().join("project-newer.toml");
    fs::write(
        &project_newer,
        r#"
[pypi-dependencies]
polars = ">=1.0"
numpy = ">=2.4"
"#,
    )
    .expect("write project-newer.toml");

    let out_newer = tmp.path().join("newer.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_newer)
        .args(["--config"])
        .arg(&cfg_empty_r2)
        .args(["--output"])
        .arg(&out_newer)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run live empty-R2 solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "live solve with empty R2 failed, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (_, newer_pypi) = read_versions(&out_newer, "default");
    let numpy_ver = newer_pypi.get("numpy").expect("numpy resolved");
    let parsed_numpy = Version::from_str(numpy_ver).expect("valid PEP 440 numpy version");
    let min_numpy = Version::from_str("2.4").expect("valid min version");
    assert!(
        parsed_numpy >= min_numpy,
        "expected numpy >=2.4, got {numpy_ver}"
    );
    assert!(newer_pypi.contains_key("polars"));

    // 3. Live Tier 4 against real PyPI: impossible constraint prints PubGrub conflict chain and exits 3.
    let project_t4 = tmp.path().join("project-t4.toml");
    fs::write(
        &project_t4,
        r#"
[pypi-dependencies]
numpy = ">=2.4,<2.0"
"#,
    )
    .expect("write project-t4.toml");
    let out_t4 = tmp.path().join("t4.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_t4)
        .args(["--output"])
        .arg(&out_t4)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run live Tier 4 solve");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("numpy"),
        "conflict chain must mention numpy: {stderr}"
    );
    assert!(
        !out_t4.exists(),
        "failed live Tier 4 solve must not write lockfile"
    );
}
