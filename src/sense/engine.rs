use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use rayon::prelude::*;

use crate::{
    analysis::AnalysisError,
    cache::{FactCache, MemoryFactCache, metadata_delta},
    cancel::CancelToken,
    facts,
    identity::{ContentId, FileFactKey, hash_domain},
    limits::{MAX_SENSE_FINDINGS, MIN_DEDUP_CALLABLE_TOKENS, MIN_DEDUP_REGION_TOKENS, RuleLimits},
    model::{
        CacheMetadata, DependencyExtractionStatus, DependencyFacts, FileFacts, ProviderMetadata,
        SourceFile,
    },
    parallel::worker_pool,
    path::RepoPath,
    source::snapshot::SourceSnapshot,
};

use super::{
    dedup::{self, DedupInputs, FactKeyLookup},
    directory_cycles,
    drag::{self, DragInputs},
    graph::{canonicalize, introduced_cycles, path_continuity},
    metrics,
    model::{
        DedupCoverage, DocumentationCoverage, EdgeKind, EffectiveSensePolicy, GraphViewSummary,
        InterfaceFinding, IntroducedCycle, IntroducedDirectoryCycle, IntroducedDuplicate,
        Projection, ResolutionGapEvidence, SenseIssue, SenseObservations, SenseReport, SenseStatus,
        SenseTiming,
    },
    resolver,
};

const PARALLEL_FILE_THRESHOLD: usize = 8;

#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "SenseOptions exposes independent opt-in policy toggles"
)]
pub struct SenseOptions {
    pub c_include_paths: Vec<RepoPath>,
    pub rules: crate::policy::RulePolicies,
    pub include_edges: bool,
    pub limits: RuleLimits,
    pub high_impact_threshold: usize,
    pub important_max_file_lines: usize,
    pub max_growing_file_lines: usize,
    pub max_directory_files: usize,
    pub important_max_dependency_targets: usize,
    pub max_reachable_dependents: crate::policy::ReachableLimit,
    pub reachable_dependents_overrides: Vec<crate::policy::ReachableOverride>,
    pub block_structural_cycles: bool,
    pub block_directory_cycles: bool,
    pub minimum_identical_bytes: usize,
    pub max_dependency_targets: usize,
    pub max_edge_selectors: usize,
    pub max_module_exports: usize,
    pub max_shape_members: usize,
    pub max_document_lines: usize,
    pub max_root_instruction_lines: usize,
    pub max_bindings_per_document: usize,
    pub block_introduced_gaps: bool,
}

impl Default for SenseOptions {
    fn default() -> Self {
        Self {
            rules: crate::policy::RulePolicies::default(),
            c_include_paths: Vec::new(),
            include_edges: false,
            limits: RuleLimits::default(),
            high_impact_threshold: 10,
            important_max_file_lines: 0,
            max_growing_file_lines: 0,
            max_directory_files: 0,
            important_max_dependency_targets: 0,
            max_reachable_dependents: crate::policy::ReachableLimit::default(),
            reachable_dependents_overrides: Vec::new(),
            block_structural_cycles: false,
            block_directory_cycles: false,
            minimum_identical_bytes: 256,
            max_dependency_targets: 20,
            max_edge_selectors: 8,
            max_module_exports: 20,
            max_shape_members: 20,
            max_document_lines: 0,
            max_root_instruction_lines: 0,
            max_bindings_per_document: 0,
            block_introduced_gaps: false,
        }
    }
}

pub struct SenseRequest {
    pub before: Arc<SourceSnapshot>,
    pub after: Arc<SourceSnapshot>,
    pub changed_paths: BTreeSet<RepoPath>,
    pub path_continuity: BTreeMap<RepoPath, RepoPath>,
    pub before_unsupported_files: usize,
    pub after_unsupported_files: usize,
    pub unsupported_changed_files: usize,
    pub dependency_metadata_changed_files: usize,
    pub go_modules: GoModuleViews,
    pub valid_as_of: String,
    pub options: SenseOptions,
}

#[derive(Clone, Debug, Default)]
pub struct GoModuleViews {
    pub before: BTreeMap<RepoPath, Arc<[u8]>>,
    pub after: BTreeMap<RepoPath, Arc<[u8]>>,
}

pub struct SenseEngine {
    cache: Arc<dyn FactCache>,
}

impl Default for SenseEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SenseEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: Arc::new(MemoryFactCache::new()),
        }
    }

    #[must_use]
    pub fn with_cache(cache: Arc<dyn FactCache>) -> Self {
        Self { cache }
    }

    /// Evaluates a request-local dependency projection and comparison.
    ///
    /// # Errors
    ///
    /// Returns an error when fact analysis, deterministic cache publication, or worker execution
    /// fails.
    pub async fn evaluate(
        &self,
        request: SenseRequest,
        cancel: CancelToken,
    ) -> anyhow::Result<SenseReport> {
        let cache = Arc::clone(&self.cache);
        tokio::task::spawn_blocking(move || evaluate_blocking(request, cache.as_ref(), &cancel))
            .await?
    }
}

fn evaluate_blocking(
    request: SenseRequest,
    cache: &dyn FactCache,
    cancel: &CancelToken,
) -> anyhow::Result<SenseReport> {
    let started = Instant::now();
    let parser_options = serde_json::to_vec(&request.options.limits)?;
    let unique_files = unique_files(&request.before, &request.after, &parser_options);
    let unique_source_bytes = unique_files
        .files
        .values()
        .map(|file| file.bytes.len())
        .sum::<usize>();
    let unique_files_analyzed = unique_files.files.len();
    let cache_before = cache.metadata();

    let facts_started = Instant::now();
    let file_facts = load_facts(
        unique_files.files,
        &request.options.limits,
        &parser_options,
        cache,
        cancel,
    )?;
    let facts_us = elapsed_us(facts_started.elapsed());

    let graph = evaluate_graph(
        &request,
        &file_facts,
        &unique_files.fact_keys,
        &parser_options,
    );
    Ok(build_report(
        request,
        graph,
        &EvaluationContext {
            started,
            cache_before,
            facts_us,
            unique_files_analyzed,
            unique_source_bytes,
        },
        cache.metadata(),
    ))
}

struct EvaluationContext {
    started: Instant,
    cache_before: CacheMetadata,
    facts_us: u64,
    unique_files_analyzed: usize,
    unique_source_bytes: usize,
}

fn build_report(
    request: SenseRequest,
    graph: GraphEvaluation,
    context: &EvaluationContext,
    cache_after: CacheMetadata,
) -> SenseReport {
    let timing = report_timing(&graph, context);
    let GraphEvaluation {
        before_projection,
        after_projection,
        introduced_cycles,
        introduced_directory_cycles,
        introduced_duplicates,
        interface_findings,
        introduced_resolution_gaps,
        resolution_gaps_truncated,
        findings_truncated,
        dedup_coverage,
        dedup_issues,
        observations,
        ..
    } = graph;
    let truncation = ReportTruncation {
        findings: findings_truncated,
        observations: observations.truncated,
        impact: observations.impact_truncated,
        resolution_gaps: resolution_gaps_truncated,
    };
    let status = sense_status(StatusInputs {
        before: &before_projection,
        after: &after_projection,
        has_findings: !introduced_cycles.is_empty()
            || !introduced_directory_cycles.is_empty()
            || !introduced_duplicates.is_empty()
            || !interface_findings.is_empty()
            || !introduced_resolution_gaps.is_empty(),
        truncation,
        dedup: &dedup_coverage,
    });
    let before = graph_summary(
        &request.before,
        &request.go_modules.before,
        before_projection,
        false,
    );
    let after = graph_summary(
        &request.after,
        &request.go_modules.after,
        after_projection,
        request.options.include_edges,
    );
    let mut issues = report_issues(IssueInputs {
        truncation,
        dedup: &dedup_coverage,
        dedup_issues: &dedup_issues,
        before: &before,
        after: &after,
    });

    let mut report = SenseReport {
        warnings: Vec::new(),
        status: export_status(status, &after, &mut issues),
        issues,
        introduced_cycles,
        introduced_directory_cycles,
        introduced_duplicates,
        interface_findings,
        introduced_resolution_gaps,
        documentation_requirements: Vec::new(),
        findings_truncated,
        dedup_coverage,
        documentation_coverage: DocumentationCoverage::default(),
        observations,
        effective_policy: effective_policy(&request.options, request.after.len()),
        before,
        after,
        changed_files: request
            .changed_paths
            .len()
            .saturating_add(request.unsupported_changed_files)
            .saturating_add(request.dependency_metadata_changed_files),
        valid_as_of: request.valid_as_of,
        provider: ProviderMetadata::default(),
        timing,
        cache: metadata_delta(&context.cache_before, cache_after),
    };
    super::rules::apply(&mut report);
    report.timing.total_us = elapsed_us(context.started.elapsed());
    report
}

fn report_timing(graph: &GraphEvaluation, context: &EvaluationContext) -> SenseTiming {
    SenseTiming {
        facts_us: context.facts_us,
        resolution_us: graph.resolution_us,
        cycles_us: graph.cycles_us,
        observations_us: graph.observations_us,
        dedup_us: graph.dedup_us,
        unique_files_analyzed: context.unique_files_analyzed,
        unique_source_bytes: context.unique_source_bytes,
        ..SenseTiming::default()
    }
}

fn export_status(
    status: SenseStatus,
    after: &GraphViewSummary,
    issues: &mut Vec<SenseIssue>,
) -> SenseStatus {
    if after
        .graph
        .as_ref()
        .is_some_and(super::export::GraphExport::truncated)
    {
        issues.push(SenseIssue::new(
            "output_truncated",
            "sense graph exceeded the output byte bound",
        ));
        SenseStatus::Incomplete
    } else {
        status
    }
}

struct GraphEvaluation {
    before_projection: Projection,
    after_projection: Projection,
    introduced_cycles: Vec<IntroducedCycle>,
    introduced_directory_cycles: Vec<IntroducedDirectoryCycle>,
    introduced_duplicates: Vec<IntroducedDuplicate>,
    interface_findings: Vec<InterfaceFinding>,
    introduced_resolution_gaps: Vec<ResolutionGapEvidence>,
    resolution_gaps_truncated: bool,
    findings_truncated: bool,
    dedup_coverage: DedupCoverage,
    dedup_issues: Vec<SenseIssue>,
    observations: SenseObservations,
    resolution_us: u64,
    cycles_us: u64,
    observations_us: u64,
    dedup_us: u64,
}

fn evaluate_graph(
    request: &SenseRequest,
    file_facts: &facts::FactMap,
    fact_keys: &FactKeyLookup,
    parser_options: &[u8],
) -> GraphEvaluation {
    let resolution_started = Instant::now();
    let (mut before_projection, mut after_projection, logical_changed_paths) =
        resolver::project_pair(resolver::PairInput {
            before: &request.before,
            after: &request.after,
            file_facts,
            parser_options,
            interface_paths: &request.changed_paths,
            go_modules: &request.go_modules,
            c_include_paths: &request.options.c_include_paths,
        });
    add_unsupported_coverage(&mut before_projection, request.before_unsupported_files);
    add_unsupported_coverage(&mut after_projection, request.after_unsupported_files);
    let resolution_us = elapsed_us(resolution_started.elapsed());
    let views_match = request.before.id() == request.after.id()
        && request.go_modules.before == request.go_modules.after;
    let continuity = if views_match {
        BTreeMap::new()
    } else {
        path_continuity(&request.before, &request.after, &request.path_continuity)
    };
    let cycles_started = Instant::now();
    let canonical_before =
        (!continuity.is_empty()).then(|| canonicalize(&before_projection, &continuity));
    let comparison_before = canonical_before.as_ref().unwrap_or(&before_projection);
    let (introduced_cycles, introduced_directory_cycles, directory_cycle_budget, cycles_truncated) =
        collect_cycles(
            views_match,
            request,
            &before_projection,
            comparison_before,
            &after_projection,
        );
    let cycles_us = elapsed_us(cycles_started.elapsed());
    let observations_started = Instant::now();
    let metrics = collect_metrics(
        request,
        comparison_before,
        &after_projection,
        &logical_changed_paths,
        &continuity,
    );
    let observations_us = elapsed_us(observations_started.elapsed());
    let dedup_started = Instant::now();
    let mut dedup = dedup::introduced_duplicates(DedupInputs {
        rules: &request.options.rules,
        before: &request.before,
        after: &request.after,
        file_facts,
        fact_keys,
        changed_paths: &request.changed_paths,
        continuity: &continuity,
        minimum_identical_bytes: request.options.minimum_identical_bytes,
        finding_limit: directory_cycle_budget.saturating_sub(introduced_directory_cycles.len()),
    });
    let dedup_us = elapsed_us(dedup_started.elapsed());
    let mut interface_findings = metrics.interface_findings;
    let interface_count = interface_findings.len();
    let interface_budget = directory_cycle_budget
        .saturating_sub(introduced_directory_cycles.len())
        .saturating_sub(dedup.findings.len());
    interface_findings.truncate(interface_budget);
    let gap_budget = interface_budget.saturating_sub(interface_findings.len());
    let (introduced_resolution_gaps, gap_count, resolution_gaps_truncated) =
        collect_introduced_gaps(
            views_match,
            request,
            comparison_before,
            &after_projection,
            gap_budget,
        );
    let findings_truncated = cycles_truncated
        || dedup.findings_truncated
        || interface_count > interface_budget
        || gap_count > gap_budget;
    GraphEvaluation {
        before_projection,
        after_projection,
        introduced_cycles,
        introduced_directory_cycles,
        introduced_duplicates: std::mem::take(&mut dedup.findings),
        interface_findings,
        introduced_resolution_gaps,
        resolution_gaps_truncated,
        findings_truncated,
        dedup_coverage: dedup.coverage,
        dedup_issues: dedup.issues,
        observations: metrics.observations,
        resolution_us,
        cycles_us,
        observations_us,
        dedup_us,
    }
}

fn collect_cycles(
    views_match: bool,
    request: &SenseRequest,
    before: &Projection,
    comparison_before: &Projection,
    after: &Projection,
) -> (
    Vec<IntroducedCycle>,
    Vec<IntroducedDirectoryCycle>,
    usize,
    bool,
) {
    let mut cycles = if views_match {
        Vec::new()
    } else {
        introduced_cycles(
            comparison_before,
            after,
            request.options.block_structural_cycles,
        )
    };
    cycles.retain(|cycle| {
        let code = if cycle.trigger.kind == EdgeKind::Structural {
            "sense.structural_cycle"
        } else {
            "sense.runtime_cycle"
        };
        request.options.rules.includes(code, &cycle.trigger.from)
    });
    let cycle_count = cycles.len();
    cycles.truncate(MAX_SENSE_FINDINGS);
    let mut dir_cycles = collect_directory_cycles(views_match, request, before, after);
    dir_cycles.retain(|cycle| {
        request
            .options
            .rules
            .includes("sense.directory_cycle", &cycle.trigger.from)
    });
    let dir_cycle_count = dir_cycles.len();
    let dir_cycle_budget = MAX_SENSE_FINDINGS.saturating_sub(cycles.len());
    dir_cycles.truncate(dir_cycle_budget);
    let truncated = cycle_count > MAX_SENSE_FINDINGS || dir_cycle_count > dir_cycle_budget;
    (cycles, dir_cycles, dir_cycle_budget, truncated)
}

fn collect_directory_cycles(
    views_match: bool,
    request: &SenseRequest,
    before: &Projection,
    after: &Projection,
) -> Vec<IntroducedDirectoryCycle> {
    if views_match || !request.options.block_directory_cycles {
        return Vec::new();
    }
    directory_cycles::introduced_directory_cycles(before, after)
}

fn collect_introduced_gaps(
    views_match: bool,
    request: &SenseRequest,
    before: &Projection,
    after: &Projection,
    budget: usize,
) -> (Vec<ResolutionGapEvidence>, usize, bool) {
    if views_match || !request.options.block_introduced_gaps {
        return (Vec::new(), 0, false);
    }
    let truncated = before.actionable_gaps_truncated || after.actionable_gaps_truncated;
    let mut introduced = after
        .actionable_gaps
        .difference(&before.actionable_gaps)
        .filter(|gap| {
            request
                .options
                .rules
                .includes("sense.coverage.introduced_gap", &gap.path)
        })
        .cloned()
        .collect::<Vec<_>>();
    let total = introduced.len();
    introduced.truncate(budget);
    (introduced, total, truncated)
}

fn collect_metrics(
    request: &SenseRequest,
    before: &Projection,
    after: &Projection,
    changed_paths: &BTreeSet<RepoPath>,
    continuity: &BTreeMap<RepoPath, RepoPath>,
) -> metrics::MetricResults {
    let mut results = metrics::collect(metrics::MetricInputs {
        before,
        after,
        changed_paths,
        continuity,
        high_impact_threshold: request.options.high_impact_threshold,
        max_dependency_targets: request.options.max_dependency_targets,
        max_edge_selectors: request.options.max_edge_selectors,
        max_module_exports: request.options.max_module_exports,
        max_shape_members: request.options.max_shape_members,
    });
    if request.before.id() != request.after.id()
        || request.go_modules.before != request.go_modules.after
    {
        let drag = drag::collect(DragInputs {
            before,
            after,
            before_snapshot: &request.before,
            after_snapshot: &request.after,
            changed_paths,
            continuity,
            important_fan_in: request.options.high_impact_threshold,
            important_max_file_lines: request.options.important_max_file_lines,
            max_growing_file_lines: request.options.max_growing_file_lines,
            max_directory_files: request.options.max_directory_files,
            important_max_dependency_targets: request.options.important_max_dependency_targets,
            max_reachable_dependents: request
                .options
                .max_reachable_dependents
                .resolve(request.after.len()),
            reachable_dependents_overrides: &request.options.reachable_dependents_overrides,
        });
        results.observations.impact_truncated |= drag.impact_truncated;
        results.interface_findings.extend(drag.findings);
        results.interface_findings.sort();
    }
    results
        .interface_findings
        .retain(|finding| request.options.rules.includes(&finding.code, &finding.path));
    super::rules::suppress_redundant_interfaces(
        &mut results.interface_findings,
        &request.options.rules,
    );
    results
}

fn add_unsupported_coverage(projection: &mut Projection, files: usize) {
    projection.coverage.files = projection.coverage.files.saturating_add(files);
    projection.coverage.unsupported_files =
        projection.coverage.unsupported_files.saturating_add(files);
    projection.interface_coverage.files = projection.interface_coverage.files.saturating_add(files);
    projection.interface_coverage.unsupported_files = projection
        .interface_coverage
        .unsupported_files
        .saturating_add(files);
}

#[derive(Clone, Copy)]
struct IssueInputs<'a> {
    truncation: ReportTruncation,
    dedup: &'a DedupCoverage,
    dedup_issues: &'a [SenseIssue],
    before: &'a GraphViewSummary,
    after: &'a GraphViewSummary,
}

fn report_issues(inputs: IssueInputs<'_>) -> Vec<SenseIssue> {
    let mut issues = Vec::new();
    if inputs.truncation.findings {
        issues.push(SenseIssue::new(
            "findings_truncated",
            "sense findings exceeded the report bound",
        ));
    }
    if inputs.truncation.observations {
        issues.push(SenseIssue::new(
            "observations_truncated",
            "sense observations exceeded the report bound",
        ));
    }
    if inputs.truncation.impact {
        issues.push(SenseIssue::new(
            "impact_truncated",
            "reverse-impact traversal reached its request-wide edge-visit bound",
        ));
    }
    if inputs.truncation.resolution_gaps {
        issues.push(SenseIssue::new(
            "resolution_gaps_truncated",
            "actionable resolution gaps exceeded the request comparison bound",
        ));
    }
    if incomplete_summary(inputs.before) || incomplete_summary(inputs.after) {
        issues.push(SenseIssue::new(
            "graph_truncated",
            "dependency/interface facts or confirmed edges/selectors exceeded a resource bound",
        ));
    }
    if incomplete_dedup(inputs.dedup) {
        if inputs.dedup_issues.is_empty() {
            issues.push(SenseIssue::new(
                "dedup_truncated",
                "duplicate fingerprint extraction, request collection, or exact comparison exceeded a resource bound",
            ));
        } else {
            issues.extend_from_slice(inputs.dedup_issues);
        }
    }
    issues
}

fn incomplete_summary(summary: &GraphViewSummary) -> bool {
    summary.coverage.truncated_files > 0
        || summary.coverage.configuration_errors > 0
        || summary.coverage.edges_truncated
        || summary.interface_coverage.truncated_files > 0
        || summary.interface_coverage.selectors_truncated
}

struct UniqueFiles {
    files: BTreeMap<FileFactKey, SourceFile>,
    fact_keys: FactKeyLookup,
}

fn unique_files(
    before: &SourceSnapshot,
    after: &SourceSnapshot,
    parser_options: &[u8],
) -> UniqueFiles {
    let mut files = BTreeMap::new();
    let mut fact_keys = FactKeyLookup::new();
    for file in before.files().chain(after.files()) {
        let key = facts::key(file, parser_options);
        files.insert(key, file.clone());
        fact_keys
            .entry(file.content_id)
            .or_default()
            .insert(file.language_mode.clone(), key);
    }
    UniqueFiles { files, fact_keys }
}

fn load_facts(
    files: BTreeMap<FileFactKey, SourceFile>,
    limits: &RuleLimits,
    parser_options: &[u8],
    cache: &dyn FactCache,
    cancel: &CancelToken,
) -> anyhow::Result<facts::FactMap> {
    let files = files.into_iter().collect::<Vec<_>>();
    let load = |(key, file): (FileFactKey, SourceFile)| {
        let facts = match facts::load(&file, limits, parser_options, cache, cancel) {
            Ok(facts) => facts,
            Err(AnalysisError::Unsupported(_)) => Arc::new(unsupported_facts()),
            Err(error) => return Err(anyhow::Error::new(error)),
        };
        Ok((key, facts))
    };
    let loaded = if files.len() < PARALLEL_FILE_THRESHOLD {
        files.into_iter().map(load).collect::<Vec<_>>()
    } else {
        match worker_pool() {
            Some(pool) => pool.install(|| files.into_par_iter().map(load).collect()),
            None => files.into_iter().map(load).collect(),
        }
    };
    loaded.into_iter().collect()
}

fn unsupported_facts() -> FileFacts {
    FileFacts {
        dependencies: DependencyFacts {
            status: DependencyExtractionStatus::Unsupported,
            ..DependencyFacts::default()
        },
        ..FileFacts::default()
    }
}

fn graph_summary(
    snapshot: &SourceSnapshot,
    module_files: &BTreeMap<RepoPath, Arc<[u8]>>,
    projection: Projection,
    include_edges: bool,
) -> GraphViewSummary {
    let runtime_edges = projection.runtime_edges().count();
    let structural_edges = projection
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Structural)
        .count();
    let interface_edges = projection.interface_edges.len();
    GraphViewSummary {
        graph: include_edges.then(|| super::export::GraphExport::from_projection(&projection)),
        view_id: graph_view_id(snapshot, module_files),
        files: projection.coverage.files,
        runtime_edges,
        type_only_edges: projection
            .edges
            .len()
            .saturating_sub(runtime_edges)
            .saturating_sub(structural_edges),
        structural_edges,
        coverage: projection.coverage,
        resolution_gaps: projection.resolution_gaps.into_iter().collect(),
        resolution_gaps_truncated: projection.resolution_gaps_truncated,
        interface_edges,
        interface_coverage: projection.interface_coverage,
    }
}

fn graph_view_id(
    snapshot: &SourceSnapshot,
    module_files: &BTreeMap<RepoPath, Arc<[u8]>>,
) -> String {
    if module_files.is_empty() {
        return snapshot.id().hex();
    }
    let mut manifest = Vec::new();
    for (path, bytes) in module_files {
        manifest.extend_from_slice(&(path.as_bytes().len() as u64).to_be_bytes());
        manifest.extend_from_slice(path.as_bytes());
        manifest.extend_from_slice(ContentId::of(bytes).as_bytes());
    }
    hex::encode(hash_domain(
        "sense-graph-view/v1",
        &[snapshot.id().hex().as_bytes(), &manifest],
    ))
}

#[derive(Clone, Copy)]
struct StatusInputs<'a> {
    before: &'a Projection,
    after: &'a Projection,
    has_findings: bool,
    truncation: ReportTruncation,
    dedup: &'a DedupCoverage,
}

#[derive(Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag tracks an independent bounded truncation stage"
)]
struct ReportTruncation {
    findings: bool,
    observations: bool,
    impact: bool,
    resolution_gaps: bool,
}

fn sense_status(inputs: StatusInputs<'_>) -> SenseStatus {
    if status_incomplete(&inputs) {
        SenseStatus::Incomplete
    } else if status_partial(&inputs) {
        SenseStatus::Partial
    } else if inputs.has_findings {
        SenseStatus::Findings
    } else {
        SenseStatus::Clean
    }
}

fn status_incomplete(inputs: &StatusInputs<'_>) -> bool {
    inputs.truncation.findings
        || inputs.truncation.observations
        || inputs.truncation.resolution_gaps
        || incomplete_coverage(inputs.before)
        || incomplete_coverage(inputs.after)
        || incomplete_dedup(inputs.dedup)
}

fn status_partial(inputs: &StatusInputs<'_>) -> bool {
    inputs.truncation.impact
        || partial_coverage(inputs.before)
        || partial_coverage(inputs.after)
        || partial_dedup(inputs.dedup)
}

fn incomplete_dedup(coverage: &DedupCoverage) -> bool {
    coverage.before.truncated_files > 0
        || coverage.after.truncated_files > 0
        || coverage.before.request_truncated
        || coverage.after.request_truncated
        || coverage.before.malformed_evidence
        || coverage.after.malformed_evidence
}

fn partial_dedup(coverage: &DedupCoverage) -> bool {
    coverage.before.unsupported_files > 0
        || coverage.after.unsupported_files > 0
        || coverage.before.parser_failed_files > 0
        || coverage.after.parser_failed_files > 0
}

fn incomplete_coverage(projection: &Projection) -> bool {
    projection.coverage.truncated_files > 0
        || projection.coverage.configuration_errors > 0
        || projection.coverage.edges_truncated
        || projection.interface_coverage.truncated_files > 0
        || projection.interface_coverage.truncated_public_surfaces > 0
        || projection.interface_coverage.selectors_truncated
}

fn partial_coverage(projection: &Projection) -> bool {
    let coverage = &projection.coverage;
    coverage.unsupported_files > 0
        || coverage.parser_failed_files > 0
        || coverage.node_builtin_references > 0
        || coverage.external_references > 0
        || coverage.ambiguous_references > 0
        || coverage.unresolved_references > 0
        || coverage.unsupported_dynamic_references > 0
        || partial_interface_coverage(projection)
}

fn partial_interface_coverage(projection: &Projection) -> bool {
    projection.interface_coverage.partial_files > 0
        || projection.interface_coverage.unsupported_files > 0
        || projection.interface_coverage.parser_failed_files > 0
        || projection.interface_coverage.partial_public_surfaces > 0
        || projection.interface_coverage.unsupported_public_surfaces > 0
}

pub(super) fn effective_policy(options: &SenseOptions, files: usize) -> EffectiveSensePolicy {
    EffectiveSensePolicy {
        c_include_paths: options.c_include_paths.clone(),
        rules: options.rules.clone(),
        minimum_identical_bytes: options.minimum_identical_bytes,
        minimum_callable_tokens: MIN_DEDUP_CALLABLE_TOKENS,
        minimum_region_tokens: MIN_DEDUP_REGION_TOKENS,
        max_dependency_targets: options.max_dependency_targets,
        max_edge_selectors: options.max_edge_selectors,
        max_module_exports: options.max_module_exports,
        max_shape_members: options.max_shape_members,
        important_fan_in: options.high_impact_threshold,
        important_max_file_lines: options.important_max_file_lines,
        max_growing_file_lines: options.max_growing_file_lines,
        max_directory_files: options.max_directory_files,
        important_max_dependency_targets: options.important_max_dependency_targets,
        max_reachable_dependents: options.max_reachable_dependents.resolve(files),
        reachable_dependents_overrides: options
            .reachable_dependents_overrides
            .iter()
            .map(|entry| crate::policy::ReachableOverride {
                path: entry.path.clone(),
                max_reachable_dependents: crate::policy::ReachableLimit::Fixed(
                    entry.max_reachable_dependents.resolve(files),
                ),
            })
            .collect(),
        block_structural_cycles: options.block_structural_cycles,
        block_directory_cycles: options.block_directory_cycles,
        max_document_lines: options.max_document_lines,
        max_root_instruction_lines: options.max_root_instruction_lines,
        max_bindings_per_document: options.max_bindings_per_document,
        block_introduced_gaps: options.block_introduced_gaps,
        documentation_registry: crate::documentation::DOCUMENTATION_REGISTRY_PATH.into(),
        excluded_paths: Vec::new(),
    }
}

fn elapsed_us(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Language;

    fn source(path: &str, source: &str) -> SourceFile {
        SourceFile::new(
            RepoPath::from_protocol(path).unwrap(),
            source.as_bytes(),
            Language::TypeScript,
            "typescript".into(),
        )
    }

    fn request(
        before: Arc<SourceSnapshot>,
        after: Arc<SourceSnapshot>,
        changed_paths: impl IntoIterator<Item = &'static str>,
    ) -> SenseRequest {
        SenseRequest {
            before,
            after,
            changed_paths: changed_paths
                .into_iter()
                .map(|path| RepoPath::from_protocol(path).unwrap())
                .collect(),
            path_continuity: BTreeMap::new(),
            before_unsupported_files: 0,
            after_unsupported_files: 0,
            unsupported_changed_files: 0,
            dependency_metadata_changed_files: 0,
            go_modules: GoModuleViews::default(),
            valid_as_of: "test".into(),
            options: SenseOptions::default(),
        }
    }

    #[tokio::test]
    async fn reports_only_an_introduced_runtime_cycle_as_a_finding() {
        let before = Arc::new(SourceSnapshot::new([
            source("a.ts", "import './b';\n"),
            source("b.ts", "export const b = 1;\n"),
        ]));
        let after = Arc::new(SourceSnapshot::new([
            source("a.ts", "import './b';\n"),
            source("b.ts", "import './a';\nexport const b = 1;\n"),
        ]));
        let report = SenseEngine::new()
            .evaluate(request(before, after, ["b.ts"]), CancelToken::new())
            .await
            .unwrap();

        assert_eq!(report.status, SenseStatus::Findings);
        assert_eq!(report.introduced_cycles.len(), 1);
        assert_eq!(report.introduced_cycles[0].member_count, 2);
        assert_eq!(report.cache.misses, 3);
    }

    #[tokio::test]
    async fn type_only_cycle_is_nonblocking() {
        let empty = Arc::new(SourceSnapshot::new([]));
        let after = Arc::new(SourceSnapshot::new([
            source("a.ts", "import type { B } from './b';\n"),
            source("b.ts", "import type { A } from './a';\n"),
        ]));
        let report = SenseEngine::new()
            .evaluate(request(empty, after, ["a.ts", "b.ts"]), CancelToken::new())
            .await
            .unwrap();

        assert_eq!(report.status, SenseStatus::Clean);
        assert!(report.introduced_cycles.is_empty());
        assert_eq!(report.after.type_only_edges, 2);
    }
}
