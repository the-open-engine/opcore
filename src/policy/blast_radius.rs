//! Request-local blast-radius budgets. Scaling never changes cached source facts.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{limits::MAX_FILES, path::RepoPath};

use super::{MAX_TARGET_PATHS, path_matches_prefix};

pub(super) const DEFAULT_PERCENT: usize = 10;
pub(super) const DEFAULT_MINIMUM: usize = 15;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ReachableLimit {
    Fixed(usize),
    Scaled(ScaledLimit),
}

impl Default for ReachableLimit {
    fn default() -> Self {
        Self::Fixed(0)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ScaledLimit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<usize>,
}

impl ReachableLimit {
    pub fn resolve(self, files: usize) -> usize {
        match self {
            Self::Fixed(limit) => limit,
            Self::Scaled(scale) => files
                .min(MAX_FILES)
                .saturating_mul(scale.percent.unwrap_or(DEFAULT_PERCENT))
                .div_ceil(100)
                .max(scale.minimum.unwrap_or(DEFAULT_MINIMUM))
                .min(scale.maximum.unwrap_or(MAX_FILES)),
        }
    }

    pub fn normalized(self) -> Self {
        match self {
            Self::Fixed(_) => self,
            Self::Scaled(scale) => Self::Scaled(ScaledLimit {
                percent: Some(scale.percent.unwrap_or(DEFAULT_PERCENT)),
                minimum: Some(scale.minimum.unwrap_or(DEFAULT_MINIMUM)),
                maximum: Some(scale.maximum.unwrap_or(MAX_FILES)),
            }),
        }
    }

    pub const fn is_scaled(self) -> bool {
        matches!(self, Self::Scaled(_))
    }

    pub fn merge(self, override_limit: Self) -> Self {
        match (self, override_limit) {
            (Self::Scaled(base), Self::Scaled(over)) => Self::Scaled(ScaledLimit {
                percent: over.percent.or(base.percent),
                minimum: over.minimum.or(base.minimum),
                maximum: over.maximum.or(base.maximum),
            }),
            (_, value) => value,
        }
    }

    pub fn validate(self) -> Result<()> {
        match self {
            Self::Fixed(limit) => ensure!(
                limit <= MAX_FILES,
                "sense.maxReachableDependents exceeds the file safety bound"
            ),
            Self::Scaled(scale) => {
                ensure!(
                    (1..=100).contains(&scale.percent.unwrap_or(DEFAULT_PERCENT)),
                    "maxReachableDependents.percent must be within 1..=100"
                );
                let minimum = scale.minimum.unwrap_or(DEFAULT_MINIMUM);
                let maximum = scale.maximum.unwrap_or(MAX_FILES);
                ensure!(
                    minimum > 0 && minimum <= maximum && maximum <= MAX_FILES,
                    "maxReachableDependents requires 1 <= minimum <= maximum <= {MAX_FILES}"
                );
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReachableOverride {
    pub path: RepoPath,
    pub max_reachable_dependents: ReachableLimit,
}

pub fn validate_overrides(overrides: &[ReachableOverride]) -> Result<()> {
    ensure!(
        overrides.len() <= MAX_TARGET_PATHS,
        "sense.reachableDependentsOverrides exceeds {MAX_TARGET_PATHS} entries"
    );
    let mut seen = BTreeSet::new();
    for entry in overrides {
        ensure!(
            seen.insert(&entry.path),
            "sense.reachableDependentsOverrides contains duplicate path {}",
            entry.path
        );
        entry.max_reachable_dependents.validate()?;
    }
    Ok(())
}

pub fn limit_for_path(
    default: usize,
    overrides: &[ReachableOverride],
    path: &RepoPath,
    files: usize,
) -> usize {
    overrides
        .iter()
        .filter(|entry| path_matches_prefix(path, &entry.path))
        .max_by_key(|entry| entry.path.as_bytes().len())
        .map_or(default, |entry| {
            entry.max_reachable_dependents.resolve(files)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_budgets_round_up_and_clamp_while_fixed_limits_stay_fixed() {
        let scaled = ReachableLimit::Scaled(ScaledLimit::default());
        assert_eq!(scaled.resolve(20), 15);
        assert_eq!(scaled.resolve(250), 25);
        assert_eq!(scaled.resolve(251), 26);
        assert_eq!(scaled.resolve(0), 15);
        let bounded = ReachableLimit::Scaled(ScaledLimit {
            percent: Some(20),
            minimum: Some(5),
            maximum: Some(40),
        });
        assert_eq!(bounded.resolve(20), 5);
        assert_eq!(bounded.resolve(250), 40);
        assert_eq!(bounded.resolve(usize::MAX), 40);
        for files in [0, 20, 250] {
            assert_eq!(ReachableLimit::Fixed(15).resolve(files), 15);
            assert_eq!(ReachableLimit::default().resolve(files), 0);
        }
    }
}
