mod support;

use serde_json::{Value, json};
use support::{RepositoryFixture, git, json as report, opcore, opcore_json};

fn sense(fixture: &RepositoryFixture, extra: &[&str]) -> Value {
    let mut args = vec!["--allow-partial", "--advisory", "--edges"];
    args.extend_from_slice(extra);
    report(&opcore_json(fixture, "sense", &args))
}

fn configured(fixture: &RepositoryFixture, config: &Value) {
    fixture.write(".opcore.json", &config.to_string());
}

fn has_finding(value: &Value, code: &str) -> bool {
    value["interfaceFindings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["code"] == code)
}

fn headroom(fixture: &RepositoryFixture, path: &str) -> String {
    let result = opcore(fixture.repo(), fixture.cache(), "headroom", &[path]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn guarded_includes_form_introduced_cycles_and_preserve_baseline_debt() {
    let fixture = RepositoryFixture::new(&[
        (
            "a/a.h",
            "#ifndef A_H\n#define A_H\n#include \"../b/b.h\"\nint a(void);\n#endif\n",
        ),
        ("b/b.h", "#ifndef B_H\n#define B_H\nint b(void);\n#endif\n"),
        (
            "main.c",
            "#include \"a/a.h\"\nint main(void) { return a(); }\n",
        ),
    ]);
    configured(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"blockDirectoryCycles":true}}),
    );
    fixture.write(
        "b/b.h",
        "#ifndef B_H\n#define B_H\n#include \"../a/a.h\"\nint b(void);\n#endif\n",
    );
    let value = sense(&fixture, &[]);
    assert_eq!(value["after"]["runtimeEdges"], 3, "{value:#}");
    assert_eq!(value["introducedCycles"][0]["memberCount"], 2, "{value:#}");
    assert_eq!(
        value["introducedDirectoryCycles"].as_array().unwrap().len(),
        1,
        "{value:#}"
    );
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "existing cycle"]);
    fixture.write(
        "main.c",
        "#include \"a/a.h\"\nint main(void) { return a() + 1; }\n",
    );
    let baseline = sense(&fixture, &[]);
    assert!(
        baseline["introducedCycles"].as_array().unwrap().is_empty(),
        "{baseline:#}"
    );
    assert!(
        opcore_json(&fixture, "sense", &["--allow-partial"])
            .status
            .success()
    );
}

#[test]
fn include_search_precedence_ambiguity_external_and_dynamic_coverage() {
    let fixture = RepositoryFixture::new(&[
        ("src/main.c", "int main(void) { return 0; }\n"),
        ("src/local.h", "int local(void);\n"),
        ("local.h", "int root_local(void);\n"),
        ("root.h", "int root(void);\n"),
        ("inc/api.h", "int api(void);\n"),
        ("other/api.h", "int other(void);\n"),
    ]);
    configured(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"cIncludePaths":["inc"]}}),
    );
    fixture.write("src/main.c", "#include \"local.h\"\n#include \"root.h\"\n#include \"api.h\"\n#include <stdio.h>\n#include \"./missing.h\"\n#include HEADER\n");
    let value = sense(&fixture, &[]);
    assert_eq!(
        value["after"]["coverage"]["resolvedReferences"], 3,
        "{value:#}"
    );
    assert_eq!(value["after"]["coverage"]["externalReferences"], 1);
    assert_eq!(value["after"]["coverage"]["unresolvedReferences"], 1);
    assert_eq!(
        value["after"]["coverage"]["unsupportedDynamicReferences"],
        1
    );
    let edges = value["after"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|edge| edge["target"] == "src/local.h"));
    assert!(!edges.iter().any(|edge| edge["target"] == "local.h"));
    configured(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"cIncludePaths":["inc","other"]}}),
    );
    let ambiguous = sense(&fixture, &[]);
    assert_eq!(
        ambiguous["after"]["coverage"]["ambiguousReferences"], 1,
        "{ambiguous:#}"
    );
    assert_eq!(ambiguous["after"]["runtimeEdges"], 2);
}

#[test]
fn header_interfaces_shapes_headroom_and_rule_controls_share_measurements() {
    let fixture = RepositoryFixture::new(&[
        ("api.h", "int first(void);\nstruct Item { int one; };\n"),
        ("api.c", "int implementation(void) { return 1; }\n"),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"maxModuleExports":2,"maxShapeMembers":1},
        "headroom":{"metrics":["fileLines","moduleExports"]},
        "rules":{"sense.interface.module_exports":{"severity":"error"},"sense.interface.shape_members":{"severity":"error"}}});
    configured(&fixture, &config);
    let grown = "int first(void);\nextern int value;\nstruct Item { int one, two; };\n";
    fixture.write("api.h", grown);
    fixture.write("api.c", grown);
    fixture.write("tests/test_api.h", grown);
    fixture.write("api_test.h", grown);
    let value = sense(&fixture, &[]);
    for code in [
        "sense.interface.module_exports",
        "sense.interface.shape_members",
    ] {
        assert!(has_finding(&value, code), "{value:#}");
    }
    assert!(
        value["interfaceFindings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["path"] == "api.h"),
        "{value:#}"
    );
    assert!(headroom(&fixture, "api.h").contains("module exports 3/2"));
    assert!(headroom(&fixture, "api.c").is_empty());
    assert!(headroom(&fixture, "tests/test_api.h").is_empty());
    assert!(headroom(&fixture, "api_test.h").is_empty());
    config["rules"]["sense.interface.module_exports"]["exclude"] = json!(["api.h"]);
    config["rules"]["sense.interface.shape_members"] = json!({"severity":"off"});
    configured(&fixture, &config);
    let excluded = sense(&fixture, &[]);
    assert!(!has_finding(&excluded, "sense.interface.module_exports"));
    assert!(!has_finding(&excluded, "sense.interface.shape_members"));
    assert!(headroom(&fixture, "api.h").is_empty());
}

#[test]
fn shared_header_blast_radius_and_dependency_headroom_use_configured_roots() {
    let fixture = RepositoryFixture::new(&[
        ("include/shared.h", "int shared(void);\n"),
        ("include/extra.h", "int extra(void);\n"),
        ("one.c", "#include \"shared.h\"\n"),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"cIncludePaths":["include"],
        "maxReachableDependents":{"percent":10,"minimum":1,"maximum":5},"maxDependencyTargets":1},
        "headroom":{"metrics":["fileLines","dependencyTargets"]},
        "rules":{"sense.interface.dependency_targets":{"severity":"error"}}});
    configured(&fixture, &config);
    fixture.write("two.c", "#include \"shared.h\"\n#include \"extra.h\"\n");
    let value = sense(&fixture, &[]);
    assert!(
        has_finding(&value, "sense.interface.reachable_dependents"),
        "{value:#}"
    );
    assert!(
        has_finding(&value, "sense.interface.dependency_targets"),
        "{value:#}"
    );
    assert!(headroom(&fixture, "two.c").contains("confirmed dependency targets 2/1"));
    config["sense"]["reachableDependentsOverrides"] =
        json!([{"path":"include","maxReachableDependents":0}]);
    configured(&fixture, &config);
    assert!(!has_finding(
        &sense(&fixture, &[]),
        "sense.interface.reachable_dependents"
    ));
}

#[test]
fn exact_and_prefix_document_ownership_enforce_header_shape_changes() {
    for prefix in [false, true] {
        let config = json!({"schemaVersion":1,"sense":{"importantFanIn":1},
            "documentation":{"bindings":[{"source":if prefix {"include"} else {"include/api.h"},"document":"docs/api.md","prefix":prefix}]}});
        let fixture = RepositoryFixture::new(&[
            (".opcore.json", &config.to_string()),
            ("include/api.h", "struct Item { int one; };\n"),
            ("main.c", "#include \"include/api.h\"\n"),
            ("docs/api.md", "API contract\n"),
        ]);
        fixture.write("include/api.h", "struct Item { int one, two; };\n");
        let value = sense(&fixture, &[]);
        assert!(
            value["documentationRequirements"]
                .to_string()
                .contains("sense.documentation.document_not_updated"),
            "{value:#}"
        );
        fixture.write("docs/api.md", "API contract with two fields\n");
        assert!(
            !sense(&fixture, &[])["documentationRequirements"]
                .to_string()
                .contains("sense.documentation.document_not_updated")
        );
    }
}

#[test]
fn selected_configuration_views_and_workflow_array_replacement_are_exact() {
    let fixture = RepositoryFixture::new(&[
        (
            ".opcore.json",
            "{\"schemaVersion\":1,\"sense\":{\"cIncludePaths\":[\"inc\"]},\"workflows\":{\"ci\":{\"sense\":{\"cIncludePaths\":[]}}}}",
        ),
        ("inc/api.h", "int api(void);\n"),
        ("main.c", "int main(void) {return 0;}\n"),
    ]);
    fixture.write("main.c", "#include \"api.h\"\n");
    git(fixture.repo(), &["add", "main.c"]);
    configured(&fixture, &json!({"schemaVersion":1}));
    assert_eq!(sense(&fixture, &["--staged"])["after"]["runtimeEdges"], 1);
    assert_eq!(sense(&fixture, &[])["after"]["runtimeEdges"], 0);
    assert_eq!(
        sense(&fixture, &["--staged", "--workflow", "ci"])["after"]["runtimeEdges"],
        0
    );
    git(fixture.repo(), &["commit", "-qm", "include"]);
    assert_eq!(
        sense(&fixture, &["--tree", "HEAD"])["after"]["runtimeEdges"],
        1
    );
}

#[test]
fn include_configuration_rejects_unsafe_duplicate_and_excessive_paths() {
    let fixture = RepositoryFixture::new(&[("api.h", "int api(void);\n")]);
    for paths in [
        json!(["../escape"]),
        json!(["/absolute"]),
        json!(["a\\b"]),
        json!(["."]),
        json!(["inc", "inc"]),
        json!(vec!["inc"; 257]),
        json!(null),
    ] {
        configured(
            &fixture,
            &json!({"schemaVersion":1,"sense":{"cIncludePaths":paths}}),
        );
        assert!(
            !opcore_json(&fixture, "sense", &["--allow-partial"])
                .status
                .success(),
            "{paths}"
        );
    }
}

#[cfg(unix)]
#[test]
fn include_roots_reject_symlinks_in_worktree_index_and_tree_views() {
    let fixture = RepositoryFixture::new(&[
        ("real/api.h", "int api(void);\n"),
        ("main.c", "#include \"api.h\"\n"),
    ]);
    std::os::unix::fs::symlink("real", fixture.repo().join("linked")).unwrap();
    configured(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"cIncludePaths":["linked/nested"]}}),
    );
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "symlink root"]);
    for args in [
        vec!["--allow-partial"],
        vec!["--allow-partial", "--staged"],
        vec!["--allow-partial", "--tree", "HEAD"],
    ] {
        let result = opcore_json(&fixture, "sense", &args);
        assert!(!result.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("symlink"));
    }
}

#[test]
fn enum_union_and_anonymous_typedef_shapes_grow_without_reblocking_baseline_debt() {
    let fixture = RepositoryFixture::new(&[(
        "api.h",
        "enum E { ONE };\nunion U { int one; };\ntypedef struct { int one; } A;\n",
    )]);
    configured(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"maxShapeMembers":1},"rules":{"sense.interface.shape_members":{"severity":"error"}}}),
    );
    let grown = "enum E { ONE, TWO };\nunion U { int one; char two; };\ntypedef struct { int one, two; } A;\n";
    fixture.write("api.h", grown);
    let value = sense(&fixture, &[]);
    let shapes = value["interfaceFindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["code"] == "sense.interface.shape_members")
        .collect::<Vec<_>>();
    assert_eq!(shapes.len(), 3, "{value:#}");
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "baseline shapes"]);
    fixture.write("api.h", &format!("// only a comment changed\n{grown}"));
    assert!(!has_finding(
        &sense(&fixture, &[]),
        "sense.interface.shape_members"
    ));
}

#[test]
fn static_and_nested_tag_growth_reaches_limits_headroom_and_documentation() {
    for (before, after, exports) in [
        (
            "static struct Public { int a; } storage;\n",
            "static struct Public { int a, b; } storage;\n",
            1,
        ),
        (
            "struct Outer { struct Public { int a; } value; };\n",
            "struct Outer { struct Public { int a, b; } value; };\n",
            2,
        ),
    ] {
        let config = json!({"schemaVersion":1,"sense":{"maxShapeMembers":1,"maxModuleExports":1,"importantFanIn":1},
            "headroom":{"metrics":["fileLines","moduleExports"]},
            "rules":{"sense.interface.shape_members":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}},
            "documentation":{"bindings":[{"source":"api.h","document":"api.md"}]}});
        let fixture = RepositoryFixture::new(&[
            (".opcore.json", &config.to_string()),
            ("api.h", before),
            ("main.c", "#include \"api.h\"\n"),
            ("api.md", "API\n"),
        ]);
        fixture.write("api.h", after);
        let value = sense(&fixture, &[]);
        let findings = value["interfaceFindings"].as_array().unwrap();
        assert!(
            findings
                .iter()
                .any(|item| item["code"] == "sense.interface.shape_members"
                    && item["entity"] == "struct Public"),
            "{value:#}"
        );
        assert!(
            !findings.iter().any(|item| item["entity"] == "struct Outer"),
            "{value:#}"
        );
        assert!(headroom(&fixture, "api.h").contains(&format!("module exports {exports}/1")));
        assert!(
            value["documentationRequirements"]
                .to_string()
                .contains("sense.documentation.document_not_updated"),
            "{value:#}"
        );
        fixture.write("api.md", "API with a and b\n");
        assert!(
            !sense(&fixture, &[])["documentationRequirements"]
                .to_string()
                .contains("sense.documentation.document_not_updated")
        );
        git(fixture.repo(), &["add", "."]);
        git(fixture.repo(), &["commit", "-qm", "baseline tag growth"]);
        fixture.write("api.h", &format!("// unchanged interface\n{after}"));
        assert!(!has_finding(
            &sense(&fixture, &[]),
            "sense.interface.shape_members"
        ));
    }
}
