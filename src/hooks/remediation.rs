//! Concise, deterministic remediation hints for blocking Verify and Sense findings.

use crate::{model::Diagnostic, sense::model::SenseReport};

const COMPLEXITY_HINT: &str = concat!(
    "hint: decompose into cohesive helpers or grouped inputs with headroom ",
    "rather than shaving a single line or branch to barely pass."
);
const DIRECTORY_FILES_HINT: &str = "hint: group related modules into cohesive subdirectories instead of adding more flat sibling files.";
const INTERFACE_HEADROOM_HINT: &str = concat!(
    "hint: split responsibilities to create headroom well below the interface limit ",
    "rather than trimming just enough to pass."
);
const DOCUMENTATION_HINT: &str = "hint: bind to a focused subsystem document rather than appending to a catch-all architecture doc.";
const CYCLE_HINT: &str = "hint: extract shared contracts into a leaf module or invert the dependency rather than hiding the edge.";
const COVERAGE_GAP_HINT: &str = "hint: resolve the introduced ambiguous, unresolved, or dynamic import locally instead of hiding the dependency edge.";

pub(crate) fn verify_hints(diagnostics: &[Diagnostic]) -> Vec<String> {
    let mut hints = Vec::new();
    for diagnostic in diagnostics {
        if diagnostic.rule_id == "hygiene.max-file-lines" {
            let hint = match diagnostic_limit(diagnostic) {
                Some(limit) => file_lines_hint(limit),
                None => concat!(
                    "hint: extract a cohesive submodule (prefer a feature directory over flat sibling files) ",
                    "to bring this well below the line limit; do not trim blank lines, compress formatting, ",
                    "or stop just under the limit."
                )
                .into(),
            };
            push_unique(&mut hints, hint);
        } else if is_complexity_rule(&diagnostic.rule_id) {
            push_unique(&mut hints, COMPLEXITY_HINT.into());
        }
    }
    hints
}

pub(crate) fn sense_hints(report: &SenseReport) -> Vec<String> {
    let mut hints = Vec::new();
    if !report.introduced_cycles.is_empty() || !report.introduced_directory_cycles.is_empty() {
        push_unique(&mut hints, CYCLE_HINT.into());
    }
    if !report.introduced_resolution_gaps.is_empty() {
        push_unique(&mut hints, COVERAGE_GAP_HINT.into());
    }
    collect_interface_hints(report, &mut hints);
    collect_documentation_hints(report, &mut hints);
    hints
}

fn collect_interface_hints(report: &SenseReport, hints: &mut Vec<String>) {
    for finding in &report.interface_findings {
        match finding.code.as_str() {
            "sense.interface.growing_file_lines" | "sense.interface.important_file_lines" => {
                push_unique(hints, growth_file_lines_hint(finding.limit));
            }
            "sense.interface.directory_files" => {
                push_unique(hints, DIRECTORY_FILES_HINT.into());
            }
            _ => {
                push_unique(hints, INTERFACE_HEADROOM_HINT.into());
            }
        }
    }
}

fn collect_documentation_hints(report: &SenseReport, hints: &mut Vec<String>) {
    for requirement in &report.documentation_requirements {
        if matches!(
            requirement.code.as_str(),
            "sense.documentation.missing_binding"
                | "sense.documentation.max_bindings_per_document"
                | "sense.documentation.max_document_lines"
        ) {
            push_unique(hints, DOCUMENTATION_HINT.into());
        }
    }
}

fn diagnostic_limit(diagnostic: &Diagnostic) -> Option<usize> {
    let limit = diagnostic.evidence.get("limit")?.as_u64()?;
    usize::try_from(limit).ok().filter(|value| *value > 0)
}

const fn is_complexity_rule(rule_id: &str) -> bool {
    matches!(
        rule_id.as_bytes(),
        b"complexity.max-function-lines"
            | b"complexity.max-cyclomatic-complexity"
            | b"complexity.max-nesting"
            | b"complexity.max-parameters"
    )
}

fn headroom_target(limit: usize) -> usize {
    if limit >= 5 {
        (limit.saturating_mul(4)) / 5
    } else {
        limit.saturating_sub(1).max(1)
    }
}

fn file_lines_hint(limit: usize) -> String {
    let target = headroom_target(limit);
    format!(
        concat!(
            "hint: extract a cohesive submodule (prefer a feature directory over flat sibling files) ",
            "to bring this well below {limit} lines (aim for <= {target}); do not trim blank lines, ",
            "compress formatting, or stop just under the limit."
        ),
        limit = limit,
        target = target,
    )
}

fn growth_file_lines_hint(limit: usize) -> String {
    let target = headroom_target(limit);
    format!(
        concat!(
            "hint: this file is already above the {limit}-line growth cap; extract a cohesive ",
            "submodule into a feature directory to cut well below {limit} lines (aim for <= {target}) ",
            "instead of trimming to stay flat."
        ),
        limit = limit,
        target = target,
    )
}

fn push_unique(hints: &mut Vec<String>, candidate: String) {
    if !hints.contains(&candidate) {
        hints.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use crate::{
        model::{Language, Severity},
        path::RepoPath,
    };

    use super::*;

    #[test]
    fn verify_hints_deduplicates_and_computes_headroom_target() {
        let mut evidence = BTreeMap::new();
        evidence.insert("limit".into(), json!(450));
        let make = |rule_id: &str, evidence: BTreeMap<String, serde_json::Value>| Diagnostic {
            rule_id: rule_id.into(),
            severity: Severity::Error,
            message: "msg".into(),
            path: RepoPath::from_protocol("src/a.ts").unwrap(),
            range: None,
            fingerprint: "fp".into(),
            language: Language::TypeScript,
            evidence,
        };
        let hints = verify_hints(&[
            make("hygiene.max-file-lines", evidence.clone()),
            make("hygiene.max-file-lines", evidence),
            make("complexity.max-cyclomatic-complexity", BTreeMap::new()),
            make("complexity.max-parameters", BTreeMap::new()),
        ]);
        assert_eq!(hints.len(), 2);
        assert!(hints[0].contains("well below 450 lines (aim for <= 360)"));
        assert!(hints[1].contains("decompose into cohesive helpers"));
    }
}
