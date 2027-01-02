#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output, Stdio},
};

use serde_json::{Value, json};

mod support;

fn binary() -> &'static Path {
    Path::new(assert_cmd::cargo::cargo_bin!("opcore"))
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
}

fn initialize(repo: &Path) {
    support::initialize(repo, &[("src/a.ts", "export const clean = true;\n")]);
}

fn configure(config: &Path, receipt: &Path, remove: bool) -> Output {
    let mut command = Command::new(binary());
    command
        .arg("configure-hook")
        .args(["--agent", "codex", "--config"])
        .arg(config)
        .arg("--binary")
        .arg(binary())
        .arg("--receipt")
        .arg(receipt);
    if remove {
        command.arg("--remove");
    }
    command.output().unwrap()
}

fn hook_count(config: &Value) -> usize {
    config["hooks"]["PostToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .filter(|hook| hook["statusMessage"] == "Running Opcore edit checks")
        .count()
}

fn gate(repo: &Path, cache: &Path) -> Output {
    let root = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .unwrap();
    let root = if root.status.success() {
        std::path::PathBuf::from(String::from_utf8(root.stdout).unwrap().trim())
    } else {
        repo.to_owned()
    };
    let paths = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["diff", "--name-only", "-z", "HEAD"])
        .output()
        .unwrap();
    let untracked = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["ls-files", "-z", "--others", "--exclude-standard"])
        .output()
        .unwrap();
    let mut bytes = paths.stdout;
    bytes.extend(untracked.stdout);
    let paths = bytes
        .split(|byte| *byte == 0)
        .filter(|path| path.ends_with(b".ts") || path.ends_with(b".rs") || path.ends_with(b".sh"))
        .map(|path| root.join(String::from_utf8_lossy(path).as_ref()))
        .collect::<Vec<_>>();
    gate_with_payload(
        cache,
        &json!({"hook_event_name":"PostToolUse", "cwd":repo,
        "tool_name":"Write", "tool_response":{"files":paths}}),
    )
}

fn enable_sense(repo: &Path) {
    let path = repo.join(".opcore.json");
    let mut config: Value = fs::read(&path).map_or_else(
        |_| json!({"schemaVersion":1}),
        |bytes| serde_json::from_slice(&bytes).unwrap(),
    );
    config["workflows"]["post-edit"]["checks"] = json!(["verify", "sense"]);
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
}

fn gate_with_payload(cache: &Path, payload: &Value) -> Output {
    let mut command = Command::new(binary());
    command.arg("agent-gate");
    command.env("XDG_CACHE_HOME", cache);
    run_gate_with_payload(command, payload)
}

fn run_gate(command: Command, repo: &Path) -> Output {
    run_gate_with_payload(
        command,
        &json!({
            "hook_event_name": "PostToolUse",
            "cwd": repo,
        }),
    )
}

fn run_gate_with_payload(mut command: Command, payload: &Value) -> Output {
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let payload = serde_json::to_vec(&payload).unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), &payload).unwrap();
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

fn initialized_repository(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let repo = root.join("repo");
    let cache = root.join("cache");
    fs::create_dir(&repo).unwrap();
    initialize(&repo);
    (repo, cache)
}

fn commit_shell_baseline(repo: &Path) {
    fs::write(repo.join("src/task.sh"), "printf '%s\\n' baseline\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", "shell baseline"]);
}

fn blocking_feedback(repo: &Path, cache: &Path) -> String {
    let finding = gate(repo, cache);
    assert_eq!(finding.status.code(), Some(2));
    assert!(finding.stdout.is_empty());
    String::from_utf8(finding.stderr).unwrap()
}

#[test]
fn hook_install_is_additive_idempotent_and_surgically_reversible() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("agent/hooks.json");
    let receipt = temp.path().join("state/hook.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let original = json!({
        "env": { "EXISTING": "yes" },
        "hooks": { "PostToolUse": [{
            "matcher": "Other",
            "hooks": [{ "type": "command", "command": "existing", "timeout": 5 }]
        }, {
            "matcher": "apply_patch|Edit|Write",
            "hooks": [{
                "type": "command",
                "command": "echo opcore agent-gate user-owned",
                "timeout": 5
            }]
        }] }
    });
    fs::write(&config, serde_json::to_vec_pretty(&original).unwrap()).unwrap();

    assert!(configure(&config, &receipt, false).status.success());
    let mut legacy: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("ownedEntries");
    legacy["schema"] = json!("opcore.hook-install.v1");
    fs::write(&receipt, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
    let mut legacy_config: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    legacy_config["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("Stop");
    for group in legacy_config["hooks"]["PostToolUse"]
        .as_array_mut()
        .unwrap()
    {
        let mut legacy_group = false;
        for hook in group["hooks"].as_array_mut().unwrap() {
            if hook["statusMessage"] == "Running Opcore edit checks" {
                hook["statusMessage"] = Value::from("Running Opcore Verify");
                legacy_group = true;
            }
        }
        if legacy_group {
            group["matcher"] = Value::from("apply_patch|Edit|Write");
        }
    }
    fs::write(&config, serde_json::to_vec_pretty(&legacy_config).unwrap()).unwrap();
    assert!(configure(&config, &receipt, false).status.success());
    let installed: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(installed["env"], original["env"]);
    assert_eq!(hook_count(&installed), 1);
    assert!(receipt.is_file());

    assert!(configure(&config, &receipt, true).status.success());
    let restored: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(restored, original);
    assert!(!receipt.exists());
}

#[test]
fn uninstall_removes_a_config_created_only_for_the_hook_and_refuses_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("agent/hooks.json");
    let receipt = temp.path().join("state/hook.json");
    assert!(configure(&config, &receipt, false).status.success());
    assert!(config.is_file());
    assert!(configure(&config, &receipt, true).status.success());
    assert!(!config.exists());

    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let outside = temp.path().join("outside.json");
    fs::write(&outside, "{}").unwrap();
    symlink(&outside, &config).unwrap();
    assert!(!configure(&config, &receipt, false).status.success());
    assert_eq!(fs::read_to_string(outside).unwrap(), "{}");
}

#[test]
fn post_write_gate_intervenes_on_disk_findings_and_skips_non_repositories() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());

    assert!(gate(&repo, &cache).status.success());
    fs::write(
        repo.join("src/a.ts"),
        "export function violation(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    let feedback = blocking_feedback(&repo, &cache);
    assert!(feedback.contains("requires intervention"));
    assert!(feedback.contains("complexity.max-parameters"));
    assert!(feedback.contains("src/a.ts:1"));
    assert!(feedback.contains("selected files against HEAD"));
    assert!(feedback.contains("The triggering PostToolUse call already executed"));
    assert!(feedback.contains("Codex may replace its result with this feedback"));
    assert!(feedback.contains("does not resolve the reported issues"));
    assert!(blocking_feedback(&repo.join("src"), &cache).contains("complexity.max-parameters"));

    assert!(gate(temp.path(), &cache).status.success());
    fs::create_dir(temp.path().join(".git")).unwrap();
    assert!(gate(temp.path(), &cache).status.success());
}

#[test]
fn unsupported_coverage_warns_without_intervening() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/unsupported.rs"),
        "#![feature(test)]\npub fn value() {}\n",
    )
    .unwrap();

    let warning = gate(&repo, &cache);
    assert!(warning.status.success());
    assert!(warning.stdout.is_empty());
    let warning = String::from_utf8(warning.stderr).unwrap();
    assert!(warning.contains("Opcore Verify coverage warning"));
    assert!(warning.contains("0/1 files covered; 1 unsupported source file"));
    assert!(warning.contains("opcore run post-edit --repo . --json"));
    assert!(!warning.contains("requires intervention"));
}

#[test]
fn findings_keep_unsupported_coverage_path_free() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/a.ts"),
        "export function violation(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    fs::write(
        repo.join("src/unsupported.rs"),
        "#![feature(test)]\npub fn value() {}\n",
    )
    .unwrap();

    let feedback = blocking_feedback(&repo, &cache);
    assert!(feedback.contains("Opcore Verify coverage warning"));
    assert!(feedback.contains("1/2 files covered; 1 unsupported source file"));
    assert!(feedback.contains("complexity.max-parameters"));
    assert!(feedback.contains("requires intervention"));
    assert!(!feedback.contains("src/unsupported.rs"));
    assert!(!feedback.contains("coverage Unsupported"));
}

#[test]
fn post_tool_reads_skip_and_edits_check_only_the_named_files() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/b.ts"),
        "export function report(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    for tool in ["Read", "Bash", "mcp__fs__read_file", "unknown"] {
        let output = gate_with_payload(
            &cache,
            &json!({"cwd":repo, "tool_name":tool,
            "tool_input":{"file_path":"src/b.ts", "command":"pwd"}}),
        );
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }
    assert!(!cache.exists());
    let clean = gate_with_payload(
        &cache,
        &json!({"cwd":repo, "tool_name":"Edit", "tool_input":{"file_path":"src/a.ts"}}),
    );
    assert!(clean.status.success());
    let bad = gate_with_payload(
        &cache,
        &json!({"cwd":repo, "tool_name":"Edit", "tool_input":{"file_path":"src/b.ts"}}),
    );
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("src/b.ts"));
}

#[test]
fn post_tool_gate_blocks_missing_git_and_damaged_repository_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    let empty_path = temp.path().join("no-tools");
    fs::create_dir(&empty_path).unwrap();
    let mut command = Command::new(binary());
    command.arg("agent-gate").env("PATH", &empty_path);
    let missing_git = run_gate(command, &repo);
    assert_eq!(missing_git.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing_git.stderr).contains("could not discover"));
    assert!(String::from_utf8_lossy(&missing_git.stderr).contains("opcore doctor"));

    fs::remove_file(repo.join(".git/HEAD")).unwrap();
    let damaged = gate(&repo.join("src"), &cache);
    assert_eq!(damaged.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&damaged.stderr).contains("Git repository discovery failed"));
    let missing_path = gate(&repo.join("missing"), &cache);
    assert_eq!(missing_path.status.code(), Some(2));
}

#[test]
fn preflight_catches_bad_config_without_writing_or_requiring_the_future_binary() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("agent/hooks.json");
    let receipt = temp.path().join("state/hook.json");
    let future_binary = temp.path().join("bin/opcore");
    let preflight = || {
        Command::new(binary())
            .args(["configure-hook", "--agent", "codex", "--check", "--config"])
            .arg(&config)
            .arg("--receipt")
            .arg(&receipt)
            .arg("--binary")
            .arg(&future_binary)
            .output()
            .unwrap()
    };
    assert!(preflight().status.success());
    assert!(!config.parent().unwrap().exists());
    assert!(!receipt.parent().unwrap().exists());
    assert!(!future_binary.exists());
    fs::create_dir(config.parent().unwrap()).unwrap();
    for contents in [
        "{broken",
        r#"{"hooks":{"PostToolUse":{}}}"#,
        r#"{"hooks":{"PostToolUse":[{"matcher":"Other","hooks":false}]}}"#,
    ] {
        fs::write(&config, contents).unwrap();
        assert!(!preflight().status.success());
        assert_eq!(fs::read_to_string(&config).unwrap(), contents);
        assert!(!receipt.exists());
    }
}

#[test]
fn both_agent_matchers_cover_shell_and_mcp_tools_with_one_owned_hook() {
    let temp = tempfile::tempdir().unwrap();
    for agent in ["codex", "claude"] {
        let config = temp.path().join(format!("{agent}/hooks.json"));
        let receipt = temp.path().join(format!("{agent}/receipt.json"));
        let configured = Command::new(binary())
            .args(["configure-hook", "--agent", agent, "--config"])
            .arg(&config)
            .arg("--receipt")
            .arg(&receipt)
            .arg("--binary")
            .arg(binary())
            .output()
            .unwrap();
        assert!(configured.status.success());
        let config: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
        assert_eq!(hook_count(&config), 1);
        let matcher = config["hooks"]["PostToolUse"][0]["matcher"]
            .as_str()
            .unwrap();
        for tool in [
            "Bash",
            "mcp__fs__write_file",
            "mcp__fs__read_file",
            "Edit",
            "Write",
        ] {
            let accepted = Command::new("bash")
                .args([
                    "--noprofile",
                    "--norc",
                    "-c",
                    r#"[[ "$1" =~ $2 ]]"#,
                    "matcher-test",
                    tool,
                    matcher,
                ])
                .env_remove("BASH_ENV")
                .status()
                .unwrap();
            assert!(accepted.success(), "{agent} hook missed {tool}");
        }
    }
}

#[test]
fn post_write_gate_blocks_on_confirmed_sense_findings_without_coverage_noise() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/a.ts"),
        "import { b } from './b';\nexport const a = b + 1;\n",
    )
    .unwrap();
    fs::write(repo.join("src/b.ts"), "export const b = 1;\n").unwrap();
    fs::write(repo.join("src/task.sh"), "printf '%s\\n' baseline\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "graph baseline"]);

    fs::write(
        repo.join("src/b.ts"),
        "import { a } from './a';\nexport const b = a + 1;\n",
    )
    .unwrap();
    fs::write(repo.join("src/task.sh"), "printf '%s\\n' changed\n").unwrap();
    enable_sense(&repo);
    let feedback = blocking_feedback(&repo, &cache);
    assert!(feedback.contains("Project Sense requires intervention"));
    assert!(feedback.contains("sense.runtime_cycle"));
    assert!(feedback.contains("witness: "));
    assert!(feedback.contains("src/a.ts -> src/b.ts"));
    assert!(feedback.contains("Project Sense coverage is partial"));
    assert!(feedback.contains("opcore run post-edit --repo . --json"));
    assert!(!feedback.contains("unsupported"));
    assert!(!feedback.contains("coverage after"));
    assert!(!feedback.contains("references:"));
}

#[test]
fn post_write_gate_does_not_block_or_expand_partial_sense_coverage() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    commit_shell_baseline(&repo);

    fs::write(repo.join("src/task.sh"), "printf '%s\\n' changed\n").unwrap();
    enable_sense(&repo);
    let partial = gate(&repo, &cache);
    assert!(partial.status.success());
    assert!(partial.stdout.is_empty());
    let feedback = String::from_utf8(partial.stderr).unwrap();
    assert_eq!(
        feedback.trim(),
        "Project Sense coverage is partial. Run `opcore run post-edit --repo . --json` for details."
    );
}

#[test]
fn post_write_gate_skips_when_post_edit_workflow_is_disabled() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":false}}}"#,
    )
    .unwrap();
    fs::write(
        repo.join("src/a.ts"),
        "export function violation(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    fs::write(
        repo.join("src/unsupported.rs"),
        "#![feature(test)]\npub fn value() {}\n",
    )
    .unwrap();

    let skipped = gate(&repo, &cache);
    assert!(skipped.status.success());
    assert!(skipped.stdout.is_empty());
    assert!(skipped.stderr.is_empty());
    assert!(
        !cache.exists(),
        "disabled post-edit hook must not create cache state"
    );

    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":"no"}}}"#,
    )
    .unwrap();
    let invalid = gate(&repo, &cache);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("/workflows/post-edit/enabled"));

    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":true}}}"#,
    )
    .unwrap();
    let enabled = blocking_feedback(&repo, &cache);
    assert!(enabled.contains("complexity.max-parameters"));
}

#[test]
fn post_write_gate_blocks_on_introduced_directory_cycle_when_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::create_dir_all(repo.join("src/hud")).unwrap();
    fs::create_dir_all(repo.join("src/layers")).unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"sense":{"blockDirectoryCycles":true}}"#,
    )
    .unwrap();
    fs::write(
        repo.join("src/hud/panel.ts"),
        "import { inspector } from '../layers/inspector';\nexport const panel = inspector;\n",
    )
    .unwrap();
    fs::write(repo.join("src/hud/store.ts"), "export const store = 1;\n").unwrap();
    fs::write(
        repo.join("src/layers/inspector.ts"),
        "export const inspector = 2;\n",
    )
    .unwrap();
    fs::write(
        repo.join("src/layers/layer.ts"),
        "export const layer = 3;\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "layered baseline"]);

    fs::write(
        repo.join("src/layers/layer.ts"),
        "import { store } from '../hud/store';\nexport const layer = store;\n",
    )
    .unwrap();
    enable_sense(&repo);
    let feedback = blocking_feedback(&repo, &cache);
    assert!(feedback.contains("sense.directory_cycle"));
    assert!(feedback.contains("src/layers -> src/hud"));
    assert!(feedback.contains("src/layers/layer.ts"));
    assert!(feedback.contains("witness: "));
}

#[test]
fn post_write_gate_includes_headroom_remediation_hints_on_blocks() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"verify":{"maxFileLines":10,"maxFunctionLines":10},"sense":{"maxGrowingFileLines":5,"maxDirectoryFiles":2}}"#,
    )
    .unwrap();
    fs::write(repo.join("src/a.ts"), numbered_exports(6)).unwrap();
    fs::write(repo.join("src/b.ts"), "export const second = 2;\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "configured baseline"]);

    // Exceeding Verify maxFileLines emits explicit headroom cut guidance alongside Sense growth cap.
    fs::write(repo.join("src/a.ts"), numbered_exports(12)).unwrap();
    enable_sense(&repo);
    let verify_feedback = blocking_feedback(&repo, &cache);
    assert!(verify_feedback.contains("hygiene.max-file-lines"));
    assert!(verify_feedback.contains("aim for <= 8"));
    assert!(verify_feedback.contains("do not trim blank lines"));
    assert!(verify_feedback.contains("Opcore Project Sense requires intervention"));
    assert!(verify_feedback.contains("sense.interface.growing_file_lines"));
    assert!(verify_feedback.contains("aim for <= 4"));
    assert_eq!(
        verify_feedback
            .matches("selected files against HEAD")
            .count(),
        1
    );

    // Staying under Verify maxFileLines (10) while growing past Sense no-growth cap (5) + directory cap (2).
    fs::write(repo.join("src/a.ts"), numbered_exports(7)).unwrap();
    fs::write(repo.join("src/c.ts"), "export const third = 3;\n").unwrap();
    enable_sense(&repo);
    let sense_feedback = blocking_feedback(&repo, &cache);
    assert!(sense_feedback.contains("sense.interface.growing_file_lines"));
    assert!(sense_feedback.contains("sense.interface.directory_files"));
    assert!(sense_feedback.contains("aim for <= 4"));
    assert!(sense_feedback.contains("cohesive subdirectories"));
}

#[test]
fn post_write_gate_surfaces_duplicate_locations_and_interface_targets() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"sense":{"maxEdgeSelectors":2,"maxShapeMembers":2},"rules":{"sense.interface.edge_selectors":{"severity":"error"},"sense.interface.shape_members":{"severity":"error"}}}"#,
    )
    .unwrap();
    fs::write(
        repo.join("src/api.ts"),
        concat!(
            "export const one = 1;\n",
            "export const two = 2;\n",
            "export const three = 3;\n",
            "export interface SessionState { a: number; b: number; }\n",
        ),
    )
    .unwrap();
    fs::write(
        repo.join("src/consumer.ts"),
        "import { one } from './api';\nexport const used = one;\n",
    )
    .unwrap();
    let duplicated_body = format!("export const payload = '{}';\n", "x".repeat(300));
    fs::write(repo.join("src/original.ts"), &duplicated_body).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "sense evidence baseline"]);

    fs::write(repo.join("src/copy.ts"), &duplicated_body).unwrap();
    fs::write(
        repo.join("src/api.ts"),
        concat!(
            "export const one = 1;\n",
            "export const two = 2;\n",
            "export const three = 3;\n",
            "export interface SessionState { a: number; b: number; c: number; }\n",
        ),
    )
    .unwrap();
    fs::write(
        repo.join("src/consumer.ts"),
        "import { one, two, three } from './api';\nexport const used = one + two + three;\n",
    )
    .unwrap();

    enable_sense(&repo);
    let feedback = blocking_feedback(&repo, &cache);
    assert!(
        feedback.contains("src/copy.ts: sense.duplication.identical_file"),
        "{feedback}"
    );
    assert!(feedback.contains("  at src/copy.ts; changed"), "{feedback}");
    assert!(feedback.contains("  at src/original.ts"), "{feedback}");
    assert!(
        feedback.contains("sense.interface.edge_selectors")
            && feedback.contains("toward src/api.ts"),
        "{feedback}"
    );
    assert!(
        feedback.contains("sense.interface.shape_members") && feedback.contains("[SessionState]"),
        "{feedback}"
    );
    assert!(
        feedback.contains("hint: unify behind one clear abstraction"),
        "{feedback}"
    );
    assert!(
        feedback.contains("hint: narrow the boundary or move responsibility"),
        "{feedback}"
    );
}

#[test]
fn post_write_gate_surfaces_documentation_details_and_hints() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::create_dir_all(repo.join("docs")).unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{
  "schemaVersion": 1,
  "sense": { "importantFanIn": 1 },
  "documentation": {
    "bindings": [{ "source": "src/api.ts", "document": "docs/api.md" }],
    "maxDocumentLines": 3
  }
}"#,
    )
    .unwrap();
    fs::write(repo.join("docs/api.md"), "# API\nStable contract.\n").unwrap();
    fs::write(repo.join("src/api.ts"), "export const one = 1;\n").unwrap();
    fs::write(
        repo.join("src/consumer.ts"),
        "import { one } from './api';\nexport const used = one;\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "doc evidence baseline"]);

    fs::write(
        repo.join("src/api.ts"),
        "export const one = 1;\nexport const two = 2;\n",
    )
    .unwrap();
    enable_sense(&repo);
    let feedback = blocking_feedback(&repo, &cache);
    assert!(
        feedback.contains(
            "src/api.ts: sense.documentation.document_not_updated: update the registered document with this source change (docs/api.md)"
        ),
        "{feedback}"
    );
    assert!(
        feedback.contains("hint: update the bound document to reflect the real contract change"),
        "{feedback}"
    );

    let stop = stop_gate(&repo, &cache, &json!({}));
    let stop: Value = serde_json::from_slice(&stop.stdout).unwrap();
    assert_eq!(stop["decision"], "block");
    assert!(
        stop["reason"]
            .as_str()
            .unwrap()
            .contains("sense.documentation.document_not_updated")
    );

    fs::write(repo.join("docs/api.md"), "# API\n1\n2\n3\n4\n").unwrap();
    enable_sense(&repo);
    let doc_cap_feedback = blocking_feedback(&repo, &cache);
    assert!(
        doc_cap_feedback.contains(
            "docs/api.md: sense.documentation.max_document_lines: bound document exceeds configured line limit (5 vs limit 3; was 2)"
        ),
        "{doc_cap_feedback}"
    );
    assert!(
        doc_cap_feedback.contains("hint: bind to a focused subsystem document"),
        "{doc_cap_feedback}"
    );
}

#[test]
fn post_write_gate_reports_verify_and_sense_together_including_introduced_gap_label() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"coverage":{"allowPartial":true,"blockIntroducedGaps":true}}"#,
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "gap policy"]);

    fs::write(
        repo.join("src/a.ts"),
        "import { missing } from './nope';\nexport function violation(a,b,c,d,e,f,g,h,i) { return missing + a; }\n",
    )
    .unwrap();

    enable_sense(&repo);
    let feedback = blocking_feedback(&repo, &cache);
    assert!(
        feedback.contains("Opcore Verify requires intervention"),
        "{feedback}"
    );
    assert!(feedback.contains("complexity.max-parameters"), "{feedback}");
    assert!(
        feedback.contains("Opcore Project Sense requires intervention"),
        "{feedback}"
    );
    assert!(
        feedback.contains(
            "src/a.ts: sense.coverage.introduced_gap: introduced unresolved reference \"./nope\""
        ),
        "{feedback}"
    );
    assert_eq!(
        feedback.matches("selected files against HEAD").count(),
        1,
        "{feedback}"
    );
}

fn numbered_exports(count: usize) -> String {
    use std::fmt::Write as _;

    let mut source = String::new();
    for n in 1..=count {
        let _ = writeln!(source, "export const l{n} = {n};");
    }
    source
}

fn stop_gate(repo: &Path, cache: &Path, extra: &Value) -> Output {
    let mut command = Command::new(binary());
    command.arg("agent-stop").env("XDG_CACHE_HOME", cache);
    let mut payload = json!({"cwd":repo,"hook_event_name":"Stop"});
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    run_gate_with_payload(command, &payload)
}

#[test]
fn stop_checks_unstaged_work_inherits_precommit_and_rechecks_after_repairs() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(repo.join(".opcore.json"), r#"{"schemaVersion":1,"workflows":{"post-edit":{"enabled":false},"pre-commit":{"verify":{"maxParameters":1}}}}"#).unwrap();
    fs::write(
        repo.join("src/a.ts"),
        "export function f(a,b) { return a + b; }\n",
    )
    .unwrap();
    let blocked = stop_gate(&repo, &cache, &json!({}));
    assert!(
        blocked.status.success(),
        "Stop decisions use JSON and exit zero"
    );
    let decision: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    assert_eq!(decision["decision"], "block");
    let reason = decision["reason"].as_str().unwrap();
    assert!(reason.contains("complexity.max-parameters"));
    assert!(reason.contains("opcore run stop --repo . --json"));
    assert!(!reason.contains("PostToolUse"));
    let repeated = stop_gate(&repo, &cache, &json!({"stop_hook_active":true}));
    let repeated: Value = serde_json::from_slice(&repeated.stdout).unwrap();
    assert!(repeated.get("decision").is_none(), "{repeated}");
    let message = repeated["systemMessage"].as_str().unwrap();
    assert!(message.contains("complexity.max-parameters"), "{message}");
    fs::write(repo.join("src/a.ts"), "export const repaired = true;\n").unwrap();
    assert!(
        stop_gate(&repo, &cache, &json!({"stop_hook_active":true}))
            .stdout
            .is_empty()
    );
}

#[test]
fn stop_blocks_on_sense_and_explicitly_refuses_unauthorized_native_execution() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/a.ts"),
        "import { b } from './b';\nexport const a = b;\n",
    )
    .unwrap();
    fs::write(
        repo.join("src/b.ts"),
        "import { a } from './a';\nexport const b = a;\n",
    )
    .unwrap();
    let blocked = stop_gate(&repo, &cache, &json!({}));
    assert!(String::from_utf8_lossy(&blocked.stdout).contains("sense.runtime_cycle"));
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"pre-commit":{"native":["rust-native"]}}}"#,
    )
    .unwrap();
    let native = stop_gate(&repo, &cache, &json!({}));
    let native: Value = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(native["decision"], "block");
    assert!(
        native["reason"]
            .as_str()
            .unwrap()
            .contains("--allow-unsandboxed-native")
    );
}

#[test]
fn stop_ignores_problems_that_were_committed_before_this_work() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/old.ts"),
        "import { gone } from './gone';\nexport function old(a,b,c,d,e,f,g,h,i) { return gone; }\n",
    )
    .unwrap();
    symlink("old.ts", repo.join("src/link.ts")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "existing problems"]);

    // A session that changed nothing has nothing to hand off, even where Sense cannot complete.
    assert!(stop_gate(&repo, &cache, &json!({})).stdout.is_empty());

    git(&repo, &["rm", "-q", "src/link.ts"]);
    git(&repo, &["commit", "-qm", "drop the symlink"]);
    fs::write(repo.join("src/new.ts"), "export const fine = 1;\n").unwrap();
    let clean_edit = stop_gate(&repo, &cache, &json!({}));
    assert!(
        clean_edit.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&clean_edit.stdout)
    );

    fs::write(
        repo.join("src/new.ts"),
        "export function added(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    let blocked = stop_gate(&repo, &cache, &json!({}));
    let blocked: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    let reason = blocked["reason"].as_str().unwrap();
    assert!(reason.contains("src/new.ts"), "{reason}");
    assert!(!reason.contains("src/old.ts"), "{reason}");
}

#[test]
fn stop_disable_and_check_selection_are_independent_of_post_edit() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/a.ts"),
        "export function f(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"stop":{"enabled":false}}}"#,
    )
    .unwrap();
    assert!(stop_gate(&repo, &cache, &json!({})).stdout.is_empty());
    assert!(!cache.exists());
    assert_eq!(gate(&repo, &cache).status.code(), Some(2));
    fs::write(repo.join(".opcore.json"), r#"{"schemaVersion":1,"workflows":{"post-edit":{"checks":[]},"stop":{"checks":["sense"]}}}"#).unwrap();
    assert!(gate(&repo, &cache).status.success());
    assert!(stop_gate(&repo, &cache, &json!({})).stdout.is_empty());
}

#[test]
fn opt_in_read_checks_and_completed_patch_results_use_exact_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/b.ts"),
        "export function f(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    for response in [
        json!("Success. Updated the following files:\nM src/b.ts\n"),
        json!({"files":["src/b.ts"]}),
    ] {
        let output = gate_with_payload(
            &cache,
            &json!({"cwd":repo,"tool_name":"apply_patch","tool_response":response}),
        );
        assert_eq!(output.status.code(), Some(2));
    }
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"workflows":{"post-edit":{"matchReadCalls":true}}}"#,
    )
    .unwrap();
    for tool in ["Read", "mcp__fs__read_file"] {
        let output = gate_with_payload(
            &cache,
            &json!({"cwd":repo,"tool_name":tool,"tool_input":{"file_path":"src/b.ts"}}),
        );
        assert_eq!(output.status.code(), Some(2));
    }
}

#[test]
fn hook_paths_resolve_payload_cwd_and_root_alias_but_reject_source_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::write(
        repo.join("src/a.ts"),
        "export function f(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    let alias = temp.path().join("alias");
    symlink(&repo, &alias).unwrap();
    for (cwd, path) in [
        (alias.join("src"), "a.ts".to_owned()),
        (
            alias.clone(),
            alias.join("src/a.ts").to_string_lossy().into_owned(),
        ),
    ] {
        let output = gate_with_payload(
            &cache,
            &json!({"cwd":cwd,"tool_name":"Edit","tool_input":{"path":path}}),
        );
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("complexity.max-parameters"));
    }
    symlink(repo.join("src/a.ts"), repo.join("linked.ts")).unwrap();
    symlink(repo.join("src"), repo.join("linked-dir")).unwrap();
    for path in [
        "linked.ts",
        "linked-dir/a.ts",
        "src/../src/a.ts",
        "../outside.ts",
    ] {
        let output = gate_with_payload(
            &cache,
            &json!({"cwd":repo,"tool_name":"Edit","tool_input":{"path":path}}),
        );
        assert_eq!(output.status.code(), Some(2), "{path}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("complexity.max-parameters"),
            "{path}"
        );
    }
}

#[test]
fn large_post_tool_payload_over_64kib_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    let output = gate_with_payload(
        &cache,
        &json!({
            "cwd": repo,
            "tool_name": "Read",
            "tool_input": {"file_path": "src/a.ts"},
            "tool_response": "x".repeat(256 * 1024),
        }),
    );
    assert!(
        output.status.success(),
        "expected large Read payload to succeed, got stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn malformed_stop_payload_warns_the_user_without_blocking_or_claiming_a_clean_handoff() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    let output = stop_gate(
        &repo,
        &cache,
        &json!({"padding":"x".repeat(16 * 1024 * 1024 + 1)}),
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report.get("decision").is_none(), "{report}");
    assert!(
        report["systemMessage"]
            .as_str()
            .unwrap()
            .contains("byte bound")
    );
    assert!(!cache.exists());
}

#[test]
fn v1_owned_entries_upgrade_to_both_events_and_preserve_modified_stop_commands() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("agent/hooks.json");
    let receipt = temp.path().join("agent/receipt.json");
    assert!(configure(&config, &receipt, false).status.success());
    let mut legacy: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    legacy["schema"] = json!("opcore.hook-install.v1");
    legacy["ownedEntries"].as_array_mut().unwrap().truncate(1);
    let owned = &mut legacy["ownedEntries"][0];
    owned.as_object_mut().unwrap().remove("event");
    owned["matcher"] = json!("apply_patch|Edit|Write|Bash|mcp__.*");
    owned["entry"]["statusMessage"] = json!("Running Opcore Verify and Project Sense");
    let original = json!({"hooks":{"PostToolUse":[{"matcher":owned["matcher"],"hooks":[owned["entry"]]}],
        "Stop":[{"matcher":"", "hooks":[{"type":"command","command":"user-stop"}]}]}});
    fs::write(&config, serde_json::to_vec(&original).unwrap()).unwrap();
    fs::write(&receipt, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(configure(&config, &receipt, false).status.success());
    assert!(configure(&config, &receipt, false).status.success());
    let mut installed: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(hook_count(&installed), 1);
    assert_eq!(
        installed["hooks"]["Stop"][0]["hooks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    installed["hooks"]["Stop"][0]["hooks"][1]["command"] = json!("user-modified-stop");
    fs::write(&config, serde_json::to_vec(&installed).unwrap()).unwrap();
    assert!(configure(&config, &receipt, true).status.success());
    let remaining: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert!(remaining["hooks"].get("PostToolUse").is_none());
    assert_eq!(remaining["hooks"]["Stop"], installed["hooks"]["Stop"]);
}

/// Installs, or with no version removes, the Claude Code hooks. `path` is where `claude` may be found.
fn configure_claude(directory: &Path, version: Option<&str>, path: Option<&Path>) -> Value {
    let mut command = Command::new(binary());
    command
        .args(["configure-hook", "--agent", "claude", "--config"])
        .arg(directory.join("settings.json"))
        .arg("--receipt")
        .arg(directory.join("receipt.json"))
        .arg("--binary")
        .arg(binary())
        .env_remove("OPCORE_CLAUDE_VERSION");
    match (version, path) {
        (Some(version), _) => {
            command.env("OPCORE_CLAUDE_VERSION", version);
        }
        (None, Some(path)) => {
            command.env("PATH", path);
        }
        (None, None) => {
            command.arg("--remove");
        }
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&fs::read(directory.join("settings.json")).unwrap()).unwrap()
}

#[test]
fn only_claude_versions_that_know_the_failed_call_event_get_its_hook() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let schema = || {
        let receipt = fs::read(directory.join("receipt.json")).unwrap();
        serde_json::from_slice::<Value>(&receipt).unwrap()["schema"].clone()
    };
    let users = json!({"model":"opus", "hooks":{"PostToolUseFailure":[
        {"matcher":"Bash|mcp__.*", "hooks":[{"type":"command", "command":"user-hook"}]}]}});
    fs::write(directory.join("settings.json"), users.to_string()).unwrap();

    // One unknown event makes an earlier version ignore every setting of the user.
    for version in ["2.0.55", ""] {
        let settings = configure_claude(directory, Some(version), None);
        assert_eq!(
            settings["hooks"]["PostToolUseFailure"],
            users["hooks"]["PostToolUseFailure"]
        );
        assert_eq!(hook_count(&settings), 1);
        assert_eq!(schema(), "opcore.hook-install.v2");
    }
    for _ in 0..2 {
        let settings = configure_claude(directory, Some("2.0.56"), None);
        let hooks = &settings["hooks"]["PostToolUseFailure"][0]["hooks"];
        assert_eq!(hooks.as_array().unwrap().len(), 2);
        assert!(
            hooks[1]["command"]
                .as_str()
                .unwrap()
                .contains("opcore agent-gate")
        );
        assert_eq!(schema(), "opcore.hook-install.v3");
    }
    let downgraded = configure_claude(directory, Some("2.0.55"), None);
    assert_eq!(
        downgraded["hooks"]["PostToolUseFailure"],
        users["hooks"]["PostToolUseFailure"]
    );
    configure_claude(directory, Some("2.1.0"), None);
    assert_eq!(configure_claude(directory, None, None), users);
}

#[test]
fn the_installed_claude_reports_its_own_version() {
    let temp = tempfile::tempdir().unwrap();
    let tools = temp.path().join("bin");
    fs::create_dir(&tools).unwrap();
    for (script, known) in [
        (None, false),
        (Some("echo '2.1.358 (Claude Code)'"), true),
        (Some("echo '2.1.358 (Claude Code)'; exit 1"), false),
    ] {
        if let Some(script) = script {
            let claude = tools.join("claude");
            fs::write(&claude, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let settings = configure_claude(temp.path(), None, Some(&tools));
        assert_eq!(
            settings["hooks"].get("PostToolUseFailure").is_some(),
            known,
            "{script:?}"
        );
    }
}

#[test]
fn edit_exclusions_precede_source_reads_and_deleted_files_do_not_widen_scope() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    symlink(repo.join("src/a.ts"), repo.join("ignored.ts")).unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"targets":{"exclude":["ignored.ts"]}}"#,
    )
    .unwrap();
    let ignored = gate_with_payload(
        &cache,
        &json!({"cwd":repo,"tool_name":"Edit","tool_input":{"path":"ignored.ts"}}),
    );
    assert!(
        ignored.status.success(),
        "{}",
        String::from_utf8_lossy(&ignored.stderr)
    );
    fs::remove_file(repo.join("src/a.ts")).unwrap();
    fs::write(
        repo.join("src/b.ts"),
        "export function f(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    let deleted = gate_with_payload(
        &cache,
        &json!({"cwd":repo,"tool_name":"apply_patch","tool_response":"Success. Updated the following files:\nD src/a.ts\n"}),
    );
    assert!(
        deleted.status.success(),
        "{}",
        String::from_utf8_lossy(&deleted.stderr)
    );
}

#[test]
fn stop_preserves_workflow_words_in_diagnostic_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::create_dir(repo.join("docs")).unwrap();
    fs::write(repo.join("docs/Post-edit.md"), "Public exports.\n").unwrap();
    fs::write(repo.join("src/post-edit.ts"), "export const initial = 1;\n").unwrap();
    fs::write(
        repo.join("src/a.ts"),
        "export { initial } from './post-edit';\n",
    )
    .unwrap();
    let mut policy = json!({"schemaVersion":1,
        "sense":{"importantFanIn":1},
        "documentation":{"bindings":[{"source":"src/post-edit.ts","document":"docs/Post-edit.md"}]},
        "coverage":{"allowPartial":true,"blockIntroducedGaps":true}});
    fs::write(
        repo.join(".opcore.json"),
        serde_json::to_vec(&policy).unwrap(),
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "documented exports"]);
    fs::write(repo.join("src/post-edit.ts"), format!(
        "{}export function added(a,b,c,d,e,f,g,h,i) {{ return a; }}\nexport {{ missing }} from './post-edit-missing';\n",
        "\n".repeat(11))).unwrap();
    for checks in [
        json!(["verify"]),
        json!(["sense"]),
        json!(["verify", "sense"]),
    ] {
        policy["workflows"]["stop"]["checks"] = checks.clone();
        fs::write(
            repo.join(".opcore.json"),
            serde_json::to_vec(&policy).unwrap(),
        )
        .unwrap();
        let output = stop_gate(&repo, &cache, &json!({}));
        let decision: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(decision["decision"], "block");
        let reason = decision["reason"].as_str().unwrap();
        assert!(reason.contains("Stop checks worktree changes against HEAD"));
        assert!(reason.contains("opcore run stop --repo . --json"));
        assert!(!reason.contains("PostToolUse"));
        if checks.as_array().unwrap().contains(&json!("verify")) {
            assert!(reason.contains("src/post-edit.ts:12:"), "{reason}");
        }
        if checks.as_array().unwrap().contains(&json!("sense")) {
            assert!(reason.contains("./post-edit-missing"), "{reason}");
            assert!(reason.contains("docs/Post-edit.md"), "{reason}");
        }
        for corrupted in ["src/stop.ts", "./stop-missing", "docs/Stop.md"] {
            assert!(!reason.contains(corrupted), "{reason}");
        }
    }
}

#[test]
fn edit_hook_filters_oversized_data_before_capture_and_preserves_source_checks() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    fs::create_dir(repo.join("data")).unwrap();
    fs::File::create(repo.join("data/export.csv"))
        .unwrap()
        .set_len(5 * 1024 * 1024)
        .unwrap();
    let data = gate_with_payload(
        &cache,
        &json!({"cwd":repo,"tool_name":"Write",
        "tool_input":{"file_path":"data/export.csv"}}),
    );
    assert!(
        data.status.success(),
        "{}",
        String::from_utf8_lossy(&data.stderr)
    );
    assert!(data.stdout.is_empty() && data.stderr.is_empty());
    assert!(
        !cache.exists(),
        "non-source edits must not start evaluation"
    );
    let mixed = json!({"cwd":repo,"tool_name":"apply_patch",
        "tool_response":{"files":["data/export.csv","src/a.ts"]}});
    assert!(gate_with_payload(&cache, &mixed).status.success());
    fs::write(
        repo.join("src/a.ts"),
        "export function f(a,b,c,d,e,f,g,h,i) { return a; }\n",
    )
    .unwrap();
    let finding = gate_with_payload(&cache, &mixed);
    assert_eq!(finding.status.code(), Some(2));
    let feedback = String::from_utf8_lossy(&finding.stderr);
    assert!(feedback.contains("complexity.max-parameters"), "{feedback}");
    assert!(!feedback.contains("export.csv"), "{feedback}");
    fs::File::create(repo.join("src/a.ts"))
        .unwrap()
        .set_len(5 * 1024 * 1024)
        .unwrap();
    assert_eq!(gate_with_payload(&cache, &mixed).status.code(), Some(2));
}

#[test]
fn filtering_data_does_not_skip_required_configuration_or_documentation() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, cache) = initialized_repository(temp.path());
    let payload = json!({"cwd":repo,"tool_name":"Write","tool_input":{"path":"data.csv"}});
    fs::write(repo.join(".opcore.json"), "invalid configuration").unwrap();
    assert_eq!(gate_with_payload(&cache, &payload).status.code(), Some(2));
    fs::write(
        repo.join(".opcore.json"),
        serde_json::to_vec(&json!({"schemaVersion":1,
        "workflows":{"post-edit":{"checks":["verify","sense"]}},
        "documentation":{"bindings":[{"source":"src/a.ts","document":"guide.md"}]}}))
        .unwrap(),
    )
    .unwrap();
    fs::File::create(repo.join("guide.md"))
        .unwrap()
        .set_len(5 * 1024 * 1024)
        .unwrap();
    let mixed =
        json!({"cwd":repo,"tool_name":"Write","tool_response":{"files":["guide.md","src/a.ts"]}});
    let output = gate_with_payload(&cache, &mixed);
    assert_eq!(
        output.status.code(),
        Some(2),
        "required documents must retain bounded capture"
    );
}
