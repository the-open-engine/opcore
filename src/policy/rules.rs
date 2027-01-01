//! Request-local enforcement settings. These never change cached parser facts.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};

use crate::path::RepoPath;

pub const TOKEN_REGION: &str = "sense.duplication.token_region";
pub const RULE_CODES: &[&str] = &[
    "sense.runtime_cycle",
    "sense.structural_cycle",
    "sense.directory_cycle",
    "sense.duplication.identical_file",
    "sense.duplication.callable_body",
    "sense.duplication.token_region",
    "sense.interface.dependency_targets",
    "sense.interface.important_dependency_targets",
    "sense.interface.important_file_lines",
    "sense.interface.growing_file_lines",
    "sense.interface.directory_files",
    "sense.interface.reachable_dependents",
    "sense.interface.edge_selectors",
    "sense.interface.module_exports",
    "sense.interface.shape_members",
    "sense.documentation.missing_binding",
    "sense.documentation.missing_document",
    "sense.documentation.document_not_updated",
    "sense.documentation.stale_binding",
    "sense.documentation.max_document_lines",
    "sense.documentation.max_bindings_per_document",
    "sense.coverage.introduced_gap",
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleSeverity {
    Off,
    Warn,
    #[default]
    Error,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct RuleConfig {
    pub severity: RuleSeverity,
    pub exclude: Vec<RepoPath>,
    pub exclude_tests: bool,
    pub test_patterns: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct RuleOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<RuleSeverity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<RepoPath>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_tests: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_patterns: Option<Vec<String>>,
}

pub type RuleOverrides = BTreeMap<String, RuleOverride>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct RulePolicies(pub BTreeMap<String, RuleConfig>);

impl Default for RulePolicies {
    fn default() -> Self {
        Self(
            RULE_CODES
                .iter()
                .map(|code| {
                    let severity = if matches!(
                        *code,
                        "sense.duplication.callable_body"
                            | "sense.duplication.token_region"
                            | "sense.interface.dependency_targets"
                            | "sense.interface.edge_selectors"
                            | "sense.interface.module_exports"
                            | "sense.interface.shape_members"
                            | "sense.documentation.missing_binding"
                    ) {
                        RuleSeverity::Off
                    } else {
                        RuleSeverity::Error
                    };
                    (
                        (*code).into(),
                        RuleConfig {
                            severity,
                            exclude_tests: *code == TOKEN_REGION,
                            ..RuleConfig::default()
                        },
                    )
                })
                .collect(),
        )
    }
}

impl<'de> Deserialize<'de> for RulePolicies {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let overrides = RuleOverrides::deserialize(deserializer)?;
        let mut policies = Self::default();
        policies.apply(&overrides);
        Ok(policies)
    }
}

impl RulePolicies {
    #[cfg(test)]
    pub(crate) fn all_errors() -> Self {
        Self(
            RULE_CODES
                .iter()
                .map(|code| {
                    (
                        (*code).into(),
                        RuleConfig {
                            severity: RuleSeverity::Error,
                            exclude_tests: *code == TOKEN_REGION,
                            ..RuleConfig::default()
                        },
                    )
                })
                .collect(),
        )
    }

    pub fn apply(&mut self, overrides: &RuleOverrides) {
        for (code, entry) in overrides {
            let target = self.0.entry(code.clone()).or_default();
            if let Some(value) = entry.severity {
                target.severity = value;
            }
            if let Some(value) = &entry.exclude {
                target.exclude.clone_from(value);
            }
            if let Some(value) = entry.exclude_tests {
                target.exclude_tests = value;
            }
            if let Some(value) = &entry.test_patterns {
                target.test_patterns.clone_from(value);
            }
        }
    }

    pub fn severity(&self, code: &str) -> RuleSeverity {
        self.0
            .get(code)
            .map_or(RuleSeverity::Error, |rule| rule.severity)
    }

    pub fn includes(&self, code: &str, path: &RepoPath) -> bool {
        let Some(rule) = self.0.get(code) else {
            return true;
        };
        rule.severity != RuleSeverity::Off
            && !rule
                .exclude
                .iter()
                .any(|prefix| super::path_matches_prefix(path, prefix))
            && !(rule.exclude_tests
                && (crate::source::is_test_like(path)
                    || path.as_utf8().is_some_and(|path| {
                        rule.test_patterns
                            .iter()
                            .any(|pattern| test_pattern_matches(pattern, path))
                    })))
    }

    pub(super) fn validate(&self) -> Result<()> {
        for (code, rule) in &self.0 {
            ensure!(RULE_CODES.contains(&code.as_str()), "unknown rule {code}");
            ensure!(
                code.starts_with("sense.duplication.")
                    || (!rule.exclude_tests && rule.test_patterns.is_empty()),
                "rules.{code}: excludeTests and testPatterns apply only to duplication rules"
            );
            ensure!(
                rule.exclude.len() <= super::MAX_TARGET_PATHS,
                "rules.{code}.exclude exceeds path limit"
            );
            ensure!(
                rule.exclude.iter().collect::<BTreeSet<_>>().len() == rule.exclude.len(),
                "rules.{code}.exclude contains duplicate paths"
            );
            ensure!(
                rule.test_patterns.len() <= super::MAX_TARGET_PATHS,
                "rules.{code}.testPatterns exceeds pattern limit"
            );
            ensure!(
                rule.test_patterns.iter().collect::<BTreeSet<_>>().len()
                    == rule.test_patterns.len(),
                "rules.{code}.testPatterns contains duplicate patterns"
            );
            for pattern in &rule.test_patterns {
                validate_test_pattern(pattern)?;
            }
        }
        Ok(())
    }
}

fn validate_test_pattern(pattern: &str) -> Result<()> {
    ensure!(
        !pattern.is_empty() && pattern.len() <= 256,
        "testPatterns must contain 1..=256 byte patterns"
    );
    ensure!(
        !pattern.contains(['\\', '[', ']', '{', '}', '\0', ':']),
        "unsupported testPatterns syntax"
    );
    ensure!(
        pattern
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && (!part.contains("**") || part == "**")),
        "testPatterns must be relative paths with ** only as a complete component"
    );
    Ok(())
}

// Component-wise glob matching uses bounded dynamic programming, never recursive backtracking.
// * and ? stay within a component; ** matches zero or more complete components.
fn test_pattern_matches(pattern: &str, path: &str) -> bool {
    let parts = path.split('/').collect::<Vec<_>>();
    let mut matched = vec![false; parts.len() + 1];
    matched[0] = true;
    for component in pattern.split('/') {
        let mut next = vec![false; matched.len()];
        if component == "**" {
            next[0] = matched[0];
            for index in 1..next.len() {
                next[index] = matched[index] || next[index - 1];
            }
        } else {
            for (index, part) in parts.iter().enumerate() {
                next[index + 1] =
                    matched[index] && component_matches(component.as_bytes(), part.as_bytes());
            }
        }
        matched = next;
    }
    matched[parts.len()]
}

fn component_matches(pattern: &[u8], text: &[u8]) -> bool {
    let mut matched = vec![false; text.len() + 1];
    matched[0] = true;
    for byte in pattern {
        let mut next = vec![false; matched.len()];
        if *byte == b'*' {
            next[0] = matched[0];
        }
        for index in 1..next.len() {
            next[index] = if *byte == b'*' {
                matched[index] || next[index - 1]
            } else {
                matched[index - 1] && (*byte == b'?' || *byte == text[index - 1])
            };
        }
        matched = next;
    }
    matched[text.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{Workflow, parse_policy};
    use serde_json::json;

    #[test]
    fn rule_defaults_and_workflow_field_overrides() {
        let policy = parse_policy(br#"{"schemaVersion":1,"rules":{
            "sense.duplication.token_region":{"severity":"warn","testPatterns":["**/checks/*.ts"],"exclude":["generated"]},
            "sense.interface.module_exports":{"exclude":["bridge.ts"]}},
            "workflows":{"ci":{"rules":{"sense.duplication.token_region":{"severity":"error","exclude":[]}}}}}"#).unwrap();
        assert_eq!(
            policy.rules.severity("sense.interface.module_exports"),
            RuleSeverity::Off
        );
        let resolved = policy.resolve(Some(Workflow::Ci)).unwrap();
        let region = &resolved.rules.0[TOKEN_REGION];
        assert_eq!(region.severity, RuleSeverity::Error);
        assert!(region.exclude.is_empty());
        assert!(region.exclude_tests);
        assert_eq!(region.test_patterns, ["**/checks/*.ts"]);
        assert_eq!(policy.rules.0[TOKEN_REGION].exclude.len(), 1);
        let defaults = RulePolicies::default();
        let catalog = crate::commands::rule_manifest();
        let names = catalog["sense"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(names, RULE_CODES.iter().copied().collect());
        assert_eq!(
            defaults.severity("sense.runtime_cycle"),
            RuleSeverity::Error
        );
        assert_eq!(
            defaults.severity("sense.duplication.identical_file"),
            RuleSeverity::Error
        );
        for off_code in [
            "sense.duplication.callable_body",
            "sense.duplication.token_region",
            "sense.interface.dependency_targets",
            "sense.interface.edge_selectors",
            "sense.interface.module_exports",
            "sense.interface.shape_members",
            "sense.documentation.missing_binding",
        ] {
            assert_eq!(defaults.severity(off_code), RuleSeverity::Off, "{off_code}");
        }
    }

    #[test]
    fn strict_rules_reject_unknown_null_duplicate_and_unsafe_settings() {
        for settings in [
            json!({"unknown":{}}),
            json!({TOKEN_REGION:{"severity":"warning"}}),
            json!({TOKEN_REGION:{"severity":null}}),
            json!({TOKEN_REGION:{"excludeTests":null}}),
            json!({TOKEN_REGION:{"exclude":["../escape"]}}),
            json!({TOKEN_REGION:{"exclude":["same","same"]}}),
            json!({TOKEN_REGION:{"testPatterns":["../*.ts"]}}),
            json!({TOKEN_REGION:{"testPatterns":["/absolute"]}}),
            json!({TOKEN_REGION:{"testPatterns":["foo**bar"]}}),
            json!({TOKEN_REGION:{"testPatterns":["[abc].ts"]}}),
            json!({TOKEN_REGION:{"testPatterns":["a","a"]}}),
            json!({TOKEN_REGION:{"testPatterns":["a".repeat(257)]}}),
            json!({TOKEN_REGION:{"unexpected":true}}),
            json!({"sense.runtime_cycle":{"excludeTests":true}}),
        ] {
            let bytes = serde_json::to_vec(&json!({"schemaVersion":1,"rules":settings})).unwrap();
            assert!(
                parse_policy(&bytes).is_err(),
                "accepted {}",
                String::from_utf8_lossy(&bytes)
            );
            let bytes = serde_json::to_vec(
                &json!({"schemaVersion":1,"workflows":{"ci":{"rules":settings}}}),
            )
            .unwrap();
            assert!(parse_policy(&bytes).is_err());
        }
        assert!(parse_policy(br#"{"schemaVersion":1,"rules":{"sense.runtime_cycle":{"severity":"off","severity":"warn"}}}"#).is_err());
    }

    #[test]
    fn patterns_match_components_without_backtracking_or_prefix_leaks() {
        for (pattern, path, expected) in [
            ("**/checks/*.ts", "checks/unit.ts", true),
            ("**/checks/*.ts", "src/checks/unit.ts", true),
            ("**/checks/*.ts", "src/checks/nested/unit.ts", false),
            ("checks/?.ts", "checks/a.ts", true),
            ("checks/?.ts", "checks/ab.ts", false),
            ("**", "a/b/c.rs", true),
            ("a/**/c.rs", "a/c.rs", true),
            ("a/**/c.rs", "a/b/c.rs", true),
            ("a/*.rs", "ab/c.rs", false),
        ] {
            assert_eq!(
                test_pattern_matches(pattern, path),
                expected,
                "{pattern} {path}"
            );
        }
        let policy = parse_policy(br#"{"schemaVersion":1,"rules":{"sense.duplication.token_region":{"severity":"error","exclude":["generated"]}}}"#).unwrap();
        assert!(!policy.rules.includes(
            TOKEN_REGION,
            &RepoPath::from_protocol("generated/a.ts").unwrap()
        ));
        assert!(policy.rules.includes(
            TOKEN_REGION,
            &RepoPath::from_protocol("generated-other/a.ts").unwrap()
        ));
    }
}
