use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use inflexa_catalog::build_channels::BuildChannels;
use inflexa_catalog::build_paths::check_build_paths;
use inflexa_catalog::cache_prep::{
    check_build_complete, check_built_environments, check_gate_json, check_local_lock,
    check_smoke_lock, collect_wave, fetch_locked_archives, find_built_conda,
    prepare_recipes_with_r_source_cache, skipped_recipes, verify_built_conda,
};
use inflexa_catalog::channel_packages::write_channel_packages;
use inflexa_catalog::conda_names::{PARSELMOUTH, write_conda_names};
use inflexa_catalog::corrections::Corrections;
use inflexa_catalog::dag_common::{
    build_http_client, normalize_channel_url, sanitize_branch_slug, set_mode_0644,
    validate_smoke_channel_url, validate_test_prefix,
};
use inflexa_catalog::dag_plan::{
    check_plan_dir, compute_plan, read_build_order, write_plan_outputs,
};
use inflexa_catalog::image_sources::fetch_recipe_sources;
use inflexa_catalog::license_texts::{
    CRATES_IO, LicenseTextsInput, Program, installed_rust, license_texts,
};
use inflexa_catalog::licenses::{BaseLicenses, stated_in_recipes};
use inflexa_catalog::lock::{
    R2_CHANNEL_URL, gate_requirements, verify_lock_file, write_lock_channel,
};
use inflexa_catalog::manifest::{
    format_specs_for_platform, select_smoke_target, verify_manifests, write_manifest,
};
use inflexa_catalog::output_key::{BuildInputs, output_keys};
use inflexa_catalog::precheck::{PrecheckOptions, precheck, report_failures};
use inflexa_catalog::r_lock::RLock;
use inflexa_catalog::r_sources::validate_r_sources_file;
use inflexa_catalog::repodata::{
    LiveChannelIndex, PROBE_TIMEOUT_SECS, REPODATA_TIMEOUT_SECS,
    check_expected_archives_in_repodata, fetch_channel_index, index_subdir_repodata, probe_channel,
    read_compressed_indexes, validate_repodata_file,
};
use inflexa_catalog::sources::{DEFAULT_FETCH_SOURCES_OPTS, fetch_sources, pair_sources};
use inflexa_catalog::takedowns::{MAX_KEYS_BYTES, Takedowns, compare_indexes};
use inflexa_catalog::{CatalogError, Result, read_file_bounded};
use inflexa_pkg::sbom::stated_licenses;

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn run_async<T>(fut: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| CatalogError::Dag(format!("failed starting tokio runtime: {err}")))?;
    rt.block_on(fut)
}

fn parse_sub_args<T: Parser>(cmd: &str, rest: Vec<String>) -> Result<Option<T>> {
    let argv = std::iter::once(format!("inflexa-catalog {cmd}")).chain(rest);
    match T::try_parse_from(argv) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(err) => {
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                print!("{err}");
                Ok(None)
            } else {
                Err(CatalogError::Usage(err.to_string()))
            }
        }
    }
}

#[derive(Parser)]
struct CheckRSourcesArgs {
    #[arg(long, default_value = "r-sources.toml")]
    path: PathBuf,
    #[arg(long, default_value = "r-lock.json")]
    lock: PathBuf,
}

/// The command works on the files of the repository, in the current directory.
#[derive(Parser)]
struct RepositoryArgs {}

/// Stop when a package of the lock or a recipe has no open license and no review
#[derive(Parser)]
struct CheckLicensesArgs {
    #[arg(long, default_value = "pixi.lock")]
    lock: PathBuf,
    #[arg(long, default_value = "r-lock.json")]
    r_lock: PathBuf,
    #[arg(long, default_value = "python-recipes")]
    recipes_dir: PathBuf,
    #[arg(long, default_value = "base-licenses.toml")]
    licenses: PathBuf,
}

#[derive(Parser)]
struct TakedownFilesArgs {
    #[arg(long, default_value = "takedowns.toml")]
    takedowns: PathBuf,
    /// The test prefix of the target. Without it, the target is the production channel
    #[arg(long)]
    prefix: Option<String>,
    /// A directory with `<subdir>/repodata.json.zst` of the target
    #[arg(long, requires = "bucket_keys")]
    index_dir: Option<PathBuf>,
    /// Each key of the bucket, one for each line
    #[arg(long, requires = "index_dir")]
    bucket_keys: Option<PathBuf>,
}

#[derive(Parser)]
struct TakedownSearchArgs {
    #[arg(long, default_value = "takedowns.toml")]
    takedowns: PathBuf,
    /// Each key of the bucket, one for each line
    #[arg(long)]
    bucket_keys: PathBuf,
}

#[derive(Parser)]
struct TakedownCompareArgs {
    #[arg(long, default_value = "takedowns.toml")]
    takedowns: PathBuf,
    /// A directory with `<subdir>/repodata.json.zst` of the target, from the time before the deletion
    #[arg(long)]
    before: PathBuf,
    #[arg(long)]
    after: PathBuf,
}

#[derive(Parser)]
struct ValidatePrefixArgs {
    prefix: String,
}

#[derive(Parser)]
struct BranchSlugArgs {
    git_ref: String,
}

#[derive(Parser)]
struct ValidateSmokeUrlArgs {
    #[arg(long)]
    local_http: bool,
    #[arg(long)]
    no_check_exists: bool,
    url: String,
}

#[derive(Parser)]
struct ProbeChannelArgs {
    #[arg(long)]
    channel: String,
    #[arg(long)]
    platform: String,
}

#[derive(Parser)]
struct DagPlanArgs {
    #[arg(long)]
    recipes_dir: PathBuf,
    #[arg(long)]
    channel: String,
    #[arg(long)]
    out_dir: PathBuf,
    #[arg(long)]
    lock: Option<PathBuf>,
    /// `r-lock.json`, for the packages of the channel that have no recipe
    #[arg(long)]
    r_lock: Option<PathBuf>,
}

#[derive(Parser)]
struct LockChannelArgs {
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    platform: String,
    #[arg(long)]
    out_dir: PathBuf,
}

#[derive(Parser)]
struct GateRequirementsArgs {
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    platform: String,
    #[arg(long)]
    local_channel: PathBuf,
}

#[derive(Parser)]
struct PrecheckArgs {
    #[arg(long)]
    plan_dir: PathBuf,
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    channel: String,
    #[arg(long)]
    rattler_build: PathBuf,
    #[arg(long)]
    work_dir: PathBuf,
    #[arg(long)]
    failures_out: PathBuf,
}

#[derive(Parser)]
struct OutputKeysArgs {
    #[arg(long)]
    rendered: PathBuf,
    #[arg(long)]
    recipes_dir: PathBuf,
    #[arg(long)]
    image: String,
    #[arg(long)]
    target_platform: String,
    #[arg(long)]
    noarch_build_platform: String,
    #[arg(long)]
    jobs: usize,
    #[arg(long = "build-script", required = true)]
    build_scripts: Vec<PathBuf>,
}

#[derive(Parser)]
struct BuildChannelsArgs {
    /// A `recipes-<target>` directory of `dag-plan`.
    #[arg(long)]
    recipes_dir: PathBuf,
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    platform: String,
    /// A channel that holds our packages, with the highest priority first.
    #[arg(long = "own-channel", required = true)]
    own_channels: Vec<String>,
    /// The URL that the build uses for the channel in `--lock-channel-dir`.
    #[arg(long)]
    lock_channel: String,
    #[arg(long)]
    lock_channel_dir: PathBuf,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Parser)]
struct CheckPlanDirArgs {
    #[arg(long)]
    plan: PathBuf,
    #[arg(long)]
    target_platform: String,
    #[arg(long)]
    recipes_dir: PathBuf,
}

#[derive(Parser)]
struct PrepareRecipesArgs {
    #[arg(long)]
    recipes_dir: PathBuf,
    #[arg(long)]
    cache_dir: PathBuf,
    #[arg(long)]
    out_recipes: PathBuf,
    #[arg(long)]
    plan_out: PathBuf,
    #[arg(long)]
    waves_tsv_out: Option<PathBuf>,
    #[arg(long)]
    target_platform: String,
    #[arg(long)]
    noarch_build_platform: String,
}

#[derive(Parser)]
struct FindBuiltCondaArgs {
    #[arg(long)]
    recipe_out: PathBuf,
    #[arg(long)]
    name: String,
    #[arg(long)]
    version: String,
    #[arg(long)]
    subdir: String,
}

#[derive(Parser)]
struct VerifyBuiltCondaArgs {
    #[arg(long)]
    archive: PathBuf,
    #[arg(long)]
    extracted_dir: PathBuf,
    #[arg(long)]
    name: String,
    #[arg(long)]
    version: String,
    #[arg(long)]
    subdir: String,
    #[arg(long)]
    noarch: String,
    #[arg(long)]
    channel: Option<String>,
    #[arg(long)]
    reconcile_dir: Option<PathBuf>,
    /// The output of `build-channels`.
    #[arg(long)]
    build_channels: PathBuf,
    #[arg(long)]
    result_out: PathBuf,
}

#[derive(Parser)]
struct CollectWaveArgs {
    #[arg(long)]
    plan: PathBuf,
    #[arg(long)]
    wave: usize,
    #[arg(long)]
    results_dir: PathBuf,
    #[arg(long)]
    output_dir: PathBuf,
    #[arg(long)]
    intra_channel: PathBuf,
    #[arg(long)]
    reproducibility_out: PathBuf,
}

#[derive(Parser)]
struct SkippedRecipesArgs {
    #[arg(long)]
    plan: PathBuf,
    #[arg(long)]
    wave: usize,
    #[arg(long)]
    results_dir: PathBuf,
    #[arg(long)]
    upstream_failures: Option<PathBuf>,
}

#[derive(Parser)]
struct CheckBuildCompleteArgs {
    #[arg(long)]
    plan: PathBuf,
    #[arg(long)]
    results_dir: PathBuf,
    #[arg(long)]
    reconciled_manifest_out: Option<PathBuf>,
    #[arg(long)]
    upstream_failures: Option<PathBuf>,
    #[arg(long)]
    failures_out: Option<PathBuf>,
}

#[derive(Parser)]
struct VerifyManifestArgs {
    #[arg(long)]
    packages_dir: PathBuf,
    #[arg(long = "manifest", required = true)]
    manifests: Vec<String>,
    #[arg(long = "reconciled-manifest")]
    reconciled_manifests: Vec<String>,
    #[arg(long = "allowed-subdir")]
    allowed_subdirs: Vec<String>,
    #[arg(long)]
    check_noarch_repodata: bool,
    #[arg(long)]
    plan: Option<PathBuf>,
    #[arg(long)]
    channel: Option<String>,
    /// Refuse an archive of a package that this file names
    #[arg(long)]
    takedowns: Option<PathBuf>,
    #[arg(long)]
    reproducibility_out: Option<PathBuf>,
    #[arg(long)]
    effective_manifest_out: Option<PathBuf>,
    #[arg(long)]
    write_archives: Option<PathBuf>,
    #[arg(long)]
    write_specs: Option<PathBuf>,
    #[arg(long)]
    platform: Option<String>,
    /// The directory that `fetch-sources` wrote
    #[arg(long, requires_all = ["sources_manifest", "write_sources"])]
    sources_dir: Option<PathBuf>,
    /// The manifest of the sources, as `<sha256>:<path>`
    #[arg(long, requires = "sources_dir")]
    sources_manifest: Option<String>,
    /// Receives `<sha256>\t<path>\t<key>` for the source of each archive to upload
    #[arg(long, requires = "sources_dir")]
    write_sources: Option<PathBuf>,
}

#[derive(Parser)]
struct FetchSourcesArgs {
    #[arg(long = "recipes-dir", required = true)]
    recipes_dirs: Vec<PathBuf>,
    /// A new directory
    #[arg(long)]
    out_dir: PathBuf,
    #[arg(long)]
    manifest_out: PathBuf,
}

#[derive(Parser)]
struct FetchRecipeSourcesArgs {
    /// A directory with the recipe folder of each package
    #[arg(long = "recipes-dir", required = true)]
    recipes_dirs: Vec<PathBuf>,
    /// The lines `<sha256>  <url>  <source names>` of the archives that no recipe names
    #[arg(long)]
    pins: PathBuf,
    /// A new directory
    #[arg(long)]
    out_dir: PathBuf,
}

#[derive(Parser)]
struct LicenseTextsArgs {
    /// The source tree of the program
    #[arg(long)]
    source: PathBuf,
    /// A package of the source tree
    #[arg(long, requires = "targets", required_unless_present = "binary")]
    package: Option<String>,
    /// Each target that the package is built for
    #[arg(long = "target", requires = "package")]
    targets: Vec<String>,
    /// An ELF binary that `cargo auditable` built from the source tree
    #[arg(long, conflicts_with = "package")]
    binary: Option<PathBuf>,
    /// The texts of the crates that have none
    #[arg(long, default_value = "crates/inflexa-catalog/license-texts")]
    texts: PathBuf,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Parser)]
struct WriteManifestArgs {
    #[arg(long)]
    packages_dir: PathBuf,
    #[arg(long)]
    out: PathBuf,
    #[arg(long = "subdir", required = true)]
    subdirs: Vec<String>,
}

#[derive(Parser)]
struct FetchCacheArgs {
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    cache_dir: PathBuf,
    #[arg(long)]
    run_archives_dir: PathBuf,
    #[arg(long)]
    platform: String,
    #[arg(long = "env", required = true)]
    envs: Vec<String>,
    #[arg(long = "local-channel-map")]
    local_channel_maps: Vec<String>,
    #[arg(long = "built-packages-dir")]
    built_packages_dirs: Vec<PathBuf>,
    #[arg(long = "built-channel")]
    built_channels: Vec<String>,
}

#[derive(Parser)]
struct CheckLocalLockArgs {
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    specs: PathBuf,
    #[arg(long)]
    platform: String,
    #[arg(long)]
    local_channel: PathBuf,
}

#[derive(Parser)]
struct CheckSmokeLockArgs {
    #[arg(long)]
    lock: PathBuf,
    #[arg(long)]
    mode: String,
    #[arg(long)]
    channel: String,
    #[arg(long)]
    local_dir: Option<PathBuf>,
    #[arg(long)]
    platform: String,
    #[arg(long)]
    rel: Option<String>,
    #[arg(long)]
    expected_sha256: Option<String>,
}

#[derive(Parser)]
struct SelectSmokeTargetArgs {
    #[arg(long)]
    platform: String,
    #[arg(long)]
    expected_out: PathBuf,
    #[arg(long)]
    target_out: PathBuf,
    #[arg(long = "manifest")]
    manifests: Vec<PathBuf>,
    #[arg(long = "expect-archive")]
    expect_archives: Vec<String>,
}

#[derive(Parser)]
struct CheckRepodataArgs {
    #[arg(long)]
    subdir: Option<String>,
    #[arg(long)]
    path: Option<PathBuf>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    dir: Option<PathBuf>,
    #[arg(long)]
    expected: Option<PathBuf>,
}

#[derive(Parser)]
struct CheckGateJsonArgs {
    #[arg(long)]
    kind: String,
    #[arg(long)]
    path: PathBuf,
    #[arg(long)]
    enforce_share: bool,
}

#[derive(Parser)]
struct CheckBuildPathsArgs {
    #[arg(long)]
    pkg_cache: PathBuf,
    #[arg(long)]
    specs: PathBuf,
}

#[derive(Parser)]
struct CondaNamesArgs {
    #[arg(
        long,
        default_value = "crates/inflexa-pkg/src/solve/conda_names/names.txt"
    )]
    out: PathBuf,
}

fn parse_map_arg(raw: &str) -> Result<(String, PathBuf)> {
    let Some((c_pref, h_dir)) = raw.split_once('=') else {
        return Err(CatalogError::Usage(format!(
            "expected <container-prefix>=<host-dir>, got {raw:?}"
        )));
    };
    if c_pref.is_empty() || h_dir.is_empty() {
        return Err(CatalogError::Usage(format!(
            "expected <container-prefix>=<host-dir>, got {raw:?}"
        )));
    }
    let resolved = fs::canonicalize(h_dir).unwrap_or_else(|_| PathBuf::from(h_dir));
    Ok((c_pref.to_string(), resolved))
}

fn run<I: Iterator<Item = String>>(mut args: I) -> Result<()> {
    let Some(cmd) = args.next() else {
        return Err(CatalogError::Usage(usage()));
    };

    match cmd.as_str() {
        "check-r-sources" => {
            let Some(a) = parse_sub_args::<CheckRSourcesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let sources = validate_r_sources_file(&a.path)?;
            RLock::read(&a.lock)?.check(&sources)?;
            println!("r-sources valid: {:?} and {:?}", a.path, a.lock);
            Ok(())
        }
        "check-corrections" => {
            if parse_sub_args::<RepositoryArgs>(&cmd, args.collect())?.is_none() {
                return Ok(());
            }
            let path = Path::new("corrections.toml");
            let r_lock = RLock::read(Path::new("r-lock.json"))?;
            Corrections::read(path)?.check(&r_lock, Path::new("python-recipes"))?;
            println!("corrections valid: {path:?}");
            Ok(())
        }
        "check-takedowns" => {
            if parse_sub_args::<RepositoryArgs>(&cmd, args.collect())?.is_none() {
                return Ok(());
            }
            let path = Path::new("takedowns.toml");
            let r_lock = RLock::read(Path::new("r-lock.json"))?;
            let lock = inflexa_pkg::lockfile::read_lockfile(Path::new("pixi.lock"))?;
            Takedowns::read(path)?.check(&r_lock, Path::new("python-recipes"), &lock)?;
            println!("takedowns valid: {path:?}");
            Ok(())
        }
        "check-licenses" => {
            let Some(a) = parse_sub_args::<CheckLicensesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let r_lock = RLock::read(&a.r_lock)?;
            let mut packages = stated_in_recipes(&a.recipes_dir)?;
            let lock = inflexa_pkg::lockfile::read_lockfile(&a.lock)?;
            packages.extend(run_async(async { Ok(stated_licenses(&lock).await?) })?);
            for package in BaseLicenses::read(&a.licenses)?.check(&packages, &r_lock)? {
                println!(
                    "not checked: {package} is only in {:?}. Give its recipe with --recipes-dir",
                    a.r_lock
                );
            }
            println!("licenses valid: {} archives and recipes", packages.len());
            Ok(())
        }
        "takedown-files" => {
            let Some(a) = parse_sub_args::<TakedownFilesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let takedowns = Takedowns::read(&a.takedowns)?;
            let root = match a.prefix.as_deref() {
                Some(prefix) => format!("{}/", validate_test_prefix(prefix)?),
                None => String::new(),
            };
            if let (Some(dir), Some(keys)) = (a.index_dir, a.bucket_keys) {
                let indexes = read_compressed_indexes(&dir)?;
                takedowns.check_dependents(&indexes)?;
                let keys = read_file_bounded(&keys, MAX_KEYS_BYTES)?;
                takedowns.check_not_indexed(&indexes, keys.lines(), &root)?;
            }
            for file in takedowns.files() {
                println!("{root}{file}");
            }
            Ok(())
        }
        "takedown-search" => {
            let Some(a) = parse_sub_args::<TakedownSearchArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let keys = read_file_bounded(&a.bucket_keys, MAX_KEYS_BYTES)?;
            for key in Takedowns::read(&a.takedowns)?.search(keys.lines())? {
                println!("{key}");
            }
            Ok(())
        }
        "takedown-compare" => {
            let Some(a) = parse_sub_args::<TakedownCompareArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let read = |dir: &Path| -> Result<LiveChannelIndex> {
                let mut index = LiveChannelIndex::default();
                for (subdir, repodata) in read_compressed_indexes(dir)? {
                    index_subdir_repodata(&mut index, subdir, &repodata)?;
                }
                Ok(index)
            };
            let takedowns = Takedowns::read(&a.takedowns)?;
            let stay = compare_indexes(&takedowns, &read(&a.before)?, &read(&a.after)?)?;
            println!("the index has the other {stay} packages, with the same bytes");
            Ok(())
        }
        "check-lock" => {
            let Some(path) = parse_path_arg(args, "pixi.lock")? else {
                println!("{}", usage());
                return Ok(());
            };
            verify_lock_file(&path)?;
            println!("lockfile valid: {path:?}");
            Ok(())
        }
        "validate-prefix" => {
            let Some(a) = parse_sub_args::<ValidatePrefixArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let ok = validate_test_prefix(&a.prefix)?;
            println!("{ok}");
            Ok(())
        }
        "branch-slug" => {
            let Some(a) = parse_sub_args::<BranchSlugArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            println!("{}", sanitize_branch_slug(&a.git_ref));
            Ok(())
        }
        "validate-smoke-url" => {
            let Some(a) = parse_sub_args::<ValidateSmokeUrlArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let info = validate_smoke_channel_url(
                &a.url,
                a.local_http,
                !a.no_check_exists,
                cfg!(target_os = "linux"),
            )?;
            println!("{}", info.mode);
            println!("{}", info.channel_url);
            println!("{}", info.origin_url);
            println!("{}", info.local_dir);
            println!("{}", info.docker_url);
            Ok(())
        }
        "probe-channel" => {
            let Some(a) = parse_sub_args::<ProbeChannelArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            run_async(async move {
                let client = build_http_client(PROBE_TIMEOUT_SECS)?;
                let state = probe_channel(&client, &a.channel, &a.platform).await?;
                println!("{state}");
                Ok(())
            })
        }
        "dag-plan" => {
            let Some(a) = parse_sub_args::<DagPlanArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            run_async(async move {
                let (plan, recipes) = compute_plan(
                    &a.recipes_dir,
                    &a.channel,
                    a.lock.as_deref(),
                    a.r_lock.as_deref(),
                )
                .await?;
                write_plan_outputs(&a.out_dir, &plan, &recipes)?;
                println!(
                    "planned {} linux-64 ({} noarch) and {} linux-aarch64 recipes",
                    plan.counts.linux_64, plan.counts.noarch, plan.counts.linux_aarch64
                );
                Ok(())
            })
        }
        "lock-channel" => {
            let Some(a) = parse_sub_args::<LockChannelArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let runtime = write_lock_channel(&a.lock, &a.platform, &a.out_dir)?;
            println!("{}", runtime.len());
            Ok(())
        }
        "gate-requirements" => {
            let Some(a) = parse_sub_args::<GateRequirementsArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            print!(
                "{}",
                gate_requirements(&a.lock, &a.platform, &a.local_channel)?
            );
            Ok(())
        }
        "build-channels" => {
            let Some(a) = parse_sub_args::<BuildChannelsArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let runtime = write_lock_channel(&a.lock, &a.platform, &a.lock_channel_dir)?;
            let order = read_build_order(&a.recipes_dir)?;
            let channels = BuildChannels::new(a.own_channels, a.lock_channel, &order, &runtime);
            channels.write(&a.out)?;
            for channel in channels.in_order() {
                println!("{channel}");
            }
            Ok(())
        }
        "precheck" => {
            let Some(a) = parse_sub_args::<PrecheckArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let live_channel = run_async(async {
                let client = build_http_client(PROBE_TIMEOUT_SECS)?;
                let state = probe_channel(&client, &a.channel, "linux-64").await?;
                Ok((state == "ready").then(|| a.channel.clone()))
            })?;
            let failures = precheck(&PrecheckOptions {
                plan_dir: a.plan_dir,
                lock: a.lock,
                live_channel,
                rattler_build: a.rattler_build,
                work_dir: a.work_dir,
            })?;
            report_failures(&a.failures_out, &failures)
        }
        "output-keys" => {
            let Some(a) = parse_sub_args::<OutputKeysArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let inputs = BuildInputs {
                image: &a.image,
                target_platform: &a.target_platform,
                noarch_build_platform: &a.noarch_build_platform,
                jobs: a.jobs,
                build_scripts: &a.build_scripts,
            };
            for (name, key) in output_keys(&a.rendered, &a.recipes_dir, &inputs)? {
                println!("{name}\t{key}");
            }
            Ok(())
        }
        "check-plan-dir" => {
            let Some(a) = parse_sub_args::<CheckPlanDirArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let n = check_plan_dir(&a.plan, &a.target_platform, &a.recipes_dir)?;
            println!("{n}");
            Ok(())
        }
        "prepare-recipes" => {
            let Some(a) = parse_sub_args::<PrepareRecipesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            run_async(async move {
                let n = prepare_recipes_with_r_source_cache(
                    &a.recipes_dir,
                    &a.cache_dir,
                    &a.out_recipes,
                    &a.plan_out,
                    a.waves_tsv_out.as_deref(),
                    &a.target_platform,
                    &a.noarch_build_platform,
                )
                .await?;
                println!(
                    "staged recipes at {} ({n} verified source tarball(s) cached)",
                    a.out_recipes.display()
                );
                Ok(())
            })
        }
        "find-built-conda" => {
            let Some(a) = parse_sub_args::<FindBuiltCondaArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let (archive, fname) = find_built_conda(&a.recipe_out, &a.name, &a.version, &a.subdir)?;
            println!("{}\t{fname}", archive.display());
            Ok(())
        }
        "verify-built-conda" => {
            let Some(a) = parse_sub_args::<VerifyBuiltCondaArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let is_noarch = match a.noarch.as_str() {
                "true" => true,
                "false" => false,
                other => {
                    return Err(CatalogError::Usage(format!(
                        "--noarch must be 'true' or 'false', got {other:?}"
                    )));
                }
            };
            check_built_environments(
                &a.extracted_dir,
                &a.name,
                &BuildChannels::read(&a.build_channels)?,
            )?;
            run_async(async move {
                let res = verify_built_conda(
                    &a.archive,
                    &a.extracted_dir,
                    &a.name,
                    &a.version,
                    &a.subdir,
                    is_noarch,
                    a.channel.as_deref(),
                    a.reconcile_dir.as_deref(),
                )
                .await?;
                if let Some(parent) = a.result_out.parent().filter(|p| !p.as_os_str().is_empty()) {
                    inflexa_pkg::error::create_dir_all_with_mode(parent, 0o755)?;
                }
                let json = serde_json::to_string_pretty(&res)
                    .map_err(|err| CatalogError::Dag(format!("serialize result: {err}")))?;
                fs::write(&a.result_out, format!("{json}\n")).map_err(|source| {
                    CatalogError::Io {
                        path: a.result_out.display().to_string(),
                        source,
                    }
                })?;
                set_mode_0644(&a.result_out)?;
                println!("{}\t{}", res.status, res.archive_path);
                Ok(())
            })
        }
        "collect-wave" => {
            let Some(a) = parse_sub_args::<CollectWaveArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            collect_wave(
                &a.plan,
                a.wave,
                &a.results_dir,
                &a.output_dir,
                &a.intra_channel,
                &a.reproducibility_out,
            )
        }
        "check-build-complete" => {
            let Some(a) = parse_sub_args::<CheckBuildCompleteArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            check_build_complete(
                &a.plan,
                &a.results_dir,
                a.reconciled_manifest_out.as_deref(),
                a.upstream_failures.as_deref(),
                a.failures_out.as_deref(),
            )
        }
        "skipped-recipes" => {
            let Some(a) = parse_sub_args::<SkippedRecipesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let skipped = skipped_recipes(
                &a.plan,
                a.wave,
                &a.results_dir,
                a.upstream_failures.as_deref(),
            )?;
            for failure in skipped {
                eprintln!(
                    "skip {}/{}: needs {}",
                    failure.subdir,
                    failure.name,
                    failure.because.join(", ")
                );
                println!("{}", failure.name);
            }
            Ok(())
        }
        "fetch-sources" => {
            let Some(a) = parse_sub_args::<FetchSourcesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let count = run_async(fetch_sources(
                &a.recipes_dirs,
                &a.out_dir,
                &a.manifest_out,
                &DEFAULT_FETCH_SOURCES_OPTS,
            ))?;
            println!("fetch-sources: {count} source archive(s)");
            Ok(())
        }
        "fetch-recipe-sources" => {
            let Some(a) = parse_sub_args::<FetchRecipeSourcesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let count = run_async(fetch_recipe_sources(&a.recipes_dirs, &a.pins, &a.out_dir))?;
            println!("fetch-recipe-sources: {count} source archive(s)");
            Ok(())
        }
        "license-texts" => {
            let Some(a) = parse_sub_args::<LicenseTextsArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let program = match (a.package, a.binary) {
                (_, Some(binary)) => Program::Binary(binary),
                (name, None) => Program::Package {
                    name: name.unwrap_or_default(),
                    targets: a.targets,
                },
            };
            let text = run_async(license_texts(&LicenseTextsInput {
                program: &program,
                source: &a.source,
                texts: &a.texts,
                rust: &installed_rust()?,
                registry: CRATES_IO,
            }))?;
            fs::write(&a.out, text).map_err(|source| CatalogError::Io {
                path: a.out.display().to_string(),
                source,
            })
        }
        "verify-manifest" => {
            let Some(a) = parse_sub_args::<VerifyManifestArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            run_async(async move {
                let allowed: Option<BTreeSet<String>> = if a.allowed_subdirs.is_empty() {
                    None
                } else {
                    Some(a.allowed_subdirs.into_iter().collect())
                };
                let live_channel = if let Some(raw_ch) = a.channel.as_deref() {
                    let norm = normalize_channel_url(raw_ch)?;
                    let client = build_http_client(REPODATA_TIMEOUT_SECS)?;
                    Some(fetch_channel_index(&client, &norm).await?)
                } else {
                    None
                };
                let verified = verify_manifests(
                    &a.packages_dir,
                    &a.manifests,
                    &a.reconciled_manifests,
                    allowed.as_ref(),
                    a.check_noarch_repodata,
                    a.plan.as_deref(),
                    live_channel.as_ref(),
                )?;
                if let Some(path) = a.takedowns {
                    Takedowns::read(&path)?.refuse_archives(verified.effective.keys())?;
                }
                if let Some(repro_path) = a.reproducibility_out {
                    let json = serde_json::to_string_pretty(&verified.reproducibility_findings)
                        .map_err(|err| CatalogError::Dag(format!("serialize findings: {err}")))?;
                    fs::write(&repro_path, format!("{json}\n")).map_err(|source| {
                        CatalogError::Io {
                            path: repro_path.display().to_string(),
                            source,
                        }
                    })?;
                    set_mode_0644(&repro_path)?;
                }
                if let Some(eff_out) = a.effective_manifest_out {
                    let mut body = String::new();
                    for (rel, sha) in &verified.effective {
                        body.push_str(&format!("{sha}  {rel}\n"));
                    }
                    fs::write(&eff_out, body).map_err(|source| CatalogError::Io {
                        path: eff_out.display().to_string(),
                        source,
                    })?;
                    set_mode_0644(&eff_out)?;
                }
                if let Some(archives_out) = a.write_archives {
                    let resolved_dir =
                        fs::canonicalize(&a.packages_dir).map_err(|source| CatalogError::Io {
                            path: a.packages_dir.display().to_string(),
                            source,
                        })?;
                    let mut body = String::new();
                    for (rel, sha) in &verified.to_upload {
                        let path = resolved_dir.join(rel);
                        body.push_str(&format!("{sha}\t{}\t{rel}\n", path.display()));
                    }
                    fs::write(&archives_out, body).map_err(|source| CatalogError::Io {
                        path: archives_out.display().to_string(),
                        source,
                    })?;
                }
                if let (Some(sources_dir), Some(sources_manifest), Some(sources_out)) =
                    (a.sources_dir, a.sources_manifest, a.write_sources)
                {
                    let uploads =
                        pair_sources(&sources_dir, &sources_manifest, verified.to_upload.keys())?;
                    let body: String = uploads
                        .iter()
                        .map(|up| format!("{}\t{}\t{}\n", up.sha256, up.path.display(), up.key))
                        .collect();
                    fs::write(&sources_out, body).map_err(|source| CatalogError::Io {
                        path: sources_out.display().to_string(),
                        source,
                    })?;
                }
                if let Some(specs_out) = a.write_specs {
                    let plat = a.platform.as_deref().ok_or_else(|| {
                        CatalogError::Usage("--platform is required with --write-specs".to_string())
                    })?;
                    let lines = format_specs_for_platform(&verified.all_verified, plat)?;
                    fs::write(&specs_out, lines.join("")).map_err(|source| CatalogError::Io {
                        path: specs_out.display().to_string(),
                        source,
                    })?;
                }
                Ok(())
            })
        }
        "write-manifest" => {
            let Some(a) = parse_sub_args::<WriteManifestArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let n = write_manifest(&a.packages_dir, &a.out, &a.subdirs)?;
            println!("{n}");
            Ok(())
        }
        "fetch-cache" => {
            let Some(a) = parse_sub_args::<FetchCacheArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            let mut maps = Vec::with_capacity(a.local_channel_maps.len());
            for raw in &a.local_channel_maps {
                maps.push(parse_map_arg(raw)?);
            }
            run_async(async move {
                let (c_n, p_n) = fetch_locked_archives(
                    &a.lock,
                    &a.cache_dir,
                    &a.run_archives_dir,
                    &a.envs,
                    &a.platform,
                    &maps,
                    &a.built_packages_dirs,
                    &a.built_channels,
                )
                .await?;
                println!(
                    "fetched/verified {c_n} conda, {p_n} pypi archives into {} ({})",
                    a.cache_dir.display(),
                    a.platform
                );
                Ok(())
            })
        }
        "check-local-lock" => {
            let Some(a) = parse_sub_args::<CheckLocalLockArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            check_local_lock(&a.lock, &a.specs, &a.platform, &a.local_channel)
        }
        "check-smoke-lock" => {
            let Some(a) = parse_sub_args::<CheckSmokeLockArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            check_smoke_lock(
                &a.lock,
                &a.mode,
                &a.channel,
                a.local_dir.as_deref(),
                &a.platform,
                a.rel.as_deref().filter(|s| !s.is_empty()),
                a.expected_sha256.as_deref().filter(|s| !s.is_empty()),
            )
        }
        "select-smoke-target" => {
            let Some(a) = parse_sub_args::<SelectSmokeTargetArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            select_smoke_target(
                &a.platform,
                &a.manifests,
                &a.expect_archives,
                &a.expected_out,
                &a.target_out,
            )
        }
        "check-repodata" => {
            let Some(a) = parse_sub_args::<CheckRepodataArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            if let (Some(sd), Some(path)) = (a.subdir.as_deref(), a.path.as_deref()) {
                let label = a.label.unwrap_or_else(|| path.display().to_string());
                let _ = validate_repodata_file(sd, path, &label)?;
                return Ok(());
            }
            if let (Some(dir), Some(expected)) = (a.dir.as_deref(), a.expected.as_deref()) {
                let missing = check_expected_archives_in_repodata(dir, expected)?;
                if !missing.is_empty() {
                    return Err(CatalogError::Dag(format!(
                        "waiting for repodata archives: {}",
                        missing.join(", ")
                    )));
                }
                return Ok(());
            }
            Err(CatalogError::Usage(
                "check-repodata requires (--subdir & --path) or (--dir & --expected)".to_string(),
            ))
        }
        "channel-packages" => {
            if parse_sub_args::<RepositoryArgs>(&cmd, args.collect())?.is_none() {
                return Ok(());
            }
            let count = write_channel_packages(
                Path::new("pixi.toml"),
                Path::new("r-lock.json"),
                Path::new("python-recipes"),
                R2_CHANNEL_URL,
            )?;
            println!("{count} packages of {R2_CHANNEL_URL}");
            Ok(())
        }
        "check-gate-json" => {
            let Some(a) = parse_sub_args::<CheckGateJsonArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            check_gate_json(&a.kind, &a.path, a.enforce_share)
        }
        "check-build-paths" => {
            let Some(a) = parse_sub_args::<CheckBuildPathsArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            println!("{}", check_build_paths(&a.pkg_cache, &a.specs)?);
            Ok(())
        }
        "conda-names" => {
            let Some(a) = parse_sub_args::<CondaNamesArgs>(&cmd, args.collect())? else {
                return Ok(());
            };
            for package in run_async(write_conda_names(&PARSELMOUTH, &a.out))? {
                eprintln!("{package}: no names for its newest archives, thus no row");
            }
            Ok(())
        }
        "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(CatalogError::Usage(format!(
            "unknown subcommand {other:?}\n\n{}",
            usage()
        ))),
    }
}

fn parse_path_arg<I: Iterator<Item = String>>(
    mut args: I,
    default: &str,
) -> Result<Option<PathBuf>> {
    let mut path = PathBuf::from(default);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--path" => {
                let value = args.next().ok_or_else(|| {
                    CatalogError::Usage(format!("missing value for --path\n\n{}", usage()))
                })?;
                path = PathBuf::from(value);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CatalogError::Usage(format!(
                    "unknown flag {other:?}\n\n{}",
                    usage()
                )));
            }
        }
    }
    Ok(Some(path))
}

fn usage() -> String {
    "\
Usage:
  inflexa-catalog check-r-sources [--path r-sources.toml] [--lock r-lock.json]
  inflexa-catalog check-corrections
  inflexa-catalog check-takedowns
  inflexa-catalog check-licenses [--lock <path>] [--r-lock <path>] [--recipes-dir <dir>] [--licenses <path>]
  inflexa-catalog takedown-files [--takedowns takedowns.toml] [--prefix <prefix>] [--index-dir <dir> --bucket-keys <path>]
  inflexa-catalog takedown-compare [--takedowns takedowns.toml] --before <dir> --after <dir>
  inflexa-catalog takedown-search [--takedowns takedowns.toml] --bucket-keys <path>
  inflexa-catalog check-lock [--path pixi.lock]
  inflexa-catalog channel-packages
  inflexa-catalog validate-prefix <prefix>
  inflexa-catalog branch-slug <ref>
  inflexa-catalog validate-smoke-url [--local-http] [--no-check-exists] <url>
  inflexa-catalog probe-channel --channel <url> --platform <linux-64|linux-aarch64>
  inflexa-catalog dag-plan --recipes-dir <dir> --channel <url> --out-dir <dir> [--lock <path>] [--r-lock <path>]
  inflexa-catalog lock-channel --lock <path> --platform <plat> --out-dir <dir>
  inflexa-catalog gate-requirements --lock <path> --platform <plat> --local-channel <dir>
  inflexa-catalog build-channels --recipes-dir <dir> --lock <path> --platform <plat> --own-channel <url>... --lock-channel <url> --lock-channel-dir <dir> --out <path>
  inflexa-catalog precheck --plan-dir <dir> --lock <path> --channel <url> --rattler-build <bin> --work-dir <abs-dir> --failures-out <path>
  inflexa-catalog output-keys --rendered <render.json|rendered_recipe.yaml> --recipes-dir <dir> --image <image@digest> --target-platform <plat> --noarch-build-platform <plat> --jobs <n> --build-script <path>...
  inflexa-catalog check-plan-dir --plan <plan.json> --target-platform <plat> --recipes-dir <dir>
  inflexa-catalog prepare-recipes --recipes-dir <dir> --cache-dir <dir> --out-recipes <dir> --plan-out <path> [--waves-tsv-out <path>] --target-platform <plat> --noarch-build-platform <plat>
  inflexa-catalog find-built-conda --recipe-out <dir> --name <n> --version <v> --subdir <sd>
  inflexa-catalog verify-built-conda --archive <path> --extracted-dir <dir> --name <n> --version <v> --subdir <sd> --noarch <true|false> [--channel <url> --reconcile-dir <dir>] --build-channels <path> --result-out <path>
  inflexa-catalog collect-wave --plan <path> --wave <n> --results-dir <dir> --output-dir <dir> --intra-channel <dir> --reproducibility-out <path>
  inflexa-catalog skipped-recipes --plan <path> --wave <n> --results-dir <dir> [--upstream-failures <path>]
  inflexa-catalog check-build-complete --plan <path> --results-dir <dir> [--reconciled-manifest-out <path>] [--upstream-failures <path>] [--failures-out <path>]
  inflexa-catalog verify-manifest --packages-dir <dir> --manifest <sha256:path>... [--allowed-subdir <sd>...] [--check-noarch-repodata] [--plan <path>] [--channel <url>] [--takedowns <path>] [--reproducibility-out <path>] [--effective-manifest-out <path>] [--write-archives <path>] [--write-specs <path> --platform <plat>] [--sources-dir <dir> --sources-manifest <sha256:path> --write-sources <path>]
  inflexa-catalog fetch-sources --recipes-dir <dir>... --out-dir <new-dir> --manifest-out <path>
  inflexa-catalog fetch-recipe-sources --recipes-dir <dir>... --pins <path> --out-dir <new-dir>
  inflexa-catalog license-texts --source <dir> (--package <name> --target <triple>... | --binary <elf>) [--texts <dir>] --out <path>
  inflexa-catalog write-manifest --packages-dir <dir> --out <path> --subdir <sd>...
  inflexa-catalog fetch-cache --lock <path> --cache-dir <dir> --run-archives-dir <dir> --platform <plat> --env <name>... [--local-channel-map <c=h>...] [--built-packages-dir <dir>... --built-channel <url>...]
  inflexa-catalog check-local-lock --lock <path> --specs <path> --platform <plat> --local-channel <dir>
  inflexa-catalog check-smoke-lock --lock <path> --mode <mode> --channel <url> [--local-dir <dir>] --platform <plat> [--rel <sd/fn>] [--expected-sha256 <sha>]
  inflexa-catalog select-smoke-target --platform <plat> --expected-out <path> --target-out <path> [--manifest <path>...] [--expect-archive <sd/fn>...]
  inflexa-catalog check-repodata (--subdir <sd> --path <path> [--label <l>] | --dir <dir> --expected <path>)
  inflexa-catalog check-gate-json --kind <extract|materialize|elf-audit|load-check> --path <path> [--enforce-share]
  inflexa-catalog check-build-paths --pkg-cache <dir> --specs <path>
  inflexa-catalog conda-names [--out <path>]"
        .to_string()
}
