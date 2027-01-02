#![cfg(unix)]

use std::{fs, process::Command};

use serde_json::{Value, json};

mod support;
use support::{RepositoryFixture, git, json as report, opcore};

fn run(fixture: &RepositoryFixture, workflow: &str, arguments: &[&str], accepted: bool) -> Value {
    let mut options = vec![workflow, "--json"];
    options.extend_from_slice(arguments);
    let output = opcore(fixture.repo(), fixture.cache(), "run", &options);
    assert_eq!(
        output.status.success(),
        accepted,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    report(&output)
}

fn configure(fixture: &RepositoryFixture, value: &Value) {
    fixture.write(".opcore.json", &serde_json::to_string(value).unwrap());
}

fn head(fixture: &RepositoryFixture) -> String {
    String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(fixture.repo())
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned()
}

fn assert_uses_strict_configuration(result: &Value) {
    assert_eq!(
        result["configuration"]["effective"]["verify"]["maxParameters"],
        1
    );
    assert_eq!(result["verify"]["status"], "findings");
}

#[test]
fn public_run_args_remain_constructible_without_comparison() {
    let _args = opcore::api::RunArgs {
        workflow: opcore::api::Workflow::PostEdit,
        repo: ".".into(),
        tree: None,
        base: None,
        json: false,
        allow_unsandboxed_native: false,
    };
}

fn hook(fixture: &RepositoryFixture, path: &str) -> std::process::Output {
    use std::{io::Write as _, process::Stdio};
    let mut child = Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
        .arg("agent-gate")
        .current_dir(fixture.repo())
        .env("XDG_CACHE_HOME", fixture.cache())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            serde_json::to_string(&json!({"cwd":fixture.repo(),
        "tool_name":"Edit", "tool_input":{"path":path}}))
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn workflow_configuration_reports_default_and_configured_state() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", "export const ready = true;\n")]);
    let default = run(&fixture, "post-edit", &[], true);
    assert_eq!(default["configuration"]["state"], "default");

    configure(&fixture, &json!({"schemaVersion": 1}));
    let configured = run(&fixture, "post-edit", &[], true);
    assert_eq!(configured["configuration"]["state"], "configured");
}

#[test]
fn workflow_overrides_are_shared_by_hook_manual_check_and_full_staged_gate() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", "export const initial = 1;\n")]);
    configure(
        &fixture,
        &json!({
            "schemaVersion": 1,
            "verify": {"maxParameters": 1},
            "workflows": {"post-edit": {"verify": {"maxParameters": 3}}}
        }),
    );
    fixture.write("src/a.ts", "export function add(a, b) { return a + b; }\n");
    let post = run(&fixture, "post-edit", &[], true);
    assert_eq!(post["verify"]["status"], "clean");

    let manual = opcore(
        fixture.repo(),
        fixture.cache(),
        "check",
        &["--all", "--json"],
    );
    assert!(!manual.status.success());
    let hook = hook(&fixture, "src/a.ts");
    assert!(
        hook.status.success(),
        "{}",
        String::from_utf8_lossy(&hook.stderr)
    );

    git(fixture.repo(), &["add", "."]);
    // An unstaged relaxation must not affect the commit gate.
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxParameters":9}}),
    );
    let result = run(&fixture, "pre-commit", &[], false);
    assert_eq!(
        result["configuration"]["effective"]["verify"]["maxParameters"],
        1
    );
    assert_eq!(
        result["verify"]["diagnostics"][0]["ruleId"],
        "complexity.max-parameters"
    );
    assert_eq!(result["configuration"]["view"]["kind"], "index");

    let introduced = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_uses_strict_configuration(&introduced);
}

#[test]
fn exclusions_replace_per_workflow_and_match_whole_path_segments() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", "export const first = 1;\n")]);
    configure(
        &fixture,
        &json!({
            "schemaVersion": 1,
            "targets": {"exclude": ["legacy"]},
            "workflows": {"pre-commit": {"targets": {"exclude": []}}}
        }),
    );
    fixture.write("legacy/broken.ts", "export const = ;\n");
    let post = run(&fixture, "post-edit", &[], true);
    assert_eq!(post["verify"]["status"], "not_checked");

    git(fixture.repo(), &["add", "."]);
    let staged = run(&fixture, "pre-commit", &[], false);
    assert_eq!(staged["verify"]["status"], "findings");

    fixture.write("legacy-utils/broken.ts", "export const = ;\n");
    let post = run(&fixture, "post-edit", &[], false);
    assert!(
        post["verify"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "legacy-utils/broken.ts")
    );
}

#[test]
fn ci_checks_committed_source_and_configuration_and_requires_its_base() {
    let fixture = RepositoryFixture::new(&[("src/a.py", "initial = 1\n")]);
    let base = head(&fixture);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxParameters":1}}),
    );
    fixture.write("src/a.py", "def add(a, b):\n    return a + b\n");
    git(fixture.repo(), &["add", "."]);
    git(fixture.repo(), &["commit", "-qm", "candidate"]);
    fixture.write("src/a.py", "initial = 2\n");
    configure(
        &fixture,
        &json!({"schemaVersion":1,"verify":{"maxParameters":8}}),
    );
    let missing_base = run(&fixture, "ci", &[], false);
    assert!(missing_base["error"].as_str().unwrap().contains("--base"));
    let result = run(&fixture, "ci", &["--base", &base], false);
    assert_eq!(result["verify"]["status"], "findings");
    assert_eq!(
        result["configuration"]["effective"]["verify"]["maxParameters"],
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.repo().join("src/a.py")).unwrap(),
        "initial = 2\n"
    );

    let introduced = run(
        &fixture,
        "ci",
        &["--base", &base, "--comparison", "introduced"],
        false,
    );
    assert_uses_strict_configuration(&introduced);
}

#[test]
fn full_commit_gate_reports_existing_findings_and_marks_an_empty_target_not_checked() {
    let fixture = RepositoryFixture::new(&[(
        "src/a.ts",
        "export function debt(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n",
    )]);
    let staged = run(&fixture, "pre-commit", &[], false);
    assert_eq!(staged["verify"]["status"], "findings");
    configure(
        &fixture,
        &json!({"schemaVersion":1,"targets":{"exclude":["src"]}}),
    );
    git(fixture.repo(), &["add", ".opcore.json"]);
    let excluded = run(&fixture, "pre-commit", &[], true);
    assert_eq!(excluded["verify"]["status"], "not_checked");
}

#[test]
fn introduced_pre_commit_grandfathers_existing_findings_but_checks_changed_files() {
    let fixture = RepositoryFixture::new(&[(
        "legacy.ts",
        "export function legacy(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n",
    )]);
    fixture.write("clean.ts", "export const clean = true;\n");
    git(fixture.repo(), &["add", "clean.ts"]);

    let full = run(&fixture, "pre-commit", &[], false);
    assert_eq!(full["comparison"], "all");
    assert_eq!(full["verify"]["status"], "findings");

    let introduced = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        true,
    );
    assert_eq!(introduced["comparison"], "introduced");
    assert_eq!(introduced["verify"]["status"], "clean");

    fixture.write(
        "legacy.ts",
        concat!(
            "export function legacy(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n",
            "export function added(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n"
        ),
    );
    git(fixture.repo(), &["add", "legacy.ts"]);
    let regression = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_eq!(regression["verify"]["status"], "findings");
    assert_eq!(
        regression["verify"]["diagnostics"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn introduced_ci_compares_the_target_with_the_explicit_base() {
    let fixture = RepositoryFixture::new(&[(
        "legacy.ts",
        "export function legacy(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n",
    )]);
    let base = head(&fixture);
    fixture.write("clean.ts", "export const clean = true;\n");
    git(fixture.repo(), &["add", "clean.ts"]);
    git(fixture.repo(), &["commit", "-qm", "clean addition"]);

    let result = run(
        &fixture,
        "ci",
        &["--base", &base, "--comparison", "introduced"],
        true,
    );
    assert_eq!(result["comparison"], "introduced");
    assert_eq!(result["verify"]["status"], "clean");
}

#[test]
fn introduced_workflows_do_not_block_without_supported_source_changes() {
    for workflow in ["pre-commit", "ci"] {
        let fixture = RepositoryFixture::new(&[("src/a.ts", "export const value = 1;\n")]);
        let base = head(&fixture);
        let arguments = match workflow {
            "ci" => vec!["--base", base.as_str(), "--comparison", "introduced"],
            _ => vec!["--comparison", "introduced"],
        };

        let identical = run(&fixture, workflow, &arguments, true);
        assert_eq!(identical["verify"]["status"], "not_checked");

        fixture.write("README.md", "documentation only\n");
        git(fixture.repo(), &["add", "README.md"]);
        if workflow == "ci" {
            git(fixture.repo(), &["commit", "-qm", "documentation"]);
        }
        let documentation_only = run(&fixture, workflow, &arguments, true);
        assert_eq!(documentation_only["verify"]["status"], "not_checked");
    }
}

#[test]
fn status_explains_staged_overrides_without_creating_analysis_cache() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", "export const first = 1;\n")]);
    configure(
        &fixture,
        &json!({
            "schemaVersion":1,
            "verify":{"maxParameters":6},
            "workflows":{"pre-commit":{"verify":{"maxParameters":2}}}
        }),
    );
    git(fixture.repo(), &["add", ".opcore.json"]);
    fixture.write(".opcore.json", "invalid unstaged JSON");
    let output = opcore(
        fixture.repo(),
        fixture.cache(),
        "status",
        &["--workflow", "pre-commit", "--json"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = report(&output);
    assert_eq!(result["policy"]["effective"]["verify"]["maxParameters"], 2);
    assert!(
        result["policy"]["origins"]["/verify/maxParameters"]
            .as_str()
            .unwrap()
            .contains("pre-commit")
    );
    assert!(!fixture.cache().exists());
}

#[test]
fn native_selection_requires_explicit_host_execution_authorization() {
    let fixture = RepositoryFixture::new(&[("src/lib.rs", "pub fn ready() {}\n")]);
    configure(
        &fixture,
        &json!({"schemaVersion":1,"workflows":{"pre-commit":{"native":["rust-native"]}}}),
    );
    git(fixture.repo(), &["add", ".opcore.json"]);
    let output = run(&fixture, "pre-commit", &[], false);
    assert!(
        output["error"]
            .as_str()
            .unwrap()
            .contains("--allow-unsandboxed-native")
    );

    let introduced = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced", "--allow-unsandboxed-native"],
        false,
    );
    assert_eq!(introduced["comparison"], "introduced");
    assert_eq!(introduced["native"]["comparison"], "introduced");
    let stop = run(&fixture, "stop", &["--allow-unsandboxed-native"], false);
    assert_eq!(stop["native"]["comparison"], "introduced");
    assert_eq!(stop["configuration"]["view"]["kind"], "worktree");
    assert_eq!(
        stop["configuration"]["origins"]["/native"],
        "workflow:pre-commit"
    );
}

#[test]
fn explicit_coverage_settings_apply_to_hooks_and_only_acknowledge_known_builtins() {
    let fixture = RepositoryFixture::new(&[("src/read.ts", "export const ready = true;\n")]);
    fixture.write("src/read.ts", "export { readFile } from 'node:fs';\n");
    configure(
        &fixture,
        &json!({"schemaVersion":1,"workflows":{"post-edit":{"checks":["verify","sense"]}}}),
    );
    let default = run(&fixture, "post-edit", &[], true);
    assert_eq!(default["sense"]["status"], "partial");

    configure(
        &fixture,
        &json!({"schemaVersion":1,"coverage":{"allowPartial":false},"workflows":{"post-edit":{"checks":["verify","sense"]}}}),
    );
    run(&fixture, "post-edit", &[], false);
    let blocked = hook(&fixture, "src/read.ts");
    assert_eq!(blocked.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("run post-edit --repo . --json"));
    assert!(
        String::from_utf8_lossy(&blocked.stderr)
            .contains("requires complete Project Sense coverage")
    );

    configure(
        &fixture,
        &json!({
            "schemaVersion":1,
            "coverage":{"allowPartial":false},
            "workflows":{"post-edit":{"checks":["verify","sense"],"coverage":{"allowNodeBuiltins":true}}}
        }),
    );
    run(&fixture, "post-edit", &[], true);
    assert!(hook(&fixture, "src/read.ts").status.success());

    fixture.write(
        "src/read.ts",
        "export { readFile } from 'node:unknown-builtin';\n",
    );
    run(&fixture, "post-edit", &[], false);
    assert_eq!(hook(&fixture, "src/read.ts").status.code(), Some(2));
}

#[test]
fn disabled_post_edit_workflow_skips_checks_without_affecting_pre_commit_or_ci() {
    let fixture = RepositoryFixture::new(&[("src/a.ts", "export const ready = true;\n")]);
    let base = head(&fixture);
    configure(
        &fixture,
        &json!({
            "schemaVersion": 1,
            "workflows": {"post-edit": {"enabled": false}}
        }),
    );
    fixture.write(
        "src/a.ts",
        "export function violation(a,b,c,d,e,f,g,h,i) { return a+b+c+d+e+f+g+h+i; }\n",
    );

    let post_json = run(&fixture, "post-edit", &[], true);
    assert_eq!(post_json["status"], "disabled");
    assert_eq!(post_json["configuration"]["enabled"], false);
    assert!(post_json["verify"].is_null());
    assert!(post_json["sense"].is_null());
    assert!(post_json["native"].is_null());
    assert!(!fixture.cache().exists());

    let post_human = opcore(fixture.repo(), fixture.cache(), "run", &["post-edit"]);
    assert!(post_human.status.success());
    assert!(String::from_utf8_lossy(&post_human.stdout).contains("status: disabled"));

    let status_human = opcore(
        fixture.repo(),
        fixture.cache(),
        "status",
        &["--workflow", "post-edit"],
    );
    assert!(status_human.status.success());
    let status_text = String::from_utf8_lossy(&status_human.stdout);
    assert!(status_text.contains("workflow: post-edit (disabled)"));
    assert!(!status_text.contains("/enabled:"));

    let status_json = report(&opcore(
        fixture.repo(),
        fixture.cache(),
        "status",
        &["--workflow", "post-edit", "--json"],
    ));
    assert_eq!(status_json["policy"]["enabled"], false);
    assert!(status_json["policy"]["origins"].get("/enabled").is_none());

    let doctor_out = opcore(
        fixture.repo(),
        fixture.cache(),
        "doctor",
        &["--workflow", "post-edit", "--json"],
    );
    assert!(doctor_out.status.success());
    let doctor_json = report(&doctor_out);
    assert_eq!(doctor_json["status"], "fast_check_ready");
    assert!(
        doctor_json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["id"] == "policy"
                && check["detail"]
                    .as_str()
                    .unwrap()
                    .contains("workflow disabled"))
    );

    git(fixture.repo(), &["add", "."]);
    let pre = run(&fixture, "pre-commit", &[], false);
    assert_eq!(pre["verify"]["status"], "findings");

    git(fixture.repo(), &["commit", "-qm", "violation"]);
    let ci = run(&fixture, "ci", &["--base", &base], false);
    assert_eq!(ci["verify"]["status"], "findings");
}

#[test]
fn target_verify_overrides_apply_longest_matching_prefix_to_check_and_workflows() {
    let fixture = RepositoryFixture::new(&[
        ("src/app.ts", "export const ready = true;\n"),
        ("tests/suite.ts", "export const ready = true;\n"),
        ("tests/strict/case.ts", "export const ready = true;\n"),
    ]);
    configure(
        &fixture,
        &json!({
            "schemaVersion": 1,
            "verify": { "maxParameters": 2 },
            "targets": {
                "overrides": [
                    { "paths": ["tests"], "verify": { "maxParameters": 6 } },
                    { "paths": ["tests/strict"], "verify": { "maxParameters": 3 } }
                ]
            }
        }),
    );

    // 5 parameters passes under `tests` (override max 6) while failing under `tests/strict` (max 3) and `src` (max 2).
    fixture.write(
        "tests/suite.ts",
        "export function helper(a, b, c, d, e) { return a + b + c + d + e; }\n",
    );
    let ok = opcore(
        fixture.repo(),
        fixture.cache(),
        "check",
        &["--all", "--json"],
    );
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let post = run(&fixture, "post-edit", &[], true);
    assert_eq!(post["verify"]["status"], "clean");

    // Longest-prefix override `tests/strict` (max 3) blocks a 4-parameter function.
    fixture.write(
        "tests/strict/case.ts",
        "export function strictHelper(a, b, c, d) { return a + b + c + d; }\n",
    );
    let fail = opcore(
        fixture.repo(),
        fixture.cache(),
        "check",
        &["--all", "--json"],
    );
    assert!(!fail.status.success());
    let json_fail = report(&fail);
    assert_eq!(json_fail["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(json_fail["diagnostics"][0]["path"], "tests/strict/case.ts");

    // Fast ASP provider via `--providers fast` honors the exact same per-path overrides.
    let provider_fail = opcore(
        fixture.repo(),
        fixture.cache(),
        "check",
        &["--providers", "fast", "--json"],
    );
    assert!(!provider_fail.status.success());
    let provider_json = report(&provider_fail);
    let diags = provider_json["providers"][0]["assessment"]["diagnostics"]
        .as_array()
        .unwrap();
    assert_eq!(diags.len(), 1, "{provider_json:#}");
    assert_eq!(diags[0]["location"]["path"], "tests/strict/case.ts");
}

#[test]
fn unconfigured_python_repo_passes_pre_commit_while_keeping_sense_status_honest() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let cache = temp.path().join("cache");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "--template="]);
    fs::write(repo.join("alpha.py"), "value = 1\n").unwrap();
    git(&repo, &["add", "alpha.py"]);

    for extra in [&[][..], &["--comparison", "introduced"][..]] {
        let mut args = vec!["pre-commit", "--json"];
        args.extend_from_slice(extra);
        let output = opcore(&repo, &cache, "run", &args);
        assert!(
            output.status.success(),
            "stderr: {}\nstdout: {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let body = report(&output);
        assert_eq!(body["status"], "accepted", "{body:#}");
        assert_eq!(body["sense"]["status"], "partial", "{body:#}");
        assert_eq!(
            body["sense"]["after"]["interfaceCoverage"]["unsupportedPublicSurfaces"], 1,
            "{body:#}"
        );
    }

    // Enabling an interface rule that requires public surfaces restores the partial block.
    fs::write(
        repo.join(".opcore.json"),
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "rules": {
                "sense.interface.module_exports": { "severity": "error" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    git(&repo, &["add", ".opcore.json"]);
    let enabled = opcore(
        &repo,
        &cache,
        "run",
        &["pre-commit", "--comparison", "introduced", "--json"],
    );
    assert!(!enabled.status.success());
    let enabled_body = report(&enabled);
    assert_eq!(enabled_body["status"], "requires_attention");
    assert_eq!(enabled_body["sense"]["status"], "partial");
}

#[test]
fn pre_commit_introduced_allows_unchanged_partial_coverage_and_blocks_new_gaps() {
    let fixture = RepositoryFixture::new(&[
        ("legacy.cpp", "int main() { return 0; }\n"),
        ("alpha.py", "value = 1\n"),
    ]);
    fixture.write("alpha.py", "value = 2\n");
    git(fixture.repo(), &["add", "alpha.py"]);

    let unchanged = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        true,
    );
    assert_eq!(unchanged["status"], "accepted");
    assert_eq!(unchanged["sense"]["status"], "partial");
    assert_eq!(
        unchanged["sense"]["before"]["coverage"]["unsupportedFiles"],
        1
    );
    assert_eq!(
        unchanged["sense"]["after"]["coverage"]["unsupportedFiles"],
        1
    );

    // Adding a new unsupported file introduces a coverage gap and still blocks.
    fixture.write("extra.cpp", "int helper() { return 1; }\n");
    git(fixture.repo(), &["add", "extra.cpp"]);
    let regressed = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_eq!(regressed["status"], "requires_attention");
    assert_eq!(regressed["sense"]["status"], "partial");
    assert_eq!(
        regressed["sense"]["after"]["coverage"]["unsupportedFiles"],
        2
    );
}

#[test]
fn introduced_pre_commit_and_ci_preserve_continuity_across_exact_and_edited_renames() {
    let debt = "\
__all__ = ['legacy']

def legacy(a, b, c, d, e, f, g, h, i):
    total = a + b + c + d + e + f + g + h + i
    return total
";
    let fixture = RepositoryFixture::new(&[("legacy.py", debt)]);
    let base = head(&fixture);

    // Exact move with pre-existing parameter debt stays clean.
    fs::create_dir_all(fixture.repo().join("tests")).unwrap();
    git(fixture.repo(), &["mv", "legacy.py", "tests/legacy.py"]);
    let exact = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        true,
    );
    assert_eq!(exact["status"], "accepted", "{exact:#}");
    assert_eq!(exact["verify"]["status"], "clean", "{exact:#}");

    // Lightly edited move (comment + import adjustment) keeps baseline debt grandfathered,
    // while unstaged worktree mutations on the moved file do not affect staged evaluation.
    let edited = format!("# moved into tests/\n{debt}");
    fixture.write("tests/legacy.py", &edited);
    git(fixture.repo(), &["add", "tests/legacy.py"]);
    fixture.write(
        "tests/legacy.py",
        &format!("{edited}\ndef unstaged_bad(a, b, c, d, e, f, g, h, i):\n    return a\n"),
    );
    let edited_staged = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        true,
    );
    assert_eq!(edited_staged["status"], "accepted", "{edited_staged:#}");
    assert_eq!(
        edited_staged["verify"]["status"], "clean",
        "{edited_staged:#}"
    );

    // Immutable CI --comparison introduced across the committed edited move also stays clean.
    git(
        fixture.repo(),
        &["commit", "-qm", "move legacy into tests with comment"],
    );
    let moved_head = head(&fixture);
    let ci = run(
        &fixture,
        "ci",
        &[
            "--tree",
            &moved_head,
            "--base",
            &base,
            "--comparison",
            "introduced",
        ],
        true,
    );
    assert_eq!(ci["status"], "accepted", "{ci:#}");
    assert_eq!(ci["verify"]["status"], "clean", "{ci:#}");

    // Genuinely added violation during an edited move still blocks.
    fixture.write(
        "tests/legacy.py",
        &format!("{edited}\ndef brand_new_bad(a, b, c, d, e, f, g, h, i):\n    return a\n"),
    );
    git(
        fixture.repo(),
        &["mv", "tests/legacy.py", "tests/legacy_v2.py"],
    );
    git(fixture.repo(), &["add", "tests/legacy_v2.py"]);
    let added_violation = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_eq!(
        added_violation["verify"]["status"], "findings",
        "{added_violation:#}"
    );
    assert_eq!(
        added_violation["verify"]["diagnostics"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Added-copy control: keeping the original file and copying debt to a new path still blocks.
    git(fixture.repo(), &["reset", "--hard", &moved_head]);
    fixture.write("tests/legacy_copy.py", &edited);
    git(fixture.repo(), &["add", "tests/legacy_copy.py"]);
    let copy_control = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_eq!(
        copy_control["verify"]["status"], "findings",
        "{copy_control:#}"
    );
}

#[test]
fn directory_move_with_identical_content_files_preserves_existing_cycle_and_blocks_new_ones() {
    // a.ts and d.ts share identical content while a.ts <-> b.ts is a pre-existing cycle.
    let fixture = RepositoryFixture::new(&[
        ("a.ts", "import './b';\nexport const shared = 1;\n"),
        ("b.ts", "import './a';\nexport const beta = 2;\n"),
        ("d.ts", "import './b';\nexport const shared = 1;\n"),
    ]);

    fs::create_dir_all(fixture.repo().join("sub")).unwrap();
    for file in ["a.ts", "b.ts", "d.ts"] {
        git(fixture.repo(), &["mv", file, &format!("sub/{file}")]);
    }
    let moved = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        true,
    );
    assert_eq!(moved["status"], "accepted", "{moved:#}");
    assert!(
        moved["sense"]["introducedCycles"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{moved:#}"
    );

    // Adding a genuinely new cycle edge (b.ts -> d.ts) after the move still blocks.
    fixture.write(
        "sub/b.ts",
        "import './a';\nimport './d';\nexport const beta = 2;\n",
    );
    git(fixture.repo(), &["add", "sub/b.ts"]);
    let new_cycle = run(
        &fixture,
        "pre-commit",
        &["--comparison", "introduced"],
        false,
    );
    assert_eq!(new_cycle["status"], "requires_attention", "{new_cycle:#}");
    assert!(
        !new_cycle["sense"]["introducedCycles"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{new_cycle:#}"
    );
}
