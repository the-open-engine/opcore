//! Read-only measurements for a targeted pre-edit advisory, without caches or comparisons.
use std::{collections::BTreeSet, sync::Arc};

use anyhow::Result;

use crate::{
    path::RepoPath,
    policy::{HeadroomMetric, Policy},
    source::git::{GitAuxiliaryCapture, GitRepository, GitWorkspaceCapture, is_go_module_file},
};

pub(crate) use super::drag::count_lines;
mod caps;
pub(crate) use caps::needs_projection;

pub(crate) struct Measurement {
    pub values: Vec<(HeadroomMetric, usize, usize)>,
    workspace: GitWorkspaceCapture,
    modules: Option<GitAuxiliaryCapture>,
}

impl Measurement {
    pub fn is_current(&self, repository: &GitRepository) -> Result<bool> {
        Ok(repository.is_workspace_current(&self.workspace)?
            && self
                .modules
                .as_ref()
                .map(|capture| repository.is_auxiliary_current(capture))
                .transpose()?
                .unwrap_or(true))
    }
}

pub(crate) fn measure(
    repository: &GitRepository,
    path: &RepoPath,
    policy: &Policy,
) -> Result<Measurement> {
    let workspace = repository.capture_workspace()?;
    let module_paths = workspace
        .paths
        .iter()
        .filter(|path| is_go_module_file(path))
        .cloned()
        .collect::<BTreeSet<_>>();
    let modules = (!module_paths.is_empty())
        .then(|| repository.capture_auxiliary(&module_paths))
        .transpose()?;
    let module_bytes = modules
        .iter()
        .flat_map(|capture| &capture.paths)
        .filter_map(|(path, state)| {
            state
                .after
                .as_ref()
                .map(|blob| (path.clone(), Arc::clone(&blob.bytes)))
        })
        .collect();
    let (projection, logical_path) = super::resolver::headroom::project(
        &workspace.after,
        path,
        &module_bytes,
        &policy.verify,
        caps::needs_dependents(policy),
    )?;
    let mut values = interface_values(&projection, &logical_path, policy);
    values.extend(caps::measure(
        &projection,
        &workspace.after,
        &logical_path,
        policy,
    ));
    Ok(Measurement {
        values,
        workspace,
        modules,
    })
}

fn interface_values(
    projection: &super::model::Projection,
    logical_path: &RepoPath,
    policy: &Policy,
) -> Vec<(HeadroomMetric, usize, usize)> {
    let mut values = Vec::new();
    let eligible = super::metrics::eligible_interface(projection, logical_path);
    // Confirmed targets are a lower bound when resolution is partial, just as in Sense.
    // Truncated or failed extraction must not be presented as measured capacity.
    if eligible.is_some()
        && !projection.coverage.edges_truncated
        && projection.coverage.parser_failed_files == 0
        && projection.coverage.truncated_files == 0
        && policy
            .rules
            .includes("sense.interface.dependency_targets", logical_path)
    {
        let targets = projection
            .edges
            .iter()
            .filter(|edge| &edge.from == logical_path)
            .map(|edge| &edge.to)
            .collect::<BTreeSet<_>>()
            .len();
        values.push((
            HeadroomMetric::DependencyTargets,
            targets,
            policy.sense.max_dependency_targets,
        ));
    }
    if let Some(module) =
        eligible.filter(|module| module.public_surface_complete && !module.pure_barrel())
        && policy
            .rules
            .includes("sense.interface.module_exports", logical_path)
    {
        values.push((
            HeadroomMetric::ModuleExports,
            module.exports.len(),
            policy.sense.max_module_exports,
        ));
    }
    values
}
