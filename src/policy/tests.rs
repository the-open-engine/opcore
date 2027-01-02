use std::{collections::BTreeSet, fs};

use super::*;

fn write(root: &Path, configuration: &str) {
    fs::write(root.join(POLICY_PATH), configuration).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repository(root: &Path) -> GitRepository {
    git(root, &["init", "-q", "--template="]);
    git(root, &["config", "user.name", "Configuration test"]);
    git(
        root,
        &["config", "user.email", "configuration@example.invalid"],
    );
    GitRepository::discover(root).unwrap()
}

#[test]
fn workflow_fields_inherit_and_arrays_replace_without_touching_other_workflows() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    write(
        root.path(),
        r#"{
      "schemaVersion":1,"verify":{"maxParameters":6,"maxNesting":5},
      "targets":{"exclude":["vendor","legacy"]},
      "native":["rust-native"],
      "providers":{"rust-native":{"roots":["crates/core"]}},
      "workflows":{
        "post-edit":{"verify":{"maxParameters":8},"targets":{"exclude":[]}},
        "pre-commit":{"verify":{"maxParameters":3},"native":[]},
        "ci":{"targets":{"exclude":["vendor"]},"providers":{"rust-native":{"roots":["crates/api"]}}}
      }
    }"#,
    );
    let post =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PostEdit)).unwrap();
    assert_eq!(post.policy.verify.max_parameters, 8);
    assert_eq!(post.policy.verify.max_nesting, 5);
    assert!(post.policy.targets.exclude.is_empty());
    assert!(post.policy.native.is_empty());
    assert!(post.policy.coverage.allow_partial);
    assert_eq!(post.origins["/verify/maxParameters"], "workflow:post-edit");
    assert_eq!(post.origins["/verify/maxNesting"], "repository");
    let pre =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PreCommit)).unwrap();
    assert_eq!(pre.policy.verify.max_parameters, 3);
    assert_eq!(pre.policy.targets.exclude.len(), 2);
    assert!(pre.policy.native.is_empty());
    assert!(!pre.policy.coverage.allow_partial);
    let ci = PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::Ci)).unwrap();
    assert_eq!(ci.policy.providers.rust_native.roots, ["crates/api"]);
    assert_eq!(ci.policy.native, [NativeProvider::RustNative]);
    assert_eq!(ci.policy.targets.exclude[0].as_utf8(), Some("vendor"));
}

#[test]
fn strict_post_edit_coverage_is_an_explicit_override() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    for configuration in [
        r#"{"schemaVersion":1,"coverage":{"allowPartial":false}}"#,
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"coverage":{"allowPartial":false}}}}"#,
    ] {
        write(root.path(), configuration);
        let snapshot =
            PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PostEdit)).unwrap();
        assert!(!snapshot.policy.coverage.allow_partial);
    }
}

#[test]
fn selected_git_view_controls_configuration_and_freshness() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    write(
        root.path(),
        r#"{"schemaVersion":1,"verify":{"maxParameters":3}}"#,
    );
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-qm", "base"]);
    git(root.path(), &["branch", "baseline"]);
    write(
        root.path(),
        r#"{"schemaVersion":1,"verify":{"maxParameters":5}}"#,
    );
    git(root.path(), &["add", "."]);
    write(root.path(), "{ malformed unstaged bytes");
    let staged = PolicySnapshot::capture(&repo, ConfigView::Index, None).unwrap();
    assert_eq!(staged.policy.verify.max_parameters, 5);
    let tree = PolicySnapshot::capture(&repo, ConfigView::Tree("baseline".into()), None).unwrap();
    assert_eq!(tree.policy.verify.max_parameters, 3);
    assert!(PolicySnapshot::capture(&repo, ConfigView::Worktree, None).is_err());
    write(
        root.path(),
        r#"{"schemaVersion":1,"verify":{"maxParameters":7}}"#,
    );
    assert!(staged.is_current().unwrap());
    assert!(tree.is_current().unwrap());
    git(root.path(), &["add", "."]);
    assert!(!staged.is_current().unwrap());
    git(root.path(), &["commit", "-qm", "new"]);
    git(root.path(), &["branch", "-f", "baseline", "HEAD"]);
    assert!(!tree.is_current().unwrap());
}

#[test]
fn malformed_unused_workflows_and_unsafe_paths_are_never_ignored() {
    for invalid in [
        r#"{"schemaVersion":1,"workflows":{"other":{}}}"#,
        r#"{"schemaVersion":1,"workflows":{"ci":{"verify":{"maxParameters":null}}}}"#,
        r#"{"schemaVersion":1,"workflows":{"ci":{"verify":{"maxParameters":0,"maxParameters":2}}}}"#,
        r#"{"schemaVersion":1,"workflows":{"ci":{"documentation":{"bindings":[]}}}}"#,
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"native":["rust-native"]}}}"#,
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":"no"}}}"#,
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":null}}}"#,
        r#"{"schemaVersion":1,"workflows":{"pre-commit":{"enabled":false}}}"#,
        r#"{"schemaVersion":1,"workflows":{"ci":{"enabled":false}}}"#,
        r#"{"schemaVersion":1,"enabled":false}"#,
        r#"{"schemaVersion":1,"targets":{"exclude":["../outside"]}}"#,
        r#"{"schemaVersion":1,"providers":{"node-native":{"roots":["apps","apps/web"]}}}"#,
    ] {
        assert!(parse_policy(invalid.as_bytes()).is_err(), "{invalid}");
    }
}

#[test]
fn invalid_nested_settings_name_the_exact_file_and_field() {
    for (configuration, pointer) in [
        (
            r#"{"schemaVersion":1,"workflows":{"pre-commit":{"verify":{"maxParameters":"many"}}}}"#,
            "/workflows/pre-commit/verify/maxParameters",
        ),
        (
            r#"{"schemaVersion":1,"targets":{"exclude":["../outside"]}}"#,
            "/targets/exclude/0",
        ),
        (
            r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":"no"}}}"#,
            "/workflows/post-edit/enabled",
        ),
        (
            r#"{"schemaVersion":1,"workflows":{"pre-commit":{"enabled":false}}}"#,
            "/workflows/pre-commit/enabled",
        ),
        (
            r#"{"schemaVersion":1,"documentation":{"bindings":[{"source":false,"document":"guide.md"}]}}"#,
            "/documentation/bindings/0/source",
        ),
    ] {
        let error = parse_policy(configuration.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(error.contains(POLICY_PATH), "{error}");
        assert!(error.contains(pointer), "{error}");
    }
}

#[test]
fn hypothetical_documentation_cannot_change_an_unselected_workflow() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    let current =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PostEdit)).unwrap();
    assert!(current.validate_hypothetical(Some(br#"{"schemaVersion":1,"documentation":{"bindings":[{"source":"src/a.ts","document":"docs/a.md"}]}}"#)).is_ok());
    assert!(
        current
            .validate_hypothetical(Some(
                br#"{"schemaVersion":1,"workflows":{"pre-commit":{"verify":{"maxParameters":1}}}}"#
            ))
            .is_err()
    );
}

#[test]
fn semantic_digest_ignores_formatting_and_exclusions_are_literal_boundaries() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        r#"{"schemaVersion":1,"targets":{"exclude":["legacy","literal[*].ts"]}}"#,
    );
    let first = PolicySnapshot::load(root.path()).unwrap();
    write(
        root.path(),
        "{\n \"targets\":{\"exclude\":[\"legacy\",\"literal[*].ts\"]}, \"schemaVersion\":1 }\n",
    );
    let second = PolicySnapshot::load(root.path()).unwrap();
    assert_eq!(first.digest, second.digest);
    assert!(!first.is_current().unwrap());
    let targets = &second.policy.targets;
    for path in ["legacy.ts", "legacy-utils/a.ts", "literal1.ts"] {
        assert!(targets.includes(&RepoPath::from_protocol(path).unwrap()));
    }
    for path in ["legacy", "legacy/a.ts", "literal[*].ts"] {
        assert!(!targets.includes(&RepoPath::from_protocol(path).unwrap()));
    }
    assert_eq!(
        schema()["properties"]["verify"]["properties"]["maxNesting"]["maximum"],
        MAX_STRUCTURAL_DEPTH
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["importantFanIn"]["minimum"],
        1
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["importantMaxFileLines"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["maxGrowingFileLines"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["maxDirectoryFiles"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["importantMaxDependencyTargets"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["maxReachableDependents"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["sense"]["properties"]["blockStructuralCycles"]["default"],
        false
    );
    assert_eq!(
        schema()["properties"]["documentation"]["properties"]["maxDocumentLines"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["documentation"]["properties"]["maxRootInstructionLines"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["documentation"]["properties"]["maxBindingsPerDocument"]["default"],
        0
    );
    assert_eq!(
        schema()["properties"]["coverage"]["properties"]["blockIntroducedGaps"]["default"],
        false
    );
    assert_eq!(
        schema()["properties"]["targets"]["properties"]["overrides"]["default"],
        json!([])
    );
    assert!(schema()["properties"]["workflows"]["properties"]["ci"]["properties"]["verify"]["properties"]["maxParameters"].get("default").is_none());
    assert_eq!(
        schema()["properties"]["workflows"]["properties"]["post-edit"]["properties"]["native"]["maxItems"],
        0
    );
    assert_eq!(
        schema()["properties"]["workflows"]["properties"]["post-edit"]["properties"]["enabled"],
        json!({"type":"boolean","default":true})
    );
    assert!(
        schema()["properties"]["workflows"]["properties"]["pre-commit"]["properties"]
            .get("enabled")
            .is_none()
    );
    assert!(
        schema()["properties"]["workflows"]["properties"]["ci"]["properties"]
            .get("enabled")
            .is_none()
    );
}

#[test]
fn post_edit_enabled_toggle_applies_only_to_post_edit_and_rejects_hypothetical_changes() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    let default_post =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PostEdit)).unwrap();
    assert!(default_post.workflow_enabled);
    assert_eq!(default_post.report_configuration()["enabled"], true);

    write(
        root.path(),
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":false}}}"#,
    );
    let disabled_post =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PostEdit)).unwrap();
    assert!(!disabled_post.workflow_enabled);
    assert_eq!(disabled_post.report_configuration()["enabled"], false);
    assert_ne!(disabled_post.digest, default_post.digest);
    assert!(!disabled_post.origins.contains_key("/enabled"));

    let pre =
        PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::PreCommit)).unwrap();
    assert!(pre.workflow_enabled);
    assert!(pre.report_configuration().get("enabled").is_none());

    let ci = PolicySnapshot::capture(&repo, ConfigView::Worktree, Some(Workflow::Ci)).unwrap();
    assert!(ci.workflow_enabled);
    assert!(ci.report_configuration().get("enabled").is_none());

    assert!(
        default_post
            .validate_hypothetical(Some(
                br#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":false}}}"#
            ))
            .is_err()
    );
}

#[test]
fn workflow_observation_detects_auxiliary_changes_without_reading_oversized_contents() {
    let root = tempfile::tempdir().unwrap();
    let repo = repository(root.path());
    fs::write(root.path().join("a.ts"), "export const a = 1;\n").unwrap();
    fs::write(root.path().join("guide.md"), "original").unwrap();
    let paths = BTreeSet::from([RepoPath::from_protocol("guide.md").unwrap()]);
    let before = repo
        .observation_with_auxiliary(&ConfigView::Worktree, None, &paths)
        .unwrap();
    fs::write(
        root.path().join("guide.md"),
        vec![b'x'; MAX_SOURCE_BYTES + 1],
    )
    .unwrap();
    let after = repo
        .observation_with_auxiliary(&ConfigView::Worktree, None, &paths)
        .unwrap();
    assert_ne!(before, after);
}

#[test]
fn missing_policy_is_default_and_exact_config_is_strict() {
    let root = tempfile::tempdir().unwrap();
    let default = PolicySnapshot::load(root.path()).unwrap();
    assert_eq!(default.state, PolicyState::Default);
    fs::write(
        root.path().join(POLICY_PATH),
        r#"{"schemaVersion":1,"verify":{"maxParameters":2}}"#,
    )
    .unwrap();
    let configured = PolicySnapshot::load(root.path()).unwrap();
    assert_eq!(configured.state, PolicyState::Configured);
    assert_eq!(configured.policy.verify.max_parameters, 2);
    assert_ne!(configured.digest, default.digest);
    assert!(!default.is_current().unwrap());
}

#[test]
fn rejects_unknown_duplicate_unsafe_and_oversized_policy() {
    let root = tempfile::tempdir().unwrap();
    for invalid in [
        r#"{"schemaVersion":1,"unknown":true}"#,
        r#"{"schemaVersion":1,"schemaVersion":1}"#,
        r#"{"schemaVersion":2}"#,
        r#"{"schemaVersion":1,"verify":{"maxLineBytes":1048577}}"#,
        r#"{"schemaVersion":1,"sense":{"importantFanIn":0}}"#,
        r#"{"schemaVersion":1,"sense":{"importantMaxFileLines":4194305}}"#,
        r#"{"schemaVersion":1,"sense":{"maxGrowingFileLines":4194305}}"#,
        r#"{"schemaVersion":1,"sense":{"maxDirectoryFiles":10001}}"#,
        r#"{"schemaVersion":1,"sense":{"importantMaxDependencyTargets":200001}}"#,
        r#"{"schemaVersion":1,"sense":{"maxReachableDependents":10001}}"#,
        r#"{"schemaVersion":1,"sense":{"blockStructuralCycles":"yes"}}"#,
        r#"{"schemaVersion":1,"sense":{"blockDirectoryCycles":"yes"}}"#,
        r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":4194305}}"#,
        r#"{"schemaVersion":1,"documentation":{"maxRootInstructionLines":4194305}}"#,
        r#"{"schemaVersion":1,"documentation":{"maxBindingsPerDocument":4097}}"#,
        r#"{"schemaVersion":1,"coverage":{"blockIntroducedGaps":"yes"}}"#,
        r#"{"schemaVersion":1,"targets":{"overrides":[{"paths":[],"verify":{"maxParameters":8}}]}}"#,
        r#"{"schemaVersion":1,"targets":{"overrides":[{"paths":["../bad"],"verify":{"maxParameters":8}}]}}"#,
        r#"{"schemaVersion":1,"targets":{"overrides":[{"paths":["tests"],"verify":{"maxParameters":8}},{"paths":["tests"],"verify":{"maxParameters":9}}]}}"#,
        r#"{"schemaVersion":1,"targets":{"overrides":[{"paths":["tests"],"verify":{"maxFileLines":10,"maxFunctionLines":20}}]}}"#,
    ] {
        fs::write(root.path().join(POLICY_PATH), invalid).unwrap();
        assert!(PolicySnapshot::load(root.path()).is_err(), "{invalid}");
    }
    fs::write(
        root.path().join(POLICY_PATH),
        vec![b' '; MAX_POLICY_BYTES + 1],
    )
    .unwrap();
    assert!(PolicySnapshot::load(root.path()).is_err());
}

#[test]
fn reachable_budgets_merge_fields_and_replace_override_lists() {
    let policy = parse_policy(br#"{
        "schemaVersion":1,
        "sense":{"maxReachableDependents":{"percent":20,"minimum":8},
            "reachableDependentsOverrides":[{"path":"core","maxReachableDependents":50}]},
        "workflows":{
            "ci":{"sense":{"maxReachableDependents":{"maximum":40},"reachableDependentsOverrides":[]}},
            "pre-commit":{"sense":{"maxReachableDependents":12}}
        }
    }"#).unwrap();
    let ci = policy.resolve(Some(Workflow::Ci)).unwrap();
    assert_eq!(ci.sense.max_reachable_dependents.resolve(20), 8);
    assert_eq!(ci.sense.max_reachable_dependents.resolve(250), 40);
    assert!(ci.sense.reachable_dependents_overrides.is_empty());
    let staged = policy.resolve(Some(Workflow::PreCommit)).unwrap();
    assert_eq!(
        staged.sense.max_reachable_dependents,
        ReachableLimit::Fixed(12)
    );
    assert_eq!(staged.sense.reachable_dependents_overrides.len(), 1);
    let schema = schema();
    assert_eq!(
        schema["properties"]["sense"]["properties"]["maxReachableDependents"]["oneOf"][1]["properties"]
            ["percent"]["default"],
        10
    );
}

#[test]
fn reachable_budgets_reject_invalid_scaling_and_path_overrides() {
    for limit in [
        r#"{"percent":0}"#,
        r#"{"percent":101}"#,
        r#"{"percent":1.5}"#,
        r#"{"minimum":0}"#,
        r#"{"minimum":30,"maximum":20}"#,
        r#"{"maximum":10001}"#,
        r#"{"percent":null}"#,
        r#"{"sqrt":2}"#,
        r#"{"percent":10,"percent":20}"#,
        "null",
        "-1",
        "true",
    ] {
        let config =
            format!(r#"{{"schemaVersion":1,"sense":{{"maxReachableDependents":{limit}}}}}"#);
        assert!(
            parse_policy(config.as_bytes()).is_err(),
            "accepted {config}"
        );
    }
    for overrides in [
        r#"[{"path":"../core","maxReachableDependents":30}]"#,
        r#"[{"path":"core"}]"#,
        r#"[{"path":"core","maxReachableDependents":30,"extra":1}]"#,
        r#"[{"path":"core","maxReachableDependents":30},{"path":"core","maxReachableDependents":40}]"#,
        r#"[{"path":"core","maxReachableDependents":{"percent":101}}]"#,
    ] {
        let config = format!(
            r#"{{"schemaVersion":1,"sense":{{"reachableDependentsOverrides":{overrides}}}}}"#
        );
        assert!(
            parse_policy(config.as_bytes()).is_err(),
            "accepted {config}"
        );
    }
    let overrides = (0..257)
        .map(|i| json!({"path":format!("p{i}"),"maxReachableDependents":10}))
        .collect::<Vec<_>>();
    assert!(
        parse_policy(
            &serde_json::to_vec(
                &json!({"schemaVersion":1,"sense":{"reachableDependentsOverrides":overrides}})
            )
            .unwrap()
        )
        .is_err()
    );
}

#[test]
fn stop_settings_merge_precommit_then_stop_and_validate_hook_controls() {
    let raw = br#"{"schemaVersion":1,"verify":{"maxParameters":8},"workflows":{
        "pre-commit":{"verify":{"maxParameters":2,"maxNesting":3},"native":["rust-native"]},
        "stop":{"verify":{"maxParameters":4},"native":[],"checks":["sense"]}}}"#;
    let policy = parse_policy(raw).unwrap();
    let resolved = policy.resolve(Some(Workflow::Stop)).unwrap();
    assert_eq!(resolved.verify.max_parameters, 4);
    assert_eq!(resolved.verify.max_nesting, 3);
    assert!(resolved.native.is_empty());
    for invalid in [
        r#"{"schemaVersion":1,"workflows":{"stop":{"enabled":null}}}"#,
        r#"{"schemaVersion":1,"workflows":{"stop":{"checks":["verify","verify"]}}}"#,
        r#"{"schemaVersion":1,"workflows":{"stop":{"checks":["unknown"]}}}"#,
        r#"{"schemaVersion":1,"workflows":{"stop":{"matchReadCalls":true}}}"#,
        r#"{"schemaVersion":1,"workflows":{"pre-commit":{"checks":[]}}}"#,
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"matchReadCalls":null}}}"#,
    ] {
        assert!(parse_policy(invalid.as_bytes()).is_err(), "{invalid}");
    }
    let schema = schema();
    let workflows = &schema["properties"]["workflows"]["properties"];
    assert_eq!(
        workflows["post-edit"]["properties"]["checks"]["default"],
        json!(["verify"])
    );
    assert_eq!(
        workflows["stop"]["properties"]["checks"]["default"],
        json!(["verify", "sense"])
    );
}
