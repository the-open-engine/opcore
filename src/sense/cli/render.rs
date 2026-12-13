use std::fmt::Write as _;

use crate::{limits::MAX_OBSERVATION_PATHS, path::RepoPath};

use super::super::model::{
    DuplicateKind, FingerprintCoverage, GraphViewSummary, InterfaceCoverage, ResolutionGapKind,
    SenseReport, SenseStatus,
};
use super::partial_only_for_node_builtins;

pub(super) fn human_output(report: &SenseReport) -> String {
    let mut output = String::new();
    let milliseconds = report.timing.total_us / 1_000;
    let fractional_ms = report.timing.total_us % 1_000;
    let _ = writeln!(
        output,
        concat!(
            "opcore sense: {:?} ({} cycles, {} duplicates, ",
            "{} interface findings, {} documentation requirements, {} changed, ",
            "{} files, {} runtime edges, {} structural edges, {}.{:03} ms)"
        ),
        report.status,
        report
            .introduced_cycles
            .len()
            .saturating_add(report.introduced_directory_cycles.len()),
        report.introduced_duplicates.len(),
        report.interface_findings.len(),
        report.documentation_requirements.len(),
        report.changed_files,
        report.after.files,
        report.after.runtime_edges,
        report.after.structural_edges,
        milliseconds,
        fractional_ms,
    );
    append_cycles(&mut output, report);
    append_interfaces(&mut output, report);
    append_introduced_gaps(&mut output, report);
    append_documentation(&mut output, report);
    for item in &report.observations.high_impact_changes {
        let _ = writeln!(
            output,
            "impact: {} has {} confirmed direct dependents",
            item.path, item.confirmed_direct_dependents
        );
    }
    append_duplicates(&mut output, report);
    for hint in crate::hooks::remediation::sense_hints(report) {
        let _ = writeln!(output, "{hint}");
    }
    append_issues(&mut output, report);
    append_coverage(&mut output, report);
    output
}

fn append_interfaces(output: &mut String, report: &SenseReport) {
    for finding in &report.interface_findings {
        let target = finding
            .target
            .as_ref()
            .map_or_else(String::new, |target| format!(" toward {target}"));
        let entity = finding
            .entity
            .as_ref()
            .map_or_else(String::new, |entity| format!(" [{entity}]"));
        let _ = writeln!(
            output,
            "interface: {} has {} {} (was {}; limit {}){}{}",
            finding.path,
            finding.after,
            finding.metric,
            finding.before,
            finding.limit,
            target,
            entity,
        );
    }
}

fn append_introduced_gaps(output: &mut String, report: &SenseReport) {
    for gap in &report.introduced_resolution_gaps {
        let _ = writeln!(
            output,
            "coverage gap: {} introduces {} {:?} [sense.coverage.introduced_gap]",
            gap.path,
            resolution_gap_label(gap.kind),
            gap.specifier,
        );
    }
}

fn append_documentation(output: &mut String, report: &SenseReport) {
    for requirement in &report.documentation_requirements {
        let detail = match (requirement.before, requirement.after, requirement.limit) {
            (Some(before), Some(after), Some(limit)) => {
                format!(" ({after} vs limit {limit}; was {before})")
            }
            _ => requirement
                .document
                .as_ref()
                .map_or_else(String::new, |document| format!(" ({document})")),
        };
        let _ = writeln!(
            output,
            "documentation: {}: {}{} [{}]",
            requirement.path,
            documentation_message(&requirement.code),
            detail,
            requirement.code,
        );
    }
    if report.documentation_coverage.public_surface_candidates > 0 {
        let _ = writeln!(
            output,
            concat!(
                "documentation public-surface coverage: {}/{} bound important changed Python ",
                "sources authoritative; {} unavailable"
            ),
            report.documentation_coverage.authoritative_public_surfaces,
            report.documentation_coverage.public_surface_candidates,
            report.documentation_coverage.unavailable_public_surfaces,
        );
    }
}

fn append_issues(output: &mut String, report: &SenseReport) {
    for issue in &report.issues {
        let _ = writeln!(output, "{}: {}", issue.code, issue.message);
        if !issue.paths.is_empty() {
            let paths = issue
                .paths
                .iter()
                .take(MAX_OBSERVATION_PATHS)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let suffix = if issue.paths_truncated {
                " (sample truncated)".to_string()
            } else if issue.paths.len() > MAX_OBSERVATION_PATHS {
                format!(
                    " (showing {} of {}; complete bounded evidence is available with --json)",
                    MAX_OBSERVATION_PATHS,
                    issue.paths.len()
                )
            } else {
                String::new()
            };
            let _ = writeln!(output, "  affected: {paths}{suffix}");
        }
        if let Some(next_step) = &issue.next_step {
            let _ = writeln!(output, "  next: {next_step}");
        }
    }
}

fn append_cycles(output: &mut String, report: &SenseReport) {
    for cycle in &report.introduced_cycles {
        let _ = writeln!(
            output,
            "cycle: {} -> {} ({} files)",
            cycle.trigger.from, cycle.trigger.to, cycle.member_count
        );
        append_cycle_witness(output, &cycle.witness, cycle.witness_truncated);
    }
    for cycle in &report.introduced_directory_cycles {
        let _ = writeln!(
            output,
            "directory cycle: {} -> {} ({} directories; via {} -> {})",
            cycle.trigger_from_directory,
            cycle.trigger_to_directory,
            cycle.member_count,
            cycle.trigger.from,
            cycle.trigger.to
        );
        append_cycle_witness(output, &cycle.witness, cycle.witness_truncated);
    }
}

fn append_cycle_witness(output: &mut String, witness: &[RepoPath], truncated: bool) {
    if witness.is_empty() {
        return;
    }
    let joined = witness
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ");
    let suffix = if truncated { " (truncated)" } else { "" };
    let _ = writeln!(output, "  witness: {joined}{suffix}");
}

fn append_duplicates(output: &mut String, report: &SenseReport) {
    for duplicate in &report.introduced_duplicates {
        let kind = match duplicate.kind {
            DuplicateKind::IdenticalFile => "identical file",
            DuplicateKind::CallableBody => "callable body",
            DuplicateKind::TokenRegion => "token region",
        };
        let location = duplicate.occurrences.first().map_or_else(
            || "unknown".into(),
            |occurrence| occurrence.path.to_string(),
        );
        let _ = writeln!(
            output,
            "duplicate {kind}: {location} ({} occurrences, was {})",
            duplicate.after_count, duplicate.before_count
        );
        for occurrence in duplicate.occurrences.iter().take(4) {
            let changed = if occurrence.changed { "; changed" } else { "" };
            if let Some(range) = occurrence.range {
                let _ = writeln!(
                    output,
                    "  at {}:{}{changed}",
                    occurrence.path, range.start.line
                );
            } else {
                let _ = writeln!(output, "  at {}{changed}", occurrence.path);
            }
        }
        if duplicate.occurrences_truncated || duplicate.occurrences.len() > 4 {
            let _ = writeln!(output, "  more occurrences are available in --json output");
        }
    }
}

fn documentation_message(code: &str) -> &'static str {
    match code {
        "sense.documentation.missing_binding" => {
            "add this source to .opcore.json documentation.bindings"
        }
        "sense.documentation.missing_document" => "the registered document is missing",
        "sense.documentation.document_not_updated" => {
            "update the registered document with this source change"
        }
        "sense.documentation.stale_binding" => "update or remove the old documentation binding",
        "sense.documentation.max_document_lines" => "bound document exceeds configured line limit",
        "sense.documentation.max_bindings_per_document" => {
            "bound document exceeds configured binding limit"
        }
        _ => "documentation ownership needs attention",
    }
}

fn append_coverage(output: &mut String, report: &SenseReport) {
    if report.status != SenseStatus::Partial {
        return;
    }
    append_resolution_coverage(output, "after", &report.after);
    if report.before.coverage != report.after.coverage {
        append_resolution_coverage(output, "before", &report.before);
    }
    append_interface_coverage(output, &report.after.interface_coverage);
    append_dedup_coverage(output, &report.dedup_coverage.after);
    if report.changed_files == 0 {
        let _ = writeln!(
            output,
            "baseline coverage remains partial, but no source changes were compared; no acknowledgment is required"
        );
    } else if partial_only_for_node_builtins(report) {
        let _ = writeln!(
            output,
            concat!(
                "Node built-in implementations were not checked; inspect --json or rerun with ",
                "--allow-node-builtins to acknowledge only these boundaries"
            )
        );
    } else {
        let _ = writeln!(
            output,
            "partial coverage is not a full pass; inspect --json or rerun with --allow-partial after reviewing these limits"
        );
    }
}

fn append_resolution_coverage(output: &mut String, label: &str, view: &GraphViewSummary) {
    let coverage = &view.coverage;
    let _ = writeln!(
        output,
        concat!(
            "coverage {}: {}/{} dependency files complete; {} unsupported, ",
            "{} parser failures, {} truncated"
        ),
        label,
        coverage.complete_files,
        coverage.files,
        coverage.unsupported_files,
        coverage.parser_failed_files,
        coverage.truncated_files,
    );
    let _ = writeln!(
        output,
        concat!(
            "  references: {} node built-ins, {} external total, {} ambiguous, {} unresolved, ",
            "{} dynamic, {} configuration errors"
        ),
        coverage.node_builtin_references,
        coverage.external_references,
        coverage.ambiguous_references,
        coverage.unresolved_references,
        coverage.unsupported_dynamic_references,
        coverage.configuration_errors,
    );
    for gap in &view.resolution_gaps {
        let _ = writeln!(
            output,
            "  {}: {} imports {:?}",
            resolution_gap_label(gap.kind),
            gap.path,
            gap.specifier
        );
    }
    if view.resolution_gaps_truncated {
        let _ = writeln!(
            output,
            "  more resolution gaps are available than this bounded sample"
        );
    }
}

const fn resolution_gap_label(kind: ResolutionGapKind) -> &'static str {
    match kind {
        ResolutionGapKind::NodeBuiltin => "node built-in",
        ResolutionGapKind::External => "external reference",
        ResolutionGapKind::Ambiguous => "ambiguous reference",
        ResolutionGapKind::Unresolved => "unresolved reference",
        ResolutionGapKind::UnsupportedDynamic => "unsupported dynamic reference",
    }
}

fn append_interface_coverage(output: &mut String, coverage: &InterfaceCoverage) {
    let _ = writeln!(
        output,
        concat!(
            "interface coverage: {}/{} files complete; {} partial, {} unsupported, ",
            "{} parser failures, {} truncated"
        ),
        coverage.complete_files,
        coverage.files,
        coverage.partial_files,
        coverage.unsupported_files,
        coverage.parser_failed_files,
        coverage.truncated_files,
    );
}

fn append_dedup_coverage(output: &mut String, coverage: &FingerprintCoverage) {
    let _ = writeln!(
        output,
        concat!(
            "duplication coverage: {}/{} files complete; {} unsupported, ",
            "{} parser failures, {} truncated"
        ),
        coverage.complete_files,
        coverage.files,
        coverage.unsupported_files,
        coverage.parser_failed_files,
        coverage.truncated_files,
    );
}
