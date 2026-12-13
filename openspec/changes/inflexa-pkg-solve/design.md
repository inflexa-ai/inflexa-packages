# Design

## Context

See `proposal.md` for motivation and scope.

Live probing of `Cargo.lock`, `pixi.lock`, `rattler_*`, and `uv-resolver 0.0.107` established concrete facts that drive this design:

1. **Workspace rattler versions:** `rattler_lock 0.35.0` already locks `rattler_conda_types 0.60.0` and `rattler_solve 15.0.0`. The matching gateway and networking crates on crates.io are `rattler_repodata_gateway 0.39.1` (pins `rattler_conda_types = "=0.60.0"`) and `rattler_networking 0.34.13`.
2. **Base lockfile mapping:** `ARCHITECTURE.md` refers to `/base.lock` in the SquashFS image. The format is `rattler_lock` V7 — identical to the repository's `pixi.lock` (`default` and `tools` environments, `linux-64` and `linux-aarch64` platforms with virtual packages). In `pixi.lock`, `default` holds 250 conda packages (with `python 3.12.16` as the only Python runtime package) and 506 PyPI packages (including `numpy`, `polars`, and 27 sdists whose `requires_dist` and `requires_python` are already recorded in `pixi.lock`).
3. **`rattler_repodata_gateway` 404 trap on `noarch`:** Reading `rattler_repodata_gateway-0.39.1/src/gateway/subdir_builder.rs:101-116` showed that the gateway ignores `SubdirNotFoundError` ONLY when `platform != Subdir::NoArch`. For `noarch`, HTTP 404 returns `Err(GatewayError::SubdirNotFoundError)`. Because the R2 channel does not exist yet and an empty R2 channel returns 404 for both `<arch>/repodata.json` and `noarch/repodata.json`, `inflexa-pkg` must handle `SubdirNotFoundError` on the configured R2 channel for every subdir, including `noarch`, while still failing on all non-404 network errors.
4. **TLS and `libdbus-sys` check:** With `rattler_repodata_gateway` (`default-features = false, features = ["rustls", "gateway"]`), `rattler_networking` (`default-features = false, features = ["rustls"]`), and `uv-resolver 0.0.107`, `cargo tree --target all -i openssl-sys` is empty and `cargo tree --target x86_64-unknown-linux-musl -e normal -i libdbus-sys` is empty. The only `-sys` crates on `x86_64-unknown-linux-musl` are `aws-lc-sys`, `dirs-sys`, `libbz2-rs-sys`, `linux-raw-sys`, and `zstd-sys`. By contrast, adding `rattler_index` as a Cargo dev-dependency pulls `rattler_networking/system-integration` -> `libdbus-sys` on Linux, so local `file://` test channels should be indexed with `rattler-index` CLI or a self-contained test fixture helper without dragging `libdbus-sys` into `Cargo.lock` (see Decision 6).
5. **Live `uv-resolver 0.0.107` probe:** A standalone probe compiling `rattler_*` + `uv-resolver 0.0.107` cold-checked in 29.6s (+6.7s over `rattler_*` alone at 22.9s), solved `polars>=1.0` with a soft-preferred locked `numpy==2.2.0` on synthetic `linux-64` (`manylinux_2_28`, Python 3.12) tags with zero Python interpreter installed, and produced a PubGrub `NoSolutionError` with `err.packages()` on conflicting constraints before downloading any wheel. Two non-obvious invariants discovered in the probe: `uv_preview::set(Preview::default())` must run before resolution, and `TagsOptions { manylinux_compatible: true, .. }` is required so `manylinux_2_28` wheels match.

## Goals / Non-Goals

**Goals:**
- Provide a plain, minimal `crates/inflexa-pkg` library and binary frame that #13 (`materialize`), #14 (`load-check`, `elf-audit`), and #15 (`sbom`) extend without changing existing types or exit codes.
- Implement `inflexa-pkg solve` with Tier 1 through Tier 4 conflict resolution using upstream `rattler_*` crates (and the chosen PyPI resolver) rather than hand-written solvers or parsers.
- Enforce `default`/`tools` channel isolation and optional R2 HTTP 404 behavior cleanly.
- Guarantee zero `openssl-sys` across the workspace (`rustls` only).
- Enforce the bounded `pixi.lock` URL host allowlist in `inflexa-catalog check-lock` and drop unused interactive R installers (`remotes`, `BiocManager`, `devtools`, `pak`) from `r-sources.toml`.

**Non-Goals:**
- Implementing `materialize`, `load-check`, `elf-audit`, `sbom`, or cross-compiled release workflows (#13, #14, #15).
- Provisioning Cloudflare R2 or publishing R packages (#7).
- Building Python source distributions from scratch inside `inflexa-pkg solve` (locked catalog sdists resolve from static `DependencyMetadata` in `base.lock`; new wheel-only PyPI packages resolve via PEP 503/PEP 658 metadata; arbitrary new sdist builds remain outside `solve` when no build interpreter is present).
- Extending `inflexa-catalog check-lock` beyond the bounded URL host allowlist (no percent-encoding rules, filename parsing, or checksum verification).

## Decisions

### 1. PyPI resolver choice (Embedded `uv-resolver =0.0.107`)

`rattler` crates do not resolve PyPI, while `pixi.lock` `default` holds 506 PyPI packages (including `numpy` and `polars`) and `ARCHITECTURE.md` specifies "PyPI (through `rattler` and `uv`)".

**Decision:** Embed the `uv` resolver crates natively in `crates/inflexa-pkg`, exact-pinned to `=0.0.107` (`uv-resolver`, `uv-distribution`, `uv-distribution-types`, `uv-distribution-filename`, `uv-client`, `uv-cache`, `uv-configuration`, `uv-pep440`, `uv-pep508`, `uv-platform-tags`, `uv-pypi-types`, `uv-types`, `uv-normalize`, `uv-git`, `uv-resolver-types`, `uv-static`, `uv-workspace`, `uv-python-interpreter`, `uv-preview`), with `rustls`-only TLS (zero `openssl-sys`), zero runtime Python interpreter (`NoBuildContext` plus static `DependencyMetadata` populated from `base.lock` for locked catalog sdists), and isolated behind `crates/inflexa-pkg/src/solve/pypi.rs`.

**Pin and upgrade rule:** Because `uv-*` are published as `0.0.x` internal component crates whose APIs can break between patch releases, pin every `uv-*` dependency with exact `=0.0.107` in `Cargo.toml` and `Cargo.lock`. Upgrading the `uv-*` crate family is always a deliberate PR that bumps all `uv-*` crates together, updates the adapter in `crates/inflexa-pkg/src/solve/pypi.rs`, re-verifies `cargo tree --target all -i openssl-sys` is empty, and passes the full test suite.

**Rationale:** Satisfies #4 ("one static Rust binary... zero runtime interpreter dependencies"), #12 ("Tests use conda-forge, bioconda, PyPI... `polars` with a newer `numpy`"), and `ARCHITECTURE.md` ("through `rattler` and `uv`") in one block. Uses `rustls` exclusively (`cargo tree --target all -i openssl-sys` empty) and `astral-pubgrub` natively (`Preferences` via `Preference::from_locked` for Tier 1, `NoSolutionError::packages()` for Tier 2, `NoSolutionError` for Tier 4 before download/compile). Pre-seeding `DependencyMetadata` from `base.lock` resolves all 27 locked catalog sdists without a Python interpreter or tarball download. Measured cold `cargo check` overhead over `rattler_*` alone is +6.7s (29.6s vs 22.9s).

**Alternatives considered:**
- *Option 2 (Subprocess `uv` CLI):* Rejected because it adds an external runtime binary dependency for local CLI use, requires installing and pinning `uv` across callers and CI, and loses direct access to `NoSolutionError::packages()` for Tier 2 surgical catalog dropping.
- *Option 3 (Conda-only in #12, defer PyPI to a later sub-issue):* Rejected because `numpy` and `polars` live in `[pypi-dependencies]` in `pixi.lock` and #12 explicitly includes PyPI resolution and Tier 1–4 testing for `polars` with a newer `numpy`.

### 2. Plain `inflexa-pkg` CLI frame, error type, and exit codes

**Decision:** Structure `crates/inflexa-pkg` as a library (`src/lib.rs`) plus thin binary (`src/main.rs`) with `clap` derive subcommand routing (`solve`, plus placeholder variants `materialize`, `load-check`, `elf-audit`, `sbom`) and one `PkgError` enum mapping exhaustively to documented exit codes:
- `0`: success
- `1`: general/IO/internal error
- `2`: CLI usage, config, manifest, or lockfile validation error
- `3`: unsatisfiable dependency conflict (Tier 4)
- `4`: network or channel fetch error
- `5`: subcommand not implemented yet (#13, #14, #15)

Module layout stays flat and small:
- `src/cli.rs`: `clap` types and argument parsing
- `src/error.rs`: `PkgError`, `ExitCode` mapping, and control-character diagnostic escaping
- `src/config.rs`: channel config TOML loader, defaults, and `default`/`tools` isolation validation
- `src/project.rs`: `project.toml` schema and validation (including `[envs.<name>]` name validation)
- `src/solve/mod.rs`: orchestration of `default`, `tools`, and Tier 3 named environments + atomic `rattler_lock` V7 writing
- `src/solve/conda.rs`: `rattler_repodata_gateway` (with optional R2 404 wrapper) + `rattler_solve` Tier 1/2/4 ladder
- `src/solve/pypi.rs`: `uv-resolver` (`=0.0.107`) `NoBuildContext` + `DependencyMetadata` + Tier 1/2/4 ladder

**Alternatives considered:** Hand-rolled `std::env::args()` parser (fine for 2 subcommands in `inflexa-catalog`, brittle for 5 subcommands with `--version`, repeatable `--platform`, and subcommand-specific flags across #12–#15).

### 3. `project.toml` and channel config schemas

**Decision:**
- **Channel config (`--config <path>`, optional):**
  - `[default]`: `conda_channels` (default `["https://conda.anaconda.org/conda-forge"]`), `r2_channel` (optional string, default empty — omitted/empty means do not add), `pypi_indexes` (default `["https://pypi.org/simple"]`). Rejects any channel containing `bioconda`.
  - `[tools]`: `conda_channels` (default `["https://conda.anaconda.org/conda-forge", "https://conda.anaconda.org/bioconda"]`).
  - `#[serde(deny_unknown_fields)]` on all structs.
- **Project manifest (`project.toml`):**
  - Optional `platforms: Vec<String>` (defaults to platforms in `base.lock`).
  - `[dependencies]`: conda specs for `default` (`name = "matchspec"`).
  - `[pypi-dependencies]`: PyPI PEP 508 specs for `default` (`name = "spec"` or `{ version = "spec", extras = [...] }`).
  - `[tools.dependencies]`: conda specs for `tools`.
  - `[envs.<name>]`: optional Tier 3 named environments with `dependencies` and `pypi-dependencies`. `<name>` must match `[A-Za-z0-9][A-Za-z0-9._-]*`, must not contain `..`, and must not be `default` or `tools`.
  - `#[serde(deny_unknown_fields)]` on all structs.

**Rationale:** Mirrors `pixi.toml` syntax so contributors do not learn a second dependency syntax, while keeping the schema tiny and strict.

### 4. Conflict resolution ladder (Tiers 1–4)

**Decision:** Run the identical ladder independently for each `(environment, platform)`, solving **all** targets (`default`, `tools`, and every Tier 3 `[envs.<name>]`) completely in memory before writing any lockfile to disk:
1. **Base mapping:** Read `base.lock` (`pixi.lock` format) via `rattler_lock::LockFile`. Extract platform virtual packages, locked conda `RepoDataRecord`s, and (for `default` / Tier 3 envs) locked PyPI `PypiDistributionData`s.
2. **Tier 1 (soft-prefer base):**
   - Conda: solve `requested_conda ∪ unused_catalog_conda` (unpinned names for unused catalog packages) with `SolverTask::locked_packages = base_conda` and `ChannelPriority::Strict`. `rattler_solve` treats `locked_packages` as favored candidates, keeping compatible base pins intact without hard-pinning them. If an unused catalog package has a newer version compatible with the request, Tier 1 upgrades it rather than dropping it; Tier 2 triggers only when no available version of one or more unused catalog packages is compatible with the request.
   - PyPI (when `requested_pypi` is non-empty or conda `python` version changed from `base.lock`; otherwise preserve locked `base_pypi` with zero PyPI network calls): solve `requested_pypi ∪ unused_catalog_pypi` (unpinned names for unused catalog packages) with `Preferences` seeded from `base_pypi` (`Preference::from_locked`) and `DependencyMetadata` seeded from locked sdists. Compatible base pins stay intact; compatible upgrades succeed in Tier 1 without dropping.
3. **Tier 2 (deterministic inclusion-minimal drop of conflicting unused catalog packages):**
   - Triggered only when Tier 1 returns `Unsolvable` / `NoSolution`.
   - First check `requested` alone (still soft-preferring `base.lock` for transitive deps). If `requested` alone is unsatisfiable, jump directly to **Tier 4** and return that clean conflict chain.
   - Otherwise, find a **deterministic inclusion-minimal drop set** $D \subseteq U$ (where $R \cup (U \setminus D)$ is satisfiable, and re-adding any single dropped package $d \in D$ makes the solve unsatisfiable):
     - Sort unused catalog package names $U$ lexicographically ascending for deterministic tie-breaking when overlapping conflicts admit multiple valid drop sets (earlier-sorted unused packages are preserved when two unused packages mutually conflict).
     - Fast path (PyPI): extract candidate unused packages $C = \text{NoSolutionError::packages()} \cap U$. If $R \cup (U \setminus C)$ is satisfiable, test re-adding each $c \in C$ in sorted order and retain any $c$ that does not break solvability, yielding an inclusion-minimal $D \subseteq C$.
     - General deterministic algorithm (Conda, and PyPI fallback when fast path does not resolve): recursive binary-split maximal satisfiable subset `keep(K, S)` starting from $K = R, S = U$:
       - If $S$ is empty, return $K$.
       - If $K \cup S$ is satisfiable, return $K \cup S$ in one solve.
       - If $|S| = 1$, drop that single conflicting package and return $K$.
       - Otherwise split $S = S_1 \Vert S_2$ in sorted order; compute $K_1 = \text{keep}(K, S_1)$, then $K_2 = \text{keep}(K_1, S_2)$.
     - This runs in $O(k \log |U|)$ in-memory solves for $k$ dropped packages (reusing cached repodata / PyPI `InMemoryIndex` with zero extra HTTP fetches) and guarantees inclusion-minimality and deterministic output.
   - Re-solve `requested ∪ kept_unused` with `base.lock` soft-preferred and report every dropped package name in sorted order.
4. **Tier 3 (named environments):** Each `[envs.<name>]` runs the same Tier 1 -> Tier 2 -> Tier 4 ladder independently against `base.lock`'s `default` environment. Only after `default`, `tools`, and every `[envs.<name>]` solve succeed in memory does `inflexa-pkg solve` write `project.lock` and `<envs-dir>/<name>.lock` (each written atomically via temp file + rename in its destination directory; atomic promotion of an entire `gen-<N>/` generation remains the caller/provisioner's responsibility per `ARCHITECTURE.md:67`).
5. **Tier 4 (unsatisfiable single-process request):** Return `PkgError::Conflict` (exit code `3`) carrying the formatted Resolvo or PubGrub derivation chain before any package archive download or compilation, writing zero lockfiles.

**Alternatives considered:** Dropping ALL catalog packages at once on Tier 1 failure (rejected: breaks Tier 2's contract to drop only conflicting unused catalog packages and preserve the rest of the catalog).

### 5. Optional R2 channel 404 handling via `rattler_repodata_gateway`

**Decision:** When `[default].r2_channel` is non-empty, give it strict priority above `conda-forge`. Because `rattler_repodata_gateway::Gateway` turns `SubdirNotFoundError` into an empty subdir only for non-`noarch` subdirs and errors on `noarch` 404, wrap R2 channel querying so that `GatewayError::SubdirNotFoundError` (and `ErrorKind::NotFound` for `file://` test channels) on ANY subdir (including `noarch`) yields an empty subdir, while all other HTTP/transport/parse errors (HTTP 500, 403, connection refused, DNS, TLS) propagate as `PkgError::Network` (exit code `4`).

### 6. Local `file://` test channels without `libdbus-sys` in `Cargo.lock`

**Decision:** Keep `rattler_index` out of workspace `Cargo.toml` dependencies because `rattler_index 0.34.14` unconditionally enables `rattler_networking/system-integration` -> `dbus-secret-service-keyring-store` -> `libdbus-sys` on Linux. Integration tests construct local `file://` test channels by deserializing and serializing typed `rattler_conda_types::RepoData` subdirs plus an in-process HTTP test server for R2 404/500 and PEP 503 PyPI tests, alongside live `conda-forge` / `bioconda` / PyPI integration tests (ensuring `cargo test --locked --workspace` passes reliably in CI without needing `libdbus-1-dev` or an external `rattler-index` binary installed).

*Note:* If CI should also run `rattler-index` CLI explicitly or if `rattler_index` is preferred, we can verify on `ubuntu-latest` CI whether `rattler-index` is needed; writing `RepoData` via `rattler_conda_types` produces identical repodata JSON and keeps `Cargo.lock` free of `libdbus-sys`.

### 7. Bounded URL host allowlist in `inflexa-catalog check-lock` and `r-sources.toml` cleanup

**Decision:**
- In `crates/inflexa-catalog/src/lock.rs`, inspect `lock.environments()` using `rattler_lock` APIs (zero raw YAML/string parsing):
  - Require both `default` and `tools` environments.
  - Keep existing `tools` R-package ban (`r`, `r-*`, `_r-*`, `bioconductor-*`).
  - Enforce that every conda package location is a `UrlOrPath::Url` with `https` scheme, no explicit port/userinfo, and `(host, channel_prefix)` in the environment's allowlist:
    - `default`: `("conda.anaconda.org", "/conda-forge/")`
    - `tools`: `("conda.anaconda.org", "/conda-forge/")` and `("conda.anaconda.org", "/bioconda/")`
    - Define `pub const R2_CHANNEL_URL: &str = "https://packages.inflexa.dev";` as an inactive constant that #7 adds to `default`'s active allowlist once R2 publishes.
  - Enforce that every PyPI package location is a `UrlOrPath::Url` with `https` scheme, host `files.pythonhosted.org`, and no explicit port/userinfo.
  - Stop strictly at this bound: no percent-encoding, filename, or checksum checks.
  - Update `ARCHITECTURE.md` to replace the "Known gap on `pixi.lock` URL hosts" paragraph with the enforced allowlist contract.
- In `r-sources.toml`, delete `"remotes"`, `"BiocManager"`, `"devtools"`, and `"pak"` from `cran` and assert their absence in `catalog_integration.rs`.

## Risks / Trade-offs

- **[`uv-*` crate `0.0.x` churn]** `uv-resolver =0.0.107` is an internal component crate whose API can shift on patch bumps. → Exact-pin every `uv-*` crate to `=0.0.107` in `Cargo.toml`/`Cargo.lock`, isolate all `uv-*` calls inside `crates/inflexa-pkg/src/solve/pypi.rs`, and treat `uv-*` upgrades as a deliberate PR.
- **[Network flakiness in live channel tests in CI]** Tests hitting live `conda-forge`, `bioconda`, or `pypi.org` could flake if upstream has a transient outage or new package releases shift version bounds. → Cover every Tier 1–4 scenario, R2 404/500, and channel isolation deterministically against local `file://` conda channels and local in-process HTTP servers (for R2 and PEP 503 PyPI), plus focused live smoke tests against `conda-forge`/`bioconda`/PyPI with tolerant version assertions.
- **[Large catalog Tier 2 solve latency]** Solving 506 PyPI packages against live PyPI in Tier 2 could require multiple network calls if uncached. → Share one `InMemoryIndex` and `Cache` across Tier 1 and Tier 2 attempts so Tier 2 re-solves purely in memory without re-fetching Simple API or wheel metadata.
- **[Unlocked PyPI sdists without wheels]** In Option 1, `NoBuildContext` does not spawn a Python interpreter for PEP 517 builds. → Locked catalog sdists from `base.lock` resolve via `DependencyMetadata` with zero build; any newly requested sdist-only package fails with a clear diagnostic explaining that a pre-built wheel or static metadata is required during solve.
