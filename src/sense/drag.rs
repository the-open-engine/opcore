use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::{limits::MAX_IMPACT_EDGE_VISITS, path::RepoPath, source::snapshot::SourceSnapshot};

use super::{
    metrics::{
        canonical_changed_paths, dependency_fan_in, is_test_like, reverse_adjacency,
        reverse_reachable,
    },
    model::{InterfaceFinding, Projection},
};

#[derive(Clone, Copy)]
pub(super) struct DragInputs<'a> {
    pub before: &'a Projection,
    pub after: &'a Projection,
    pub before_snapshot: &'a SourceSnapshot,
    pub after_snapshot: &'a SourceSnapshot,
    pub changed_paths: &'a BTreeSet<RepoPath>,
    pub continuity: &'a BTreeMap<RepoPath, RepoPath>,
    pub important_fan_in: usize,
    pub important_max_file_lines: usize,
    pub important_max_dependency_targets: usize,
    pub max_reachable_dependents: usize,
}

#[derive(Default)]
pub(super) struct DragResults {
    pub findings: Vec<InterfaceFinding>,
    pub impact_truncated: bool,
}

pub(super) fn collect(inputs: DragInputs<'_>) -> DragResults {
    if inputs.important_max_file_lines == 0
        && inputs.important_max_dependency_targets == 0
        && inputs.max_reachable_dependents == 0
    {
        return DragResults::default();
    }
    let changed_paths = canonical_changed_paths(inputs.changed_paths, inputs.continuity);
    let mut results = DragResults::default();
    if !changed_paths.is_empty()
        && (inputs.important_max_file_lines > 0 || inputs.important_max_dependency_targets > 0)
    {
        collect_hub_findings(&inputs, &changed_paths, &mut results.findings);
    }
    if inputs.max_reachable_dependents > 0 {
        collect_blast_radius_findings(&inputs, &changed_paths, &mut results);
    }
    results.findings.sort();
    results
}

fn collect_hub_findings(
    inputs: &DragInputs<'_>,
    changed_paths: &BTreeSet<RepoPath>,
    findings: &mut Vec<InterfaceFinding>,
) {
    let before_fan_in = dependency_fan_in(inputs.before, changed_paths);
    let after_fan_in = dependency_fan_in(inputs.after, changed_paths);
    let prior_path = inputs
        .continuity
        .iter()
        .map(|(before, after)| (after, before))
        .collect::<BTreeMap<_, _>>();
    let before_targets = (inputs.important_max_dependency_targets > 0)
        .then(|| outgoing_targets(inputs.before, changed_paths));
    let after_targets = (inputs.important_max_dependency_targets > 0)
        .then(|| outgoing_targets(inputs.after, changed_paths));
    for path in changed_paths {
        if !eligible_node(inputs.after, path) {
            continue;
        }
        let after_fi = after_fan_in.get(path).copied().unwrap_or(0);
        if after_fi < inputs.important_fan_in {
            continue;
        }
        let before_important =
            before_fan_in.get(path).copied().unwrap_or(0) >= inputs.important_fan_in;
        check_hub_lines(inputs, path, &prior_path, before_important, findings);
        if let (Some(before_map), Some(after_map)) = (&before_targets, &after_targets) {
            let before_count = before_map.get(path).copied().unwrap_or(0);
            let after_count = after_map.get(path).copied().unwrap_or(0);
            let limit = inputs.important_max_dependency_targets;
            if after_count > limit && (after_count > before_count || !before_important) {
                findings.push(drag_finding(FindingSpec {
                    code: "sense.interface.important_dependency_targets",
                    path,
                    metric: "important_dependency_targets",
                    before: before_count,
                    after: after_count,
                    limit,
                }));
            }
        }
    }
}

fn check_hub_lines(
    inputs: &DragInputs<'_>,
    path: &RepoPath,
    prior_path: &BTreeMap<&RepoPath, &RepoPath>,
    before_important: bool,
    findings: &mut Vec<InterfaceFinding>,
) {
    let limit = inputs.important_max_file_lines;
    if limit == 0 {
        return;
    }
    let before_key = prior_path.get(path).copied().unwrap_or(path);
    let before_lines = inputs
        .before_snapshot
        .read(before_key)
        .map_or(0, |file| count_lines(&file.bytes));
    let after_lines = inputs
        .after_snapshot
        .read(path)
        .map_or(0, |file| count_lines(&file.bytes));
    if after_lines > limit && (after_lines > before_lines || !before_important) {
        findings.push(drag_finding(FindingSpec {
            code: "sense.interface.important_file_lines",
            path,
            metric: "important_file_lines",
            before: before_lines,
            after: after_lines,
            limit,
        }));
    }
}

fn collect_blast_radius_findings(
    inputs: &DragInputs<'_>,
    changed_paths: &BTreeSet<RepoPath>,
    results: &mut DragResults,
) {
    let mut budget = MAX_IMPACT_EDGE_VISITS;
    let (candidates, complete) =
        blast_radius_candidates(inputs.before, inputs.after, changed_paths, &mut budget);
    results.impact_truncated |= !complete;
    if candidates.is_empty() {
        return;
    }
    let before_reverse = reverse_adjacency(inputs.before);
    let after_reverse = reverse_adjacency(inputs.after);
    let limit = inputs.max_reachable_dependents;
    for path in candidates {
        let (after_set, after_complete) = reverse_reachable(&path, &after_reverse, &mut budget);
        results.impact_truncated |= !after_complete;
        if after_set.len() <= limit {
            continue;
        }
        let (before_set, before_complete) = reverse_reachable(&path, &before_reverse, &mut budget);
        results.impact_truncated |= !before_complete;
        if after_set.len() > before_set.len() {
            results.findings.push(drag_finding(FindingSpec {
                code: "sense.interface.reachable_dependents",
                path: &path,
                metric: "confirmed_reachable_dependents",
                before: before_set.len(),
                after: after_set.len(),
                limit,
            }));
        }
    }
}

fn blast_radius_candidates(
    before: &Projection,
    after: &Projection,
    changed_paths: &BTreeSet<RepoPath>,
    edge_visit_budget: &mut usize,
) -> (BTreeSet<RepoPath>, bool) {
    let (mut seeds, mut visited) = seed_candidates(before, after, changed_paths);
    if seeds.is_empty() {
        return (BTreeSet::new(), true);
    }
    let complete = expand_forward_candidates(after, &mut seeds, &mut visited, edge_visit_budget);
    let candidates = visited
        .into_iter()
        .filter(|path| eligible_node(after, path))
        .collect();
    (candidates, complete)
}

fn seed_candidates(
    before: &Projection,
    after: &Projection,
    changed_paths: &BTreeSet<RepoPath>,
) -> (VecDeque<RepoPath>, BTreeSet<RepoPath>) {
    let mut seeds = VecDeque::new();
    let mut visited = BTreeSet::new();
    let initial = changed_paths.iter().chain(
        after
            .edges
            .iter()
            .filter(|edge| edge.from != edge.to && !before.edges.contains(*edge))
            .map(|edge| &edge.to),
    );
    for path in initial {
        if after.nodes.contains(path) && visited.insert(path.clone()) {
            seeds.push_back(path.clone());
        }
    }
    (seeds, visited)
}

fn expand_forward_candidates(
    after: &Projection,
    seeds: &mut VecDeque<RepoPath>,
    visited: &mut BTreeSet<RepoPath>,
    edge_visit_budget: &mut usize,
) -> bool {
    let forward = forward_adjacency(after);
    let mut complete = true;
    while let Some(current) = seeds.pop_front() {
        for target in forward.get(&current).into_iter().flatten() {
            if *edge_visit_budget == 0 {
                complete = false;
                break;
            }
            *edge_visit_budget = edge_visit_budget.saturating_sub(1);
            if visited.insert(target.clone()) {
                seeds.push_back(target.clone());
            }
        }
    }
    complete
}

fn forward_adjacency(projection: &Projection) -> BTreeMap<RepoPath, BTreeSet<RepoPath>> {
    let mut forward = BTreeMap::<RepoPath, BTreeSet<RepoPath>>::new();
    for edge in &projection.edges {
        if edge.from != edge.to {
            forward
                .entry(edge.from.clone())
                .or_default()
                .insert(edge.to.clone());
        }
    }
    forward
}

fn eligible_node(projection: &Projection, path: &RepoPath) -> bool {
    projection.nodes.contains(path)
        && !is_test_like(path)
        && !projection
            .interfaces
            .get(path)
            .is_some_and(|module| module.declaration_file)
}

fn outgoing_targets(
    projection: &Projection,
    paths: &BTreeSet<RepoPath>,
) -> HashMap<RepoPath, usize> {
    let mut targets = paths
        .iter()
        .map(|path| (path.clone(), BTreeSet::new()))
        .collect::<HashMap<_, _>>();
    for edge in projection.dependency_edges() {
        if edge.from != edge.to
            && let Some(entries) = targets.get_mut(&edge.from)
        {
            entries.insert(edge.to.clone());
        }
    }
    targets
        .into_iter()
        .map(|(path, entries)| (path, entries.len()))
        .collect()
}

pub(super) fn count_lines(bytes: &[u8]) -> usize {
    let mut lines = 0usize;
    let mut line_start = 0usize;
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if !matches!(bytes[cursor], b'\n' | b'\r') {
            cursor += 1;
            continue;
        }
        lines = lines.saturating_add(1);
        if bytes[cursor] == b'\r' && bytes.get(cursor + 1) == Some(&b'\n') {
            cursor += 1;
        }
        cursor += 1;
        line_start = cursor;
    }
    if line_start < bytes.len() {
        lines = lines.saturating_add(1);
    }
    lines
}

#[derive(Clone, Copy)]
struct FindingSpec<'a> {
    code: &'a str,
    path: &'a RepoPath,
    metric: &'a str,
    before: usize,
    after: usize,
    limit: usize,
}

fn drag_finding(spec: FindingSpec<'_>) -> InterfaceFinding {
    InterfaceFinding {
        code: spec.code.into(),
        path: spec.path.clone(),
        target: None,
        entity: None,
        metric: spec.metric.into(),
        before: spec.before,
        after: spec.after,
        limit: spec.limit,
        basis: "confirmed".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Language, SourceFile},
        sense::model::{DependencyEdge, EdgeKind},
    };

    fn path(value: &str) -> RepoPath {
        RepoPath::from_protocol(value).unwrap()
    }

    fn source(name: &str, content: &str) -> SourceFile {
        SourceFile::new(
            path(name),
            content.as_bytes(),
            Language::TypeScript,
            "typescript".into(),
        )
    }

    #[test]
    fn count_lines_matches_hygiene_crlf_and_trailing_newline_rules() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"one"), 1);
        assert_eq!(count_lines(b"one\n"), 1);
        assert_eq!(count_lines(b"one\ntwo"), 2);
        assert_eq!(count_lines(b"one\r\ntwo\r\n"), 2);
        assert_eq!(count_lines(b"a\rb\rc"), 3);
    }

    #[test]
    fn newly_important_over_limit_hub_triggers_without_line_growth() {
        let before_snap = SourceSnapshot::new([source("src/hub.ts", "1\n2\n3\n4\n5\n")]);
        let after_snap = SourceSnapshot::new([source("src/hub.ts", "1\n2\n3\n4\n5\n")]);
        let before = Projection {
            nodes: BTreeSet::from([path("src/hub.ts"), path("src/a.ts")]),
            edges: BTreeSet::from([DependencyEdge {
                from: path("src/a.ts"),
                to: path("src/hub.ts"),
                kind: EdgeKind::Runtime,
            }]),
            ..Projection::default()
        };
        let after = Projection {
            nodes: BTreeSet::from([path("src/hub.ts"), path("src/a.ts"), path("src/b.ts")]),
            edges: BTreeSet::from([
                DependencyEdge {
                    from: path("src/a.ts"),
                    to: path("src/hub.ts"),
                    kind: EdgeKind::Runtime,
                },
                DependencyEdge {
                    from: path("src/b.ts"),
                    to: path("src/hub.ts"),
                    kind: EdgeKind::Runtime,
                },
            ]),
            ..Projection::default()
        };
        let changed = BTreeSet::from([path("src/hub.ts")]);
        let results = collect(DragInputs {
            before: &before,
            after: &after,
            before_snapshot: &before_snap,
            after_snapshot: &after_snap,
            changed_paths: &changed,
            continuity: &BTreeMap::new(),
            important_fan_in: 2,
            important_max_file_lines: 4,
            important_max_dependency_targets: 0,
            max_reachable_dependents: 0,
        });
        assert_eq!(results.findings.len(), 1);
        assert_eq!(
            results.findings[0].code,
            "sense.interface.important_file_lines"
        );
        assert_eq!(results.findings[0].before, 5);
        assert_eq!(results.findings[0].after, 5);
        assert_eq!(results.findings[0].limit, 4);
    }
}
