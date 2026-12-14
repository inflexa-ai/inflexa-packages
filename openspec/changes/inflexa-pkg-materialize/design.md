# Design

## Context

See `proposal.md` for motivation and scope.

Probing `rattler 0.55.13`, `rattler_package_streaming 0.29.2`, `uv-install-wheel 0.0.107`, `uv-extract 0.0.107`, a real `conda-forge` `python-3.12.16` package record in `.pixi/envs/default/conda-meta/`, and CPython `site.py` established the concrete facts that shape this design:

1. **Matching `rattler` install crate:** `rattler = "=0.55.13"` (`default-features = false, features = ["rustls"]`) pins `rattler_conda_types = "=0.60.0"`, `rattler_package_streaming = "=0.29.2"`, `rattler_cache = "=0.12.8"`, `rattler_digest = "=2.1.1"`, and `rattler_networking = "=0.34.13"` — exact matches with the workspace lockfile. A compiled standalone probe confirmed `cargo tree --target all -i openssl-sys` is empty and `cargo tree --target x86_64-unknown-linux-musl -e normal -i libdbus-sys` is empty.
2. **Why `Installer::install` cannot be used directly for read-only cross-FS caches:** Reading `rattler-0.55.13/src/install/installer/mod.rs` and `src/install/link.rs` revealed three incompatibilities with read-only SquashFS CSI mounts:
   - `Installer::install` calls `package_cache.acquire_global_lock()`, which attempts to create a writable lock file inside `pkg-cache/` and fails on a read-only mount.
   - `Installer::install` constructs a `LazyClient` downloader and calls `populate_cache`, whereas `materialize` must be guaranteed offline.
   - `rattler::install::link::link_file` handles `PathType::HardLink` by trying reflink, then hardlink, then falling back to `copy_to_destination` — never creating symlinks to `pkg-cache/` on `EXDEV`. Copying gigabytes of catalog files into container scratch storage defeats the read-only CSI mount architecture.
   By calling `rattler::install`'s lower-level building blocks directly (`InstallDriver`, `Transaction`, `PythonInfo`, `link_package`, `link_file`, `unlink_package`, `python_entry_point_template`, `Prefix`, and `PrefixRecord`), `materialize` stays 100% offline, never writes to `pkg-cache/`, uses `rattler`'s `link_package` natively on one filesystem, and creates symlinks across filesystems while reusing `rattler::install::link_file` for prefix-placeholder patching and intra-package softlinks.
3. **Cross-filesystem and bind-mount `EXDEV`/`EROFS` detection:** On Linux, two bind mounts of the same superblock share `st_dev` yet `link(2)` returns `EXDEV`, and on macOS a read-only mounted volume returns `EROFS` on `hard_link`. Comparing `st_dev` first (different device -> immediate symlink mode) and, when `st_dev` matches, probing `reflink` and `hard_link` on an existing file inside `package_dir` into a temporary probe path inside `target_prefix` (removing the probe file immediately, never writing inside `pkg-cache/`) detects both cross-device mounts and read-only bind mounts reliably.
4. **Python `.pth` files and `site.addsitedir` with zero runtime interpreter:** Inspecting CPython `site.py` (`addsitedir` / `addpackage`) and `conda-forge` `python-3.12.16` confirmed:
   - `bin/python3.12` carries a binary `prefix_placeholder`, so `rattler::install::link_file` copies and patches it into `<prefix>/bin/python3.12` as a real file (never a symlink into `pkg-cache/`), while `bin/python` and `bin/python3` are intra-prefix relative softlinks to `python3.12`.
   - At interpreter start, CPython computes `sys.prefix = <prefix>` and invokes `site.addsitedir("<prefix>/lib/python<X>.<Y>/site-packages")`.
   - `site.addpackage` opens symlinked `.pth` files transparently, executes `import ...` lines, and resolves relative path entries against `sitedir` (`<prefix>/lib/python<X>.<Y>/site-packages`), not the symlink target.
   - Calling `site.addsitedir` in a subprocess during `materialize` has no persistent on-disk effect. Registering `.pth` files through `site.addsitedir` therefore means placing every Python package and `.pth` file directly in `<prefix>/lib/python<major>.<minor>/site-packages/` and omitting `PYTHONPATH`, keeping `inflexa-pkg materialize` free of any Python interpreter dependency.
5. **PyPI wheels in `project.lock` and `custom-pkgs/`:** `pixi.lock` `default` contains PyPI wheels alongside conda packages, and `ARCHITECTURE.md` specifies that `custom-pkgs/` holds private `.conda` or wheel archives. `uv-install-wheel = "=0.0.107"` and `uv-extract = "=0.0.107"` are already locked in `Cargo.lock` and support `LinkMode::Clone` (reflink with automatic hardlink fallback on one filesystem) and `LinkMode::Symlink` (across filesystems, automatically copying mutable `RECORD` files).

## Goals / Non-Goals

**Goals:**
- Assemble one flat, self-consistent prefix offline from `project.lock`, an immutable `pkg-cache/`, and optional `custom-pkgs/`.
- Share lockfile parsing between `solve` and `materialize` via one internal `lockfile` module.
- Use `rattler = "=0.55.13"` install primitives for conda packages and `uv-install-wheel = "=0.0.107"` for PyPI wheels, with zero HTTP client constructed in `materialize` and zero `openssl-sys` or `libdbus-sys` (musl) in the dependency graph.
- Guarantee zero writes to `pkg-cache/` and zero mutation of `--prefix` when any locked package is absent or invalid.
- Support deterministic testing with real `.conda` and `.whl` fixtures created via libraries (`rattler_package_streaming::write`, `zip`), real cross-filesystem read-only mounts (`/dev/shm` on Linux, read-only `hdiutil` disk image on macOS), and real Python `.pth` execution via `site.addsitedir`.

**Non-Goals:**
- Changing `solve` behavior (only moving the shared `rattler_lock` read helper to `src/lockfile.rs`).
- Executing package `post-link.sh` scripts during materialization (matches `rattler` default `execute_link_scripts(false)` and preserves zero runtime shell/interpreter dependency).
- Implementing `load-check`, `elf-audit` (#14), `sbom`, release builds (#15), or SquashFS image creation (#9).
- Building Python sdists during offline materialization (sdists must be pre-built into wheels or `.conda` archives before `materialize`).
- Free-threaded `python` builds (`*_cp31Xt`, `python_site_packages_path = lib/python3.1Xt/site-packages`): `materialize` derives `cp31X` wheel tags, so it refuses a `python` record whose `python_site_packages_path` differs from the native `lib/python<major>.<minor>/site-packages` with exit code `2`.

## Decisions

### 1. CLI contract (`inflexa-pkg materialize`)

**Decision:** Define `MaterializeArgs` in `crates/inflexa-pkg/src/cli.rs`:
- `--lock <PATH>` (default `"project.lock"`): solved lockfile in `pixi.lock` format.
- `--pkg-cache <PATH>` (required): directory holding unpacked `<name>-<version>-<build>/` packages.
- `--custom-pkgs <PATH>` (optional): directory holding private `*.conda` (and `*.whl`) archives.
- `--env <NAME>` (default `"default"`): environment in the lockfile to materialize.
- `--prefix <PATH>` (optional): target prefix directory. Defaults to `/opt/env` when `--env default` and `/opt/tools` when `--env tools`; required for any other environment name (missing `--prefix` exits with code `2`).
- `--platform <SUBDIR>` (optional): target platform subdir (`linux-64`, `linux-aarch64`, `osx-64`, `osx-arm64`); defaults to host platform via `Subdir::current()`.

**Rationale:** Directly maps every input in issue #13 without adding unrequested options, keeps `--pkg-cache` required so bare `inflexa-pkg materialize` returns usage code `2` instead of accidentally mutating `/opt/env`, and matches `SolveArgs` conventions.

**Alternatives considered:** Materializing both `default` and `tools` in one invocation (rejected: issue #13 specifies assembling one flat prefix per call and issue #4 states each environment materializes as its own prefix, which also matches SquashFS staging and Tier 3 named environments).

### 2. Shared lockfile reader (`crates/inflexa-pkg/src/lockfile.rs`)

**Decision:** Extract `MAX_LOCK_BYTES`, `read_lockfile(path)`, and `extract_env_records(lock, env_name, subdir)` into `crates/inflexa-pkg/src/lockfile.rs`. `solve` re-exports `MAX_LOCK_BYTES` for source compatibility and calls the shared helpers; `materialize` checks presence of the requested environment and platform explicitly (returning `PkgError::Lock` with exit code `2` when absent) before calling `extract_env_records`.

**Rationale:** Eliminates lockfile parsing duplication between `solve` and `materialize` without changing `solve` behavior.

### 3. Unified offline `rattler` transaction for `pkg-cache/` and `custom-pkgs/*.conda`

**Decision:**
1. Scan optional `--custom-pkgs` in sorted filename order. For each `*.conda` file, read `info/index.json` via `rattler_package_streaming::seek::read_package_file` to obtain its `<name>-<version>-<build>` key without extracting yet. Index `*.whl` files by parsed `WheelFilename`.
2. Resolve and validate every locked conda package up front (before touching `--prefix`):
   - Validate `<name>-<version>-<build>` via `rattler_conda_types::utils::ensure_safe_path_component`.
   - Look up `pkg-cache/<name>-<version>-<build>/`. If present, parse `info/index.json`, `info/paths.json` (via `PathsJson::from_package_directory_with_deprecated_fallback`), and optional `info/link.json` (for `noarch: python`), and verify every non-directory payload path listed in `paths.json` exists on disk (via `symlink_metadata`) and stays inside the package directory. Retain the parsed metadata to pass directly into `InstallOptions` so linking does not re-read it.
   - If absent from `pkg-cache/`, look up a matching `(name, version, build)` in `custom-pkgs/*.conda`.
   - If absent from both (or if the cached directory fails preflight metadata/payload checks), return `PkgError::Materialize` (exit code `1`) naming the absent or incomplete package.
   - If `custom-pkgs/` contains a package with the same normalized name as a locked package but a different version or build, fail with `PkgError::Materialize`.
   - Validate `index_json.subdir` against `expected.subdir` (locked) or `target_platform` / `"noarch"` (unmatched custom), verify locked SHA-256/MD5 digests on `custom-pkgs/*.conda` in preflight and against `ExtractResult` after extraction, reject `_path` traversal or reserved `conda-meta/` / `__clobbers__/` targets, verify payload file types match `PathType`, enforce `ExternalSymlinkPolicy::Deny`, and reject duplicate normalized conda package names.
3. Include any remaining unmatched `custom-pkgs/*.conda` archives (converted to `RepoDataRecord` via `rattler_package_streaming::fs::repodata_record_from_package_archive`) in `desired_records`.
4. Build `Transaction::from_current_and_desired` (after validating existing `conda-meta/*.json` records) to derive `transaction.python_info`, and resolve and validate every locked PyPI distribution up front (before touching `--prefix`):
   - For `--env tools`, reject any PyPI package or forbidden R package (`r`, `r-*`, `_r-*`, `bioconductor-*`) with `PkgError::Lock` (exit code `2`).
   - Validate candidate wheels against target `(Subdir, PythonInfo)` platform/ABI/Python tags via `uv_platform_tags::Tags`, validate `METADATA`, `WHEEL`, `RECORD`, and payload completeness in preflight (using `zip` for `custom-pkgs/*.whl` and bounded metadata reads), verify locked SHA-256/MD5 digests on `custom-pkgs/*.whl`, reject `.data/data/conda-meta/` and `.data/data/__clobbers__/`, and reject duplicate normalized custom wheel names/filenames.
   - Distinguish locked wheel entries (`*.whl` location) from locked source distribution entries (e.g. `*.tar.gz` / `*.zip` in `pixi.lock`):
     - **Locked wheel (`*.whl`):** Look up exact wheel filename/stem first: `pkg-cache/<wheel-stem>/`, `pkg-cache/wheels/<wheel-stem>/`, or `custom-pkgs/<wheel-filename>`. If not found by exact stem, fall back to a unique tag-compatible unpacked wheel directory at `pkg-cache/<normalized-name>-<version>/` (or, when no hash is pinned, a unique tag-compatible `*.whl` in `custom-pkgs/`) matching `(normalized_name, version)` and the locked wheel's tags.
     - **Locked source distribution (`*.tar.gz` / `*.zip`):** Offline `materialize` does not build sdists; it requires a prebuilt wheel for `(normalized_name, version)` produced by the catalog/provisioner. Direct-probe `pkg-cache/<normalized-name>-<version>/` first, then scan `pkg-cache/` and `pkg-cache/wheels/` (skipping unrelated corrupt directories) and `custom-pkgs/*.whl`, keeping only tag-compatible candidates.
     - If multiple compatible candidate wheels match `(normalized_name, version)` without an exact wheel-stem match, fail with `PkgError::Materialize` reporting the ambiguity instead of guessing.
     - If a `custom-pkgs/*.whl` conflicts with a different version of a locked PyPI package, fail with `PkgError::Materialize`.
     - If absent (or only incompatible-tag candidates exist) in both `pkg-cache/` and `custom-pkgs/`, return `PkgError::Materialize` naming the PyPI package and version.
5. Reconcile any previously materialized wheels and conda packages in `--prefix`:
   - Normalize `--prefix` to a clean lexical absolute path (rejecting empty paths, control characters, and shell quote metacharacters when Python entry points are materialized).
   - If `--prefix` already exists, scan `<prefix>/lib/python*/site-packages/*.dist-info/` (rejecting symlinks on `lib`, `pythonX.Y`, `site-packages`, `*.dist-info`, `INSTALLER`, `RECORD`, and unsafe `RECORD` entries) for wheels installed by `inflexa-pkg` (`INSTALLER` equals `"inflexa-pkg"`) and uninstall them via `uv_install_wheel::uninstall_wheel` before modifying conda packages so obsolete wheel files and console scripts never linger across re-materializations or Python minor version changes (conda-managed `.dist-info` directories with `INSTALLER = "conda"` are left to `rattler`).
   - Create `Prefix::create(&prefix)`, build `InstallDriver::builder().execute_link_scripts(false).with_io_concurrency_limit(100)`, unlink any removed/changed packages via `rattler::install::unlink_package`, call `driver.remove_empty_directories(&transaction.operations, transaction.unchanged_packages(), &prefix)` so directory-to-file upgrades succeed, then link each installed package using its resolved source:
   - **Cached conda package, same filesystem (`LinkStrategy::SameFilesystem`):** call `rattler::install::link_package` with `allow_ref_links: Some(prefer_reflink)`, `allow_hard_links: Some(true)`, `allow_symbolic_links: Some(true)`, `external_symlink_policy: ExternalSymlinkPolicy::Deny`, `platform`, `python_info`, and write `PrefixRecord` to `conda-meta/<name>-<version>-<build>.json`.
   - **Cached conda package, cross-filesystem or read-only mount (`LinkStrategy::Symlink`):** canonicalize `package_dir`, compute noarch target paths via `PythonInfo::get_python_noarch_target_path`, register paths with `driver.clobber_registry().register_paths`, create parent directories, then exhaustively dispatch `entry.path_type`:
     - Create directories for `PathType::Directory` (including `no_link: true`).
     - Delegate `PathType::SoftLink` and `PathType::HardLink` (with `prefix_placeholder.is_some() || no_link`) directly to `rattler::install::link_file` (with `allow_hard_links = false, allow_ref_links = false, allow_symbolic_links = true, ExternalSymlinkPolicy::Deny`).
     - Create atomic Unix symlinks to canonical `source_path` for unpatched `PathType::HardLink` entries.
     - Generate `noarch: python` entry point scripts atomically via `NamedTempFile` + `rattler::install::python_entry_point_template` (mode `0o755`).
     - Write `PrefixRecord` to `conda-meta/<name>-<version>-<build>.json` with `LinkType::SoftLink`.
   - **Custom `.conda` archive:** create a temporary staging directory inside `prefix.path()` (guaranteed same filesystem, auto-removed on drop), extract via `rattler_package_streaming::fs::extract_conda`, verify `ExtractResult` digests match preflight, run full package directory validation on staging (`index_json`, `paths_json`, `link_json`, file types, symlinks), link into `prefix` via `rattler::install::link_package` (`ExternalSymlinkPolicy::Deny`), and write `PrefixRecord`.
6. Call `driver.post_process(&transaction, &prefix, None)` to finalize clobber resolution.
7. Install resolved PyPI wheels with `installer: Some("inflexa-pkg")` and `installer_metadata: true` (cached unpacked wheels via `uv_install_wheel::install_wheel` with `LinkMode::Clone`/`LinkMode::Hardlink` on same FS or `LinkMode::Symlink` across FS, or writable staging + `LinkMode::Clone` when cached `.dist-info`/`RECORD`/`.data` lacks write mode bits; `custom-pkgs/*.whl` digest-rechecked, extracted with `uv_extract::unzip_and_hash`, healed via `uv_install_wheel::validate_and_heal_record`, and installed with `LinkMode::Clone`).

### Prefix Lifecycle Behavior Table

| Prefix State | Preflight Failure (missing/corrupt/conflict/digest/tag) | Valid Same-FS Materialize | Valid Cross-FS Read-Only Materialize | Invalid `--prefix` (empty, control char, shell quote w/ Python) | Re-Materialize Removing / Upgrading Packages | Unexpected / Tampered Prefix Metadata (`conda-meta` or symlinked `site-packages`) |
| --- | --- | --- | --- | --- | --- | --- |
| **Prefix absent** | Exit `1` (or `2` on lock/usage); `--prefix` is NOT created. | Creates normalized prefix; hardlinks/reflinks cached files, patches placeholders, reports `reflink/hardlink` or `hardlink`. | Creates normalized prefix; writes nothing to `pkg-cache/`; symlinks cached payloads, patches placeholders, reports `symlink`. | Exit `2` before any FS mutation; `--prefix` is NOT created. | N/A (installs fresh set). | N/A (no existing metadata). |
| **Prefix populated (unchanged lock)** | Exit `1`/`2`; existing prefix files, `conda-meta`, and wheels remain untouched. | No conda unlink/link; re-applies managed wheels if present; reports `unchanged` when zero packages change. | No conda unlink/link; re-applies managed wheels via symlinks; reports `unchanged` when zero packages change. | Exit `2` before reading or mutating prefix. | Zero stale files left; conda-owned `.dist-info` (`INSTALLER = conda`) preserved. | Rejects traversal/symlink with exit `1` before unlinking anything. |
| **Prefix populated (package removed or upgraded, incl. dir -> file)** | Exit `1`/`2`; previous prefix stays intact and unmodified. | Uninstalls managed wheels, unlinks removed conda pkgs, removes empty dirs, links new pkgs (dir -> file succeeds), installs new wheels. | Same reconciliation sequence; obsolete symlinks/scripts removed, new cached payloads symlinked. | Exit `2` before any uninstall/unlink. | Obsolete conda files, empty dirs, `inflexa-pkg` wheels, and scripts removed cleanly; works with relative `--prefix`. | Rejects tampered `conda-meta` / symlinked `lib` / `site-packages` / unsafe `RECORD` with exit `1` before any delete. |
| **Prefix populated (interrupted / restart)** | Preflight still validates existing `conda-meta` and full desired set before mutating. | Re-running `materialize` reconciles from `conda-meta` + managed `inflexa-pkg` `RECORD`s to desired lockfile state. | Same reconciliation against read-only `pkg-cache/`. | Exit `2` immediately. | Converges cleanly to lockfile; no leftover `.inflexa-*` staging dirs after exit. | Tampered records rejected with exit `1`; valid partial records reconciled. |

**Alternatives considered:**
- *Using `rattler::install::Installer` directly:* Rejected because `PackageCache::acquire_global_lock()` fails on read-only mounts and `link_file` falls back to full copy rather than symlink on `EXDEV`.
- *Writing a `sitecustomize.py` during `materialize`:* Rejected because `ghcr.io/inflexa-ai/sandbox` owns `sitecustomize.py` (`ARCHITECTURE.md:12`) and Python already invokes `site.addsitedir` on its native `site-packages` automatically (`ARCHITECTURE.md:47`).

### 4. Cross-filesystem testing strategy on Linux CI and macOS local runs

**Decision:** Build real `.conda` fixtures with `rattler_package_streaming::write::write_conda_package` and real `.whl` fixtures with `zip::ZipWriter` in test helpers. For cross-device and read-only cache coverage:
- On Linux (including non-root `ubuntu-latest` CI): create the cache in a temp dir on `/dev/shm` (`tmpfs`) and the target prefix in `tempfile::TempDir` (`ext4`), assert `cache_dev != prefix_dev` and `fs::hard_link` returns `EXDEV`, remove write permission bits (`chmod a-w`) on the cache tree to verify zero cache writes, run `inflexa-pkg materialize`, and restore write bits in a drop guard for cleanup. (Kernel-enforced read-only mounts require root/container privileges on Linux and are additionally covered in the SquashFS image acceptance tests in #9/#10.)
- On macOS: build a small read-only HFS+ disk image (`hdiutil create -format UDRO`), attach it with `hdiutil attach -readonly -nobrowse -noautoopen -mountpoint`, assert `cache_dev != prefix_dev` and `fs::hard_link` fails (`EROFS`), run `inflexa-pkg materialize`, and detach via `hdiutil detach` in a drop guard.

**Rationale:** Exercises real cross-device `EXDEV` (Linux) and real kernel-enforced cross-device read-only mounts (macOS) with zero root privileges.

## Risks / Trade-offs

- **[Cross-FS symlink dangling if `pkg-cache` path is relative]** Relative `--pkg-cache` paths would produce broken symlinks relative to nested prefix subdirectories. -> Canonicalize `pkg_cache` before creating symlinks so symlink targets are always absolute canonical paths.
- **[Partial prefix on mid-run I/O failure]** While all cache presence, lockfile, and conflict checks complete before touching `--prefix`, an I/O failure partway through linking (for example disk full) could still leave partial files in `--prefix`. -> Document this boundary; production atomic generation promotion swaps `gen-<N>` only after `materialize` exits `0` (`ARCHITECTURE.md:67`).
- **[Cross-FS `rattler` `link_package` parity]** Our cross-FS branch invokes `rattler::install::link_file`, `PythonInfo`, `ClobberRegistry`, and `python_entry_point_template` directly rather than `link_package` because `rattler` lacks a cache-symlink link method. -> Keep the cross-FS branch small, delegate placeholder patching, intra-package softlinks, and `no_link` files to `rattler::install::link_file`, and cover every entry kind (regular file, placeholder file, intra-package softlink, `noarch: python` + entry point + `.pth`) in cross-FS integration tests.
