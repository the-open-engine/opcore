//! Whole-workflow freshness, with exact file captures for the edit-only tier.
use super::{RunRequest, WorkflowEvaluation, WorkflowOutcome};
use crate::{
    path::RepoPath,
    policy::{POLICY_PATH, PolicySnapshot, WorkflowCheck},
    source::git::{GitAuxiliaryCapture, GitRepository},
};
use anyhow::Result;
use std::collections::BTreeSet;

pub(super) struct Observation {
    targeted: Option<GitAuxiliaryCapture>,
    full: Option<String>,
}

impl Observation {
    pub(super) fn capture(
        args: &RunRequest<'_>,
        repository: &GitRepository,
        configuration: &PolicySnapshot,
    ) -> Result<Self> {
        let selected = repository.with_targets(&configuration.policy.targets);
        let targeted = targeted_capture(args.files, &selected, configuration)?;
        let full = if targeted.is_some()
            && !configuration
                .workflow_checks
                .contains(&WorkflowCheck::Sense)
        {
            None
        } else {
            Some(selected.observation_with_auxiliary(
                &args.view(),
                args.base.as_deref(),
                &auxiliary_paths(configuration)?,
            )?)
        };
        Ok(Self { targeted, full })
    }

    pub(super) fn is_current(
        &self,
        args: &RunRequest<'_>,
        repository: &GitRepository,
        result: &WorkflowEvaluation,
    ) -> Result<bool> {
        let current = match &self.full {
            Some(before) => is_current(args, repository, before, result)?,
            None => result.configuration.is_current()?,
        };
        let target_current = self
            .targeted
            .as_ref()
            .map(|capture| repository.is_auxiliary_current(capture))
            .transpose()?
            .unwrap_or(true);
        Ok(current && target_current)
    }
}

fn targeted_capture(
    files: Option<&[String]>,
    repository: &GitRepository,
    configuration: &PolicySnapshot,
) -> Result<Option<GitAuxiliaryCapture>> {
    let Some(files) = files else {
        return Ok(None);
    };
    let mut paths = auxiliary_paths(configuration)?;
    for file in files {
        let path = RepoPath::from_protocol(file)?;
        if configuration.policy.targets.includes(&path) {
            paths.insert(path);
        }
    }
    Ok(Some(repository.capture_auxiliary(&paths)?))
}

fn is_current(
    args: &RunRequest<'_>,
    repository: &GitRepository,
    before: &str,
    result: &WorkflowEvaluation,
) -> Result<bool> {
    let selected = repository.with_targets(&result.configuration.policy.targets);
    let auxiliary = auxiliary_paths(&result.configuration)?;
    let native_current = match &result.outcome {
        WorkflowOutcome::Evaluated(evaluated) => evaluated
            .native
            .as_ref()
            .map(|native| native.is_current(repository))
            .transpose()?
            .unwrap_or(true),
        WorkflowOutcome::Disabled => true,
    };
    Ok(before
        == selected.observation_with_auxiliary(&args.view(), args.base.as_deref(), &auxiliary)?
        && result.configuration.is_current()?
        && native_current)
}

fn auxiliary_paths(configuration: &PolicySnapshot) -> Result<BTreeSet<RepoPath>> {
    let mut paths = BTreeSet::new();
    if configuration
        .workflow_checks
        .contains(&WorkflowCheck::Sense)
    {
        paths.extend(
            configuration
                .policy
                .documentation
                .bindings
                .iter()
                .map(|binding| binding.document.clone()),
        );
    }
    paths.insert(RepoPath::from_protocol(POLICY_PATH)?);
    Ok(paths)
}
