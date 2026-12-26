#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::{Command, Output},
};

mod support;
use support::{RepositoryFixture, git};

fn docs(fixture: &RepositoryFixture, args: &[&str]) -> Output {
    Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .arg("docs")
        .args(args)
        .arg("--repo")
        .arg(fixture.repo())
        .output()
        .unwrap()
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn bind_and_sync_preserve_settings_deduplicate_and_are_idempotent() {
    let fixture = RepositoryFixture::new(&[("app.ts", "export const app = 1;\n")]);
    let original = json!({
        "$schema":"https://example.com/opcore.json", "schemaVersion":1,
        "verify":{"maxParameters":5}, "coverage":{"allowPartial":true},
        "targets":{"exclude":["generated"]},
        "workflows":{"pre-commit":{"verify":{"maxParameters":4}}},
        "documentation":{"maxDocumentLines":80,"maxBindingsPerDocument":3,"bindings":[
            {"source":"z.ts","document":"z.md"},
            {"source":"z.ts","document":"z.md","prefix":false},
            {"source":"src","document":"guide.md","prefix":true}
        ]}
    });
    let path = fixture.repo().join(".opcore.json");
    fixture.write(".opcore.json", &original.to_string());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    success(&docs(&fixture, &["sync"]));
    let first = fs::read(&path).unwrap();
    let synced: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(
        synced["documentation"]["bindings"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    success(&docs(&fixture, &["sync"]));
    assert_eq!(fs::read(&path).unwrap(), first);
    success(&docs(
        &fixture,
        &["bind", "src", "replacement.md", "--prefix"],
    ));
    success(&docs(&fixture, &["bind", "src/file.ts", "specific.md"]));
    let mut changed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        changed["documentation"]["bindings"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        changed["documentation"]["bindings"][0]["document"],
        "replacement.md"
    );
    changed["documentation"]["bindings"] = original["documentation"]["bindings"].clone();
    assert_eq!(changed, original);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    git(fixture.repo(), &["diff", "--cached", "--exit-code"]);
}

#[test]
fn conflicting_duplicates_require_explicit_owner_and_invalid_input_never_writes() {
    let fixture = RepositoryFixture::new(&[("app.ts", "export const app = 1;\n")]);
    let conflict = r#"{"schemaVersion":1,"documentation":{"bindings":[{"source":"src","document":"a.md","prefix":true},{"source":"src","document":"b.md","prefix":true}]}}"#;
    fixture.write(".opcore.json", conflict);
    let path = fixture.repo().join(".opcore.json");
    assert!(!docs(&fixture, &["sync"]).status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), conflict);
    success(&docs(&fixture, &["bind", "src", "chosen.md", "--prefix"]));
    for invalid in [
        r#"{"schemaVersion":1,"schemaVersion":1}"#,
        r#"{"schemaVersion":1,"unknown":true}"#,
        r#"{"schemaVersion":1,"documentation":null}"#,
        r#"{"schemaVersion":1,"documentation":{"bindings":null}}"#,
        r#"{"schemaVersion":1,"documentation":{"bindings":[{"source":"src","document":"a.md","extra":true}]}}"#,
        r#"{"schemaVersion":1,"verify":{"maxParameters":null}}"#,
        r#"{"schemaVersion":2}"#,
    ] {
        fixture.write(".opcore.json", invalid);
        for command in [&["sync"][..], &["bind", "src", "guide.md", "--prefix"]] {
            assert!(!docs(&fixture, command).status.success(), "{invalid}");
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }
    fixture.write(".opcore.json", "{\"schemaVersion\":1}");
    for invalid in ["../src", "src/", "./src", "src//deep", "/src", "src\\deep"] {
        assert!(
            !docs(&fixture, &["bind", invalid, "guide.md", "--prefix"])
                .status
                .success()
        );
        assert!(!docs(&fixture, &["bind", "src", invalid]).status.success());
    }
    assert!(
        !docs(&fixture, &["bind", "src", ".opcore.json"])
            .status
            .success()
    );
    assert!(!docs(&fixture, &["bind", "src", "src"]).status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"schemaVersion\":1}");
}

#[test]
fn missing_configuration_nested_invocation_and_unsafe_targets() {
    let fixture = RepositoryFixture::new(&[("src/app.ts", "export const app = 1;\n")]);
    let path = fixture.repo().join(".opcore.json");
    success(&docs(&fixture, &["sync"]));
    assert!(!path.exists());
    let output = Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .args(["docs", "bind", "src", "guide.md", "--prefix"])
        .current_dir(fixture.repo().join("src"))
        .output()
        .unwrap();
    success(&output);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        json!({
            "schemaVersion":1, "documentation":{"bindings":[{"source":"src","document":"guide.md","prefix":true}]}
        })
    );
    fs::rename(&path, fixture.repo().join("target.json")).unwrap();
    symlink("target.json", &path).unwrap();
    let target = fs::read(fixture.repo().join("target.json")).unwrap();
    assert!(!docs(&fixture, &["sync"]).status.success());
    assert_eq!(
        fs::read(fixture.repo().join("target.json")).unwrap(),
        target
    );
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(!docs(&fixture, &["sync"]).status.success());
    fs::remove_dir(&path).unwrap();
    fs::write(&path, vec![b' '; 256 * 1024 + 1]).unwrap();
    assert!(!docs(&fixture, &["sync"]).status.success());
}

#[test]
fn workflows_resolve_prefix_precedence_from_the_selected_view() {
    let configuration = json!({"schemaVersion":1, "sense":{"importantFanIn":1},
    "documentation":{"bindings":[
        {"source":"src","document":"root.md","prefix":true},
        {"source":"src/deep","document":"deep.md","prefix":true},
        {"source":"src/deep/core.ts","document":"exact.md"}
    ]}});
    let fixture = RepositoryFixture::new(&[
        ("src/deep/core.ts", "export const core = 1;\n"),
        ("src/user.ts", "import './deep/core';\n"),
        ("root.md", "Root\n"),
        ("deep.md", "Deep\n"),
        ("exact.md", "Exact\n"),
        (".opcore.json", &configuration.to_string()),
    ]);
    fixture.write("src/deep/core.ts", "export const renamed = 1;\n");
    let report = support::json(&support::opcore_json(&fixture, "run", &["post-edit"]));
    // The same evaluator drives workflow results; inspect its documentation findings directly too.
    assert!(
        report
            .to_string()
            .contains("sense.documentation.document_not_updated"),
        "{report}"
    );
    let report = support::json(&support::sense(fixture.repo(), fixture.cache(), false));
    assert_eq!(
        report["documentationRequirements"][0]["document"],
        "exact.md"
    );
    fixture.write("exact.md", "Updated exact API\n");
    git(fixture.repo(), &["add", "."]);
    // An unstaged replacement must not change the staged ownership decision.
    let mut prefixes = configuration;
    prefixes["documentation"]["bindings"]
        .as_array_mut()
        .unwrap()
        .pop();
    fixture.write(".opcore.json", &prefixes.to_string());
    let staged = support::opcore_json(&fixture, "run", &["pre-commit"]);
    success(&staged);
    let report = support::json(&support::sense(fixture.repo(), fixture.cache(), false));
    assert_eq!(
        report["documentationRequirements"][0]["document"],
        "deep.md"
    );
    fixture.write("deep.md", "Updated deep API\n");
    success(&support::sense(fixture.repo(), fixture.cache(), false));
}

#[test]
fn directory_binding_survives_renames_and_deletions() {
    let fixture = RepositoryFixture::new(&[
        ("src/core.ts", "export const core = 1;\n"),
        ("src/user.ts", "import './core';\n"),
        ("guide.md", "Core API\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"importantFanIn":1},"documentation":{"bindings":[{"source":"src","document":"guide.md","prefix":true}]}}"#,
        ),
    ]);
    git(fixture.repo(), &["mv", "src/core.ts", "src/renamed.ts"]);
    fixture.write("src/user.ts", "import './renamed';\n");
    success(&support::sense(fixture.repo(), fixture.cache(), false));
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "rename"]);
    git(fixture.repo(), &["rm", "src/renamed.ts"]);
    fixture.write("src/user.ts", "export const user = 1;\n");
    success(&support::sense(fixture.repo(), fixture.cache(), false));
}

#[test]
fn prefix_declarations_keep_document_caps_introduced_only() {
    let fixture = RepositoryFixture::new(&[
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.ts", "export const b = 2;\n"),
        ("guide.md", "Guide\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":2,"maxBindingsPerDocument":1,"bindings":[{"source":"src","document":"guide.md","prefix":true}]}}"#,
        ),
    ]);
    fixture.write("src/c.ts", "export const c = 3;\n");
    success(&support::sense(fixture.repo(), fixture.cache(), false));
    success(&docs(&fixture, &["bind", "other", "guide.md", "--prefix"]));
    fixture.write("guide.md", "Guide\nExpanded\nMore\n");
    let report = support::json(&support::sense(fixture.repo(), fixture.cache(), false));
    let findings = report["documentationRequirements"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(
        findings[0]["code"],
        "sense.documentation.max_bindings_per_document"
    );
    assert_eq!(findings[0]["before"], 1);
    assert_eq!(findings[0]["after"], 2);
    assert_eq!(
        findings[1]["code"],
        "sense.documentation.max_document_lines"
    );
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "baseline limits"]);
    fixture.write("src/c.ts", "export const c = 4;\n");
    success(&support::sense(fixture.repo(), fixture.cache(), false));
}
