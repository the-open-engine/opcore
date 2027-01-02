//! What one agent session changed. The edit hook records it and the Stop hook reads it.
//!
//! Agents often share a checkout, so an uncommitted change does not show whose it is. Direct edits
//! name their files. Shell and MCP calls do not, so the log keeps when they ran, and a file belongs
//! to the session whose call was running when the file last changed.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{identity::hash_domain, sense::scope::ChangeScope, source::git::GitRepository};

const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LOG_AGE: Duration = Duration::from_hours(14 * 24);
/// Allows for the time between the end of a tool call and the start of its hook. Claude Code and
/// Codex took under 30 ms on a busy machine, and the first run of a new binary took 400 ms more.
const HOOK_DELAY_MS: u64 = 500;
/// How many times shorter one session's call must be to settle whose call made a change.
const CLEAR_LEAD: u64 = 4;

/// Milliseconds since the Unix epoch.
type Millis = u64;

#[derive(Debug, Deserialize, Serialize)]
#[serde(
    tag = "event",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Event {
    /// A direct edit of a named file.
    Edited { at: Millis, path: PathBuf },
    /// A call that may have changed any file. `exact` is false when the host did not report a
    /// duration and `from` is the start of the turn.
    Ran {
        from: Millis,
        until: Millis,
        exact: bool,
    },
    /// Problems the user has been told about.
    Told { problems: String },
}

/// How a log ties a file's last change to its session. Calls carry the time in which they could have
/// made it, so a quick write stands out from a long test run that it happened to overlap.
#[derive(Clone, Copy, Debug)]
enum Claim {
    Edit,
    Call(Millis),
    Turn(Millis),
}

impl Claim {
    const fn outweighs(self, other: Self) -> bool {
        match (self, other) {
            (Self::Edit, _) | (Self::Call(_), Self::Turn(_)) => true,
            (Self::Call(own), Self::Call(other)) | (Self::Turn(own), Self::Turn(other)) => {
                own.saturating_mul(CLEAR_LEAD) <= other
            }
            (_, Self::Edit) | (Self::Turn(_), Self::Call(_)) => false,
        }
    }
}

/// One session's append-only log.
pub(super) struct Session {
    log: PathBuf,
}

impl Session {
    /// Returns `None` when the host does not identify the session.
    pub(super) fn of(payload: &Value) -> Result<Option<Self>> {
        let Some(id) = payload
            .get("session_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let directory = ProjectDirs::from("org", "the-open-engine", "opcore")
            .context("find the user state directory")?
            .cache_dir()
            .join("sessions");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .with_context(|| format!("create {}", directory.display()))?;
        let name = hex::encode(hash_domain("opcore.hook-session.v1", &[id.as_bytes()]));
        Ok(Some(Self {
            log: directory.join(name).with_extension("jsonl"),
        }))
    }

    pub(super) fn record_edits(&self, paths: &[PathBuf]) -> Result<()> {
        let at = now()?;
        let events = paths
            .iter()
            .map(|path| Event::Edited {
                at,
                path: resolve(path),
            })
            .collect::<Vec<_>>();
        self.append(&events)
    }

    /// Records a call that did not name the files it changed.
    pub(super) fn record_call(&self, payload: &Value) -> Result<()> {
        let until = now()?;
        let duration = payload.get("duration_ms").and_then(Value::as_u64);
        let from = duration.map_or_else(
            || turn_start(payload),
            |duration| Some(until.saturating_sub(duration.saturating_add(HOOK_DELAY_MS))),
        );
        let Some(from) = from.filter(|from| *from <= until) else {
            return Ok(());
        };
        self.append(&[Event::Ran {
            from,
            until,
            exact: duration.is_some(),
        }])
    }

    pub(super) fn record_told(&self, problems: &str) -> Result<()> {
        self.append(&[Event::Told {
            problems: digest(problems),
        }])
    }

    pub(super) fn was_told(&self, problems: &str) -> Result<bool> {
        let problems = digest(problems);
        Ok(read(&self.log)?
            .iter()
            .any(|event| matches!(event, Event::Told { problems: told } if *told == problems)))
    }

    /// Splits the uncommitted changes into this session's and everyone else's.
    pub(super) fn scope(&self, repository: &GitRepository) -> Result<ChangeScope> {
        let changed = repository.changed_paths()?;
        let own = read(&self.log)?;
        let mut owned = BTreeSet::new();
        let mut inferred = Vec::new();
        for path in &changed {
            let file = repository.root().join(OsStr::from_bytes(path.as_bytes()));
            if edited(&own, &file, 0) {
                owned.insert(path.clone());
            } else if let Some(at) = last_change(&file)
                && let Some(claim) = claim(&own, &file, at)
            {
                inferred.push((path, file, at, claim));
            }
        }
        if let Some(since) = inferred.iter().map(|(_, _, at, _)| *at).min() {
            let others = self.others(since)?;
            owned.extend(
                inferred
                    .into_iter()
                    .filter(|(_, file, at, own)| {
                        others
                            .iter()
                            .filter_map(|other| claim(other, file, *at))
                            .all(|other| own.outweighs(other))
                    })
                    .map(|(path, ..)| path.clone()),
            );
        }
        Ok(ChangeScope { owned, changed })
    }

    /// Reads the other logs written since `since`. An unreadable log cannot claim a file.
    fn others(&self, since: Millis) -> Result<Vec<Vec<Event>>> {
        Ok(self
            .logs()?
            .into_iter()
            .filter(|(path, written)| *path != self.log && *written >= since)
            .filter_map(|(path, _)| read(&path).ok())
            .collect())
    }

    /// Removes the logs of sessions that ended long ago.
    pub(super) fn prune(&self) -> Result<()> {
        let age = u64::try_from(MAX_LOG_AGE.as_millis())?;
        let oldest = now()?.saturating_sub(age);
        for (path, written) in self.logs()? {
            if written < oldest {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }

    fn logs(&self) -> Result<Vec<(PathBuf, Millis)>> {
        let directory = self.log.parent().context("session log has no directory")?;
        Ok(fs::read_dir(directory)
            .context("list session logs")?
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension() == Some(OsStr::new("jsonl")))
            .filter_map(|entry| {
                let metadata = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((entry.path(), millis(metadata.modified().ok()?).ok()?))
            })
            .collect())
    }

    fn append(&self, events: &[Event]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut lines = Vec::new();
        for event in events {
            serde_json::to_writer(&mut lines, event).context("serialize session event")?;
            lines.push(b'\n');
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&self.log)
            .context("open session log")?;
        fs2::FileExt::lock_exclusive(&file).context("lock session log")?;
        // A log past its bound no longer says what the session changed, and reads reject it.
        if file.metadata()?.len() <= MAX_LOG_BYTES {
            file.write_all(&lines).context("write session log")?;
        }
        Ok(())
    }
}

/// Reads a log. A session that recorded nothing has no log.
fn read(path: &Path) -> Result<Vec<Event>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("open session log"),
    };
    fs2::FileExt::lock_shared(&file).context("lock session log")?;
    parse(file)
}

fn parse(file: File) -> Result<Vec<Event>> {
    let mut bytes = Vec::new();
    file.take(MAX_LOG_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("read session log")?;
    ensure!(
        bytes.len() as u64 <= MAX_LOG_BYTES,
        "session log exceeds {MAX_LOG_BYTES} bytes"
    );
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).context("parse session log"))
        .collect()
}

/// Whether a direct edit of `file` was recorded at or after `since`.
fn edited(events: &[Event], file: &Path, since: Millis) -> bool {
    events
        .iter()
        .any(|event| matches!(event, Event::Edited { at, path } if path == file && *at >= since))
}

/// The strongest evidence that the change of `file` at `at` came from this log's session.
fn claim(events: &[Event], file: &Path, at: Millis) -> Option<Claim> {
    if edited(events, file, at) {
        return Some(Claim::Edit);
    }
    let shortest = |timed: bool| {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Ran { from, until, exact }
                    if *exact == timed && (*from..=*until).contains(&at) =>
                {
                    // Without a duration, the call lasted at least from the change to its end.
                    let since = if timed { *from } else { at };
                    Some(until - since + HOOK_DELAY_MS)
                }
                _ => None,
            })
            .min()
    };
    shortest(true)
        .map(Claim::Call)
        .or_else(|| shortest(false).map(Claim::Turn))
}

/// The inode change time, which copies and renames also update. A deleted file leaves that trace in
/// its nearest remaining directory.
fn last_change(file: &Path) -> Option<Millis> {
    let metadata = file
        .ancestors()
        .find_map(|path| fs::symlink_metadata(path).ok())?;
    let seconds = u64::try_from(metadata.ctime()).ok()?;
    let nanoseconds = u64::try_from(metadata.ctime_nsec()).ok()?;
    Some(seconds * 1_000 + nanoseconds / 1_000_000)
}

/// Codex reports no durations, but its turn ids are `UUIDv7`, which starts with the time in
/// milliseconds (RFC 9562).
fn turn_start(payload: &Value) -> Option<Millis> {
    let id = payload.get("turn_id")?.as_str()?.replace('-', "");
    let version_7 = id.len() == 32 && id.as_bytes()[12] == b'7';
    version_7
        .then(|| u64::from_str_radix(id.get(..12)?, 16).ok())
        .flatten()
}

/// Resolves aliases the way Git reports its root. A deleted file resolves through its directory.
fn resolve(path: &Path) -> PathBuf {
    path.canonicalize()
        .ok()
        .or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
        .unwrap_or_else(|| path.to_owned())
}

fn digest(text: &str) -> String {
    hex::encode(hash_domain("opcore.hook-problems.v1", &[text.as_bytes()]))
}

fn now() -> Result<Millis> {
    millis(SystemTime::now())
}

fn millis(time: SystemTime) -> Result<Millis> {
    let elapsed = time
        .duration_since(UNIX_EPOCH)
        .context("the system clock is before 1970")?;
    Ok(u64::try_from(elapsed.as_millis())?)
}
