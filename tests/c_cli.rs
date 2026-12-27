mod support;

use serde_json::json;
use support::{RepositoryFixture, git, json as report, opcore_json};

const SOURCE: &str = "int sum(int a, int b, int c) { return a + b + c; }\n";

#[test]
fn c_and_headers_use_defaults_overrides_and_staged_configuration() {
    let fixture = RepositoryFixture::new(&[("src/main.c", SOURCE), ("include/api.h", SOURCE)]);
    let output = opcore_json(&fixture, "check", &["--all"]);
    assert!(output.status.success());
    assert_eq!(report(&output)["coverage"]["filesCovered"], 2);
    fixture.write(
        ".opcore.json",
        &json!({
            "schemaVersion":1, "verify":{"maxParameters":1},
            "targets":{"overrides":[{"paths":["include"],"verify":{"maxParameters":3}}]}
        })
        .to_string(),
    );
    let output = opcore_json(&fixture, "check", &["--all"]);
    assert!(!output.status.success());
    let value = report(&output);
    let diagnostics = value["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{value:#}");
    assert_eq!(diagnostics[0]["ruleId"], "complexity.max-parameters");
    assert_eq!(diagnostics[0]["language"], "c");
    assert_eq!(diagnostics[0]["evidence"]["actual"], 3);
    git(fixture.repo(), &["add", ".opcore.json"]);
    fixture.write(
        ".opcore.json",
        r#"{"schemaVersion":1,"verify":{"maxParameters":5}}"#,
    );
    let staged = opcore_json(&fixture, "check", &["--staged", "--all"]);
    assert!(
        !staged.status.success(),
        "{}",
        String::from_utf8_lossy(&staged.stderr)
    );
    assert_eq!(report(&staged)["diagnostics"].as_array().unwrap().len(), 1);
    assert!(opcore_json(&fixture, "check", &["--all"]).status.success());
}

#[test]
fn fast_provider_reports_c_syntax_through_callback_materialization() {
    let fixture = RepositoryFixture::new(&[("api.h", "int f(void) { return 1 }\n")]);
    let output = opcore_json(&fixture, "check", &["--all", "--providers", "fast"]);
    assert!(!output.status.success());
    let value = report(&output);
    let assessment = &value["providers"][0]["assessment"];
    assert!(assessment.to_string().contains("c.syntax"), "{value:#}");
}

#[test]
fn identical_c_headers_are_reported_and_test_policy_is_configurable() {
    let text = format!("/* {} */\n{SOURCE}", "public API ".repeat(100));
    let fixture = RepositoryFixture::new(&[("include/original.h", &text)]);
    fixture.write("tests/copy.h", &text);
    let output = opcore_json(&fixture, "sense", &["--allow-partial", "--advisory"]);
    let value = report(&output);
    assert!(
        value["introducedDuplicates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "identical_file"),
        "{value:#}"
    );
    fixture.write(
        ".opcore.json",
        &json!({"schemaVersion":1,"rules":{
            "sense.duplication.identical_file":{"excludeTests":true}
        }})
        .to_string(),
    );
    let excluded = report(&opcore_json(&fixture, "sense", &["--allow-partial"]));
    assert!(
        excluded["introducedDuplicates"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{excluded:#}"
    );
}

#[test]
fn rule_catalogue_advertises_only_supported_c_analysis() {
    let output = std::process::Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .arg("rules")
        .output()
        .unwrap();
    assert!(output.status.success());
    let value = report(&output);
    for id in [
        "c.syntax",
        "hygiene.max-file-lines",
        "complexity.max-parameters",
    ] {
        let rule = value["verify"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["id"] == id)
            .unwrap();
        assert!(rule["languages"].as_array().unwrap().contains(&json!("c")));
    }
    for (id, supported) in [
        ("sense.duplication.identical_file", true),
        ("sense.duplication.token_region", true),
        ("sense.duplication.callable_body", false),
        ("sense.runtime_cycle", false),
    ] {
        let rule = value["sense"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["id"] == id)
            .unwrap();
        assert_eq!(
            rule["languages"].as_array().unwrap().contains(&json!("c")),
            supported
        );
    }
}
