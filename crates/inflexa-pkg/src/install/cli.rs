use std::path::Path;

use schemars::JsonSchema;
use serde::Serialize;

use super::{
    ActivateSummary, BuildSummary, CheckRequest, CheckSummary, InstallDir, LayerRequest,
    LayerSummary, LockRequest, LockSummary, NeedsAttestation, NotBuilt, PlanRequest, PlanSummary,
    Requests, activate, build, check, layer, lock, plan,
};
use crate::cli::{InstallDirArgs, InstallPlanArgs, InstallStep};
use crate::config::ChannelConfig;
use crate::error::{PkgError, Result};
use crate::load_check::LoadCheckFailure;
use crate::materialize::resolve_target_platform;
use crate::output::{CliOutput, ErrorReport, Report, emit};
use crate::solve::SolveConflict;
use crate::{parse_cli_platform, schema_output};

/// The result of each step.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum InstallResult {
    Planned(PlanSummary),
    Built(BuildSummary),
    NotBuilt(NotBuilt),
    Locked(LockSummary),
    Layered(LayerSummary),
    Passed(CheckSummary),
    Activated(ActivateSummary),
    NeedsAttestation(NeedsAttestation),
    Conflict { conflict: SolveConflict },
    Failed(LoadCheckFailure),
    Error { error: ErrorReport },
}

fn result<T>(summary: fn(T) -> InstallResult) -> impl FnOnce(Result<T>) -> InstallResult {
    move |run| match run {
        Ok(value) => summary(value),
        Err(PkgError::Conflict(conflict)) => InstallResult::Conflict {
            conflict: *conflict,
        },
        Err(PkgError::NeedsAttestation(licenses)) => InstallResult::NeedsAttestation(*licenses),
        Err(PkgError::NotBuilt(failure)) => InstallResult::NotBuilt(*failure),
        Err(PkgError::LoadCheck(failure)) => InstallResult::Failed(failure),
        Err(err) => InstallResult::Error {
            error: ErrorReport::from(&err),
        },
    }
}

fn finish<T: Report>(json: bool, run: Result<T>, summary: fn(T) -> InstallResult) -> CliOutput {
    emit(json, run, result(summary))
}

pub(crate) async fn run(step: InstallStep) -> CliOutput {
    let output = match &step {
        InstallStep::Plan(args) => args.output_args,
        InstallStep::Build(args) => args.output_args,
        InstallStep::Lock(args) => args.output_args,
        InstallStep::Layer(args) => args.output_args,
        InstallStep::Check(args) => args.output_args,
        InstallStep::Activate(args) => args.output_args,
    };
    if output.json_schema {
        return schema_output::<InstallResult>();
    }
    let json = output.json;
    match step {
        InstallStep::Plan(args) => {
            let run = async { plan(plan_request(*args)?).await };
            finish(json, run.await, InstallResult::Planned)
        }
        InstallStep::Build(args) => {
            let run = async {
                build(
                    &required(args.input, "--in")?,
                    &required(args.out, "--out")?,
                )
                .await
            };
            finish(json, run.await, InstallResult::Built)
        }
        InstallStep::Lock(args) => {
            let run = async {
                lock(LockRequest {
                    dir: install_dir(args.dir)?,
                    base_lock: args.base_lock,
                    cache_dir: args.cache_dir,
                    config: config(args.config.as_deref())?,
                })
                .await
            };
            finish(json, run.await, InstallResult::Locked)
        }
        InstallStep::Layer(args) => {
            let run = async {
                layer(LayerRequest {
                    dir: install_dir(args.dir)?,
                    base: args.base,
                    env_prefix: args.env_prefix,
                    tools_prefix: args.tools_prefix,
                })
                .await
            };
            finish(json, run.await, InstallResult::Layered)
        }
        InstallStep::Check(args) => {
            let run = async {
                check(CheckRequest {
                    dir: install_dir(args.dir)?,
                    base_lock: args.base_lock,
                    pkg_cache: args.pkg_cache,
                    exceptions: args.exceptions,
                    ready: args.ready,
                    env_prefix: args.env_prefix,
                    tools_prefix: args.tools_prefix,
                })
                .await
            };
            finish(json, run.await, InstallResult::Passed)
        }
        InstallStep::Activate(args) => {
            let run = install_dir(args.dir)
                .and_then(|dir| activate(&dir, &required(args.check, "--check")?));
            finish(json, run, InstallResult::Activated)
        }
    }
}

fn plan_request(args: InstallPlanArgs) -> Result<PlanRequest> {
    Ok(PlanRequest {
        dir: install_dir(args.dir)?,
        base_lock: args.base_lock,
        r_lock: args.r_lock,
        cache_dir: args.cache_dir,
        config: config(args.config.as_deref())?,
        platform: resolve_target_platform(parse_cli_platform(args.platform.as_deref())?)?,
        requests: Requests {
            environment: args.env,
            conda: args.conda,
            pypi: args.pypi,
            tools: args.tool,
            cran: args.cran,
            bioc: args.bioc,
            github: args.github,
            remove: args.remove,
            build: args.build,
            repairs: args.repairs,
        },
        after: args.after,
        attestations: args.attestations,
    })
}

fn install_dir(args: InstallDirArgs) -> Result<InstallDir> {
    let project = required(args.project, "--project")?;
    InstallDir::new(&project, &required(args.id, "--id")?)
}

/// `clap` requires each of these arguments unless `--json-schema` is present.
fn required<T>(value: Option<T>, flag: &str) -> Result<T> {
    value.ok_or_else(|| PkgError::Usage(format!("`{flag}` is required")))
}

fn config(path: Option<&Path>) -> Result<ChannelConfig> {
    match path {
        Some(path) => ChannelConfig::from_file(path),
        None => ChannelConfig::with_inflexa_channel(),
    }
}
