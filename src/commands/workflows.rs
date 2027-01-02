//! Local composition of the built-in checks over one selected Git view.

use std::{ops::Deref, path::PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::{Value, json};

use crate::{
    limits::MAX_ASSESSMENT_BYTES,
    model::Assessment,
    policy::{ConfigView, NativeProvider, POLICY_PATH, PolicySnapshot, Workflow, WorkflowCheck},
    protocol::{
        cli::{self, CheckArgs, CheckComparison, CheckProvider},
        host_cli::{self, HostEvaluation},
    },
    sense::{
        cli as sense_cli,
        model::{SenseReport, SenseStatus},
        scope::ChangeScope,
    },
    source::git::{GitRepository, is_source_candidate},
};

mod freshness;

/// Run the built-in checks with repository and workflow settings.
#[derive(Clone, Debug, Args)]
pub struct RunArgs {
    /// Post-edit and Stop check worktree changes; pre-commit checks the index; CI checks a commit.
    #[arg(value_enum)]
    pub workflow: Workflow,
    /// Repository directory; nested paths resolve to the Git worktree root.
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// CI target commit or tree (default: HEAD); never reads worktree overlays.
    #[arg(long, value_name = "REF")]
    pub tree: Option<String>,
    /// CI baseline for Sense and introduced Verify/native findings; supply the intended commit.
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Emit one structured report containing every selected check.
    #[arg(long)]
    pub json: bool,
    /// Authorize selected native tools to execute trusted repository code with host access.
    #[arg(long)]
    pub allow_unsandboxed_native: bool,
}

impl RunArgs {
    pub(crate) fn view(&self) -> ConfigView {
        match self.workflow {
            Workflow::PostEdit | Workflow::Stop => ConfigView::Worktree,
            Workflow::PreCommit => ConfigView::Index,
            Workflow::Ci => ConfigView::Tree(self.tree.clone().unwrap_or_else(|| "HEAD".into())),
        }
    }
}

struct RunRequest<'a> {
    args: &'a RunArgs,
    comparison: Option<CheckComparison>,
    files: Option<&'a [String]>,
    scope: Option<&'a ChangeScope>,
}

impl Deref for RunRequest<'_> {
    type Target = RunArgs;

    fn deref(&self) -> &Self::Target {
        self.args
    }
}

impl RunRequest<'_> {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.workflow != Workflow::PostEdit || self.comparison.is_none(),
            "--comparison applies only to the stop, pre-commit and ci workflows"
        );
        if self.workflow == Workflow::Ci {
            ensure!(
                self.base.is_some(),
                "CI Sense requires --base <commit>; fetch and supply the intended comparison base"
            );
        } else {
            ensure!(
                self.base.is_none() && self.tree.is_none(),
                "--base and --tree apply only to the ci workflow"
            );
        }
        Ok(())
    }

    const fn comparison(&self) -> CheckComparison {
        match (self.args.workflow, self.comparison) {
            (Workflow::PostEdit, _) | (Workflow::Stop, None) => CheckComparison::Introduced,
            (_, Some(comparison)) => comparison,
            (Workflow::PreCommit | Workflow::Ci, None) => CheckComparison::All,
        }
    }
}

pub(crate) struct EvaluatedWorkflow {
    pub(crate) verify: Option<Assessment>,
    pub(crate) sense: Option<SenseReport>,
    pub(crate) native: Option<HostEvaluation>,
}

pub(crate) enum WorkflowOutcome {
    Disabled,
    Evaluated(Box<EvaluatedWorkflow>),
}

pub(crate) struct WorkflowEvaluation {
    pub(crate) outcome: WorkflowOutcome,
    pub(crate) configuration: PolicySnapshot,
    comparison: CheckComparison,
    rendered: String,
}

impl WorkflowEvaluation {
    pub(crate) fn enforce(&self) -> Result<()> {
        let WorkflowOutcome::Evaluated(evaluated) = &self.outcome else {
            return Ok(());
        };
        if let Some(verify) = &evaluated.verify {
            cli::enforce_status(verify.status, false)?;
        }
        if let Some(sense) = &evaluated.sense {
            let coverage = &self.configuration.policy.coverage;
            let sense_result = sense_cli::enforce_workflow_report(
                sense,
                self.comparison,
                coverage.allow_partial,
                coverage.allow_node_builtins,
            );
            if sense.status == SenseStatus::Partial && sense_result.is_err() {
                let workflow = self
                    .configuration
                    .workflow
                    .context("workflow settings are unavailable")?;
                anyhow::bail!(
                    "Sense requirements were not satisfied; rerun the same command with --json and inspect .opcore.json workflows.{}.coverage. Findings still require repair",
                    workflow.as_str()
                );
            }
            sense_result?;
        }
        ensure!(
            evaluated.native.as_ref().is_none_or(|result| result.passed),
            "required native checks did not pass; inspect the provider diagnostics and coverage"
        );
        Ok(())
    }

    pub(crate) fn sense_requires_intervention(&self) -> bool {
        let WorkflowOutcome::Evaluated(evaluated) = &self.outcome else {
            return false;
        };
        let Some(sense) = &evaluated.sense else {
            return false;
        };
        let coverage = &self.configuration.policy.coverage;
        sense_cli::enforce_workflow_report(
            sense,
            self.comparison,
            coverage.allow_partial,
            coverage.allow_node_builtins,
        )
        .is_err()
    }

    fn report(&self, args: &RunRequest<'_>) -> Value {
        match &self.outcome {
            WorkflowOutcome::Disabled => json!({
                "schema": "opcore.workflow.v1",
                "workflow": args.workflow,
                "comparison": args.comparison().as_str(),
                "status": "disabled",
                "configuration": self.configuration.report_configuration(),
                "verify": Value::Null,
                "sense": Value::Null,
                "native": Value::Null,
            }),
            WorkflowOutcome::Evaluated(evaluated) => json!({
                "schema": "opcore.workflow.v1",
                "workflow": args.workflow,
                "comparison": args.comparison().as_str(),
                "status": if self.enforce().is_ok() { "accepted" } else { "requires_attention" },
                "configuration": self.configuration.report_configuration(),
                "verify": evaluated.verify,
                "sense": evaluated.sense,
                "native": evaluated.native.as_ref().map(|result| &result.report),
            }),
        }
    }

    fn render(&self, args: &RunRequest<'_>) -> Result<String> {
        if args.json {
            return bounded_json(&self.report(args));
        }
        let WorkflowOutcome::Evaluated(evaluated) = &self.outcome else {
            return Ok(format!(
                "opcore workflow: {}\nstatus: disabled (workflows.{}.enabled is false in {POLICY_PATH})\n",
                args.workflow.as_str(),
                args.workflow.as_str(),
            ));
        };
        let mut output = format!("opcore workflow: {}\n", args.workflow.as_str());
        if let Some(verify) = &evaluated.verify {
            output.push_str(&cli::render_human(verify));
        }
        if let Some(sense) = &evaluated.sense {
            output.push_str(&sense_cli::render_output(sense, false)?);
        }
        if let Some(native) = &evaluated.native {
            output.push_str(&native.human);
        }
        ensure!(
            output.len() <= MAX_ASSESSMENT_BYTES,
            "workflow report exceeds the output byte limit"
        );
        Ok(output)
    }
}

/// Executes a workflow and prints its combined result.
///
/// # Errors
///
/// Returns an error for invalid configuration, stale or unavailable coverage, or required findings.
pub async fn run(args: RunArgs) -> Result<()> {
    run_request(&RunRequest {
        args: &args,
        comparison: None,
        files: None,
        scope: None,
    })
    .await
}

/// Executes a workflow with an explicit Verify/native comparison and prints its combined result.
///
/// # Errors
///
/// Returns an error for invalid configuration, stale or unavailable coverage, or required findings.
pub async fn run_with_comparison(args: RunArgs, comparison: CheckComparison) -> Result<()> {
    run_request(&RunRequest {
        args: &args,
        comparison: Some(comparison),
        files: None,
        scope: None,
    })
    .await
}

async fn run_request(args: &RunRequest<'_>) -> Result<()> {
    let outcome = run_inner(args).await;
    match outcome {
        Ok(result) => {
            println!("{}", result.rendered.trim_end());
            result.enforce()
        }
        Err(error) => {
            if args.json {
                let report = json!({
                    "schema": "opcore.workflow.v1",
                    "workflow": args.workflow,
                    "comparison": args.comparison().as_str(),
                    "status": "incomplete",
                    "error": format!("{error:#}"),
                });
                println!("{}", bounded_json(&report)?);
            }
            Err(error)
        }
    }
}

async fn run_inner(args: &RunRequest<'_>) -> Result<WorkflowEvaluation> {
    args.validate()?;
    let repository = GitRepository::discover(&args.repo).context("discover workflow repository")?;
    evaluate_request(args, &repository).await
}

/// Evaluates a workflow. With a scope, Verify and Sense report only what concerns its owned files.
/// Native checks build whole projects, so they keep their own selection.
pub(crate) async fn evaluate(
    args: &RunArgs,
    repository: &GitRepository,
    scope: Option<&ChangeScope>,
) -> Result<WorkflowEvaluation> {
    let request = RunRequest {
        args,
        comparison: None,
        files: None,
        scope,
    };
    evaluate_request(&request, repository).await
}

pub(crate) async fn evaluate_hook(
    args: &RunArgs,
    repository: &GitRepository,
    files: &[String],
) -> Result<WorkflowEvaluation> {
    ensure!(!files.is_empty(), "hook selection must not be empty");
    evaluate_request(
        &RunRequest {
            args,
            comparison: None,
            files: Some(files),
            scope: None,
        },
        repository,
    )
    .await
}

async fn evaluate_request(
    args: &RunRequest<'_>,
    repository: &GitRepository,
) -> Result<WorkflowEvaluation> {
    for attempt in 0..2 {
        if let Some(result) = try_evaluate_attempt(args, repository).await? {
            return Ok(result);
        }
        ensure!(
            attempt == 0,
            "source or configuration changed during the workflow; rerun the same command"
        );
    }
    anyhow::bail!("workflow freshness retry exhausted")
}

async fn try_evaluate_attempt(
    args: &RunRequest<'_>,
    repository: &GitRepository,
) -> Result<Option<WorkflowEvaluation>> {
    let configuration = PolicySnapshot::capture(repository, args.view(), Some(args.workflow))?;
    if !configuration.workflow_enabled {
        return evaluate_disabled(args, configuration);
    }
    ensure!(
        configuration.policy.native.is_empty() || args.allow_unsandboxed_native,
        "this workflow requires native checks; run in a trusted environment and pass --allow-unsandboxed-native"
    );
    let observation = freshness::Observation::capture(args, repository, &configuration)?;
    let mut result = evaluate_once(args, repository, configuration).await?;
    // Render before freshness validation so serialization cannot hide a stale view.
    result.rendered = result.render(args)?;
    Ok(observation
        .is_current(args, repository, &result)?
        .then_some(result))
}

fn evaluate_disabled(
    args: &RunRequest<'_>,
    configuration: PolicySnapshot,
) -> Result<Option<WorkflowEvaluation>> {
    let mut result = WorkflowEvaluation {
        outcome: WorkflowOutcome::Disabled,
        configuration,
        comparison: args.comparison(),
        rendered: String::new(),
    };
    result.rendered = result.render(args)?;
    Ok(result.configuration.is_current()?.then_some(result))
}

async fn evaluate_once(
    args: &RunRequest<'_>,
    repository: &GitRepository,
    configuration: PolicySnapshot,
) -> Result<WorkflowEvaluation> {
    let mut check = check_args(args);
    if let Some(files) = args.files {
        check.files = files.to_vec();
        check.changed = false;
    }
    let verify = evaluate_verify(args.scope, &check, repository, &configuration).await?;
    let sense = if configuration
        .workflow_checks
        .contains(&WorkflowCheck::Sense)
    {
        let mut report = sense_cli::assess(&sense_args(args), repository, &configuration)
            .await
            .context("Sense could not complete")?;
        if let Some(scope) = args.scope {
            scope.retain(&mut report);
        }
        Some(report)
    } else {
        None
    };
    let native = if configuration.policy.native.is_empty() {
        None
    } else {
        check.providers = configuration
            .policy
            .native
            .iter()
            .map(|provider| match provider {
                NativeProvider::RustNative => CheckProvider::RustNative,
                NativeProvider::NodeNative => CheckProvider::NodeNative,
                NativeProvider::PythonNative => CheckProvider::PythonNative,
            })
            .collect();
        Some(host_cli::evaluate(&check, repository, &configuration).await?)
    };
    Ok(WorkflowEvaluation {
        outcome: WorkflowOutcome::Evaluated(Box::new(EvaluatedWorkflow {
            verify,
            sense,
            native,
        })),
        configuration,
        comparison: args.comparison(),
        rendered: String::new(),
    })
}

async fn evaluate_verify(
    scope: Option<&ChangeScope>,
    check: &CheckArgs,
    repository: &GitRepository,
    configuration: &PolicySnapshot,
) -> Result<Option<Assessment>> {
    if !configuration
        .workflow_checks
        .contains(&WorkflowCheck::Verify)
    {
        return Ok(None);
    }
    let mut check = check.clone();
    if let Some(scope) = scope {
        check.files = scope
            .owned
            .iter()
            .filter(|path| is_source_candidate(path))
            .map(ToString::to_string)
            .collect();
        // An empty selection would widen to every change.
        if check.files.is_empty() {
            return Ok(None);
        }
    }
    cli::assess_with_policy(&check, repository, configuration)
        .await
        .context("Verify could not complete")
        .map(Some)
}

fn check_args(args: &RunRequest<'_>) -> CheckArgs {
    let comparison = args.comparison();
    CheckArgs {
        repo: args.repo.clone(),
        changed: args.workflow == Workflow::PostEdit,
        staged: args.workflow == Workflow::PreCommit,
        all: args.workflow != Workflow::PostEdit && comparison == CheckComparison::All,
        base: (comparison == CheckComparison::Introduced)
            .then(|| args.base.clone())
            .flatten(),
        tree: match args.view() {
            ConfigView::Tree(tree) => Some(tree),
            _ => None,
        },
        comparison: Some(comparison),
        workflow: Some(args.workflow),
        allow_unsandboxed_native: args.allow_unsandboxed_native,
        ..CheckArgs::default()
    }
}

fn sense_args(args: &RunRequest<'_>) -> sense_cli::SenseArgs {
    sense_cli::SenseArgs {
        repo: args.repo.clone(),
        json: false,
        edges: false,
        advisory: false,
        allow_partial: false,
        allow_node_builtins: false,
        staged: args.workflow == Workflow::PreCommit,
        hypothetical: None,
        workflow: Some(args.workflow),
        tree: match args.view() {
            ConfigView::Tree(tree) => Some(tree),
            _ => None,
        },
        base: args.base.clone(),
    }
}

fn bounded_json(value: &Value) -> Result<String> {
    let output = serde_json::to_string(value)?;
    ensure!(
        output.len() <= MAX_ASSESSMENT_BYTES,
        "workflow report exceeds the output byte limit"
    );
    Ok(output)
}
