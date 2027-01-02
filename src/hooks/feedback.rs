//! Bounded, evidence-rich stderr feedback formatting for `opcore agent-gate`.

use std::fmt::Write as _;

use crate::{
    model::{Assessment, AssessmentStatus, CoverageStatus},
    sense::model::{DuplicateKind, SenseReport, SenseStatus, format_cycle_witness},
};

use super::remediation;

const MAX_HOOK_FEEDBACK_BYTES: usize = 8 * 1024;
const MAX_HOOK_FEEDBACK_ITEMS: usize = 8;
const MAX_DUPLICATE_OCCURRENCES: usize = 4;

const WORKTREE_VERDICT_FEEDBACK: &str = concat!(
    "Opcore checks the selected files against HEAD; opt-in Sense checks the worktree. ",
    "The triggering PostToolUse call already executed; Codex may replace its result with this feedback. ",
    "Committing changes only changes the comparison baseline; it does not resolve the reported issues."
);
#[derive(Clone, Copy)]
pub(crate) struct FeedbackContext {
    verdict: &'static str,
    partial: &'static str,
    complete_required: &'static str,
    incomplete: &'static str,
    evidence: &'static str,
    details: &'static str,
}

pub(crate) const POST_EDIT: FeedbackContext = FeedbackContext {
    verdict: WORKTREE_VERDICT_FEEDBACK,
    partial: "Project Sense coverage is partial. Run `opcore run post-edit --repo . --json` for details.",
    complete_required: "Post-edit requires complete Project Sense coverage. Run `opcore run post-edit --repo . --json` to review the gaps and coverage settings.",
    incomplete: "Opcore Project Sense could not complete. Run `opcore run post-edit --repo . --json` for full evidence.",
    evidence: "Run `opcore run post-edit --repo . --json` for full evidence.",
    details: "Run `opcore run post-edit --repo . --json` for details.",
};

pub(crate) const STOP: FeedbackContext = FeedbackContext {
    verdict: "Stop checks worktree changes against HEAD and sends the agent back once.",
    partial: "Project Sense coverage is partial. Run `opcore run stop --repo . --json` for details.",
    complete_required: "Stop requires complete Project Sense coverage. Run `opcore run stop --repo . --json` to review the gaps and coverage settings.",
    incomplete: "Opcore Project Sense could not complete. Run `opcore run stop --repo . --json` for full evidence.",
    evidence: "Run `opcore run stop --repo . --json` for full evidence.",
    details: "Run `opcore run stop --repo . --json` for details.",
};

/// Stop limited to the files one session changed.
pub(crate) const SESSION_STOP: FeedbackContext = FeedbackContext {
    verdict: "Stop checks this session's uncommitted changes against HEAD and sends the agent back once.",
    partial: STOP.partial,
    complete_required: STOP.complete_required,
    incomplete: STOP.incomplete,
    evidence: "Run `opcore run stop --repo . --json` for full evidence on all uncommitted changes.",
    details: STOP.details,
};

pub(crate) struct GateOutcome {
    pub(crate) blocking: bool,
    pub(crate) messages: Vec<String>,
}

pub(crate) fn build_selected_outcome(
    verify: Option<&Assessment>,
    sense: Option<&SenseReport>,
    sense_requires_intervention: bool,
    context: FeedbackContext,
) -> GateOutcome {
    match (verify, sense) {
        (Some(verify), Some(sense)) => {
            build_gate_outcome(verify, sense, sense_requires_intervention, context)
        }
        (Some(verify), None) => {
            let blocking = !matches!(
                verify.status,
                AssessmentStatus::Clean
                    | AssessmentStatus::NotChecked
                    | AssessmentStatus::Unsupported
            );
            let mut messages = verify_coverage_warning(verify, context)
                .into_iter()
                .collect::<Vec<_>>();
            if blocking {
                messages.push(verify_only_feedback(verify, context));
            }
            GateOutcome { blocking, messages }
        }
        (None, Some(sense)) => {
            let findings = sense_finding_count(sense);
            let blocking = findings > 0
                || sense.status == SenseStatus::Incomplete
                || sense_requires_intervention;
            let mut messages = Vec::new();
            if blocking {
                append_sense_only_messages(
                    &mut messages,
                    sense,
                    findings,
                    sense_requires_intervention,
                    context,
                );
            } else if sense.status == SenseStatus::Partial {
                messages.push(context.partial.into());
            }
            GateOutcome { blocking, messages }
        }
        (None, None) => GateOutcome {
            blocking: false,
            messages: Vec::new(),
        },
    }
}

pub(crate) fn build_gate_outcome(
    verify: &Assessment,
    sense: &SenseReport,
    sense_requires_intervention: bool,
    context: FeedbackContext,
) -> GateOutcome {
    let mut messages = Vec::new();
    if let Some(warning) = verify_coverage_warning(verify, context) {
        messages.push(warning);
    }
    let verify_blocks = !matches!(
        verify.status,
        AssessmentStatus::Clean | AssessmentStatus::NotChecked | AssessmentStatus::Unsupported
    );
    let sense_findings = sense_finding_count(sense);
    let sense_incomplete = sense.status == SenseStatus::Incomplete;
    let sense_blocks = sense_findings > 0 || sense_incomplete || sense_requires_intervention;

    if !verify_blocks && !sense_blocks {
        if sense.status == SenseStatus::Partial {
            messages.push(context.partial.into());
        }
        return GateOutcome {
            blocking: false,
            messages,
        };
    }
    if verify_blocks && !sense_blocks {
        messages.push(verify_only_feedback(verify, context));
    } else if !verify_blocks {
        append_sense_only_messages(
            &mut messages,
            sense,
            sense_findings,
            sense_requires_intervention,
            context,
        );
    } else {
        messages.push(combined_feedback(
            verify,
            sense,
            sense_findings,
            sense_requires_intervention,
            context,
        ));
    }
    GateOutcome {
        blocking: true,
        messages,
    }
}

pub(crate) fn truncate_feedback(mut feedback: String) -> String {
    if feedback.len() <= MAX_HOOK_FEEDBACK_BYTES {
        return feedback;
    }
    let mut end = MAX_HOOK_FEEDBACK_BYTES.saturating_sub(4);
    while !feedback.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    feedback.truncate(end);
    feedback.push_str(" ...");
    feedback
}

fn verify_coverage_warning(assessment: &Assessment, context: FeedbackContext) -> Option<String> {
    let unsupported = assessment
        .coverage
        .gaps
        .iter()
        .filter(|gap| gap.status == CoverageStatus::Unsupported)
        .count();
    (unsupported > 0).then(|| {
        let noun = if unsupported == 1 { "file" } else { "files" };
        format!(
            concat!(
                "Opcore Verify coverage warning: {}/{} files covered; {} unsupported source {}. ",
                "{}"
            ),
            assessment.coverage.files_covered,
            assessment.coverage.files_considered,
            unsupported,
            noun,
            context.details,
        )
    })
}

fn sense_finding_count(report: &SenseReport) -> usize {
    report
        .introduced_cycles
        .len()
        .saturating_add(report.introduced_directory_cycles.len())
        .saturating_add(report.introduced_duplicates.len())
        .saturating_add(report.interface_findings.len())
        .saturating_add(report.introduced_resolution_gaps.len())
        .saturating_add(report.documentation_requirements.len())
}

fn append_sense_only_messages(
    messages: &mut Vec<String>,
    sense: &SenseReport,
    sense_findings: usize,
    sense_requires_intervention: bool,
    context: FeedbackContext,
) {
    if sense_findings > 0 {
        messages.push(sense_findings_feedback(sense, sense_findings, context));
    } else if sense.status == SenseStatus::Partial && sense_requires_intervention {
        messages.push(context.complete_required.into());
    }
    if sense.status == SenseStatus::Incomplete {
        messages.push(context.incomplete.into());
    }
}

fn verify_only_feedback(assessment: &Assessment, context: FeedbackContext) -> String {
    let mut feedback = verify_header(assessment);
    append_worktree_verdict_feedback(&mut feedback, context);
    append_verify_body(&mut feedback, assessment);
    let _ = write!(feedback, "\n{}", context.evidence);
    truncate_feedback(feedback)
}

fn sense_findings_feedback(
    report: &SenseReport,
    findings: usize,
    context: FeedbackContext,
) -> String {
    let mut feedback =
        format!("Opcore Project Sense requires intervention: {findings} finding(s).");
    append_worktree_verdict_feedback(&mut feedback, context);
    append_sense_body(&mut feedback, report, findings);
    append_sense_footer(&mut feedback, report, context);
    truncate_feedback(feedback)
}

fn combined_feedback(
    verify: &Assessment,
    sense: &SenseReport,
    sense_findings: usize,
    sense_requires_intervention: bool,
    context: FeedbackContext,
) -> String {
    let mut feedback = verify_header(verify);
    append_worktree_verdict_feedback(&mut feedback, context);
    append_verify_body(&mut feedback, verify);

    let mut printed_coverage_command = false;
    if sense_findings > 0 {
        let _ = write!(
            feedback,
            "\nOpcore Project Sense requires intervention: {sense_findings} finding(s)."
        );
        append_sense_body(&mut feedback, sense, sense_findings);
    } else if sense.status == SenseStatus::Partial && sense_requires_intervention {
        let _ = write!(feedback, "\n{}", context.complete_required);
        printed_coverage_command = true;
    }
    if sense.status == SenseStatus::Incomplete {
        feedback.push_str("\nOpcore Project Sense could not complete.");
    }
    if !printed_coverage_command {
        append_sense_footer(&mut feedback, sense, context);
    }
    truncate_feedback(feedback)
}

fn verify_header(assessment: &Assessment) -> String {
    format!(
        "Opcore Verify requires intervention: {} diagnostic(s); {}/{} files covered.",
        assessment.diagnostics.len(),
        assessment.coverage.files_covered,
        assessment.coverage.files_considered,
    )
}

fn append_verify_body(feedback: &mut String, assessment: &Assessment) {
    let mut shown = 0usize;
    for diagnostic in assessment.diagnostics.iter().take(MAX_HOOK_FEEDBACK_ITEMS) {
        let line = diagnostic.range.map_or(0, |range| range.start.line);
        let _ = write!(
            feedback,
            "\n{}:{line}: {}: {}",
            diagnostic.path, diagnostic.rule_id, diagnostic.message,
        );
        shown += 1;
    }
    for gap in assessment
        .coverage
        .gaps
        .iter()
        .filter(|gap| gap.status != CoverageStatus::Unsupported)
        .take(MAX_HOOK_FEEDBACK_ITEMS.saturating_sub(shown))
    {
        let _ = write!(
            feedback,
            "\n{}: coverage {:?}: {}",
            gap.path,
            gap.status,
            gap.reason.as_deref().unwrap_or("no reason"),
        );
        shown += 1;
    }
    let reportable_gap_count = assessment
        .coverage
        .gaps
        .iter()
        .filter(|gap| gap.status != CoverageStatus::Unsupported)
        .count();
    if assessment.diagnostics.len() + reportable_gap_count > shown {
        feedback.push_str("\nAdditional evidence omitted.");
    }
    for hint in remediation::verify_hints(&assessment.diagnostics) {
        let _ = write!(feedback, "\n{hint}");
    }
}

fn append_sense_body(feedback: &mut String, report: &SenseReport, findings: usize) {
    let mut shown = append_cycle_feedback(feedback, report, MAX_HOOK_FEEDBACK_ITEMS);
    shown += append_duplicate_feedback(
        feedback,
        report,
        MAX_HOOK_FEEDBACK_ITEMS.saturating_sub(shown),
    );
    shown += append_interface_feedback(
        feedback,
        report,
        MAX_HOOK_FEEDBACK_ITEMS.saturating_sub(shown),
    );
    shown += append_gap_feedback(
        feedback,
        report,
        MAX_HOOK_FEEDBACK_ITEMS.saturating_sub(shown),
    );
    shown += append_documentation_feedback(
        feedback,
        report,
        MAX_HOOK_FEEDBACK_ITEMS.saturating_sub(shown),
    );
    if findings > shown {
        feedback.push_str("\nAdditional findings omitted.");
    }
    for hint in remediation::sense_hints(report) {
        let _ = write!(feedback, "\n{hint}");
    }
}

fn append_sense_footer(feedback: &mut String, report: &SenseReport, context: FeedbackContext) {
    if report.status == SenseStatus::Partial {
        let _ = write!(feedback, "\n{}", context.partial);
    } else {
        let _ = write!(feedback, "\n{}", context.evidence);
    }
}

fn append_cycle_feedback(feedback: &mut String, report: &SenseReport, limit: usize) -> usize {
    let mut shown = 0usize;
    for cycle in report.introduced_cycles.iter().take(limit) {
        let _ = write!(
            feedback,
            "\n{}: sense.runtime_cycle: introduced runtime cycle through {} ({} files)",
            cycle.trigger.from, cycle.trigger.to, cycle.member_count,
        );
        if let Some(witness) = format_cycle_witness(&cycle.witness, cycle.witness_truncated) {
            let _ = write!(feedback, "\n  witness: {witness}");
        }
        shown += 1;
    }
    for cycle in report
        .introduced_directory_cycles
        .iter()
        .take(limit.saturating_sub(shown))
    {
        let _ = write!(
            feedback,
            "\n{}: sense.directory_cycle: introduced directory cycle {} -> {} ({} directories; via {})",
            cycle.trigger.from,
            cycle.trigger_from_directory,
            cycle.trigger_to_directory,
            cycle.member_count,
            cycle.trigger.to,
        );
        if let Some(witness) = format_cycle_witness(&cycle.witness, cycle.witness_truncated) {
            let _ = write!(feedback, "\n  witness: {witness}");
        }
        shown += 1;
    }
    shown
}

fn append_duplicate_feedback(feedback: &mut String, report: &SenseReport, limit: usize) -> usize {
    let mut shown = 0usize;
    for duplicate in report.introduced_duplicates.iter().take(limit) {
        let (rule, kind) = match duplicate.kind {
            DuplicateKind::IdenticalFile => ("sense.duplication.identical_file", "identical file"),
            DuplicateKind::CallableBody => ("sense.duplication.callable_body", "callable body"),
            DuplicateKind::TokenRegion => ("sense.duplication.token_region", "token region"),
        };
        let Some(occurrence) = duplicate.occurrences.first() else {
            continue;
        };
        if let Some(range) = occurrence.range {
            let _ = write!(
                feedback,
                "\n{}:{}: {rule}: duplicate {kind} ({} occurrences, was {})",
                occurrence.path, range.start.line, duplicate.after_count, duplicate.before_count,
            );
        } else {
            let _ = write!(
                feedback,
                "\n{}: {rule}: duplicate {kind} ({} occurrences, was {})",
                occurrence.path, duplicate.after_count, duplicate.before_count,
            );
        }
        for item in duplicate.occurrences.iter().take(MAX_DUPLICATE_OCCURRENCES) {
            let _ = write!(feedback, "\n  at {}", item.format_location());
        }
        if duplicate.occurrences_truncated
            || duplicate.occurrences.len() > MAX_DUPLICATE_OCCURRENCES
        {
            feedback.push_str("\n  more occurrences are available in --json output");
        }
        shown += 1;
    }
    shown
}

fn append_interface_feedback(feedback: &mut String, report: &SenseReport, limit: usize) -> usize {
    for finding in report.interface_findings.iter().take(limit) {
        let _ = write!(
            feedback,
            "\n{}: {}: {} is {} (was {}; limit {}){}",
            finding.path,
            finding.code,
            finding.metric,
            finding.after,
            finding.before,
            finding.limit,
            finding.target_suffix(),
        );
    }
    report.interface_findings.len().min(limit)
}

fn append_gap_feedback(feedback: &mut String, report: &SenseReport, limit: usize) -> usize {
    for gap in report.introduced_resolution_gaps.iter().take(limit) {
        let _ = write!(
            feedback,
            "\n{}: sense.coverage.introduced_gap: introduced {} {:?}",
            gap.path,
            gap.kind.label(),
            gap.specifier,
        );
    }
    report.introduced_resolution_gaps.len().min(limit)
}

fn append_documentation_feedback(
    feedback: &mut String,
    report: &SenseReport,
    limit: usize,
) -> usize {
    for requirement in report.documentation_requirements.iter().take(limit) {
        let _ = write!(
            feedback,
            "\n{}: {}: {}{}",
            requirement.path,
            requirement.code,
            requirement.summary_message(),
            requirement.detail(),
        );
    }
    report.documentation_requirements.len().min(limit)
}

fn append_worktree_verdict_feedback(feedback: &mut String, context: FeedbackContext) {
    let _ = write!(feedback, "\n{}", context.verdict);
}
