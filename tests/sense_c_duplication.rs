mod support;

use serde_json::{Value, json};
use std::fmt::Write as _;
use support::{
    RepositoryFixture, assert_region_duplicate, git, json as report, opcore, opcore_json,
};

const REGION: &str = "sense.duplication.token_region";

fn function(name: &str, seed: usize) -> String {
    let mut text = format!("int {name}(int *values) {{\n    int total = {seed};\n");
    for index in 0..16 {
        writeln!(text, "    total += values[{index}];").unwrap();
    }
    writeln!(text, "    return total + {seed};\n}}").unwrap();
    text
}

fn assert_coverage(value: &Value, before: usize, after: usize) {
    for (view, count) in [("before", before), ("after", after)] {
        let coverage = &value["dedupCoverage"][view];
        assert_eq!(coverage["files"], count, "{value:#}");
        assert_eq!(coverage["completeFiles"], count, "{value:#}");
        for field in ["unsupportedFiles", "parserFailedFiles", "truncatedFiles"] {
            assert_eq!(coverage[field], 0, "{view}.{field}: {value:#}");
        }
        assert_eq!(coverage["requestTruncated"], false);
        assert_eq!(coverage["malformedEvidence"], false);
    }
}

#[test]
fn production_c_and_header_regions_are_introduced_only_with_complete_cached_coverage() {
    let fixture = RepositoryFixture::new(&[
        ("src/original.c", &function("original", 1)),
        (
            ".opcore.json",
            &json!({"schemaVersion":1,"rules":{REGION:{"severity":"error"}}}).to_string(),
        ),
    ]);
    // Different names and surrounding expressions isolate the shared block. Formatting and
    // comments must not alter exact token matching or the source ranges in returned evidence.
    fixture.write(
        "include/copy.h",
        &function("copy", 2).replace("total +=", "/* shared */ total  +="),
    );
    let output = opcore_json(&fixture, "sense", &[]);
    assert!(!output.status.success());
    let cold = report(&output);
    let finding = assert_region_duplicate(&cold, "c", 1, 2);
    assert_eq!(finding["occurrences"][0]["path"], "include/copy.h");
    assert_eq!(finding["occurrences"][0]["changed"], true);
    assert_coverage(&cold, 1, 2);
    let warm = report(&opcore_json(&fixture, "sense", &[]));
    assert_eq!(warm["introducedDuplicates"], cold["introducedDuplicates"]);
    assert_eq!(warm["dedupCoverage"], cold["dedupCoverage"]);

    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "baseline duplication"]);
    for args in [vec![], vec!["--tree", "HEAD"]] {
        let output = opcore_json(&fixture, "sense", &args);
        assert!(output.status.success(), "{}", report(&output));
        let value = report(&output);
        assert_eq!(value["status"], "clean");
        assert!(value["introducedDuplicates"].as_array().unwrap().is_empty());
        assert_coverage(&value, 2, 2);
    }
    // Human output expands coverage when another analysis is partial.
    fixture.write(
        "src/original.c",
        &format!("#include <stdio.h>\n{}", function("original", 1)),
    );
    let human = opcore(
        fixture.repo(),
        fixture.cache(),
        "sense",
        &["--allow-partial"],
    );
    assert!(human.status.success());
    assert!(
        String::from_utf8_lossy(&human.stdout)
            .contains("duplication coverage: 2/2 files complete; 0 unsupported")
    );
}

#[test]
fn identical_c_files_suppress_region_cascades_and_respect_rule_configuration() {
    let text = function("original", 1);
    let fixture = RepositoryFixture::new(&[
        ("original.c", &text),
        (
            ".opcore.json",
            &json!({"schemaVersion":1,"rules":{REGION:{"severity":"error"}}}).to_string(),
        ),
    ]);
    fixture.write("copy.h", &text);
    let value = report(&opcore_json(&fixture, "sense", &[]));
    let findings = value["introducedDuplicates"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["kind"], "identical_file");
    assert_eq!(findings[0]["introducedCount"], 1);
    assert_coverage(&value, 1, 2);

    fixture.write(
        ".opcore.json",
        &json!({"schemaVersion":1,"rules":{
            "sense.duplication.identical_file":{"severity":"off"},
            REGION:{"severity":"error"}
        }})
        .to_string(),
    );
    let value = report(&opcore_json(&fixture, "sense", &[]));
    assert_region_duplicate(&value, "c", 1, 2);
    assert_coverage(&value, 1, 2);
}

#[test]
fn test_only_c_blocks_follow_default_custom_and_disabled_region_scopes() {
    let fixture = RepositoryFixture::new(&[
        ("README.md", "Test fixture\n"),
        (
            ".opcore.json",
            &json!({"schemaVersion":1,"rules":{REGION:{"severity":"error"}}}).to_string(),
        ),
    ]);
    fixture.write("tests/first.c", &function("first", 1));
    fixture.write("tests/second.c", &function("second", 2));
    let excluded = opcore_json(&fixture, "sense", &[]);
    assert!(excluded.status.success(), "{}", report(&excluded));
    assert_coverage(&report(&excluded), 0, 0);

    for rule in [
        json!({"severity":"error","excludeTests":false}),
        json!({"excludeTests":false,"severity":"off"}),
    ] {
        fixture.write(
            ".opcore.json",
            &json!({"schemaVersion":1,"rules":{REGION:rule}}).to_string(),
        );
        let output = opcore_json(&fixture, "sense", &[]);
        let value = report(&output);
        if rule["severity"] == "off" {
            assert!(output.status.success());
            assert_coverage(&value, 0, 0);
        } else {
            assert!(!output.status.success());
            assert_region_duplicate(&value, "c", 0, 2);
            assert_coverage(&value, 0, 2);
        }
    }

    let fixture = RepositoryFixture::new(&[("src/original.c", &function("original", 1))]);
    fixture.write("quality/check_copy.h", &function("copy", 2));
    fixture.write(
        ".opcore.json",
        &json!({"schemaVersion":1,"rules":{
            REGION:{"severity":"error","testPatterns":["**/check_*.h"]}
        }})
        .to_string(),
    );
    let output = opcore_json(&fixture, "sense", &[]);
    assert!(output.status.success());
    assert_coverage(&report(&output), 1, 1);
}

#[test]
fn c_parser_failures_and_other_unsupported_languages_remain_visible() {
    let fixture = RepositoryFixture::new(&[
        ("original.c", "int original;\n"),
        (
            ".opcore.json",
            &json!({"schemaVersion":1,"rules":{REGION:{"severity":"error"}}}).to_string(),
        ),
    ]);
    fixture.write("broken.h", "int broken( {\n");
    let failed = opcore_json(&fixture, "sense", &[]);
    assert!(!failed.status.success());
    let value = report(&failed);
    assert_eq!(value["dedupCoverage"]["after"]["completeFiles"], 1);
    assert_eq!(value["dedupCoverage"]["after"]["parserFailedFiles"], 1);
    std::fs::remove_file(fixture.repo().join("broken.h")).unwrap();
    fixture.write("other.sh", "echo hello\n");
    let partial = report(&opcore_json(&fixture, "sense", &["--allow-partial"]));
    assert_eq!(partial["dedupCoverage"]["after"]["completeFiles"], 1);
    assert_eq!(partial["dedupCoverage"]["after"]["unsupportedFiles"], 1);
}
