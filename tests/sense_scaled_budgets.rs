#![cfg(unix)]

use serde_json::{Value, json};

mod support;
use support::{RepositoryFixture, git, opcore, opcore_json};

fn graph(files: usize, sense: &Value) -> RepositoryFixture {
    let config = json!({"schemaVersion":1,"sense":sense}).to_string();
    let mut sources = vec![(".opcore.json".into(), config)];
    for i in 0..files {
        sources.push((
            format!("src/f{i}.ts"),
            format!("export const v{i} = {i};\n"),
        ));
    }
    RepositoryFixture::new(
        &sources
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect::<Vec<_>>(),
    )
}

fn introduce_chain(fx: &RepositoryFixture) {
    for i in 1..=16 {
        let prior = i - 1;
        fx.write(
            &format!("src/f{i}.ts"),
            &format!(
                "import {{v{prior}}} from './f{prior}';\nexport const v{i} = v{prior} + {i};\n"
            ),
        );
    }
}

fn report(fx: &RepositoryFixture, command: &str, args: &[&str]) -> Value {
    let out = opcore_json(fx, command, args);
    let value = support::json(&out);
    assert!(
        value
            .get("issues")
            .is_none_or(|issues| issues.as_array().is_some_and(Vec::is_empty)),
        "{value:#}"
    );
    value
}

fn radius_findings(value: &Value) -> Vec<&Value> {
    value["interfaceFindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["code"] == "sense.interface.reachable_dependents")
        .collect()
}

#[test]
fn scaled_and_fixed_caps_on_twenty_and_two_hundred_fifty_file_graphs() {
    for files in [20, 250] {
        let fx = graph(files, &json!({"maxReachableDependents":{}}));
        introduce_chain(&fx);
        let value = report(&fx, "sense", &[]);
        let limit = if files == 20 { 15 } else { 25 };
        assert_eq!(value["effectivePolicy"]["maxReachableDependents"], limit);
        assert_eq!(radius_findings(&value).len(), usize::from(files == 20));
        let status = report(&fx, "status", &[]);
        let resolved = &status["policy"]["resolvedReachableDependents"];
        assert_eq!(resolved["limit"], limit);
        assert_eq!(resolved["sourceFiles"], files);
        assert_eq!(
            resolved["origins"]["/sense/maxReachableDependents"],
            "repository"
        );

        fx.write(
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"maxReachableDependents":15}}"#,
        );
        let fixed = report(&fx, "sense", &[]);
        let findings = radius_findings(&fixed);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0]["path"], "src/f0.ts");
        assert_eq!(findings[0]["before"], 0);
        assert_eq!(findings[0]["after"], 16);
        assert_eq!(findings[0]["limit"], 15);

        git(fx.repo(), &["add", "-A"]);
        git(fx.repo(), &["commit", "-qm", "existing debt"]);
        fx.write("src/f19.ts", "export const unrelated = 99;\n");
        assert!(radius_findings(&report(&fx, "sense", &[])).is_empty());
    }
}

#[test]
fn path_budgets_use_longest_literal_prefix_and_can_disable_or_enable_a_cap() {
    let fx = graph(
        20,
        &json!({"maxReachableDependents":1,
        "reachableDependentsOverrides":[
            {"path":"src","maxReachableDependents":30},
            {"path":"src/f0.ts","maxReachableDependents":15}
        ]}),
    );
    introduce_chain(&fx);
    let value = report(&fx, "sense", &[]);
    assert_eq!(radius_findings(&value).len(), 1);
    assert_eq!(radius_findings(&value)[0]["path"], "src/f0.ts");
    fx.write(
        ".opcore.json",
        &json!({"schemaVersion":1,"sense":{
        "maxReachableDependents":0,"reachableDependentsOverrides":[
            {"path":"src","maxReachableDependents":{"percent":10,"minimum":14}},
            {"path":"src/f0.ts","maxReachableDependents":0},
            {"path":"sr","maxReachableDependents":1}
        ]}})
        .to_string(),
    );
    let value = report(&fx, "sense", &[]);
    assert_eq!(radius_findings(&value).len(), 1);
    assert_eq!(radius_findings(&value)[0]["path"], "src/f1.ts");
    assert_eq!(radius_findings(&value)[0]["limit"], 14);
    assert_eq!(
        value["effectivePolicy"]["reachableDependentsOverrides"][0]["maxReachableDependents"],
        14
    );
}

#[test]
fn status_counts_selected_views_and_exclusions_without_source_reads_or_cache() {
    let fx = graph(
        20,
        &json!({"maxReachableDependents":{"percent":100,"minimum":1}}),
    );
    // Invalid syntax and an oversized file do not prevent read-only size inspection.
    fx.write("src/f0.ts", &"(".repeat(4 * 1024 * 1024 + 1));
    fx.write("new.ts", "???");
    fx.write("readme.md", "not source");
    fx.write("unsupported.xyz", "not source");
    std::fs::remove_file(fx.repo().join("src/f1.ts")).unwrap();
    git(fx.repo(), &["update-index", "--skip-worktree", "src/f2.ts"]);
    std::fs::remove_file(fx.repo().join("src/f2.ts")).unwrap();
    fx.write(
        ".opcore.json",
        &json!({"schemaVersion":1,
            "sense":{"maxReachableDependents":{"percent":100,"minimum":1}},
            "targets":{"exclude":["src/f3.ts"]},
            "workflows":{"post-edit":{"sense":{"maxReachableDependents":{"maximum":18}}}}
        })
        .to_string(),
    );
    for (args, expected) in [
        (vec![], 19),
        (vec!["--staged"], 20),
        (vec!["--tree", "HEAD"], 20),
        (vec!["--workflow", "pre-commit"], 20),
        (vec!["--workflow", "ci"], 20),
        (vec!["--workflow", "post-edit"], 18),
    ] {
        let value = report(&fx, "status", &args);
        assert_eq!(
            value["policy"]["resolvedReachableDependents"]["limit"], expected,
            "{args:?}"
        );
        if args == ["--workflow", "post-edit"] {
            let origins = &value["policy"]["resolvedReachableDependents"]["origins"];
            assert_eq!(
                origins["/sense/maxReachableDependents/percent"],
                "repository"
            );
            assert_eq!(
                origins["/sense/maxReachableDependents/maximum"],
                "workflow:post-edit"
            );
        }
    }
    let human = opcore(fx.repo(), fx.cache(), "status", &[]);
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("resolved blast-radius budget"));
    assert!(!fx.cache().exists());
}

#[test]
fn omitted_budgets_remain_disabled_and_workflow_arrays_clear_exemptions() {
    let fx = graph(20, &json!({}));
    introduce_chain(&fx);
    assert!(radius_findings(&report(&fx, "sense", &[])).is_empty());
    let status = report(&fx, "status", &[]);
    assert_eq!(status["policy"]["resolvedReachableDependents"]["limit"], 0);
    assert_eq!(
        status["policy"]["resolvedReachableDependents"]["origins"]["/sense/maxReachableDependents"],
        "default"
    );
    fx.write(".opcore.json", &json!({"schemaVersion":1,"sense":{
        "maxReachableDependents":15,"reachableDependentsOverrides":[{"path":"src","maxReachableDependents":30}]},
        "workflows":{"post-edit":{"sense":{"reachableDependentsOverrides":[]}}}
    }).to_string());
    assert!(radius_findings(&report(&fx, "sense", &[])).is_empty());
    assert_eq!(
        radius_findings(&report(&fx, "sense", &["--workflow", "post-edit"])).len(),
        1
    );
    let status = report(&fx, "status", &["--workflow", "post-edit"]);
    assert_eq!(
        status["policy"]["resolvedReachableDependents"]["origins"]["/sense/reachableDependentsOverrides"],
        "workflow:post-edit"
    );
}

#[test]
fn shrinking_the_repository_does_not_reintroduce_unchanged_blast_radius_debt() {
    let fx = graph(250, &json!({"maxReachableDependents":{}}));
    introduce_chain(&fx);
    git(fx.repo(), &["add", "-A"]);
    git(fx.repo(), &["commit", "-qm", "existing graph"]);
    for i in 20..250 {
        std::fs::remove_file(fx.repo().join(format!("src/f{i}.ts"))).unwrap();
    }
    fx.write("src/f0.ts", "export const v0 = 999;\n");
    let value = report(&fx, "sense", &[]);
    assert_eq!(value["effectivePolicy"]["maxReachableDependents"], 15);
    assert!(radius_findings(&value).is_empty());
}

#[test]
fn status_counts_ignored_worktree_sources_after_index_deletion_like_sense() {
    let fx = graph(
        20,
        &json!({"maxReachableDependents":{"percent":100,"minimum":1}}),
    );
    git(fx.repo(), &["rm", "--cached", "src/f0.ts"]);
    fx.write(".gitignore", "src/f0.ts\n");
    let status = report(&fx, "status", &[]);
    let sense = report(&fx, "sense", &[]);
    assert_eq!(status["policy"]["resolvedReachableDependents"]["limit"], 20);
    assert_eq!(sense["effectivePolicy"]["maxReachableDependents"], 20);
    assert_eq!(
        report(&fx, "status", &["--staged"])["policy"]["resolvedReachableDependents"]["limit"],
        19
    );
}
