//! Split advisory findings from blocking findings without changing coverage failures.
use serde::{Deserialize, Serialize};

use super::model::{
    DocumentationRequirement, DuplicateKind, EdgeKind, InterfaceFinding, IntroducedCycle,
    IntroducedDirectoryCycle, IntroducedDuplicate, ResolutionGapEvidence, SenseReport, SenseStatus,
};
use crate::{
    path::RepoPath,
    policy::{RulePolicies, RuleSeverity},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleWarning {
    pub code: String,
    pub severity: RuleSeverity,
    pub evidence: WarningEvidence,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "finding", rename_all = "snake_case")]
pub enum WarningEvidence {
    Cycle(IntroducedCycle),
    DirectoryCycle(IntroducedDirectoryCycle),
    Duplicate(IntroducedDuplicate),
    Interface(InterfaceFinding),
    ResolutionGap(ResolutionGapEvidence),
    Documentation(DocumentationRequirement),
}

impl RuleWarning {
    pub fn summary(&self) -> String {
        match &self.evidence {
            WarningEvidence::Cycle(item) => format!("{} -> {}", item.trigger.from, item.trigger.to),
            WarningEvidence::DirectoryCycle(item) => format!(
                "{} -> {}",
                item.trigger_from_directory, item.trigger_to_directory
            ),
            WarningEvidence::Duplicate(item) => format!(
                "{} occurrences (was {}), {}",
                item.after_count,
                item.before_count,
                item.occurrences
                    .iter()
                    .take(4)
                    .map(super::model::DuplicateOccurrence::format_location)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            WarningEvidence::Interface(item) => format!(
                "{} has {} {} (was {}; limit {}){}",
                item.path,
                item.after,
                item.metric,
                item.before,
                item.limit,
                item.target_suffix()
            ),
            WarningEvidence::ResolutionGap(item) => format!(
                "{} introduces {} {:?}",
                item.path,
                item.kind.label(),
                item.specifier
            ),
            WarningEvidence::Documentation(item) => {
                format!("{} {}{}", item.path, item.summary_message(), item.detail())
            }
        }
    }
}

pub(super) fn apply(report: &mut SenseReport) {
    let mut partitioner = RulePartition {
        rules: &report.effective_policy.rules,
        warnings: &mut report.warnings,
    };
    partitioner.partition(
        &mut report.introduced_cycles,
        |item| {
            if item.trigger.kind == EdgeKind::Structural {
                "sense.structural_cycle"
            } else {
                "sense.runtime_cycle"
            }
        },
        |item, rules, code| rules.includes(code, &item.trigger.from),
        WarningEvidence::Cycle,
    );
    partitioner.partition(
        &mut report.introduced_directory_cycles,
        |_| "sense.directory_cycle",
        |item, rules, code| rules.includes(code, &item.trigger.from),
        WarningEvidence::DirectoryCycle,
    );
    // Duplication scopes are filtered before grouping, so counts and bounded samples stay exact.
    partitioner.partition(
        &mut report.introduced_duplicates,
        |item| duplicate_code(item.kind),
        |_, _, _| true,
        WarningEvidence::Duplicate,
    );
    partitioner.partition(
        &mut report.interface_findings,
        |item| &item.code,
        |item, rules, code| rules.includes(code, &item.path),
        WarningEvidence::Interface,
    );
    partitioner.partition(
        &mut report.introduced_resolution_gaps,
        |_| "sense.coverage.introduced_gap",
        |item, rules, code| rules.includes(code, &item.path),
        WarningEvidence::ResolutionGap,
    );
    partitioner.partition(
        &mut report.documentation_requirements,
        |item| &item.code,
        |item, rules, code| rules.includes(code, &item.path),
        WarningEvidence::Documentation,
    );
    clear_resolved_status(report);
}

/// Returns a report without remaining findings to a clean status.
pub(super) fn clear_resolved_status(report: &mut SenseReport) {
    if report.status == SenseStatus::Findings && !has_blocking_findings(report) {
        report.status = SenseStatus::Clean;
    }
}

pub(super) fn has_blocking_findings(report: &SenseReport) -> bool {
    !report.introduced_cycles.is_empty()
        || !report.introduced_directory_cycles.is_empty()
        || !report.introduced_duplicates.is_empty()
        || !report.interface_findings.is_empty()
        || !report.introduced_resolution_gaps.is_empty()
        || !report.documentation_requirements.is_empty()
}

pub(super) const fn duplicate_code(kind: DuplicateKind) -> &'static str {
    match kind {
        DuplicateKind::IdenticalFile => "sense.duplication.identical_file",
        DuplicateKind::CallableBody => "sense.duplication.callable_body",
        DuplicateKind::TokenRegion => crate::policy::TOKEN_REGION,
    }
}

struct RulePartition<'a> {
    rules: &'a RulePolicies,
    warnings: &'a mut Vec<RuleWarning>,
}

impl RulePartition<'_> {
    fn partition<T>(
        &mut self,
        items: &mut Vec<T>,
        code: impl Fn(&T) -> &str,
        includes: impl Fn(&T, &RulePolicies, &str) -> bool,
        evidence: impl Fn(T) -> WarningEvidence,
    ) {
        let mut blocking = Vec::new();
        for item in std::mem::take(items) {
            let name = code(&item);
            if !includes(&item, self.rules, name) {
                continue;
            }
            match self.rules.severity(name) {
                RuleSeverity::Off => {}
                RuleSeverity::Error => blocking.push(item),
                RuleSeverity::Warn => self.warnings.push(RuleWarning {
                    code: name.into(),
                    severity: RuleSeverity::Warn,
                    evidence: evidence(item),
                }),
            }
        }
        *items = blocking;
    }
}

pub(super) fn includes_duplicate(
    rules: &RulePolicies,
    kind: DuplicateKind,
    path: &RepoPath,
    continuity: &std::collections::BTreeMap<RepoPath, RepoPath>,
) -> bool {
    rules.includes(duplicate_code(kind), continuity.get(path).unwrap_or(path))
}

// A more specific rule may suppress a general finding only at equal or greater severity.
// This runs after per-rule exclusions, so a disabled/excluded rule cannot hide another rule.
pub(super) fn suppress_redundant_interfaces(
    findings: &mut Vec<InterfaceFinding>,
    rules: &RulePolicies,
) {
    let hubs = findings
        .iter()
        .filter(|item| {
            matches!(
                item.code.as_str(),
                "sense.interface.important_dependency_targets"
                    | "sense.interface.important_file_lines"
            )
        })
        .map(|item| {
            (
                (item.path.clone(), item.code.clone()),
                (rules.severity(&item.code), item.limit),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    findings.retain(|item| {
        let counterpart = match item.code.as_str() {
            "sense.interface.dependency_targets" => "sense.interface.important_dependency_targets",
            "sense.interface.growing_file_lines" => "sense.interface.important_file_lines",
            _ => return true,
        };
        !hubs
            .get(&(item.path.clone(), counterpart.into()))
            .is_some_and(|(severity, limit)| {
                *severity >= rules.severity(&item.code)
                    && (counterpart == "sense.interface.important_file_lines"
                        || *limit < item.limit)
            })
    });
}
