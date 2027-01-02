//! Bounded event adapters. Tool metadata selects Fast inputs, never execution authority.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{feedback, session::Session};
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

/// Runs the pre-handoff workflow on the session's changes and emits the host's structured Stop
/// response.
///
/// A failing attempt sends the agent back only once. When the host reports that a Stop hook
/// already did so, or its payload cannot say, the problems go to the user instead: an agent that
/// cannot or may not repair them would otherwise never finish. Later turns stay silent about
/// problems the user already knows. Repository settings never grant permission to execute native
/// providers.
pub async fn agent_stop(allow_unsandboxed_native: bool) {
    let payload = payload();
    let may_send_back = payload.as_ref().is_ok_and(|payload| {
        payload.get("stop_hook_active").and_then(Value::as_bool) != Some(true)
    });
    // Without a usable log the whole worktree is checked, so a broken log cannot hide a problem.
    let session = payload
        .as_ref()
        .ok()
        .and_then(|payload| Session::of(payload).ok().flatten());
    let outcome = match payload {
        Ok(payload) => stop(&payload, session.as_ref(), allow_unsandboxed_native).await,
        Err(error) => Err(error),
    };
    let problems = match outcome {
        Ok(None) => return,
        Ok(Some(problems)) => problems,
        Err(error) => format!(
            "Opcore Stop checks could not complete: {error:#}. Run `opcore run stop --repo . --json` for evidence."
        ),
    };
    if let Some(session) = &session {
        if session.was_told(&problems).unwrap_or(false) {
            return;
        }
        if !may_send_back {
            let _ = session.record_told(&problems);
        }
    }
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
    let failed =
        payload.get("hook_event_name").and_then(Value::as_str) == Some(super::FAILED_CALL_EVENT);
    if let Err(error) = record(&payload, failed) {
        // The edit itself is fine, so a log failure must not read as a problem with it.
        eprintln!("Opcore could not record this call for the Stop hook: {error:#}");
    }
    if failed {
        // The agent already has an error to handle. Stop covers what the call changed before it.
        return Ok(false);
    }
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

/// Logs what the session changed. This precedes repository discovery because a call can change files
/// outside its working directory. A failed shell call may have changed files before it failed, while
/// a failed edit changed nothing.
fn record(payload: &Value, failed: bool) -> Result<()> {
    let tool = tool_name(payload);
    let direct = is_direct_edit(tool);
    if direct && failed {
        return Ok(());
    }
    if !direct && tool != "Bash" && !tool.starts_with("mcp__") {
        return Ok(());
    }
    let Some(session) = Session::of(payload)? else {
        return Ok(());
    };
    if direct {
        session.record_edits(&named_paths(payload)?)
    } else {
        session.record_call(payload)
    }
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

async fn stop(
    payload: &Value,
    session: Option<&Session>,
    allow_unsandboxed_native: bool,
) -> Result<Option<String>> {
    let Some(repository) = repository(payload)? else {
        return Ok(None);
    };
    let scope = session.and_then(|session| {
        let _ = session.prune();
        session.scope(&repository).ok()
    });
    let nothing_to_hand_off = match &scope {
        Some(scope) => scope.owned.is_empty(),
        None => repository.changed_paths()?.is_empty(),
    };
    if nothing_to_hand_off {
        return Ok(None);
    }
    let mut args = args(&repository, Workflow::Stop);
    args.allow_unsandboxed_native = allow_unsandboxed_native;
    let result = workflows::evaluate(&args, &repository, scope.as_ref()).await?;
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
        if scope.is_some() {
            feedback::SESSION_STOP
        } else {
            feedback::STOP
        },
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
    if !is_direct_edit(tool_name(payload)) && !match_reads {
        return Ok(Vec::new());
    }
    let mut files = BTreeSet::new();
    for target in named_paths(payload)? {
        if !is_inside(repository.root(), &target) {
            continue;
        }
        let path = target_path(repository.root(), &target)?;
        if is_source_candidate(&path) {
            ensure!(files.len() < 256, "hook file selection exceeds 256 paths");
            files.insert(path.to_string());
        }
    }
    Ok(files.into_iter().collect())
}

/// Edits elsewhere, such as in a sibling checkout, are not this repository's to check.
fn is_inside(root: &Path, target: &Path) -> bool {
    target
        .ancestors()
        .skip(1)
        .any(|parent| parent.canonicalize().is_ok_and(|parent| parent == root))
}

fn tool_name(payload: &Value) -> &str {
    payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn is_direct_edit(tool: &str) -> bool {
    matches!(tool, "Edit" | "MultiEdit" | "Write" | "apply_patch")
}

/// Collects the absolute paths that a completed call names, without reading them.
fn named_paths(payload: &Value) -> Result<Vec<PathBuf>> {
    let cwd = Path::new(payload.get("cwd").and_then(Value::as_str).unwrap_or("."));
    let cwd = std::path::absolute(cwd)?;
    let mut paths = Vec::new();
    paths.extend(
        payload
            .pointer("/tool_input/file_path")
            .or_else(|| payload.pointer("/tool_input/path"))
            .and_then(Value::as_str),
    );
    insert_response_files(&mut paths, payload)?;
    if tool_name(payload) == "apply_patch" {
        insert_patch_result(&mut paths, payload);
    }
    // Joining an absolute path replaces the working directory.
    Ok(paths.into_iter().map(|path| cwd.join(path)).collect())
}

fn insert_response_files<'a>(paths: &mut Vec<&'a str>, payload: &'a Value) -> Result<()> {
    // Hosts may supply exact edited paths for tools without a direct file target.
    if let Some(files) = payload
        .pointer("/tool_response/files")
        .and_then(Value::as_array)
    {
        for file in files {
            paths.push(
                file.as_str()
                    .context("hook response files must be path strings")?,
            );
        }
    }
    Ok(())
}

fn insert_patch_result<'a>(paths: &mut Vec<&'a str>, payload: &'a Value) {
    // Read only the completed result, never patch input or executable commands.
    let output = payload.get("tool_response").and_then(|response| {
        response
            .as_str()
            .or_else(|| response.get("output").and_then(Value::as_str))
    });
    // Codex may put its exit code and timing on the lines before the result.
    let files = output
        .and_then(|output| output.split_once("Success. Updated the following files:\n"))
        .filter(|(before, _)| before.is_empty() || before.ends_with('\n'))
        .map_or("", |(_, files)| files);
    paths.extend(files.lines().filter_map(|line| {
        ["M ", "A ", "D "]
            .iter()
            .find_map(|status| line.strip_prefix(status))
    }));
}
