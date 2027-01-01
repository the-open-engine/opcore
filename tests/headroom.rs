#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};
mod support;
use support::RepositoryFixture;

fn run(fixture: &RepositoryFixture, args: &[&str], payload: Option<&[u8]>) -> Output {
    let mut child = Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .args(args)
        .current_dir(fixture.repo())
        .env("XDG_CACHE_HOME", fixture.cache())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(payload) = payload {
        child.stdin.take().unwrap().write_all(payload).unwrap();
    }
    child.wait_with_output().unwrap()
}

fn advisory(fixture: &RepositoryFixture, path: &str) -> String {
    let output = run(fixture, &["headroom", path], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn configure(fixture: &RepositoryFixture, value: &Value) {
    fixture.write(".opcore.json", &value.to_string());
}

#[test]
fn defaults_warn_at_boundary_without_mutating_source_index_or_cache() {
    let fixture = RepositoryFixture::new(&[("large.ts", &"// line\n".repeat(1274))]);
    assert!(advisory(&fixture, "large.ts").is_empty());
    fixture.write("large.ts", &"// line\n".repeat(1275));
    let index = std::fs::read(fixture.repo().join(".git/index")).unwrap();
    let source = std::fs::read(fixture.repo().join("large.ts")).unwrap();
    let warning = advisory(&fixture, "large.ts");
    assert_eq!(
        warning,
        "Opcore headroom \"large.ts\", file lines 1275/1500. Consider extracting a new module before adding more.\n"
    );
    assert_eq!(advisory(&fixture, "large.ts"), warning);
    assert_eq!(
        std::fs::read(fixture.repo().join(".git/index")).unwrap(),
        index
    );
    assert_eq!(
        std::fs::read(fixture.repo().join("large.ts")).unwrap(),
        source
    );
    assert!(!fixture.cache().exists());
    fixture.write("large.ts", &"// line\n".repeat(1501));
    assert!(advisory(&fixture, "large.ts").contains("1501/1500"));
}

#[test]
fn longest_override_workflow_threshold_and_disabled_modes_are_respected() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", &"// line\r\n".repeat(85))]);
    let mut config = json!({"schemaVersion":1,"verify":{"maxFileLines":300,"maxFunctionLines":10},
        "targets":{"overrides":[{"paths":["src"],"verify":{"maxFileLines":200}},{"paths":["src/a.ts"],"verify":{"maxFileLines":100}}]},
        "headroom":{"metrics":["fileLines"]},"workflows":{"post-edit":{"headroom":{"thresholdPercent":90}}}});
    configure(&fixture, &config);
    assert!(advisory(&fixture, "src/a.ts").contains("85/100"));
    assert!(
        run(
            &fixture,
            &["headroom", "src/a.ts", "--workflow", "post-edit"],
            None
        )
        .stdout
        .is_empty()
    );
    for patch in [json!({"enabled":false}), json!({"metrics":[]})] {
        config["headroom"] = patch;
        configure(&fixture, &config);
        assert!(advisory(&fixture, "src/a.ts").is_empty());
    }
    config["headroom"] = json!({"metrics":["fileLines"]});
    config["targets"]["exclude"] = json!(["src"]);
    configure(&fixture, &config);
    assert!(advisory(&fixture, "src/a.ts").is_empty());
}

#[test]
fn semantic_counts_deduplicate_targets_include_type_edges_and_use_authoritative_exports() {
    let fixture = RepositoryFixture::new(&[
        (
            "a.ts",
            "import { b } from './b';\nimport type { T } from './b';\nimport './c';\nimport 'external';\nexport const one = b;\nexport const two = 2;\n",
        ),
        ("b.ts", "export const b = 1;\nexport type T = number;\n"),
        ("c.ts", "console.log('hello');\n"),
    ]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2,"maxModuleExports":2},"headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},"rules":{"sense.interface.dependency_targets":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}}}),
    );
    let warning = advisory(&fixture, "a.ts");
    assert!(
        warning.contains("confirmed dependency targets 2/2, module exports 2/2"),
        "{warning}"
    );
    assert_eq!(warning.lines().count(), 1);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2,"maxModuleExports":2},"headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},"rules":{"sense.interface.dependency_targets":{"severity":"off"},"sense.interface.module_exports":{"severity":"warn","exclude":["a.ts"]}}}),
    );
    assert!(advisory(&fixture, "a.ts").is_empty());
    fixture.write("a.py", "def one(): pass\ndef two(): pass\n");
    configure(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"maxModuleExports":1},"headroom":{"metrics":["moduleExports"]},"rules":{"sense.interface.module_exports":{"severity":"warn"}}}),
    );
    assert!(advisory(&fixture, "a.py").is_empty());
    fixture.write(
        "a.py",
        "__all__ = ['one', 'two']\ndef one(): pass\ndef two(): pass\n",
    );
    assert!(advisory(&fixture, "a.py").contains("module exports 2/1"));
}

#[test]
fn status_exposes_defaults_and_workflow_origins() {
    let fixture = RepositoryFixture::new(&[("a.ts", "export const a = 1;\n")]);
    let report: Value =
        serde_json::from_slice(&run(&fixture, &["status", "--json"], None).stdout).unwrap();
    assert_eq!(
        report["policy"]["effective"]["headroom"],
        json!({"enabled":true,"thresholdPercent":85,"metrics":["fileLines"]})
    );
    configure(
        &fixture,
        &json!({"schemaVersion":1,"workflows":{"post-edit":{"headroom":{"enabled":false}}}}),
    );
    let report: Value = serde_json::from_slice(
        &run(
            &fixture,
            &["status", "--json", "--workflow", "post-edit"],
            None,
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(report["policy"]["effective"]["headroom"]["enabled"], false);
    assert_eq!(
        report["policy"]["origins"]["/headroom/enabled"],
        "workflow:post-edit"
    );
    assert!(!fixture.cache().exists());
}

#[test]
fn hook_warns_on_read_and_edit_targets_and_never_blocks() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", &"// line\n".repeat(90))]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxFileLines":100,"maxFunctionLines":10},"headroom":{"metrics":["fileLines"]}}),
    );
    for (event, tool, key) in [
        ("PostToolUse", "Read", "file_path"),
        ("PreToolUse", "Edit", "file_path"),
        ("PreToolUse", "mcp__editor", "path"),
    ] {
        let payload = json!({"cwd":fixture.repo().join("src"),"hook_event_name":event,"tool_name":tool,"tool_input":{key:"a.ts"}});
        let output = run(
            &fixture,
            &["headroom", "--hook"],
            Some(payload.to_string().as_bytes()),
        );
        assert!(output.status.success());
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let feedback: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(feedback["hookSpecificOutput"]["hookEventName"], event);
        assert!(
            feedback["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("90/100")
        );
        assert!(feedback.get("decision").is_none());
    }
    for payload in [
        b"{".to_vec(),
        vec![b' '; 65537],
        json!({"cwd":fixture.repo(),"tool_input":{"file_path":"../outside.ts"}})
            .to_string()
            .into_bytes(),
    ] {
        let output = run(&fixture, &["headroom", "--hook"], Some(&payload));
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("headroom unavailable"));
    }
    configure(
        &fixture,
        &json!({"schemaVersion":1,"headroom":{"enabled":false}}),
    );
    let payload = json!({"cwd":fixture.repo(),"tool_input":{"file_path":"src/a.ts"}});
    assert!(
        run(
            &fixture,
            &["headroom", "--hook"],
            Some(payload.to_string().as_bytes())
        )
        .stderr
        .is_empty()
    );
}

#[test]
fn missing_unsupported_and_excluded_targets_are_quiet_and_symlinks_are_not_followed() {
    let fixture = RepositoryFixture::new(&[("a.ts", "export const a = 1;\n")]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"headroom":{"metrics":["fileLines"]}}),
    );
    for path in ["new.ts", "notes.md"] {
        assert!(advisory(&fixture, path).is_empty());
    }
    std::os::unix::fs::symlink("a.ts", fixture.repo().join("link.ts")).unwrap();
    assert!(
        !run(&fixture, &["headroom", "link.ts"], None)
            .status
            .success()
    );
    assert!(
        !run(&fixture, &["headroom", "../a.ts"], None)
            .status
            .success()
    );
    assert!(!fixture.cache().exists());
}

#[test]
fn rust_reachability_and_go_package_metrics_match_sense() {
    let rust = RepositoryFixture::new(&[
        ("src/lib.rs", "mod left;\nmod right;\npub fn root() {}\n"),
        ("src/left.rs", "pub fn left() {}\n"),
        ("src/right.rs", "pub fn right() {}\n"),
    ]);
    configure(
        &rust,
        &json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2},"headroom":{"metrics":["dependencyTargets"]},"rules":{"sense.interface.dependency_targets":{"severity":"error"}}}),
    );
    assert!(advisory(&rust, "src/lib.rs").contains("confirmed dependency targets 2/2"));
    let go = RepositoryFixture::new(&[
        ("go.mod", "module example.com/project\n\ngo 1.22\n"),
        (
            "pkg/a.go",
            "package pkg\nimport _ \"example.com/project/left\"\nfunc First() {}\n",
        ),
        (
            "pkg/z.go",
            "package pkg\nimport _ \"example.com/project/right\"\nfunc Second() {}\n",
        ),
        ("left/left.go", "package left\nfunc Left() {}\n"),
        ("right/right.go", "package right\nfunc Right() {}\n"),
    ]);
    configure(
        &go,
        &json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2,"maxModuleExports":2},"headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},"rules":{"sense.interface.dependency_targets":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}}}),
    );
    let warning = advisory(&go, "pkg/z.go");
    assert!(
        warning.contains("confirmed dependency targets 2/2, module exports 2/2"),
        "{warning}"
    );
    assert!(!go.cache().exists());
}

#[test]
fn file_only_mode_ignores_unrelated_invalid_source_and_escapes_literal_paths() {
    let fixture =
        RepositoryFixture::new(&[("a\nname.ts", "// one\r// two"), ("bad.ts", "function {")]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxFileLines":2,"maxFunctionLines":1},"headroom":{"metrics":["fileLines"],"thresholdPercent":100}}),
    );
    let warning = advisory(&fixture, "a\nname.ts");
    assert!(warning.contains("file lines 2/2"));
    assert!(warning.contains("a\\nname.ts"));
    assert_eq!(warning.lines().count(), 1);
    fixture.write("a\nname.ts", "");
    assert!(advisory(&fixture, "a\nname.ts").is_empty());
    assert!(!fixture.cache().exists());
}

#[test]
fn repository_aliases_preserve_hook_targets_without_following_source_symlinks() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", &"// line\n".repeat(90))]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxFileLines":100,"maxFunctionLines":10},"headroom":{"metrics":["fileLines"]}}),
    );
    let alias = fixture.repo().parent().unwrap().join("alias");
    std::os::unix::fs::symlink(fixture.repo(), &alias).unwrap();
    for path in [
        "a.ts".to_owned(),
        alias.join("src/a.ts").to_str().unwrap().to_owned(),
    ] {
        let payload = json!({"cwd":alias.join("src"),"hook_event_name":"PreToolUse","tool_input":{"file_path":path}});
        let output = run(
            &fixture,
            &["headroom", "--hook"],
            Some(payload.to_string().as_bytes()),
        );
        assert!(output.status.success());
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let feedback: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            feedback["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("90/100")
        );
    }
    assert!(advisory(&fixture, alias.join("src/a.ts").to_str().unwrap()).contains("90/100"));
    std::os::unix::fs::symlink("a.ts", fixture.repo().join("src/link.ts")).unwrap();
    std::os::unix::fs::symlink("src", fixture.repo().join("link-dir")).unwrap();
    for path in ["src/link.ts", "link-dir/a.ts", "../outside.ts"] {
        let absolute = alias.join(path);
        let output = run(&fixture, &["headroom", absolute.to_str().unwrap()], None);
        assert!(!output.status.success(), "accepted {path}");
    }
}

#[test]
fn effective_line_cap_includes_growth_policy_and_workflow_exemptions() {
    let fixture = RepositoryFixture::new(&[
        ("a.ts", &"// line\n".repeat(85)),
        ("a.test.ts", &"// line\n".repeat(85)),
        ("a.d.ts", &"// line\n".repeat(85)),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"maxGrowingFileLines":100},"headroom":{"metrics":["fileLines"]},"workflows":{"post-edit":{"sense":{"maxGrowingFileLines":80}}}});
    configure(&fixture, &config);
    assert!(advisory(&fixture, "a.ts").contains("file lines 85/100"));
    for path in ["a.test.ts", "a.d.ts"] {
        assert!(advisory(&fixture, path).is_empty());
    }
    let output = run(
        &fixture,
        &["headroom", "a.ts", "--workflow", "post-edit"],
        None,
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("85/80"));
    config["targets"] = json!({"overrides":[{"paths":["a.ts"],"verify":{"maxFileLines":90,"maxFunctionLines":80}}]});
    configure(&fixture, &config);
    assert!(advisory(&fixture, "a.ts").contains("85/90"));
    config["targets"] = json!({});
    for rules in [json!({"severity":"off"}), json!({"exclude":["a.ts"]})] {
        config["rules"] = json!({"sense.interface.growing_file_lines":rules});
        configure(&fixture, &config);
        assert!(advisory(&fixture, "a.ts").is_empty());
    }
    config["rules"] = json!({});
    config["sense"]["maxGrowingFileLines"] = json!(0);
    configure(&fixture, &config);
    assert!(advisory(&fixture, "a.ts").is_empty());
}

#[test]
fn hub_caps_use_confirmed_runtime_fan_in_and_remain_nonblocking_in_hooks() {
    let source = format!("import './b';\nimport './c';\n{}", "// hub\n".repeat(83));
    let fixture = RepositoryFixture::new(&[
        ("hub.ts", &source),
        ("b.ts", "export const b = 1;\n"),
        ("c.ts", "export const c = 1;\n"),
        ("caller.ts", "import './hub';\n"),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"importantFanIn":2,"importantMaxFileLines":100,"importantMaxDependencyTargets":2},"headroom":{"metrics":["fileLines","dependencyTargets"]}});
    configure(&fixture, &config);
    assert!(advisory(&fixture, "hub.ts").is_empty());
    fixture.write("other.ts", "import './hub';\n");
    let warning = advisory(&fixture, "hub.ts");
    assert!(
        warning.contains("file lines 85/100, confirmed dependency targets 2/2"),
        "{warning}"
    );
    let payload = json!({"cwd":fixture.repo(),"tool_input":{"path":"hub.ts"}});
    let output = run(
        &fixture,
        &["headroom", "--hook"],
        Some(payload.to_string().as_bytes()),
    );
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("85/100"));
    config["rules"] = json!({"sense.interface.important_file_lines":{"exclude":["hub.ts"]},"sense.interface.important_dependency_targets":{"severity":"off"}});
    configure(&fixture, &config);
    assert!(advisory(&fixture, "hub.ts").is_empty());
    assert!(!fixture.cache().exists());
}

#[test]
fn semantic_advisories_share_sense_test_and_declaration_exemptions() {
    let source =
        "import './one';\nimport './two';\nexport const first = 1;\nexport const second = 2;\n";
    let fixture = RepositoryFixture::new(&[
        ("one.ts", "export const one = 1;\n"),
        ("two.ts", "export const two = 2;\n"),
        ("api.ts", source),
        ("api.test.ts", source),
        (
            "api.d.ts",
            "import './one';\nimport './two';\nexport declare const first: number;\nexport declare const second: number;\n",
        ),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2,"maxModuleExports":2},"headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},"rules":{"sense.interface.dependency_targets":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}}});
    configure(&fixture, &config);
    assert!(
        advisory(&fixture, "api.ts")
            .contains("confirmed dependency targets 2/2, module exports 2/2")
    );
    for path in ["api.test.ts", "api.d.ts"] {
        assert!(
            advisory(&fixture, path).is_empty(),
            "exempt {path} received a semantic advisory"
        );
        let payload = json!({"cwd":fixture.repo(),"tool_input":{"file_path":path}});
        let output = run(
            &fixture,
            &["headroom", "--hook"],
            Some(payload.to_string().as_bytes()),
        );
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }
    config["verify"] = json!({"maxFileLines":4,"maxFunctionLines":4});
    configure(&fixture, &config);
    for path in ["api.test.ts", "api.d.ts"] {
        let warning = advisory(&fixture, path);
        assert!(warning.contains("file lines 4/4"));
        assert!(!warning.contains("dependency targets") && !warning.contains("module exports"));
    }
}

#[test]
fn pure_barrels_skip_only_export_caps_and_mixed_exports_still_warn() {
    let fixture = RepositoryFixture::new(&[
        ("one.ts", "export const one = 1;\n"),
        ("two.ts", "export const two = 2;\n"),
        (
            "barrel.ts",
            "export { one } from './one';\nexport { two } from './two';\n",
        ),
    ]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"sense":{"maxDependencyTargets":2,"maxModuleExports":2},"headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},"rules":{"sense.interface.dependency_targets":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}}}),
    );
    let warning = advisory(&fixture, "barrel.ts");
    assert!(warning.contains("confirmed dependency targets 2/2"));
    assert!(!warning.contains("module exports"));
    fixture.write(
        "barrel.ts",
        "export { one } from './one';\nexport { two } from './two';\nexport const local = 3;\n",
    );
    assert!(advisory(&fixture, "barrel.ts").contains("module exports 3/2"));
}

#[test]
fn c_header_advisories_match_hook_eligibility_and_competing_caps() {
    let fixture = RepositoryFixture::new(&[
        (
            "include/api.h",
            "#include \"other.h\"\nint one(void);\nint two(void);\n",
        ),
        ("include/other.h", "int other(void);\n"),
        (
            "main.c",
            "#include \"api.h\"\nint main(void) {return one();}\n",
        ),
        ("api_test.h", "int one(void);\nint two(void);\n"),
    ]);
    let mut config = json!({"schemaVersion":1,"sense":{"cIncludePaths":["include"],
        "maxModuleExports":2,"maxDependencyTargets":10,"importantFanIn":1,"importantMaxDependencyTargets":1},
        "headroom":{"metrics":["fileLines","dependencyTargets","moduleExports"]},
        "rules":{"sense.interface.dependency_targets":{"severity":"error"},"sense.interface.module_exports":{"severity":"warn"}},
        "verify":{"maxFileLines":3,"maxFunctionLines":1}});
    configure(&fixture, &config);
    let warning = advisory(&fixture, "include/api.h");
    assert!(warning.contains("file lines 3/3"), "{warning}");
    assert!(
        warning.contains("confirmed dependency targets 1/1"),
        "{warning}"
    );
    assert!(warning.contains("module exports 2/2"), "{warning}");
    assert!(!fixture.cache().exists());
    for (path, warns) in [
        ("include/api.h", true),
        ("api_test.h", false),
        ("main.c", false),
    ] {
        let payload = serde_json::to_vec(&json!({"tool_name":"Read","cwd":fixture.repo(),
            "tool_input":{"file_path":path}}))
        .unwrap();
        let result = run(&fixture, &["headroom", "--hook"], Some(&payload));
        assert!(result.status.success());
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).contains("module exports"),
            warns
        );
    }
    config["rules"] = json!({"sense.interface.module_exports":{"severity":"off"},
        "sense.interface.dependency_targets":{"exclude":["include"]},
        "sense.interface.important_dependency_targets":{"exclude":["include"]}});
    configure(&fixture, &config);
    let warning = advisory(&fixture, "include/api.h");
    assert!(warning.contains("file lines 3/3"));
    assert!(!warning.contains("module exports"));
    assert!(!warning.contains("dependency targets"));
    assert!(!fixture.cache().exists());
}
