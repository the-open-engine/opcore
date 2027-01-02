use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{documentation::DocumentationBinding, limits::RuleLimits, path::RepoPath};

use super::{SensePolicy, Workflow};

pub const MAX_TARGET_PATHS: usize = 256;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct PathVerifyOverride {
    pub paths: Vec<RepoPath>,
    pub verify: VerifyOverride,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct TargetPolicy {
    pub exclude: Vec<RepoPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<PathVerifyOverride>,
}

impl TargetPolicy {
    #[must_use]
    pub fn includes(&self, path: &RepoPath) -> bool {
        !self
            .exclude
            .iter()
            .any(|excluded| path_matches_prefix(path, excluded))
    }

    pub(super) fn validate(&self, base_verify: RuleLimits) -> Result<()> {
        ensure!(
            self.exclude.len() <= MAX_TARGET_PATHS,
            "targets.exclude exceeds {MAX_TARGET_PATHS} paths"
        );
        let unique = self.exclude.iter().collect::<BTreeSet<_>>();
        ensure!(
            unique.len() == self.exclude.len(),
            "targets.exclude contains a duplicate path"
        );
        validate_path_overrides(&self.overrides, base_verify)?;
        Ok(())
    }
}

pub(crate) fn path_matches_prefix(path: &RepoPath, prefix: &RepoPath) -> bool {
    path == prefix
        || path
            .as_bytes()
            .strip_prefix(prefix.as_bytes())
            .is_some_and(|suffix| suffix.starts_with(b"/"))
}

pub(crate) fn validate_path_overrides(
    overrides: &[PathVerifyOverride],
    base_verify: RuleLimits,
) -> Result<()> {
    ensure!(
        overrides.len() <= MAX_TARGET_PATHS,
        "targets.overrides exceeds {MAX_TARGET_PATHS} entries"
    );
    let mut seen = BTreeSet::new();
    for (index, entry) in overrides.iter().enumerate() {
        ensure!(
            !entry.paths.is_empty(),
            "targets.overrides[{index}].paths must not be empty"
        );
        ensure!(
            entry.paths.len() <= MAX_TARGET_PATHS,
            "targets.overrides[{index}].paths exceeds {MAX_TARGET_PATHS} paths"
        );
        for path in &entry.paths {
            ensure!(
                seen.insert(path),
                "targets.overrides contains duplicate path {path}"
            );
        }
        let mut resolved = base_verify;
        entry.verify.apply(&mut resolved);
        super::validate_verify(&resolved)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
#[expect(
    clippy::enum_variant_names,
    reason = "variant names match distinct published provider profiles"
)]
pub enum NativeProvider {
    RustNative,
    NodeNative,
    PythonNative,
}

impl NativeProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RustNative => "rust-native",
            Self::NodeNative => "node-native",
            Self::PythonNative => "python-native",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ProviderOptions {
    pub roots: Vec<String>,
}

impl Default for ProviderOptions {
    fn default() -> Self {
        Self {
            roots: vec![".".into()],
        }
    }
}

impl ProviderOptions {
    fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            self.roots.len() <= MAX_TARGET_PATHS,
            "providers.{name}.roots exceeds {MAX_TARGET_PATHS} paths"
        );
        let mut previous = Vec::<&str>::new();
        for root in &self.roots {
            if root != "." {
                RepoPath::from_protocol(root)
                    .map_err(|error| anyhow::anyhow!("providers.{name}.roots: {error}"))?;
            }
            ensure!(
                !previous.iter().any(|other| roots_overlap(root, other)),
                "providers.{name}.roots must contain distinct non-overlapping project paths"
            );
            previous.push(root);
        }
        Ok(())
    }
}

fn roots_overlap(left: &str, right: &str) -> bool {
    left == "."
        || right == "."
        || left == right
        || left
            .strip_prefix(right)
            .is_some_and(|suffix| suffix.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
#[expect(
    clippy::struct_field_names,
    reason = "fields match published provider profile names"
)]
pub struct ProviderSettings {
    pub rust_native: ProviderOptions,
    pub node_native: ProviderOptions,
    pub python_native: ProviderOptions,
}

impl ProviderSettings {
    pub fn options(&self, provider: NativeProvider) -> &ProviderOptions {
        match provider {
            NativeProvider::RustNative => &self.rust_native,
            NativeProvider::NodeNative => &self.node_native,
            NativeProvider::PythonNative => &self.python_native,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        for provider in [
            NativeProvider::RustNative,
            NativeProvider::NodeNative,
            NativeProvider::PythonNative,
        ] {
            self.options(provider).validate(provider.as_str())?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct DocumentationSettings {
    pub bindings: Vec<DocumentationBinding>,
    pub max_document_lines: usize,
    pub max_root_instruction_lines: usize,
    pub max_bindings_per_document: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CoveragePolicy {
    pub allow_partial: bool,
    pub allow_node_builtins: bool,
    pub block_introduced_gaps: bool,
}

macro_rules! override_fields {
    ($(#[$meta:meta])* $name:ident, $target:ty, {$($field:ident : $type:ty),+ $(,)?}) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
        #[serde(default, deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name { $(#[serde(skip_serializing_if = "Option::is_none")] pub $field: Option<$type>,)+ }
        impl $name {
            pub(crate) fn apply(&self, target: &mut $target) {
                $(if let Some(value) = &self.$field { target.$field.clone_from(value); })+
            }
        }
    };
}

override_fields!(#[expect(clippy::struct_field_names, reason = "threshold fields match the shared RuleLimits schema")] VerifyOverride, RuleLimits, {
    max_file_lines: u32, max_line_bytes: u32, max_function_lines: u32,
    max_parameters: u32, max_nesting: u32, max_cyclomatic_complexity: u32,
});
override_fields!(HeadroomOverride, super::HeadroomPolicy, {
    enabled: bool, threshold_percent: u8, metrics: Vec<super::HeadroomMetric>,
});
override_fields!(SenseOverride, SensePolicy, {
    c_include_paths: Vec<RepoPath>,
    important_fan_in: usize, important_max_file_lines: usize,
    max_growing_file_lines: usize, max_directory_files: usize,
    important_max_dependency_targets: usize, max_reachable_dependents: super::ReachableLimit,
    reachable_dependents_overrides: Vec<super::ReachableOverride>,
    block_structural_cycles: bool, block_directory_cycles: bool,
    minimum_identical_bytes: usize, max_dependency_targets: usize,
    max_edge_selectors: usize, max_module_exports: usize, max_shape_members: usize,
});
override_fields!(CoverageOverride, CoveragePolicy, {
    allow_partial: bool, allow_node_builtins: bool, block_introduced_gaps: bool,
});
override_fields!(ProviderOverride, ProviderOptions, { roots: Vec<String> });
override_fields!(TargetOverride, TargetPolicy, {
    exclude: Vec<RepoPath>,
    overrides: Vec<PathVerifyOverride>,
});

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
#[expect(
    clippy::struct_field_names,
    reason = "overrides use the same published provider profile names"
)]
pub struct ProvidersOverride {
    pub rust_native: ProviderOverride,
    pub node_native: ProviderOverride,
    pub python_native: ProviderOverride,
}

impl ProvidersOverride {
    pub(super) fn apply(&self, target: &mut ProviderSettings) {
        self.rust_native.apply(&mut target.rust_native);
        self.node_native.apply(&mut target.node_native);
        self.python_native.apply(&mut target.python_native);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct WorkflowOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<WorkflowCheck>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_read_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub verify: VerifyOverride,
    pub headroom: HeadroomOverride,
    pub sense: SenseOverride,
    pub rules: super::RuleOverrides,
    pub targets: TargetOverride,
    pub providers: ProvidersOverride,
    pub coverage: CoverageOverride,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<Vec<NativeProvider>>,
}

impl WorkflowOverride {
    pub(super) fn validate_hook_controls(&self, workflow: Workflow) -> Result<()> {
        ensure!(
            workflow == Workflow::PostEdit || self.match_read_calls.is_none(),
            "matchReadCalls is supported only for post-edit"
        );
        if let Some(checks) = &self.checks {
            ensure!(
                checks.len() <= 2 && (checks.len() < 2 || checks[0] != checks[1]),
                "workflow checks must be a unique list of verify and sense"
            );
        }
        if workflow == Workflow::PostEdit {
            ensure!(
                self.native.as_ref().is_none_or(Vec::is_empty),
                "workflows.post-edit.native must be empty: automatic edit hooks use Fast Verify and optional Sense"
            );
        } else if workflow != Workflow::Stop {
            ensure!(
                self.enabled.is_none() && self.checks.is_none() && self.match_read_calls.is_none(),
                "workflows.{}.enabled and hook check selection are supported only for post-edit and stop",
                workflow.as_str()
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Workflows {
    pub post_edit: WorkflowOverride,
    pub pre_commit: WorkflowOverride,
    pub stop: WorkflowOverride,
    pub ci: WorkflowOverride,
}

impl Workflows {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(super) const fn selected(&self, workflow: Workflow) -> &WorkflowOverride {
        match workflow {
            Workflow::PostEdit => &self.post_edit,
            Workflow::PreCommit => &self.pre_commit,
            Workflow::Stop => &self.stop,
            Workflow::Ci => &self.ci,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowCheck {
    Verify,
    Sense,
}
