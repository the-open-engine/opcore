//! Additional line and dependency caps share Sense's eligibility and graph metrics.
use std::collections::BTreeSet;

use super::super::{drag, metrics, model::Projection};
use crate::{
    path::RepoPath,
    policy::{HeadroomMetric, Policy},
    source::snapshot::SourceSnapshot,
};

pub(crate) fn needs_projection(policy: &Policy) -> bool {
    policy
        .headroom
        .metrics
        .iter()
        .any(|metric| *metric != HeadroomMetric::FileLines)
        || policy.sense.max_growing_file_lines > 0
        || needs_dependents(policy)
}

pub(super) fn needs_dependents(policy: &Policy) -> bool {
    (policy.headroom.metrics.contains(&HeadroomMetric::FileLines)
        && policy.sense.important_max_file_lines > 0)
        || (policy
            .headroom
            .metrics
            .contains(&HeadroomMetric::DependencyTargets)
            && policy.sense.important_max_dependency_targets > 0)
}

pub(super) fn measure(
    projection: &Projection,
    snapshot: &SourceSnapshot,
    path: &RepoPath,
    policy: &Policy,
) -> Vec<(HeadroomMetric, usize, usize)> {
    if !drag::eligible_node(projection, path) {
        return Vec::new();
    }
    let lines = snapshot
        .read(path)
        .map_or(0, |file| drag::count_lines(&file.bytes));
    let paths = BTreeSet::from([path.clone()]);
    let mut values = Vec::new();
    add(
        &mut values,
        policy,
        path,
        "growing_file_lines",
        (
            HeadroomMetric::FileLines,
            lines,
            policy.sense.max_growing_file_lines,
        ),
    );
    let fan_in = metrics::dependency_fan_in(projection, &paths)
        .get(path)
        .copied()
        .unwrap_or(0);
    if fan_in >= policy.sense.important_fan_in {
        add(
            &mut values,
            policy,
            path,
            "important_file_lines",
            (
                HeadroomMetric::FileLines,
                lines,
                policy.sense.important_max_file_lines,
            ),
        );
        let targets = drag::outgoing_targets(projection, &paths)
            .get(path)
            .copied()
            .unwrap_or(0);
        add(
            &mut values,
            policy,
            path,
            "important_dependency_targets",
            (
                HeadroomMetric::DependencyTargets,
                targets,
                policy.sense.important_max_dependency_targets,
            ),
        );
    }
    values
}

fn add(
    values: &mut Vec<(HeadroomMetric, usize, usize)>,
    policy: &Policy,
    path: &RepoPath,
    rule: &str,
    value: (HeadroomMetric, usize, usize),
) {
    if value.2 > 0
        && policy
            .rules
            .includes(&format!("sense.interface.{rule}"), path)
    {
        values.push(value);
    }
}
