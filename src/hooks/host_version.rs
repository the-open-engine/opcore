//! Asks the installed Claude Code which hook events its settings may name.

use std::{
    env,
    io::Read,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// The first Claude Code version with `PostToolUseFailure`. Earlier versions ignore the whole
/// settings file, including the user's own hooks, when it names an event they do not know.
const FAILED_CALL_EVENT_SINCE: [u32; 3] = [2, 0, 56];
const TIMEOUT: Duration = Duration::from_secs(5);
/// Holds the version when the npm wrapper already asked, because it hides the user's `PATH`.
const VERSION_VARIABLE: &str = "OPCORE_CLAUDE_VERSION";

/// Returns false when the version is unknown, because a wrong yes would disable the user's settings.
pub(super) fn claude_reports_failed_calls() -> bool {
    env::var(VERSION_VARIABLE)
        .ok()
        .or_else(|| version_output("claude"))
        .as_deref()
        .and_then(parse)
        .is_some_and(|version| version >= FAILED_CALL_EVENT_SINCE)
}

fn version_output(program: &str) -> Option<String> {
    let mut child = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + TIMEOUT;
    let succeeded = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // A descendant may still hold the pipe open, so read only what a version needs.
    let mut output = [0; 64];
    let length = child.stdout.take()?.read(&mut output).ok()?;
    succeeded.then(|| String::from_utf8_lossy(&output[..length]).into_owned())
}

/// Reads the version from output such as `2.1.358 (Claude Code)`.
fn parse(output: &str) -> Option<[u32; 3]> {
    let mut parts = output.split_whitespace().next()?.splitn(3, '.');
    let mut number = || {
        let part = parts.next()?;
        let digits = part.find(|character: char| !character.is_ascii_digit());
        part[..digits.unwrap_or(part.len())].parse().ok()
    };
    Some([number()?, number()?, number()?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_numerically_and_unknown_output_has_none() {
        let knows_event =
            |output| parse(output).is_some_and(|version| version >= FAILED_CALL_EVENT_SINCE);
        for output in [
            "2.0.56 (Claude Code)\n",
            "2.1.358 (Claude Code)",
            "2.1.0-beta.1",
            "10.0.0",
        ] {
            assert!(knows_event(output), "{output}");
        }
        for output in [
            "2.0.55 (Claude Code)",
            "2.0.9",
            "1.0.128",
            "",
            "claude 2.1.0",
            "2.1",
            "v2.1.0",
        ] {
            assert!(!knows_event(output), "{output}");
        }
    }
}
