use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{
    identity::ContentId,
    limits::{MAX_CYCLE_MEMBER_PATHS, MAX_CYCLE_WITNESS_PATHS},
    path::RepoPath,
    source::snapshot::SourceSnapshot,
};

use super::model::{DependencyEdge, InterfaceEdge, InterfaceEdgeKey, IntroducedCycle, Projection};

#[cfg(test)]
pub(crate) fn exact_path_continuity(
    before: &SourceSnapshot,
    after: &SourceSnapshot,
) -> BTreeMap<RepoPath, RepoPath> {
    path_continuity(before, after, &BTreeMap::new())
}

pub(crate) fn path_continuity(
    before: &SourceSnapshot,
    after: &SourceSnapshot,
    hints: &BTreeMap<RepoPath, RepoPath>,
) -> BTreeMap<RepoPath, RepoPath> {
    let (removed_paths, added_paths) = unmatched_paths(before, after);
    let removed_set = removed_paths.iter().copied().collect::<BTreeSet<_>>();
    let added_set = added_paths.iter().copied().collect::<BTreeSet<_>>();
    let mut continuity = BTreeMap::new();
    let mut paired_before = BTreeSet::new();
    let mut paired_after = BTreeSet::new();
    for (before_path, after_path) in hints {
        if !removed_set.contains(before_path)
            || !added_set.contains(after_path)
            || paired_before.contains(before_path)
            || paired_after.contains(after_path)
        {
            continue;
        }
        let (Some(before_file), Some(after_file)) =
            (before.read(before_path), after.read(after_path))
        else {
            continue;
        };
        if before_file.language != after_file.language
            || before_file.language_mode != after_file.language_mode
        {
            continue;
        }
        paired_before.insert(before_path.clone());
        paired_after.insert(after_path.clone());
        continuity.insert(before_path.clone(), after_path.clone());
    }
    let removed = content_paths(
        before,
        removed_paths
            .into_iter()
            .filter(|path| !paired_before.contains(*path)),
    );
    let added = content_paths(
        after,
        added_paths
            .into_iter()
            .filter(|path| !paired_after.contains(*path)),
    );
    for (content, before_paths) in removed {
        let Some(after_paths) = added.get(&content) else {
            continue;
        };
        if before_paths.len() == 1 && after_paths.len() == 1 {
            continuity.insert(before_paths[0].clone(), after_paths[0].clone());
            continue;
        }
        pair_unique_basenames(&before_paths, after_paths, &mut continuity);
    }
    continuity
}

fn path_basename(path: &RepoPath) -> Option<&str> {
    path.as_utf8()?.rsplit('/').next()
}

fn pair_unique_basenames(
    before_paths: &[RepoPath],
    after_paths: &[RepoPath],
    continuity: &mut BTreeMap<RepoPath, RepoPath>,
) {
    let mut before_by_name = BTreeMap::<String, Vec<RepoPath>>::new();
    let mut after_by_name = BTreeMap::<String, Vec<RepoPath>>::new();
    for path in before_paths {
        if let Some(name) = path_basename(path) {
            before_by_name
                .entry(name.to_owned())
                .or_default()
                .push(path.clone());
        }
    }
    for path in after_paths {
        if let Some(name) = path_basename(path) {
            after_by_name
                .entry(name.to_owned())
                .or_default()
                .push(path.clone());
        }
    }
    for (name, before_group) in before_by_name {
        let Some(after_group) = after_by_name.get(&name) else {
            continue;
        };
        if before_group.len() == 1 && after_group.len() == 1 {
            continuity.insert(before_group[0].clone(), after_group[0].clone());
        }
    }
}

fn unmatched_paths<'a>(
    before: &'a SourceSnapshot,
    after: &'a SourceSnapshot,
) -> (Vec<&'a RepoPath>, Vec<&'a RepoPath>) {
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut before_paths = before.paths().peekable();
    let mut after_paths = after.paths().peekable();
    while let (Some(before_path), Some(after_path)) = (before_paths.peek(), after_paths.peek()) {
        match before_path.cmp(after_path) {
            std::cmp::Ordering::Less => {
                if let Some(path) = before_paths.next() {
                    removed.push(path);
                }
            }
            std::cmp::Ordering::Greater => {
                if let Some(path) = after_paths.next() {
                    added.push(path);
                }
            }
            std::cmp::Ordering::Equal => {
                before_paths.next();
                after_paths.next();
            }
        }
    }
    removed.extend(before_paths);
    added.extend(after_paths);
    (removed, added)
}

fn content_paths<'a>(
    snapshot: &SourceSnapshot,
    paths: impl IntoIterator<Item = &'a RepoPath>,
) -> BTreeMap<ContentId, Vec<RepoPath>> {
    let mut grouped = BTreeMap::<ContentId, Vec<RepoPath>>::new();
    for path in paths {
        if let Some(file) = snapshot.read(path) {
            grouped
                .entry(file.content_id)
                .or_default()
                .push(path.clone());
        }
    }
    grouped
}

pub(crate) fn introduced_cycles(
    before: &Projection,
    after: &Projection,
    include_structural: bool,
) -> Vec<IntroducedCycle> {
    let before_components = cyclic_components(before, include_structural);
    let before_membership = component_membership(&before_components);
    let before_edges = before
        .cycle_edges(include_structural)
        .cloned()
        .collect::<BTreeSet<_>>();
    let new_edges = new_cycle_edges(after, &before_edges, include_structural);
    let adjacency = adjacency(&after.nodes, after.cycle_edges(include_structural));
    cyclic_components(after, include_structural)
        .into_iter()
        .filter(|component| !contained_in_prior_cycle(component, &before_membership))
        .filter_map(|component| {
            let trigger = first_new_internal_edge(&component, &new_edges)?;
            introduced_cycle(&adjacency, component, trigger)
        })
        .collect()
}

pub(super) fn component_membership(components: &[BTreeSet<RepoPath>]) -> BTreeMap<RepoPath, usize> {
    components
        .iter()
        .enumerate()
        .flat_map(|(index, component)| component.iter().cloned().map(move |path| (path, index)))
        .collect()
}

fn new_cycle_edges(
    after: &Projection,
    before: &BTreeSet<DependencyEdge>,
    include_structural: bool,
) -> BTreeMap<RepoPath, Vec<DependencyEdge>> {
    let mut edges = BTreeMap::<RepoPath, Vec<DependencyEdge>>::new();
    for edge in after
        .cycle_edges(include_structural)
        .filter(|edge| !before.contains(*edge))
    {
        edges
            .entry(edge.from.clone())
            .or_default()
            .push(edge.clone());
    }
    edges
}

pub(super) fn canonicalize(
    projection: &Projection,
    continuity: &BTreeMap<RepoPath, RepoPath>,
) -> Projection {
    let canonical_path = |path: &RepoPath| {
        continuity
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.clone())
    };
    let mut interfaces = BTreeMap::new();
    for (path, interface) in &projection.interfaces {
        interfaces.insert(canonical_path(path), interface.clone());
    }
    let mut interface_edges = BTreeMap::new();
    for (key, edge) in &projection.interface_edges {
        let destination = interface_edges
            .entry(InterfaceEdgeKey {
                from: canonical_path(&key.from),
                to: canonical_path(&key.to),
                namespace: key.namespace,
            })
            .or_insert_with(InterfaceEdge::default);
        destination.unknown_width |= edge.unknown_width;
        destination.selectors.extend(edge.selectors.clone());
    }
    Projection {
        nodes: projection.nodes.iter().map(canonical_path).collect(),
        edges: projection
            .edges
            .iter()
            .map(|edge| DependencyEdge {
                from: canonical_path(&edge.from),
                to: canonical_path(&edge.to),
                kind: edge.kind,
            })
            .collect(),
        structural_use_edges: projection
            .structural_use_edges
            .iter()
            .map(|edge| DependencyEdge {
                from: canonical_path(&edge.from),
                to: canonical_path(&edge.to),
                kind: edge.kind,
            })
            .collect(),
        coverage: projection.coverage.clone(),
        resolution_gaps: canonicalize_gaps(&projection.resolution_gaps, &canonical_path),
        resolution_gaps_truncated: projection.resolution_gaps_truncated,
        actionable_gaps: canonicalize_gaps(&projection.actionable_gaps, &canonical_path),
        actionable_gaps_truncated: projection.actionable_gaps_truncated,
        interfaces,
        interface_edges,
        interface_coverage: projection.interface_coverage.clone(),
    }
}

fn canonicalize_gaps(
    gaps: &BTreeSet<super::model::ResolutionGapEvidence>,
    canonical_path: &impl Fn(&RepoPath) -> RepoPath,
) -> BTreeSet<super::model::ResolutionGapEvidence> {
    gaps.iter()
        .map(|gap| super::model::ResolutionGapEvidence {
            path: canonical_path(&gap.path),
            specifier: gap.specifier.clone(),
            kind: gap.kind,
        })
        .collect()
}

fn cyclic_components(projection: &Projection, include_structural: bool) -> Vec<BTreeSet<RepoPath>> {
    let cycle_edges = projection
        .cycle_edges(include_structural)
        .cloned()
        .collect::<Vec<_>>();
    let self_edges = cycle_edges
        .iter()
        .filter(|edge| edge.from == edge.to)
        .map(|edge| edge.from.clone())
        .collect::<BTreeSet<_>>();
    components(&projection.nodes, &cycle_edges)
        .into_iter()
        .filter(|component| {
            component.len() > 1 || component.iter().any(|node| self_edges.contains(node))
        })
        .collect()
}

pub(super) fn components(
    nodes: &BTreeSet<RepoPath>,
    edges: &[DependencyEdge],
) -> Vec<BTreeSet<RepoPath>> {
    let paths = nodes.iter().cloned().collect::<Vec<_>>();
    let indexes = paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut forward = vec![Vec::new(); paths.len()];
    let mut reverse = vec![Vec::new(); paths.len()];
    for edge in edges {
        if let (Some(&from), Some(&to)) = (indexes.get(&edge.from), indexes.get(&edge.to)) {
            forward[from].push(to);
            reverse[to].push(from);
        }
    }
    for targets in forward.iter_mut().chain(reverse.iter_mut()) {
        targets.sort_unstable();
        targets.dedup();
    }
    let order = finish_order(&forward);
    collect_components(&paths, &reverse, order)
}

fn finish_order(adjacency: &[Vec<usize>]) -> Vec<usize> {
    let mut visited = vec![false; adjacency.len()];
    let mut order = Vec::with_capacity(adjacency.len());
    for start in 0..adjacency.len() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![(start, 0usize)];
        while let Some((node, next)) = stack.pop() {
            if let Some(&target) = adjacency[node].get(next) {
                stack.push((node, next.saturating_add(1)));
                if !visited[target] {
                    visited[target] = true;
                    stack.push((target, 0));
                }
            } else {
                order.push(node);
            }
        }
    }
    order
}

fn collect_components(
    paths: &[RepoPath],
    reverse: &[Vec<usize>],
    order: Vec<usize>,
) -> Vec<BTreeSet<RepoPath>> {
    let mut visited = vec![false; paths.len()];
    let mut components = Vec::new();
    for start in order.into_iter().rev() {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut stack = vec![start];
        let mut component = BTreeSet::new();
        while let Some(node) = stack.pop() {
            component.insert(paths[node].clone());
            for &target in reverse[node].iter().rev() {
                if !visited[target] {
                    visited[target] = true;
                    stack.push(target);
                }
            }
        }
        components.push(component);
    }
    components.sort_by(|left, right| left.first().cmp(&right.first()));
    components
}

pub(super) fn contained_in_prior_cycle(
    after: &BTreeSet<RepoPath>,
    membership: &BTreeMap<RepoPath, usize>,
) -> bool {
    let Some(component) = after.first().and_then(|path| membership.get(path)) else {
        return false;
    };
    after
        .iter()
        .all(|path| membership.get(path) == Some(component))
}

fn first_new_internal_edge(
    component: &BTreeSet<RepoPath>,
    new_edges: &BTreeMap<RepoPath, Vec<DependencyEdge>>,
) -> Option<DependencyEdge> {
    component.iter().find_map(|path| {
        new_edges
            .get(path)?
            .iter()
            .find(|edge| component.contains(&edge.to))
            .cloned()
    })
}

fn introduced_cycle(
    adjacency: &BTreeMap<RepoPath, Vec<RepoPath>>,
    component: BTreeSet<RepoPath>,
    trigger: DependencyEdge,
) -> Option<IntroducedCycle> {
    let witness = shortest_witness(adjacency, &component, &trigger)?;
    let member_count = component.len();
    let members_truncated = member_count > MAX_CYCLE_MEMBER_PATHS;
    let witness_truncated = witness.len() > MAX_CYCLE_WITNESS_PATHS;
    Some(IntroducedCycle {
        member_count,
        members: component.into_iter().take(MAX_CYCLE_MEMBER_PATHS).collect(),
        members_truncated,
        trigger,
        witness: if witness_truncated {
            Vec::new()
        } else {
            witness
        },
        witness_truncated,
    })
}

pub(super) fn adjacency<'a>(
    nodes: &BTreeSet<RepoPath>,
    edges: impl IntoIterator<Item = &'a DependencyEdge>,
) -> BTreeMap<RepoPath, Vec<RepoPath>> {
    let mut adjacency = nodes
        .iter()
        .cloned()
        .map(|node| (node, Vec::new()))
        .collect::<BTreeMap<_, _>>();
    for edge in edges {
        if let Some(targets) = adjacency.get_mut(&edge.from) {
            targets.push(edge.to.clone());
        }
    }
    for targets in adjacency.values_mut() {
        targets.sort();
        targets.dedup();
    }
    adjacency
}

pub(super) fn shortest_witness(
    adjacency: &BTreeMap<RepoPath, Vec<RepoPath>>,
    component: &BTreeSet<RepoPath>,
    trigger: &DependencyEdge,
) -> Option<Vec<RepoPath>> {
    if trigger.from == trigger.to {
        return Some(vec![trigger.from.clone(), trigger.from.clone()]);
    }
    let previous = witness_predecessors(adjacency, component, &trigger.to, &trigger.from)?;
    reconstruct_witness(&previous, trigger)
}

fn witness_predecessors(
    adjacency: &BTreeMap<RepoPath, Vec<RepoPath>>,
    component: &BTreeSet<RepoPath>,
    start: &RepoPath,
    target: &RepoPath,
) -> Option<BTreeMap<RepoPath, RepoPath>> {
    let mut queue = VecDeque::from([start.clone()]);
    let mut previous = BTreeMap::<RepoPath, RepoPath>::new();
    let mut visited = BTreeSet::from([start.clone()]);
    while let Some(node) = queue.pop_front() {
        if &node == target {
            break;
        }
        for target in adjacency.get(&node).into_iter().flatten() {
            if component.contains(target) && visited.insert(target.clone()) {
                previous.insert(target.clone(), node.clone());
                queue.push_back(target.clone());
            }
        }
    }
    visited.contains(target).then_some(previous)
}

fn reconstruct_witness(
    previous: &BTreeMap<RepoPath, RepoPath>,
    trigger: &DependencyEdge,
) -> Option<Vec<RepoPath>> {
    let mut reverse_path = vec![trigger.from.clone()];
    while reverse_path.last() != Some(&trigger.to) {
        reverse_path.push(previous.get(reverse_path.last()?)?.clone());
    }
    reverse_path.reverse();
    let mut witness = vec![trigger.from.clone()];
    witness.extend(reverse_path);
    Some(witness)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Language, SourceFile};
    use crate::sense::model::EdgeKind;

    fn path(value: &str) -> RepoPath {
        RepoPath::from_protocol(value).unwrap()
    }

    fn edge(from: &str, to: &str, kind: EdgeKind) -> DependencyEdge {
        DependencyEdge {
            from: path(from),
            to: path(to),
            kind,
        }
    }

    fn projection(nodes: &[&str], edges: Vec<DependencyEdge>) -> Projection {
        Projection {
            nodes: nodes.iter().map(|node| path(node)).collect(),
            edges: edges.into_iter().collect(),
            ..Projection::default()
        }
    }

    #[test]
    fn reports_joint_cycles_self_loops_and_scc_expansion_but_not_baseline_debt() {
        let baseline = projection(
            &["a.ts", "b.ts", "c.ts", "stable.ts"],
            vec![
                edge("a.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "a.ts", EdgeKind::Runtime),
                edge("stable.ts", "stable.ts", EdgeKind::Runtime),
            ],
        );
        let after = projection(
            &["a.ts", "b.ts", "c.ts", "stable.ts", "self.ts"],
            vec![
                edge("a.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "a.ts", EdgeKind::Runtime),
                edge("b.ts", "c.ts", EdgeKind::Runtime),
                edge("c.ts", "a.ts", EdgeKind::Runtime),
                edge("stable.ts", "stable.ts", EdgeKind::Runtime),
                edge("self.ts", "self.ts", EdgeKind::Runtime),
                edge("c.ts", "b.ts", EdgeKind::TypeOnly),
            ],
        );

        let cycles = introduced_cycles(&baseline, &after, false);
        assert_eq!(cycles.len(), 2);
        assert_eq!(
            cycles[0].members,
            vec![path("a.ts"), path("b.ts"), path("c.ts")]
        );
        assert_eq!(cycles[0].member_count, 3);
        assert!(!cycles[0].members_truncated);
        assert_eq!(cycles[0].trigger, edge("b.ts", "c.ts", EdgeKind::Runtime));
        assert_eq!(
            cycles[0].witness,
            vec![path("b.ts"), path("c.ts"), path("a.ts"), path("b.ts")]
        );
        assert_eq!(cycles[1].members, vec![path("self.ts")]);
    }

    #[test]
    fn type_only_cycles_and_added_edges_inside_a_prior_scc_do_not_report() {
        let before = projection(
            &["a.ts", "b.ts"],
            vec![
                edge("a.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "a.ts", EdgeKind::Runtime),
            ],
        );
        let after = projection(
            &["a.ts", "b.ts"],
            vec![
                edge("a.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "a.ts", EdgeKind::Runtime),
                edge("a.ts", "a.ts", EdgeKind::Runtime),
                edge("a.ts", "b.ts", EdgeKind::TypeOnly),
            ],
        );
        assert!(introduced_cycles(&before, &after, false).is_empty());

        let type_cycle = projection(
            &["x.ts", "y.ts"],
            vec![
                edge("x.ts", "y.ts", EdgeKind::TypeOnly),
                edge("y.ts", "x.ts", EdgeKind::TypeOnly),
            ],
        );
        assert!(introduced_cycles(&Projection::default(), &type_cycle, false).is_empty());

        let split = projection(
            &["a.ts", "b.ts"],
            vec![
                edge("a.ts", "a.ts", EdgeKind::Runtime),
                edge("b.ts", "b.ts", EdgeKind::Runtime),
            ],
        );
        assert!(introduced_cycles(&before, &split, false).is_empty());
    }

    #[test]
    fn exact_one_to_one_rename_preserves_cycle_continuity() {
        let before_snapshot = SourceSnapshot::new([
            SourceFile::new(
                path("a.ts"),
                b"same".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
            SourceFile::new(
                path("b.ts"),
                b"b".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
        ]);
        let after_snapshot = SourceSnapshot::new([
            SourceFile::new(
                path("renamed.ts"),
                b"same".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
            SourceFile::new(
                path("b.ts"),
                b"b".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
        ]);
        let before = projection(
            &["a.ts", "b.ts"],
            vec![
                edge("a.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "a.ts", EdgeKind::Runtime),
            ],
        );
        let after = projection(
            &["renamed.ts", "b.ts"],
            vec![
                edge("renamed.ts", "b.ts", EdgeKind::Runtime),
                edge("b.ts", "renamed.ts", EdgeKind::Runtime),
            ],
        );
        let continuity = exact_path_continuity(&before_snapshot, &after_snapshot);
        assert_eq!(continuity.get(&path("a.ts")), Some(&path("renamed.ts")));
        let before = canonicalize(&before, &continuity);
        assert!(introduced_cycles(&before, &after, false).is_empty());
    }

    #[test]
    fn unmatched_paths_reports_only_sorted_set_difference() {
        let before = SourceSnapshot::new([
            SourceFile::new(
                path("a.ts"),
                b"a".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
            SourceFile::new(
                path("shared.ts"),
                b"shared".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
        ]);
        let after = SourceSnapshot::new([
            SourceFile::new(
                path("added.ts"),
                b"added".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
            SourceFile::new(
                path("shared.ts"),
                b"changed without changing path".as_slice(),
                Language::TypeScript,
                "ts".into(),
            ),
        ]);

        let (removed, added) = unmatched_paths(&before, &after);
        assert_eq!(
            removed.into_iter().cloned().collect::<Vec<_>>(),
            vec![path("a.ts")]
        );
        assert_eq!(
            added.into_iter().cloned().collect::<Vec<_>>(),
            vec![path("added.ts")]
        );
    }

    #[test]
    fn structural_use_cycles_report_only_when_enabled() {
        let mut after = projection(
            &["src/a.rs", "src/b.rs"],
            vec![
                edge("src/a.rs", "src/b.rs", EdgeKind::Structural),
                edge("src/b.rs", "src/a.rs", EdgeKind::Structural),
            ],
        );
        after.structural_use_edges = after.edges.clone();
        assert!(introduced_cycles(&Projection::default(), &after, false).is_empty());
        let cycles = introduced_cycles(&Projection::default(), &after, true);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].member_count, 2);
        assert_eq!(cycles[0].trigger.kind, EdgeKind::Structural);
    }
}
