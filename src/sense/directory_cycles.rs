use std::collections::{BTreeMap, BTreeSet};

use crate::{
    limits::{MAX_CYCLE_MEMBER_PATHS, MAX_CYCLE_WITNESS_PATHS},
    path::RepoPath,
};

use super::{
    graph::{
        adjacency, component_membership, components, contained_in_prior_cycle, shortest_witness,
    },
    metrics::is_test_like,
    model::{DependencyEdge, EdgeKind, IntroducedDirectoryCycle, Projection},
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct DirectoryEdge {
    from_dir: RepoPath,
    to_dir: RepoPath,
    file_edge: DependencyEdge,
}

pub(super) fn introduced_directory_cycles(
    before: &Projection,
    after: &Projection,
) -> Vec<IntroducedDirectoryCycle> {
    let before_projected = projected_edges(before);
    let after_projected = projected_edges(after);
    let before_membership = component_membership(&directory_cycles(&before_projected));
    let before_dir_pairs = before_projected
        .iter()
        .map(|edge| (edge.from_dir.clone(), edge.to_dir.clone()))
        .collect::<BTreeSet<_>>();
    let before_file_edges = before_projected
        .iter()
        .map(|edge| edge.file_edge.clone())
        .collect::<BTreeSet<_>>();
    let after_nodes = directory_nodes(&after_projected);
    let after_dir_edges = directory_graph_edges(&after_projected);
    let after_adjacency = adjacency(&after_nodes, &after_dir_edges);

    directory_cycles(&after_projected)
        .into_iter()
        .filter(|component| !contained_in_prior_cycle(component, &before_membership))
        .filter_map(|component| {
            let trigger = pick_trigger(
                &component,
                &after_projected,
                &before_dir_pairs,
                &before_file_edges,
            )?;
            build_finding(&after_adjacency, component, trigger)
        })
        .collect()
}

fn directory_cycles(projected: &[DirectoryEdge]) -> Vec<BTreeSet<RepoPath>> {
    let nodes = directory_nodes(projected);
    let edges = directory_graph_edges(projected);
    components(&nodes, &edges)
        .into_iter()
        .filter(|component| component.len() > 1)
        .collect()
}

fn directory_nodes(projected: &[DirectoryEdge]) -> BTreeSet<RepoPath> {
    projected
        .iter()
        .flat_map(|edge| [edge.from_dir.clone(), edge.to_dir.clone()])
        .collect()
}

fn directory_graph_edges(projected: &[DirectoryEdge]) -> Vec<DependencyEdge> {
    let mut edges = projected
        .iter()
        .map(|edge| DependencyEdge {
            from: edge.from_dir.clone(),
            to: edge.to_dir.clone(),
            kind: EdgeKind::Runtime,
        })
        .collect::<Vec<_>>();
    edges.sort();
    edges.dedup();
    edges
}

fn pick_trigger(
    component: &BTreeSet<RepoPath>,
    after_projected: &[DirectoryEdge],
    before_dir_pairs: &BTreeSet<(RepoPath, RepoPath)>,
    before_file_edges: &BTreeSet<DependencyEdge>,
) -> Option<DirectoryEdge> {
    let internal = |edge: &&DirectoryEdge| {
        component.contains(&edge.from_dir) && component.contains(&edge.to_dir)
    };
    after_projected
        .iter()
        .filter(internal)
        .find(|edge| !before_dir_pairs.contains(&(edge.from_dir.clone(), edge.to_dir.clone())))
        .or_else(|| {
            after_projected
                .iter()
                .filter(internal)
                .find(|edge| !before_file_edges.contains(&edge.file_edge))
        })
        .cloned()
}

fn build_finding(
    after_adjacency: &BTreeMap<RepoPath, Vec<RepoPath>>,
    component: BTreeSet<RepoPath>,
    trigger: DirectoryEdge,
) -> Option<IntroducedDirectoryCycle> {
    let dir_trigger = DependencyEdge {
        from: trigger.from_dir.clone(),
        to: trigger.to_dir.clone(),
        kind: EdgeKind::Runtime,
    };
    let witness = shortest_witness(after_adjacency, &component, &dir_trigger)?;
    let member_count = component.len();
    let members_truncated = member_count > MAX_CYCLE_MEMBER_PATHS;
    let witness_truncated = witness.len() > MAX_CYCLE_WITNESS_PATHS;
    Some(IntroducedDirectoryCycle {
        member_count,
        members: component.into_iter().take(MAX_CYCLE_MEMBER_PATHS).collect(),
        members_truncated,
        trigger: trigger.file_edge,
        trigger_from_directory: trigger.from_dir,
        trigger_to_directory: trigger.to_dir,
        witness: if witness_truncated {
            Vec::new()
        } else {
            witness
        },
        witness_truncated,
    })
}

fn projected_edges(projection: &Projection) -> Vec<DirectoryEdge> {
    let mut edges = projection
        .cycle_edges(true)
        .filter(|edge| is_eligible_path(&edge.from) && is_eligible_path(&edge.to))
        .filter_map(|edge| {
            let (from_dir, to_dir) = sibling_directories(&edge.from, &edge.to)?;
            Some(DirectoryEdge {
                from_dir,
                to_dir,
                file_edge: edge.clone(),
            })
        })
        .collect::<Vec<_>>();
    edges.sort();
    edges.dedup();
    edges
}

fn is_eligible_path(path: &RepoPath) -> bool {
    !is_test_like(path) && !is_declaration_path(path)
}

pub(super) fn is_declaration_path(path: &RepoPath) -> bool {
    let Some(text) = path.as_utf8() else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.ends_with(".d.ts")
        || lower.ends_with(".d.mts")
        || lower.ends_with(".d.cts")
        || std::path::Path::new(text)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pyi"))
}

fn sibling_directories(from: &RepoPath, to: &RepoPath) -> Option<(RepoPath, RepoPath)> {
    let from_dirs = directory_segments(from);
    let to_dirs = directory_segments(to);
    let lca_len = from_dirs
        .iter()
        .zip(&to_dirs)
        .take_while(|(left, right)| left == right)
        .count();
    if lca_len == from_dirs.len() || lca_len == to_dirs.len() {
        return None;
    }
    Some((
        join_segments(&from_dirs[..=lca_len])?,
        join_segments(&to_dirs[..=lca_len])?,
    ))
}

fn directory_segments(path: &RepoPath) -> Vec<&[u8]> {
    let mut segments = path
        .as_bytes()
        .split(|byte| *byte == b'/')
        .collect::<Vec<_>>();
    segments.pop();
    segments
}

fn join_segments(segments: &[&[u8]]) -> Option<RepoPath> {
    let bytes = segments.join(&b'/');
    RepoPath::new(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_path(raw: &str) -> RepoPath {
        RepoPath::from_protocol(raw).unwrap()
    }

    fn build_projection(spec: &[(&str, &str, EdgeKind)]) -> Projection {
        let mut graph = Projection::default();
        for &(source, target, kind) in spec {
            let item = DependencyEdge {
                from: repo_path(source),
                to: repo_path(target),
                kind,
            };
            graph.nodes.insert(item.from.clone());
            graph.nodes.insert(item.to.clone());
            if kind == EdgeKind::Structural {
                graph.structural_use_edges.insert(item.clone());
            }
            graph.edges.insert(item);
        }
        graph
    }

    #[test]
    fn projects_disjoint_sibling_directories_and_skips_parent_child_or_same_dir() {
        assert_eq!(
            sibling_directories(
                &repo_path("web/src/hud/RepoPanel.tsx"),
                &repo_path("web/src/layers/collisions/Inspector.tsx"),
            ),
            Some((repo_path("web/src/hud"), repo_path("web/src/layers")))
        );
        assert_eq!(
            sibling_directories(
                &repo_path("web/src/main.ts"),
                &repo_path("web/src/hud/App.tsx")
            ),
            None
        );
        assert_eq!(
            sibling_directories(
                &repo_path("web/src/hud/App.tsx"),
                &repo_path("web/src/format.ts")
            ),
            None
        );
        assert_eq!(
            sibling_directories(
                &repo_path("web/src/hud/a.ts"),
                &repo_path("web/src/hud/b.ts")
            ),
            None
        );
    }

    #[test]
    fn catches_sibling_directory_cycle_without_file_cycle_and_ignores_type_only_and_tests() {
        let before = build_projection(&[
            (
                "web/src/hud/RepoPanel.tsx",
                "web/src/layers/collisions/Inspector.tsx",
                EdgeKind::Runtime,
            ),
            (
                "web/src/layers/markers/layer.ts",
                "web/src/hud/types.ts",
                EdgeKind::TypeOnly,
            ),
            (
                "web/src/layers/markers/layer.test.ts",
                "web/src/hud/hud-store.ts",
                EdgeKind::Runtime,
            ),
        ]);
        let after = build_projection(&[
            (
                "web/src/hud/RepoPanel.tsx",
                "web/src/layers/collisions/Inspector.tsx",
                EdgeKind::Runtime,
            ),
            (
                "web/src/layers/markers/layer.ts",
                "web/src/hud/hud-store.ts",
                EdgeKind::Runtime,
            ),
        ]);
        let cycles = introduced_directory_cycles(&before, &after);
        assert_eq!(cycles.len(), 1);
        assert_eq!(
            cycles[0].members,
            vec![repo_path("web/src/hud"), repo_path("web/src/layers")]
        );
        assert_eq!(
            cycles[0].trigger_from_directory,
            repo_path("web/src/layers")
        );
        assert_eq!(cycles[0].trigger_to_directory, repo_path("web/src/hud"));
        assert_eq!(
            cycles[0].trigger.from,
            repo_path("web/src/layers/markers/layer.ts")
        );
        assert_eq!(cycles[0].trigger.to, repo_path("web/src/hud/hud-store.ts"));
        assert_eq!(
            cycles[0].witness,
            vec![
                repo_path("web/src/layers"),
                repo_path("web/src/hud"),
                repo_path("web/src/layers"),
            ]
        );
    }

    #[test]
    fn respects_baseline_directory_cycle_debt_and_catches_expansion() {
        let before = build_projection(&[
            ("src/a/x.ts", "src/b/y.ts", EdgeKind::Runtime),
            ("src/b/z.ts", "src/a/w.ts", EdgeKind::Runtime),
        ]);
        let same_debt = build_projection(&[
            ("src/a/x.ts", "src/b/y.ts", EdgeKind::Runtime),
            ("src/b/z.ts", "src/a/w.ts", EdgeKind::Runtime),
            ("src/a/extra.ts", "src/b/other.ts", EdgeKind::Runtime),
        ]);
        assert!(introduced_directory_cycles(&before, &same_debt).is_empty());

        let expanded = build_projection(&[
            ("src/a/x.ts", "src/b/y.ts", EdgeKind::Runtime),
            ("src/b/z.ts", "src/a/w.ts", EdgeKind::Runtime),
            ("src/b/p.ts", "src/c/q.ts", EdgeKind::Runtime),
            ("src/c/r.ts", "src/a/s.ts", EdgeKind::Runtime),
        ]);
        let cycles = introduced_directory_cycles(&before, &expanded);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].member_count, 3);
        assert_eq!(
            cycles[0].members,
            vec![repo_path("src/a"), repo_path("src/b"), repo_path("src/c")]
        );
    }
}
