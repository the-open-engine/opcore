#![cfg(unix)]

use std::fmt::Write as _;

use serde_json::Value;

mod support;
use support::{RepositoryFixture, git, json, opcore, opcore_json};

fn oversized_region_source() -> String {
    let mut source = String::from("let total = 0;\n");
    for index in 0..15_000 {
        writeln!(source, "total += {index};").unwrap();
    }
    source
}

fn incomplete_sense_report(fixture: &RepositoryFixture) -> Value {
    let output = opcore_json(fixture, "sense", &[]);
    assert!(!output.status.success());
    let report = json(&output);
    assert_eq!(report["status"], "incomplete");
    report
}

fn issue_by_code<'a>(report: &'a Value, code: &str) -> &'a Value {
    report["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["code"] == code)
        .unwrap()
}

#[test]
fn empty_staged_sense_keeps_baseline_gaps_visible_without_blocking() {
    let fixture = RepositoryFixture::new(&[(
        "main.mjs",
        "import { readFile } from 'node:fs/promises';\nexport { readFile };\n",
    )]);
    let empty = opcore_json(&fixture, "sense", &["--staged"]);
    assert!(empty.status.success());
    let empty = json(&empty);
    assert_eq!(empty["status"], "partial");
    assert_eq!(empty["changedFiles"], 0);
    assert_eq!(empty["after"]["coverage"]["nodeBuiltinReferences"], 1);

    let human = opcore(fixture.repo(), fixture.cache(), "sense", &["--staged"]);
    assert!(human.status.success());
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(
        human.contains("baseline coverage remains partial"),
        "{human}"
    );
    assert!(!human.contains("rerun with --allow-partial"), "{human}");

    fixture.write(
        "main.mjs",
        "import { readFile } from 'node:fs/promises';\nexport const changed = readFile;\n",
    );
    git(fixture.repo(), &["add", "main.mjs"]);
    let changed = opcore_json(&fixture, "sense", &["--staged"]);
    assert!(!changed.status.success());
    assert_eq!(json(&changed)["changedFiles"], 1);
}

#[test]
fn node_builtin_acknowledgment_does_not_accept_other_resolution_gaps() {
    let fixture = RepositoryFixture::new(&[
        ("local.mjs", "export const value = 42;\n"),
        (
            "main.mjs",
            "import { value } from './local.mjs';\nexport { value };\n",
        ),
    ]);
    let local = opcore_json(&fixture, "sense", &[]);
    assert!(local.status.success());
    let local = json(&local);
    assert_eq!(local["status"], "clean");
    assert_eq!(local["after"]["coverage"]["resolvedReferences"], 1);
    assert_eq!(local["after"]["coverage"]["externalReferences"], 0);

    fixture.write(
        "main.mjs",
        concat!(
            "import { value } from './local.mjs';\n",
            "import { readFile } from 'node:fs/promises';\n",
            "export { value, readFile };\n",
        ),
    );

    let default = opcore_json(&fixture, "sense", &[]);
    assert!(!default.status.success());
    assert!(
        String::from_utf8_lossy(&default.stderr).contains("--allow-node-builtins"),
        "{}",
        String::from_utf8_lossy(&default.stderr)
    );
    let default = json(&default);
    assert_eq!(default["status"], "partial");
    assert_eq!(default["after"]["coverage"]["resolvedReferences"], 1);
    assert_eq!(default["after"]["resolutionGaps"][0]["path"], "main.mjs");
    assert_eq!(
        default["after"]["resolutionGaps"][0]["specifier"],
        "node:fs/promises"
    );
    assert_eq!(
        default["after"]["resolutionGaps"][0]["kind"],
        "node_builtin"
    );

    let builtin = opcore_json(&fixture, "sense", &["--allow-node-builtins"]);
    assert!(builtin.status.success());
    let builtin = json(&builtin);
    assert_eq!(builtin["status"], "partial");
    assert_eq!(builtin["after"]["coverage"]["nodeBuiltinReferences"], 1);
    assert_eq!(builtin["after"]["coverage"]["externalReferences"], 1);

    let human = opcore(fixture.repo(), fixture.cache(), "sense", &[]);
    assert!(!human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_stdout.contains("node built-in: main.mjs"),
        "{human_stdout}"
    );
    assert!(
        human_stdout.contains("--allow-node-builtins"),
        "{human_stdout}"
    );

    fixture.write(
        "main.mjs",
        concat!(
            "import { readFile } from 'node:fs/promises';\n",
            "import missing from './missing.mjs';\n",
            "export { readFile, missing };\n",
        ),
    );
    let missing = opcore_json(&fixture, "sense", &["--allow-node-builtins"]);
    assert!(!missing.status.success());
    assert_eq!(
        json(&missing)["after"]["coverage"]["unresolvedReferences"],
        1
    );

    fixture.write(
        "main.mjs",
        "import package_value from 'third-party';\nexport { package_value };\n",
    );
    let package = opcore_json(&fixture, "sense", &["--allow-node-builtins"]);
    assert!(!package.status.success());
    assert_eq!(json(&package)["after"]["coverage"]["externalReferences"], 1);
}

#[test]
fn python_absolute_imports_resolve_only_unique_siblings_in_json_and_human_output() {
    let fixture = RepositoryFixture::new(&[("target.py", "value = 42\n")]);
    fixture.write("uses_absolute.py", "import target\nimport missing.module\n");

    let report = {
        let output = opcore_json(&fixture, "sense", &[]);
        assert!(!output.status.success());
        json(&output)
    };
    assert_eq!(report["status"], "partial");
    assert_eq!(report["after"]["runtimeEdges"], 1);
    assert_eq!(report["after"]["coverage"]["resolvedReferences"], 1);
    assert_eq!(report["after"]["coverage"]["ambiguousReferences"], 1);
    assert_eq!(report["after"]["coverage"]["externalReferences"], 0);
    assert_eq!(
        report["after"]["resolutionGaps"][0]["path"],
        "uses_absolute.py"
    );
    assert_eq!(
        report["after"]["resolutionGaps"][0]["specifier"],
        "missing.module"
    );
    assert_eq!(report["after"]["resolutionGaps"][0]["kind"], "ambiguous");

    let human_output = opcore(fixture.repo(), fixture.cache(), "sense", &[]);
    assert!(!human_output.status.success());
    let human = String::from_utf8_lossy(&human_output.stdout);
    assert!(
        human.contains("ambiguous reference: uses_absolute.py imports \"missing.module\""),
        "{human}"
    );
    assert!(
        !human.contains("external reference: uses_absolute.py"),
        "{human}"
    );
}

#[test]
fn resolution_gap_evidence_is_bounded_and_deterministic() {
    let fixture = RepositoryFixture::new(&[("main.mjs", "export const before = true;\n")]);
    fixture.write(
        "main.mjs",
        concat!(
            "import 'node:zlib';\n",
            "import 'node:url';\n",
            "import 'node:tty';\n",
            "import 'node:tls';\n",
            "import 'node:timers/promises';\n",
            "import 'node:stream/web';\n",
            "export const after = true;\n",
        ),
    );

    let output = opcore_json(&fixture, "sense", &["--allow-node-builtins"]);
    assert!(output.status.success());
    let report = json(&output);
    let gaps = report["after"]["resolutionGaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 5);
    assert_eq!(gaps[0]["specifier"], "node:stream/web");
    assert_eq!(gaps[4]["specifier"], "node:url");
    assert_eq!(report["after"]["resolutionGapsTruncated"], true);
}

#[test]
fn unknown_node_scheme_name_is_not_acknowledged_as_a_builtin() {
    let fixture = RepositoryFixture::new(&[("main.mjs", "export const before = true;\n")]);
    fixture.write(
        "main.mjs",
        "import value from 'node:not-real';\nexport { value };\n",
    );

    let output = opcore_json(&fixture, "sense", &["--allow-node-builtins"]);
    assert!(!output.status.success());
    let report = json(&output);
    assert_eq!(report["status"], "partial");
    assert_eq!(report["after"]["coverage"]["nodeBuiltinReferences"], 0);
    assert_eq!(report["after"]["coverage"]["externalReferences"], 1);
    assert_eq!(report["after"]["resolutionGaps"][0]["kind"], "external");
}

#[tokio::test]
async fn graph_export_keeps_confirmed_imports_only_when_the_limit_is_unrelated() {
    use opcore::api::dependency_graph;

    let large = format!("import './dep.js';\n{}", oversized_region_source());
    let fixture = RepositoryFixture::new(&[
        ("large.js", &large),
        ("dep.js", "export const n = 1;"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"rules":{"sense.duplication.token_region":{"severity":"error"}}}"#,
        ),
    ]);
    let cli = opcore_json(&fixture, "sense", &["--tree", "HEAD", "--edges"]);
    assert!(!cli.status.success());
    let report = json(&cli);
    assert_eq!(report["status"], "incomplete");
    let graph = dependency_graph(fixture.repo(), "HEAD").await.unwrap();
    assert!(graph.partial);
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.edges[0].target, "dep.js");
    assert_eq!(serde_json::json!(graph.edges), report["after"]["edges"]);
    assert_eq!(
        serde_json::json!(graph.coverage),
        report["after"]["coverage"]
    );

    // An independent dependency limit on the same tree still blocks the export.
    let mut imports = String::new();
    for index in 0..4_097 {
        writeln!(imports, "import './dep{index}.js';").unwrap();
    }
    fixture.write("imports.js", &imports);
    git(fixture.repo(), &["add", "imports.js"]);
    git(
        fixture.repo(),
        &["commit", "-qm", "exceed dependency fact limit"],
    );
    let error = dependency_graph(fixture.repo(), "HEAD").await.unwrap_err();
    assert!(
        error.to_string().contains("dependency/interface facts"),
        "{error}"
    );
}

#[test]
fn duplicate_file_limit_reports_stage_limit_view_path_and_recovery() {
    let fixture = RepositoryFixture::new(&[
        ("baseline.js", "export const baseline = true;\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"rules":{"sense.duplication.token_region":{"severity":"error"}}}"#,
        ),
    ]);
    fixture.write("large.js", &oversized_region_source());

    let report = incomplete_sense_report(&fixture);
    let issue = issue_by_code(&report, "dedup_region_file_limit");
    assert_eq!(issue["stage"], "token_region_file_extraction");
    assert_eq!(issue["views"], Value::from(vec!["after"]));
    assert_eq!(issue["limit"], 4_096);
    assert_eq!(issue["processed"], 4_096);
    assert_eq!(issue["paths"], Value::from(vec!["large.js"]));
    assert!(
        issue["nextStep"]
            .as_str()
            .unwrap()
            .contains("No runtime option")
    );
    assert!(
        issue["nextStep"]
            .as_str()
            .unwrap()
            .contains(r#"{"schemaVersion":1,"targets":{"exclude":["generated","vendor"]}}"#)
    );
    let docs_route = format!(
        "/v{}.{}/docs/configuration.html#select-targets",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR")
    );
    assert!(issue["nextStep"].as_str().unwrap().contains(&docs_route));
}

#[test]
fn duplicate_file_limit_keeps_complete_json_paths_and_samples_human_output() {
    let fixture = RepositoryFixture::new(&[
        ("baseline.js", "export const baseline = true;\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"rules":{"sense.duplication.token_region":{"severity":"error"}}}"#,
        ),
    ]);
    let source = oversized_region_source();
    let expected_paths = (0..12)
        .map(|index| format!("vendor/bundle{index:02}.min.js"))
        .collect::<Vec<_>>();
    for path in &expected_paths {
        fixture.write(path, &source);
    }

    let report = incomplete_sense_report(&fixture);
    let issue = issue_by_code(&report, "dedup_region_file_limit");
    assert_eq!(issue["paths"], Value::from(expected_paths.clone()));
    assert_eq!(issue["pathsTruncated"], Value::Null);
    let next_step = issue["nextStep"].as_str().unwrap();
    assert!(next_step.contains("targets.exclude"), "{next_step}");
    assert!(
        next_step.contains(&format!(
            "/v{}.{}/docs/configuration.html#select-targets",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR")
        )),
        "{next_step}"
    );

    let human = opcore(fixture.repo(), fixture.cache(), "sense", &[]);
    assert!(!human.status.success());
    let human = String::from_utf8_lossy(&human.stdout);
    let affected = human
        .lines()
        .find(|line| line.contains("complete bounded evidence is available with --json"))
        .unwrap();
    for path in &expected_paths[..5] {
        assert!(affected.contains(path), "{affected}");
    }
    assert!(!affected.contains(&expected_paths[5]), "{affected}");
    assert!(affected.contains("showing 5 of 12"), "{affected}");
}

#[cfg(unix)]
fn fixture_with_staged_source_link() -> RepositoryFixture {
    let fixture = RepositoryFixture::new(&[("main.js", "export const value = 1;\n")]);
    std::os::unix::fs::symlink("main.js", fixture.repo().join("alias.js")).unwrap();
    git(fixture.repo(), &["add", "alias.js"]);
    fixture
}

#[cfg(unix)]
#[test]
fn tracked_source_symlink_is_unsupported_coverage_not_a_capture_failure() {
    let fixture = fixture_with_staged_source_link();
    git(fixture.repo(), &["commit", "-qm", "link"]);
    fixture.write("main.js", "export const value = 2;\n");

    let worktree = json(&opcore_json(&fixture, "sense", &[]));
    git(fixture.repo(), &["add", "main.js"]);
    let staged = json(&opcore_json(&fixture, "sense", &["--staged"]));
    for report in [&worktree, &staged] {
        assert_eq!(report["status"], "partial", "{report}");
        assert!(report["issues"].as_array().unwrap().is_empty(), "{report}");
        for view in ["before", "after"] {
            let coverage = &report[view]["coverage"];
            assert_eq!(coverage["files"], 2, "{report}");
            assert_eq!(
                coverage["completeFiles"], 1,
                "the regular file is still analyzed: {report}"
            );
            assert_eq!(
                coverage["unsupportedFiles"], 1,
                "the link is never followed: {report}"
            );
        }
        assert_eq!(
            report["changedFiles"], 1,
            "an unchanged link is not a change: {report}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_staged_source_symlink_counts_as_an_unsupported_change() {
    let fixture = fixture_with_staged_source_link();
    let staged = json(&opcore_json(&fixture, "sense", &["--staged"]));
    assert_eq!(staged["status"], "partial", "{staged}");
    assert!(staged["issues"].as_array().unwrap().is_empty(), "{staged}");
    assert_eq!(
        staged["before"]["coverage"]["unsupportedFiles"], 0,
        "{staged}"
    );
    assert_eq!(
        staged["after"]["coverage"]["unsupportedFiles"], 1,
        "{staged}"
    );
    assert_eq!(staged["changedFiles"], 1, "{staged}");
}
