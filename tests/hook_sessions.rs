//! Stop attributes uncommitted changes to the agent session that made them. The payloads follow
//! what Claude Code 2.1.358 and Codex 0.180 send.
#![cfg(unix)]

use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

mod support;

const BAD: &str = "export function added(a,b,c,d,e,f,g,h,i) { return a; }\n";

/// Long enough to cover the time a test takes to start the hook after writing a file.
const QUICK: Duration = Duration::from_secs(5);
const PAST_HOOK_DELAY: Duration = Duration::from_millis(800);

struct Checkout {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl Checkout {
    fn new(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (home, repo) = (temp.path().join("home"), temp.path().join("repo"));
        fs::create_dir(&home).unwrap();
        fs::create_dir(&repo).unwrap();
        support::initialize(&repo, files);
        Self {
            _temp: temp,
            home,
            repo,
        }
    }

    fn hook(&self, adapter: &str, session: &str, extra: &Value) -> Output {
        let mut payload = json!({"session_id":session, "cwd":self.repo});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut child = Command::new(assert_cmd::cargo::cargo_bin!("opcore"))
            .arg(adapter)
            .env("HOME", &self.home)
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input
            .write_all(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        drop(input);
        child.wait_with_output().unwrap()
    }

    fn write(&self, path: &str, contents: &str) {
        fs::write(self.repo.join(path), contents).unwrap();
    }

    /// A direct edit by Claude Code.
    fn edit(&self, session: &str, path: &str, contents: &str) -> Output {
        self.write(path, contents);
        self.hook(
            "agent-gate",
            session,
            &json!({"tool_name":"Write", "duration_ms":3,
                "tool_input":{"file_path":self.repo.join(path)}}),
        )
    }

    /// A shell call by Claude Code, which reports how long it ran.
    fn claude_shell(&self, session: &str, ran: Duration) {
        let output = self.hook(
            "agent-gate",
            session,
            &json!({"tool_name":"Bash", "duration_ms":u64::try_from(ran.as_millis()).unwrap(),
                "tool_input":{"command":"true"}}),
        );
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }

    /// A call by Claude Code that ended in an error, which has an event of its own.
    fn claude_failure(&self, session: &str, tool: &str, path: &str) {
        let output = self.hook(
            "agent-gate",
            session,
            &json!({"hook_event_name":"PostToolUseFailure", "tool_name":tool,
                "duration_ms":u64::try_from(QUICK.as_millis()).unwrap(), "error":"Exit code 1",
                "tool_input":{"command":"false", "file_path":self.repo.join(path)}}),
        );
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }

    /// A shell call by Codex, which reports only its turn.
    fn codex_shell(&self, session: &str, turn: &str) {
        let output = self.hook(
            "agent-gate",
            session,
            &json!({"tool_name":"Bash", "turn_id":turn, "tool_input":{"command":"true"}}),
        );
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }

    /// Returns what Stop tells the agent, if anything.
    fn stop(&self, session: &str) -> Option<String> {
        let report = self.stop_report(session, false)?;
        assert_eq!(report["decision"], "block");
        Some(report["reason"].as_str().unwrap().to_owned())
    }

    fn stop_report(&self, session: &str, active: bool) -> Option<Value> {
        let output = self.hook("agent-stop", session, &json!({"stop_hook_active":active}));
        assert!(output.status.success());
        (!output.stdout.is_empty()).then(|| serde_json::from_slice(&output.stdout).unwrap())
    }

    fn logs(&self) -> Vec<PathBuf> {
        let mut pending = vec![self.home.clone()];
        let mut logs = Vec::new();
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                {
                    logs.push(path);
                }
            }
        }
        logs
    }
}

fn turn_started(ago: Duration) -> String {
    let started = SystemTime::now() - ago;
    let millis = started.duration_since(UNIX_EPOCH).unwrap().as_millis();
    let hex = format!("{millis:012x}");
    format!("{}-{}-76a3-8798-dd3973b7836f", &hex[..8], &hex[8..])
}

#[test]
fn stop_holds_only_the_session_that_made_the_change() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    assert_eq!(
        checkout.edit("author", "src/bad.ts", BAD).status.code(),
        Some(2)
    );
    // A reviewer that runs commands, and a session that only answered a question.
    checkout.claude_shell("reviewer", QUICK);
    checkout.codex_shell("codex reviewer", &turn_started(Duration::from_mins(1)));
    for session in ["reviewer", "codex reviewer", "answered a question"] {
        assert_eq!(checkout.stop(session), None, "{session}");
    }

    let reason = checkout.stop("author").unwrap();
    assert!(reason.contains("src/bad.ts"), "{reason}");
    assert!(reason.contains("this session's uncommitted changes"));

    // The edit hook's own answer already went to an author of a clean file.
    assert!(
        checkout
            .edit("other author", "src/good.ts", "export const good = 1;\n")
            .status
            .success()
    );
    assert_eq!(checkout.stop("other author"), None);
}

#[test]
fn stop_tells_the_user_once_and_speaks_up_again_about_new_problems() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.edit("author", "src/bad.ts", BAD);
    assert!(checkout.stop("author").is_some());
    let told = checkout.stop_report("author", true).unwrap();
    assert!(told.get("decision").is_none(), "{told}");
    assert!(
        told["systemMessage"]
            .as_str()
            .unwrap()
            .contains("src/bad.ts")
    );

    // The next turns only answer questions.
    assert_eq!(checkout.stop("author"), None);
    assert_eq!(checkout.stop_report("author", true), None);

    checkout.edit("author", "src/worse.ts", &BAD.replace("added", "worse"));
    let reason = checkout.stop("author").unwrap();
    assert!(reason.contains("src/worse.ts"), "{reason}");
}

#[test]
fn shell_changes_belong_to_the_session_whose_call_was_running() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    checkout.claude_shell("claude", QUICK);
    // Both turns were open, but only the Claude call is known to have run at that moment.
    checkout.codex_shell("codex", &turn_started(Duration::from_mins(1)));
    assert!(checkout.stop("claude").unwrap().contains("src/bad.ts"));
    assert_eq!(checkout.stop("codex"), None);

    // Later calls do not take over the change.
    sleep(PAST_HOOK_DELAY);
    checkout.claude_shell("later claude", Duration::from_millis(5));
    checkout.codex_shell("later codex", &turn_started(Duration::ZERO));
    assert_eq!(checkout.stop("later claude"), None);
    assert_eq!(checkout.stop("later codex"), None);
}

#[test]
fn a_failed_command_can_still_have_changed_files_but_a_failed_edit_cannot() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    checkout.claude_failure("failed edit", "Edit", "src/bad.ts");
    assert_eq!(checkout.stop("failed edit"), None);
    checkout.claude_failure("failed test run", "Bash", "src/bad.ts");
    assert!(
        checkout
            .stop("failed test run")
            .unwrap()
            .contains("src/bad.ts")
    );

    // The failed call also shows that another session's long call did not make the change.
    checkout.claude_shell("long test run", Duration::from_mins(5));
    assert_eq!(checkout.stop("long test run"), None);
}

#[test]
fn overlapping_shell_calls_hold_the_clearly_quickest_session_or_nobody() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    checkout.claude_shell("quick write", QUICK);
    checkout.claude_shell("long test run", Duration::from_mins(5));
    assert!(checkout.stop("quick write").is_some());
    assert_eq!(checkout.stop("long test run"), None);

    checkout.claude_shell("similar call", QUICK + Duration::from_secs(1));
    assert_eq!(checkout.stop("quick write"), None);
    assert_eq!(checkout.stop("similar call"), None);

    // Codex calls compare by how soon they ended after the change.
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    checkout.codex_shell("codex writer", &turn_started(Duration::from_mins(5)));
    sleep(Duration::from_secs(4));
    checkout.codex_shell("codex reviewer", &turn_started(Duration::from_mins(1)));
    assert!(checkout.stop("codex writer").is_some());
    assert_eq!(checkout.stop("codex reviewer"), None);
}

#[test]
fn codex_shell_changes_count_from_the_start_of_the_turn() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    checkout.codex_shell("codex", &turn_started(Duration::from_mins(1)));
    assert!(checkout.stop("codex").unwrap().contains("src/bad.ts"));

    // Without a usable start time nothing ties the change to the session.
    checkout.codex_shell("unknown turn", "f09f3b1e-3098-4f98-9492-6068e37b51b4");
    assert_eq!(checkout.stop("unknown turn"), None);
}

#[test]
fn project_findings_follow_their_files_and_side_effects_reach_their_cause() {
    let shared = "export function shared(value: number) { return value * 31 + 7; }\n";
    let checkout = Checkout::new(&[
        (
            "src/a.ts",
            "import { b } from './b';\nexport const a = b;\n",
        ),
        ("src/b.ts", "export const b = 1;\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"minimumIdenticalBytes":16},"coverage":{"allowPartial":true,"blockIntroducedGaps":true}}"#,
        ),
    ]);
    fs::create_dir(checkout.repo.join("video")).unwrap();
    checkout.edit("video author", "video/one.ts", shared);
    checkout.edit("video author", "video/two.ts", shared);
    checkout.edit("author", "src/fine.ts", "export const fine = 1;\n");
    assert!(
        checkout
            .stop("video author")
            .unwrap()
            .contains("identical_file")
    );
    assert_eq!(checkout.stop("author"), None);

    // Deleting an import target breaks a file that nobody edited.
    fs::remove_file(checkout.repo.join("src/b.ts")).unwrap();
    checkout.claude_shell("cleaner", QUICK);
    let reason = checkout.stop("cleaner").unwrap();
    assert!(reason.contains("src/a.ts"), "{reason}");
    assert!(!reason.contains("video/one.ts"), "{reason}");
    assert_eq!(checkout.stop("answered a question"), None);
}

#[test]
fn edits_outside_the_working_directory_count_where_they_land() {
    let here = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    let there = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    there.write("src/bad.ts", BAD);
    let edit =
        json!({"tool_name":"Edit", "tool_input":{"file_path":there.repo.join("src/bad.ts")}});
    let output = here.hook("agent-gate", "author", &edit);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(here.stop("author"), None);

    let moved = Checkout {
        _temp: tempfile::tempdir().unwrap(),
        home: here.home.clone(),
        repo: there.repo.clone(),
    };
    assert!(moved.stop("author").unwrap().contains("src/bad.ts"));
}

#[test]
fn codex_patch_results_are_checked_with_and_without_a_status_header() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    let result = "Success. Updated the following files:\nA src/bad.ts\n";
    for response in [
        result.to_owned(),
        format!("Exit code: 0\nWall time: 0 seconds\nOutput:\n{result}"),
    ] {
        let output = checkout.hook(
            "agent-gate",
            "codex",
            &json!({"tool_name":"apply_patch", "tool_response":response}),
        );
        assert_eq!(output.status.code(), Some(2), "{response}");
    }
    assert!(checkout.stop("codex").unwrap().contains("src/bad.ts"));
}

#[test]
fn an_unreadable_log_falls_back_to_all_changes_and_old_logs_are_removed() {
    let checkout = Checkout::new(&[("src/a.ts", "export const a = 1;\n")]);
    checkout.write("src/bad.ts", BAD);
    sleep(PAST_HOOK_DELAY);
    checkout.claude_shell("broken", Duration::from_millis(5));
    assert_eq!(checkout.stop("broken"), None);
    let log = checkout.logs().pop().unwrap();
    fs::write(&log, "{broken\n").unwrap();
    assert!(checkout.stop("broken").unwrap().contains("src/bad.ts"));

    let month = Duration::from_hours(30 * 24);
    fs::File::options()
        .write(true)
        .open(&log)
        .unwrap()
        .set_modified(SystemTime::now() - month)
        .unwrap();
    assert_eq!(checkout.stop("someone else"), None);
    assert!(!log.exists());
}
