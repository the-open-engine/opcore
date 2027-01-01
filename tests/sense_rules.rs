#![cfg(unix)]

use serde_json::{Value, json};
use std::fmt::Write as _;
mod support;
use support::{RepositoryFixture, git, json as report_json, opcore, opcore_json};

const REGION: &str = "sense.duplication.token_region";

fn configuration(fixture: &RepositoryFixture, rules: &Value) {
    let mut value: Value = std::fs::read(fixture.repo().join(".opcore.json")).map_or_else(
        |_| json!({"schemaVersion":1}),
        |bytes| serde_json::from_slice(&bytes).unwrap(),
    );
    value["rules"] = rules.clone();
    fixture.write(".opcore.json", &value.to_string());
}

fn sense(fixture: &RepositoryFixture) -> std::process::Output {
    opcore_json(fixture, "sense", &["--allow-partial"])
}

// Different declarations and trailing expressions prevent identical-file/callable suppression.
fn source(extension: &str, name: &str, seed: usize) -> String {
    let block = (0..16)
        .map(|index| match extension {
            "py" | "go" => format!("    shared = shared + values[{index}]\n"),
            _ => format!("    shared = shared + values[{index}];\n"),
        })
        .collect::<String>();
    match extension {
        "py" => {
            format!("def {name}(values):\n    shared = {seed}\n{block}    return shared + {seed}\n")
        }
        "rs" => format!(
            "pub fn {name}(values: &[i32]) -> i32 {{\n    let mut shared = {seed};\n{block}    shared + {seed}\n}}\n"
        ),
        "c" | "h" => format!(
            "int {name}(int *values) {{\n    int shared = {seed};\n{block}    return shared + {seed};\n}}\n"
        ),
        "go" => format!(
            "package sample\nfunc {name}(values []int) int {{\n    shared := {seed}\n{block}    return shared + {seed}\n}}\n"
        ),
        _ => format!(
            "export function {name}(values) {{\n    let shared = {seed};\n{block}    return shared + {seed};\n}}\n"
        ),
    }
}

#[test]
fn token_regions_exclude_language_test_files_by_default_and_can_be_enabled() {
    for (extension, path) in [
        ("ts", "src/widget.test.ts"),
        ("js", "src/widget.spec.js"),
        ("ts", "src/__tests__/widget.ts"),
        ("py", "pkg/test_widget.py"),
        ("py", "pkg/widget_test.py"),
        ("rs", "src/widget_tests.rs"),
        ("rs", "tests/widget.rs"),
        ("go", "pkg/widget_test.go"),
        ("c", "src/test_widget.c"),
        ("c", "src/widget_test.c"),
        ("c", "src/widget_tests.c"),
        ("c", "test/widget.c"),
        ("c", "tests/widget.c"),
        ("c", "__tests__/widget.c"),
        ("h", "tests/widget.h"),
    ] {
        let production = format!("src/original.{extension}");
        let fixture = RepositoryFixture::new(&[(&production, &source(extension, "original", 1))]);
        fixture.write(path, &source(extension, "copy", 2));
        configuration(&fixture, &json!({REGION:{"severity":"error"}}));
        let output = sense(&fixture);
        let report = report_json(&output);
        assert!(output.status.success(), "{path}: {report}");
        assert!(
            report["introducedDuplicates"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{path}"
        );
        configuration(
            &fixture,
            &json!({REGION:{"severity":"error","excludeTests":false}}),
        );
        let output = sense(&fixture);
        let report = report_json(&output);
        assert!(!output.status.success(), "{path}: {report}");
        assert!(
            report["introducedDuplicates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| finding["kind"] == "token_region"),
            "{path}: {report}"
        );
    }
}

#[test]
fn custom_patterns_path_exclusions_and_severity_preserve_exact_counts() {
    let fixture = RepositoryFixture::new(&[("src/original.ts", &source("ts", "original", 1))]);
    fixture.write("quality/check_copy.ts", &source("ts", "copy", 2));
    configuration(
        &fixture,
        &json!({REGION:{"severity":"error","testPatterns":["**/check_*.ts"]}}),
    );
    assert!(sense(&fixture).status.success());
    configuration(
        &fixture,
        &json!({REGION:{"severity":"error","testPatterns":["**/check_*.ts"],"excludeTests":false}}),
    );
    assert!(!sense(&fixture).status.success());
    configuration(
        &fixture,
        &json!({REGION:{"severity":"error","exclude":["quality"]}}),
    );
    assert!(sense(&fixture).status.success());
    fixture.write("quality-other/copy.ts", &source("ts", "third", 3));
    let output = sense(&fixture);
    assert!(!output.status.success());
    let report = report_json(&output);
    assert_eq!(report["introducedDuplicates"][0]["afterCount"], 2);
    configuration(
        &fixture,
        &json!({REGION:{"severity":"warn","exclude":["quality"]}}),
    );
    let output = sense(&fixture);
    assert!(output.status.success());
    let report = report_json(&output);
    assert_eq!(report["status"], "clean");
    assert_eq!(report["warnings"][0]["code"], REGION);
    assert_eq!(report["warnings"][0]["severity"], "warn");
    assert_eq!(
        report["warnings"][0]["evidence"]["finding"]["afterCount"],
        2
    );
    let human = opcore(
        fixture.repo(),
        fixture.cache(),
        "sense",
        &["--allow-partial"],
    );
    assert!(
        String::from_utf8_lossy(&human.stdout).contains("warning [sense.duplication.token_region]")
    );
    configuration(&fixture, &json!({REGION:{"severity":"off"}}));
    let report = report_json(&sense(&fixture));
    assert!(
        report["introducedDuplicates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(report.get("warnings").is_none());
}

#[test]
fn interface_defaults_warn_and_workflow_errors_block() {
    let fixture = RepositoryFixture::new(&[
        ("app.ts", "export const original = 1;\n"),
        ("guide.md", "Original API\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"documentation":{"bindings":[{"source":"app.ts","document":"guide.md"}]}}"#,
        ),
    ]);
    fixture.write("guide.md", "Expanded API\n");
    let exports = (0..22).fold(String::new(), |mut text, index| {
        writeln!(text, "export const item{index} = {index};").unwrap();
        text
    });
    fixture.write("app.ts", &exports);
    fixture.write(
        "consumer.ts",
        "import {item0,item1,item2,item3,item4,item5,item6,item7,item8} from './app';\n",
    );
    let output = sense(&fixture);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = report_json(&output);
    assert!(report["interfaceFindings"].as_array().unwrap().is_empty());
    assert!(report.get("warnings").is_none());
    configuration(
        &fixture,
        &json!({
            "sense.interface.edge_selectors":{"severity":"warn"},
            "sense.interface.module_exports":{"severity":"warn"}
        }),
    );
    let output = sense(&fixture);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = report_json(&output);
    let warnings = report["warnings"].as_array().unwrap();
    for code in [
        "sense.interface.edge_selectors",
        "sense.interface.module_exports",
    ] {
        assert!(warnings.iter().any(|warning| warning["code"] == code));
    }
    git(fixture.repo(), &["add", "."]);
    let workflow = opcore_json(&fixture, "run", &["pre-commit"]);
    assert!(
        workflow.status.success(),
        "{}",
        String::from_utf8_lossy(&workflow.stderr)
    );
    assert_eq!(report_json(&workflow)["status"], "accepted");
    fixture.write(
        ".opcore.json",
        &json!({"schemaVersion":1,"documentation":{"bindings":[{"source":"app.ts","document":"guide.md"}]},"workflows":{"pre-commit":{"rules":{
        "sense.interface.module_exports":{"severity":"error"}}}}})
        .to_string(),
    );
    git(fixture.repo(), &["add", "."]);
    let output = opcore_json(&fixture, "run", &["pre-commit"]);
    assert!(!output.status.success());
    let report = report_json(&output);
    assert_eq!(report["status"], "requires_attention");
    configuration(
        &fixture,
        &json!({"sense.interface.module_exports":{"severity":"off"},
        "sense.interface.edge_selectors":{"severity":"error","exclude":["consumer.ts"]}}),
    );
    assert!(sense(&fixture).status.success());
}

#[test]
fn warning_cycles_are_advisory_but_coverage_stays_honest() {
    let fixture =
        RepositoryFixture::new(&[("a.ts", "export const a=1;\n"), ("b.ts", "import './a';\n")]);
    fixture.write("a.ts", "import './b';\nexport const a=1;\n");
    configuration(
        &fixture,
        &json!({"sense.runtime_cycle":{"severity":"warn"}}),
    );
    let output = sense(&fixture);
    assert!(output.status.success());
    assert_eq!(
        report_json(&output)["warnings"][0]["code"],
        "sense.runtime_cycle"
    );
    fixture.write("broken.ts", "export const = ;\n");
    let output = opcore_json(&fixture, "sense", &[]);
    assert!(!output.status.success());
    assert_eq!(report_json(&output)["status"], "partial");
}

#[test]
fn renaming_a_test_into_production_does_not_fabricate_duplicate_growth() {
    let original = source("ts", "original", 1);
    let copy = source("ts", "copy", 2);
    let fixture = RepositoryFixture::new(&[("original.ts", &original), ("copy.test.ts", &copy)]);
    git(fixture.repo(), &["mv", "copy.test.ts", "copy.ts"]);
    let output = sense(&fixture);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        report_json(&output)["introducedDuplicates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn warning_identical_files_do_not_hide_error_callable_findings() {
    let original = source("ts", "original", 1);
    let fixture = RepositoryFixture::new(&[("original.ts", &original)]);
    fixture.write("copy.ts", &original);
    configuration(
        &fixture,
        &json!({
            "sense.duplication.identical_file":{"severity":"warn"},
            "sense.duplication.callable_body":{"severity":"error"}
        }),
    );
    let output = sense(&fixture);
    let report = report_json(&output);
    assert!(!output.status.success());
    assert!(
        report["introducedDuplicates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "callable_body")
    );
    assert_eq!(
        report["warnings"][0]["code"],
        "sense.duplication.identical_file"
    );
    configuration(
        &fixture,
        &json!({
            "sense.duplication.identical_file":{"exclude":["copy.ts"]},
            "sense.duplication.callable_body":{"exclude":["copy.ts"]},
            REGION:{"exclude":["copy.ts"]}
        }),
    );
    assert!(sense(&fixture).status.success());
}

#[test]
fn documentation_rule_warns_without_requiring_attention() {
    let fixture = RepositoryFixture::new(&[
        ("app.ts", "export const app = 1;\n"),
        ("guide.md", "One line\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":1,"bindings":[{"source":"app.ts","document":"guide.md"}]},"rules":{"sense.documentation.max_document_lines":{"severity":"warn"}}}"#,
        ),
    ]);
    fixture.write("app.ts", "export const app = 2;\n");
    fixture.write("guide.md", "One line\nAnother line\n");
    let output = sense(&fixture);
    let report = report_json(&output);
    assert!(output.status.success(), "{report}");
    assert_eq!(report["status"], "clean");
    assert_eq!(
        report["warnings"][0]["code"],
        "sense.documentation.max_document_lines"
    );
}

#[test]
fn checked_in_schema_matches_the_generated_contract() {
    let output = std::process::Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .args(["rules", "--schema"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let generated: Value = serde_json::from_slice(&output.stdout).unwrap();
    let checked_in: Value = serde_json::from_str(include_str!("../.opcore.schema.json")).unwrap();
    assert_eq!(generated, checked_in);
    assert_eq!(
        generated["properties"]["rules"]["additionalProperties"],
        false
    );
    assert_eq!(
        generated["properties"]["rules"]["properties"][REGION]["properties"]["excludeTests"]["default"],
        true
    );
}

#[test]
fn advisory_or_excluded_hub_rules_do_not_hide_general_errors() {
    for (specific, general, thresholds, before, after) in [
        (
            "sense.interface.important_file_lines",
            "sense.interface.growing_file_lines",
            json!({"importantFanIn":1,"importantMaxFileLines":1,"maxGrowingFileLines":2}),
            "export const a = 1;\n",
            "export const a = 1;\nexport const b = 2;\nexport const c = 3;\n",
        ),
        (
            "sense.interface.important_dependency_targets",
            "sense.interface.dependency_targets",
            json!({"importantFanIn":1,"importantMaxDependencyTargets":1,"maxDependencyTargets":2}),
            "import './dep1';\n",
            "import './dep1';\nimport './dep2';\nimport './dep3';\n",
        ),
    ] {
        let fixture = RepositoryFixture::new(&[
            ("hub.ts", before),
            ("user.ts", "import './hub';\n"),
            ("dep1.ts", "export const one = 1;\n"),
            ("dep2.ts", "export const two = 2;\n"),
            ("dep3.ts", "export const three = 3;\n"),
        ]);
        fixture.write("hub.ts", after);
        fixture.write(
            ".opcore.json",
            &json!({"schemaVersion":1,"sense":thresholds}).to_string(),
        );
        for override_rule in [
            json!({"severity":"warn"}),
            json!({"severity":"off"}),
            json!({"exclude":["hub.ts"]}),
        ] {
            configuration(
                &fixture,
                &json!({specific:override_rule, general:{"severity":"error"}}),
            );
            let output = sense(&fixture);
            let report = report_json(&output);
            assert!(!output.status.success(), "{report}");
            assert!(
                report["interfaceFindings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["code"] == general),
                "{report}"
            );
        }
    }
}

#[test]
fn lean_defaults_keep_core_invariants_blocking_and_noisy_rules_quiet() {
    let original = source("ts", "original", 1);
    let mut files = vec![
        ("src/original.ts".to_owned(), original),
        (
            "src/hub.ts".to_owned(),
            "export const base = 1;\n".to_owned(),
        ),
    ];
    for index in 0..22 {
        files.push((
            format!("src/dep{index}.ts"),
            format!("export const dep{index} = {index};\n"),
        ));
    }
    let refs = files
        .iter()
        .map(|(path, body)| (path.as_str(), body.as_str()))
        .collect::<Vec<_>>();
    let fixture = RepositoryFixture::new(&refs);

    // Exceed dependency_targets (22 > 20), module_exports (22 > 20), shape_members (22 > 20),
    // edge_selectors (9 > 8), token_region duplication, and newly-important missing_binding.
    let mut hub = String::new();
    for index in 0..22 {
        writeln!(hub, "import {{ dep{index} }} from './dep{index}';").unwrap();
        writeln!(hub, "export const out{index} = dep{index};").unwrap();
    }
    hub.push_str("export interface Wide {\n");
    for index in 0..22 {
        writeln!(hub, "  field{index}: number;").unwrap();
    }
    hub.push_str("}\n");
    fixture.write("src/hub.ts", &hub);
    fixture.write(
        "src/consumer.ts",
        "import {out0,out1,out2,out3,out4,out5,out6,out7,out8} from './hub';\nexport const sum = out0+out1+out2+out3+out4+out5+out6+out7+out8;\n",
    );
    fixture.write("src/copy.ts", &source("ts", "copied", 2));

    let quiet = sense(&fixture);
    assert!(quiet.status.success(), "{}", report_json(&quiet));
    let report = report_json(&quiet);
    assert_eq!(report["status"], "clean");
    assert!(report.get("warnings").is_none());
    assert!(
        report["introducedDuplicates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(report["interfaceFindings"].as_array().unwrap().is_empty());
    assert!(
        report["documentationRequirements"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Core invariants still block out of the box: identical file copy and runtime cycle.
    fixture.write("src/exact_copy.ts", &source("ts", "original", 1));
    let dup = sense(&fixture);
    assert!(!dup.status.success());
    assert_eq!(
        report_json(&dup)["introducedDuplicates"][0]["kind"],
        "identical_file"
    );
    std::fs::remove_file(fixture.repo().join("src/exact_copy.ts")).unwrap();

    fixture.write("src/dep0.ts", "import './hub';\nexport const dep0 = 0;\n");
    let cycle = sense(&fixture);
    assert!(!cycle.status.success());
    assert!(
        !report_json(&cycle)["introducedCycles"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
