//! Advisory thresholds are request policy, never parser or provider settings.
use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HeadroomMetric {
    FileLines,
    DependencyTargets,
    ModuleExports,
}

impl HeadroomMetric {
    pub const fn label(self) -> &'static str {
        match self {
            Self::FileLines => "file lines",
            Self::DependencyTargets => "confirmed dependency targets",
            Self::ModuleExports => "module exports",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HeadroomPolicy {
    pub enabled: bool,
    pub threshold_percent: u8,
    pub metrics: Vec<HeadroomMetric>,
}

impl Default for HeadroomPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_percent: 85,
            metrics: vec![
                HeadroomMetric::FileLines,
                HeadroomMetric::DependencyTargets,
                HeadroomMetric::ModuleExports,
            ],
        }
    }
}

impl HeadroomPolicy {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            (1..=100).contains(&self.threshold_percent),
            "headroom.thresholdPercent must be within 1..=100"
        );
        ensure!(
            self.metrics.iter().collect::<BTreeSet<_>>().len() == self.metrics.len(),
            "headroom.metrics contains duplicates"
        );
        Ok(())
    }

    pub fn warns(&self, metric: HeadroomMetric, actual: usize, cap: usize) -> bool {
        self.enabled
            && self.metrics.contains(&metric)
            && actual > 0
            && (actual as u128) * 100 >= (cap as u128) * u128::from(self.threshold_percent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_is_inclusive_exact_and_advisory_above_the_cap() {
        let policy = HeadroomPolicy::default();
        for (actual, cap, warns) in [
            (84, 100, false),
            (85, 100, true),
            (100, 100, true),
            (101, 100, true),
            (16, 20, false),
            (17, 20, true),
            (0, 0, false),
            (1, 0, true),
        ] {
            assert_eq!(policy.warns(HeadroomMetric::FileLines, actual, cap), warns);
        }
    }
}

#[cfg(test)]
mod configuration_tests {
    use crate::policy::{HeadroomMetric, Workflow, parse_policy, schema};
    use serde_json::json;

    #[test]
    fn configuration_rejects_bad_thresholds_metrics_and_unknown_fields() {
        for headroom in [
            json!({"thresholdPercent":0}),
            json!({"thresholdPercent":101}),
            json!({"thresholdPercent":85.5}),
            json!({"thresholdPercent":null}),
            json!({"metrics":["unknown"]}),
            json!({"metrics":["fileLines","fileLines"]}),
            json!({"metrics":null}),
            json!({"enabled":1}),
            json!({"threshold":0.85}),
        ] {
            assert!(
                parse_policy(
                    &serde_json::to_vec(&json!({"schemaVersion":1,"headroom":headroom})).unwrap()
                )
                .is_err()
            );
        }
    }

    #[test]
    fn workflow_merges_fields_replaces_metrics_and_schema_publishes_defaults() {
        let policy = parse_policy(br#"{"schemaVersion":1,"headroom":{"thresholdPercent":90,"metrics":["fileLines"]},"workflows":{"post-edit":{"headroom":{"enabled":false}},"ci":{"headroom":{"metrics":[]}}}}"#).unwrap();
        let post = policy.resolve(Some(Workflow::PostEdit)).unwrap();
        assert!(!post.headroom.enabled);
        assert_eq!(post.headroom.threshold_percent, 90);
        assert_eq!(post.headroom.metrics, vec![HeadroomMetric::FileLines]);
        assert!(
            policy
                .resolve(Some(Workflow::Ci))
                .unwrap()
                .headroom
                .metrics
                .is_empty()
        );
        let schema = schema();
        assert_eq!(
            schema["properties"]["headroom"]["properties"]["thresholdPercent"]["default"],
            85
        );
        assert_eq!(
            schema["properties"]["headroom"]["properties"]["metrics"]["maxItems"],
            3
        );
        assert!(
            schema["properties"]["workflows"]["properties"]["post-edit"]["properties"]["headroom"]
                ["properties"]["thresholdPercent"]
                .get("default")
                .is_none()
        );
    }
}
