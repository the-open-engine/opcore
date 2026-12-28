//! Library access to the dependency graph that `sense --tree <REF> --edges --json` exports.
use std::{path::Path, time::Instant};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    cli::{SenseArgs, SenseAttempt, stable_report},
    engine::SenseEngine,
    model::{DedupLimitStage, SenseReport, SenseStatus},
};
use crate::{local::repository_fact_cache, source::git::GitRepository};

/// Confirmed local dependency graph of one immutable Git tree.
///
/// Fields match `after` in `opcore sense --tree <REF> --edges --json`: sorted `file_paths`, sorted
/// `edges`, explicit truncation markers, and the resolution `coverage` object.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyGraph {
    /// Repository-relative paths of every file in the graph.
    pub file_paths: Vec<String>,
    /// Uniquely confirmed local dependencies between those files.
    pub edges: Vec<DependencyGraphEdge>,
    /// Some file paths were dropped to stay within the assessment bound.
    pub files_truncated: bool,
    /// Some edges were dropped to stay within the assessment bound.
    pub edges_truncated: bool,
    /// Resolution coverage counts, as in the CLI's `after.coverage`.
    pub coverage: Map<String, Value>,
    /// Coverage is partial when resolution has gaps or duplicate analysis hit a resource limit.
    #[serde(skip_deserializing)]
    pub partial: bool,
}

/// One confirmed dependency from `source` to `target`.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DependencyGraphEdge {
    /// Repository-relative path of the dependent file.
    pub source: String,
    /// Repository-relative path of the file it depends on.
    pub target: String,
    /// How the dependency is used.
    pub kind: DependencyKind,
}

/// How a dependency is used. Structural edges are Rust module structure, never runtime cycles.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    /// Runtime imports or C include dependencies (C edges describe source inclusion).
    Runtime,
    /// Used only for types (for example a TypeScript `import type`).
    TypeOnly,
    /// Rust module structure (`mod`, `use`, `pub use`).
    Structural,
}

/// Builds the dependency graph of `tree` (any Git revision) in the repository at `repo`.
///
/// Reads only the immutable tree; never executes repository code, writes the repository, or
/// prints. Uses the repository's `.opcore.json` targets and the shared fact cache, like the CLI.
/// [`DependencyGraph::partial`] flags coverage gaps, including a limit reached solely in
/// duplicate analysis. That limit does not discard confirmed imports or change Sense checks.
/// Requires a Tokio runtime.
///
/// # Errors
///
/// Returns an error when the repository or revision cannot be read, the capture changes during
/// evaluation, or any part of the graph evaluation is incomplete.
pub async fn dependency_graph(repo: &Path, tree: &str) -> Result<DependencyGraph> {
    let report = tree_report(repo, tree).await?;
    if report.status == SenseStatus::Incomplete && !only_duplicate_limits(&report) {
        let reasons: Vec<_> = report
            .issues
            .iter()
            .map(|issue| issue.message.as_str())
            .collect();
        anyhow::bail!("dependency graph is incomplete: {}", reasons.join("; "));
    }
    let after = serde_json::to_value(&report.after).context("encode dependency graph")?;
    let mut graph: DependencyGraph =
        serde_json::from_value(after).context("dependency graph export is missing")?;
    graph.partial = matches!(
        report.status,
        SenseStatus::Partial | SenseStatus::Incomplete
    );
    Ok(graph)
}

// Fingerprint limits do not truncate dependency facts. Keep rejecting every other
// failure, including a mixed report, malformed evidence or a bounded graph export.
fn only_duplicate_limits(report: &SenseReport) -> bool {
    !report.issues.is_empty()
        && !report.dedup_coverage.after.malformed_evidence
        && report.after.interface_coverage.truncated_public_surfaces == 0
        && report.issues.iter().all(|issue| {
            matches!(
                issue.stage,
                Some(
                    DedupLimitStage::TokenRegionFileExtraction
                        | DedupLimitStage::CallableFileExtraction
                        | DedupLimitStage::CallableRequestCollection
                        | DedupLimitStage::TokenRegionRequestCollection
                )
            )
        })
}

/// Evaluates one immutable tree with its after graph attached. Human mode keeps it silent.
async fn tree_report(repo: &Path, tree: &str) -> Result<SenseReport> {
    let started = Instant::now();
    let args = SenseArgs {
        repo: repo.to_path_buf(),
        json: false,
        edges: true,
        advisory: true,
        allow_partial: true,
        allow_node_builtins: true,
        staged: false,
        hypothetical: None,
        workflow: None,
        tree: Some(tree.to_owned()),
        base: None,
    };
    let repository = GitRepository::discover(&args.repo).context("discover Git repository")?;
    let engine = SenseEngine::with_cache(repository_fact_cache(&repository));
    let attempt = SenseAttempt {
        hypothesis: None,
        policy: None,
        export_edges: true,
    };
    let output = stable_report(&args, &repository, &engine, attempt, started).await?;
    Ok(output.report)
}
