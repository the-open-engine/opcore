//! Bounded event adapters. Tool metadata selects Fast inputs, never execution authority.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::feedback;
use crate::{
    commands::{
        headroom::target_path,
        workflows::{self, RunArgs, WorkflowOutcome},
    },
    policy::{ConfigView, PolicySnapshot, Workflow},
    source::{
        SourceError,
        git::{GitRepository, is_source_candidate},
    },
};

/// Returns true when a post-tool check requires the conventional blocking exit code 2.
pub async fn agent_gate() -> bool {
    match Box::pin(post_edit()).await {
        Ok(blocking) => blocking,
        Err(error) => {
            eprintln!(
                "{}",
                feedback::truncate_feedback(format!(
                    "Opcore post-edit checks could not complete: {error:#}. Run `opcore doctor --repo .` or `opcore run post-edit --repo . --json` for full evidence."
                ))
            );
            true
        }
    }
}

/// Runs the pre-handoff worktree workflow and emits the host's structured Stop response.
///
/// A failing attempt sends the agent back only once. When the host reports that a Stop hook
/// already did so, or its payload cannot say, the problems go to the user instead: an agent that
/// cannot or may not repair them would otherwise never finish. Repository settings never grant
/// permission to execute native providers.
pub async fn agent_stop(allow_unsandboxed_native: bool) {
    let payload = payload();
    let may_send_back = payload.as_ref().is_ok_and(|payload| {
        payload.get("stop_hook_active").and_then(Value::as_bool) != Some(true)
    });
    let outcome = match payload {
        Ok(payload) => stop(&payload, allow_unsandboxed_native).await,
        Err(error) => Err(error),
    };
    let problems = match outcome {
        Ok(None) => return,
        Ok(Some(problems)) => problems,
        Err(error) => format!(
            "Opcore Stop checks could not complete: {error:#}. Run `opcore run stop --repo . --json` for evidence."
        ),
    };
    println!("{}", stop_response(&problems, may_send_back));
}

fn stop_response(problems: &str, may_send_back: bool) -> Value {
    if may_send_back {
        json!({"decision":"block", "reason":feedback::truncate_feedback(format!(
            "{problems}\nRepair what this task changed. If a problem is not from this task, or you may not edit files, say so and finish."
        ))})
    } else {
        json!({"systemMessage":feedback::truncate_feedback(format!(
            "The agent finished with unresolved Opcore problems. {problems}"
        ))})
    }
}

fn payload() -> Result<Value> {
    Ok(super::read_payload()?.unwrap_or_else(|| json!({})))
}

fn repository(payload: &Value) -> Result<Option<GitRepository>> {
    let cwd = payload.get("cwd").and_then(Value::as_str).unwrap_or(".");
    match GitRepository::discover(Path::new(cwd)) {
        Ok(repository) => Ok(Some(repository)),
        Err(SourceError::NotRepository) => Ok(None),
        Err(error) => Err(error).context("could not discover Git worktree"),
    }
}

fn args(repository: &GitRepository, workflow: Workflow) -> RunArgs {
    RunArgs {
        workflow,
        repo: repository.root().to_owned(),
        base: None,
        tree: None,
        json: true,
        allow_unsandboxed_native: false,
    }
}

async fn post_edit() -> Result<bool> {
    let payload = payload()?;
    let Some(repository) = repository(&payload)? else {
        return Ok(false);
    };
    for _ in 0..2 {
        if let Some(blocking) = Box::pin(post_edit_attempt(&payload, &repository)).await? {
            return Ok(blocking);
        }
    }
    anyhow::bail!("hook configuration changed during selection")
}

async fn post_edit_attempt(payload: &Value, repository: &GitRepository) -> Result<Option<bool>> {
    let policy =
        PolicySnapshot::capture(repository, ConfigView::Worktree, Some(Workflow::PostEdit))?;
    let files = if policy.workflow_enabled {
        selected_files(payload, repository, policy.match_read_calls)?
    } else {
        Vec::new()
    };
    let result = if files.is_empty() {
        None
    } else {
        Some(
            workflows::evaluate_hook(&args(repository, Workflow::PostEdit), repository, &files)
                .await?,
        )
    };
    if !policy.is_current()? {
        return Ok(None);
    }
    Ok(Some(emit_edit_result(result.as_ref())))
}

fn emit_edit_result(result: Option<&workflows::WorkflowEvaluation>) -> bool {
    let Some(result) = result else {
        return false;
    };
    let WorkflowOutcome::Evaluated(evaluated) = &result.outcome else {
        return false;
    };
    let outcome = feedback::build_selected_outcome(
        evaluated.verify.as_ref(),
        evaluated.sense.as_ref(),
        result.sense_requires_intervention(),
        feedback::POST_EDIT,
    );
    for message in outcome.messages {
        eprintln!("{message}");
    }
    outcome.blocking
}

async fn stop(payload: &Value, allow_unsandboxed_native: bool) -> Result<Option<String>> {
    let Some(repository) = repository(payload)? else {
        return Ok(None);
    };
    if !repository.has_worktree_changes()? {
        return Ok(None);
    }
    let mut args = args(&repository, Workflow::Stop);
    args.allow_unsandboxed_native = allow_unsandboxed_native;
    let result = workflows::evaluate(&args, &repository).await?;
    let Err(error) = result.enforce() else {
        return Ok(None);
    };
    let WorkflowOutcome::Evaluated(evaluated) = &result.outcome else {
        return Ok(None);
    };
    let outcome = feedback::build_selected_outcome(
        evaluated.verify.as_ref(),
        evaluated.sense.as_ref(),
        result.sense_requires_intervention(),
        feedback::STOP,
    );
    let details = outcome.messages.join("\n");
    Ok(Some(format!(
        "Opcore pre-handoff checks require repair. {error:#}\n{details}"
    )))
}

fn selected_files(
    payload: &Value,
    repository: &GitRepository,
    match_reads: bool,
) -> Result<Vec<String>> {
    let tool = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let direct_edit = matches!(tool, "Edit" | "MultiEdit" | "Write" | "apply_patch");
    if !direct_edit && !match_reads {
        return Ok(Vec::new());
    }
    let mut paths = BTreeSet::new();
    let cwd = Path::new(payload.get("cwd").and_then(Value::as_str).unwrap_or("."));
    if let Some(path) = payload
        .pointer("/tool_input/file_path")
        .or_else(|| payload.pointer("/tool_input/path"))
        .and_then(Value::as_str)
    {
        insert_path(&mut paths, repository, cwd, path)?;
    }
    insert_response_files(&mut paths, payload, repository, cwd)?;
    if tool == "apply_patch" {
        insert_patch_result(&mut paths, payload, repository, cwd)?;
    }
    Ok(paths.into_iter().collect())
}

fn insert_response_files(
    paths: &mut BTreeSet<String>,
    payload: &Value,
    repository: &GitRepository,
    cwd: &Path,
) -> Result<()> {
    // Hosts may supply exact edited paths for tools without a direct file target.
    if let Some(files) = payload
        .pointer("/tool_response/files")
        .and_then(Value::as_array)
    {
        for file in files {
            let path = file
                .as_str()
                .context("hook response files must be path strings")?;
            insert_path(paths, repository, cwd, path)?;
        }
    }
    Ok(())
}

fn insert_patch_result(
    paths: &mut BTreeSet<String>,
    payload: &Value,
    repository: &GitRepository,
    cwd: &Path,
) -> Result<()> {
    // Read only the completed result, never patch input or executable commands.
    let response = payload.get("tool_response");
    let output = response.and_then(|value| {
        value
            .as_str()
            .or_else(|| value.get("output").and_then(Value::as_str))
    });
    if let Some(files) =
        output.and_then(|output| output.strip_prefix("Success. Updated the following files:\n"))
    {
        for line in files.lines() {
            if let Some(path) = line
                .strip_prefix("M ")
                .or_else(|| line.strip_prefix("A "))
                .or_else(|| line.strip_prefix("D "))
            {
                insert_path(paths, repository, cwd, path)?;
            }
        }
    }
    Ok(())
}

fn insert_path(
    paths: &mut BTreeSet<String>,
    repository: &GitRepository,
    cwd: &Path,
    path: &str,
) -> Result<()> {
    ensure!(paths.len() < 256, "hook file selection exceeds 256 paths");
    let target = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::path::absolute(cwd)?.join(path)
    };
    let path = target_path(repository.root(), &target)?;
    if is_source_candidate(&path) {
        paths.insert(path.to_string());
    }
    Ok(())
}
