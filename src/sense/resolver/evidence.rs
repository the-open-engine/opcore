use crate::{
    limits::{MAX_OBSERVATION_PATHS, MAX_SENSE_OBSERVATIONS},
    model::DependencyReference,
    path::RepoPath,
};

use super::super::model::{Projection, ResolutionGapEvidence, ResolutionGapKind};

pub(super) fn record_reference_gap(
    projection: &mut Projection,
    path: &RepoPath,
    reference: &DependencyReference,
    kind: ResolutionGapKind,
) {
    record_resolution_gap(
        projection,
        ResolutionGapEvidence {
            path: path.clone(),
            specifier: reference.specifier.clone(),
            kind,
        },
    );
}

pub(super) fn record_resolution_gap(projection: &mut Projection, gap: ResolutionGapEvidence) {
    if is_actionable_gap(gap.kind) {
        record_actionable_gap(projection, gap.clone());
    }
    if projection.resolution_gaps.contains(&gap) {
        return;
    }
    projection.resolution_gaps.insert(gap);
    if projection.resolution_gaps.len() > MAX_OBSERVATION_PATHS {
        projection.resolution_gaps.pop_last();
        projection.resolution_gaps_truncated = true;
    }
}

pub(super) fn record_actionable_gap(projection: &mut Projection, gap: ResolutionGapEvidence) {
    if projection.actionable_gaps.contains(&gap) {
        return;
    }
    projection.actionable_gaps.insert(gap);
    if projection.actionable_gaps.len() > MAX_SENSE_OBSERVATIONS {
        projection.actionable_gaps.pop_last();
        projection.actionable_gaps_truncated = true;
    }
}

const fn is_actionable_gap(kind: ResolutionGapKind) -> bool {
    matches!(
        kind,
        ResolutionGapKind::Ambiguous
            | ResolutionGapKind::Unresolved
            | ResolutionGapKind::UnsupportedDynamic
    )
}
