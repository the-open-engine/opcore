use serde::{Deserialize, Serialize};

use crate::{limits::MAX_ASSESSMENT_BYTES, path::RepoPath};

use super::model::{EdgeKind, Projection};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphExport {
    pub file_paths: Vec<RepoPath>,
    pub edges: Vec<GraphEdge>,
    pub files_truncated: bool,
    pub edges_truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct GraphEdge {
    pub source: RepoPath,
    pub target: RepoPath,
    pub kind: String,
}

impl GraphExport {
    pub(super) fn from_projection(projection: &Projection) -> Self {
        // Bound the export allocation before serializing the complete assessment.
        // The final renderer accounts for the surrounding report and timings too.
        let mut remaining = MAX_ASSESSMENT_BYTES;
        let file_paths = bounded_items(projection.nodes.iter().cloned(), &mut remaining);
        let mut edges = bounded_items(
            projection.edges.iter().map(|edge| GraphEdge {
                source: edge.from.clone(),
                target: edge.to.clone(),
                kind: match edge.kind {
                    EdgeKind::Runtime => "runtime",
                    EdgeKind::TypeOnly => "type_only",
                    EdgeKind::Structural => "structural",
                }
                .into(),
            }),
            &mut remaining,
        );
        edges.sort_unstable();
        Self {
            files_truncated: file_paths.len() < projection.nodes.len(),
            edges_truncated: edges.len() < projection.edges.len(),
            file_paths,
            edges,
        }
    }

    pub(super) fn truncated(&self) -> bool {
        self.files_truncated || self.edges_truncated
    }

    pub(super) fn shrink(&mut self) -> bool {
        if !self.edges.is_empty() {
            self.edges.truncate(self.edges.len() / 2);
            self.edges_truncated = true;
        } else if !self.file_paths.is_empty() {
            self.file_paths.truncate(self.file_paths.len() / 2);
            self.files_truncated = true;
        } else {
            return false;
        }
        true
    }
}

fn bounded_items<T: Serialize>(items: impl Iterator<Item = T>, remaining: &mut usize) -> Vec<T> {
    items
        .take_while(|item| {
            let Ok(bytes) = serde_json::to_vec(item) else {
                return false;
            };
            let Some(rest) = remaining.checked_sub(bytes.len().saturating_add(1)) else {
                return false;
            };
            *remaining = rest;
            true
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{path::MAX_REPOSITORY_PATH_BYTES, sense::model::DependencyEdge};

    #[test]
    fn item_budget_includes_escaped_bytes_and_accepts_exact_fit() {
        let items = ["a\"b", "c\\d"];
        let exact = items
            .iter()
            .map(|item| serde_json::to_vec(item).unwrap().len() + 1)
            .sum();
        assert_eq!(bounded_items(items.into_iter(), &mut { exact }), items);
        assert_eq!(
            bounded_items(items.into_iter(), &mut { exact - 1 }),
            [items[0]]
        );
    }

    #[test]
    fn export_allocation_is_bounded_before_final_rendering() {
        let mut projection = Projection::default();
        let target = RepoPath::from_protocol("target.ts").unwrap();
        for index in 0..2_100 {
            let mut path = format!("{index:04}").into_bytes();
            path.resize(MAX_REPOSITORY_PATH_BYTES, b'x');
            projection.edges.insert(DependencyEdge {
                from: RepoPath::new(path).unwrap(),
                to: target.clone(),
                kind: EdgeKind::Runtime,
            });
        }
        let mut export = GraphExport::from_projection(&projection);
        assert!(export.edges_truncated);
        assert!(!export.files_truncated);
        assert!(export.edges.len() < projection.edges.len());
        assert!(serde_json::to_vec(&export.edges).unwrap().len() <= MAX_ASSESSMENT_BYTES);
        while export.shrink() {}
        assert!(export.edges.is_empty());
        assert!(export.edges_truncated);
    }

    #[test]
    fn kinds_sort_lexically_and_file_overflow_is_explicit() {
        let path = RepoPath::from_protocol("a.ts").unwrap();
        let mut projection = Projection::default();
        for kind in [EdgeKind::TypeOnly, EdgeKind::Structural, EdgeKind::Runtime] {
            projection.edges.insert(DependencyEdge {
                from: path.clone(),
                to: path.clone(),
                kind,
            });
        }
        let export = GraphExport::from_projection(&projection);
        assert_eq!(
            export
                .edges
                .iter()
                .map(|edge| edge.kind.as_str())
                .collect::<Vec<_>>(),
            ["runtime", "structural", "type_only"]
        );
        for index in 0..2_100 {
            let mut bytes = format!("{index:04}").into_bytes();
            bytes.resize(MAX_REPOSITORY_PATH_BYTES, b'x');
            projection.nodes.insert(RepoPath::new(bytes).unwrap());
        }
        let mut export = GraphExport::from_projection(&projection);
        assert!(export.files_truncated);
        while export.shrink() {}
        assert!(export.file_paths.is_empty());
        assert!(export.files_truncated);
    }
}
