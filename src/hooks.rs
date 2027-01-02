//! Opt-in, owned agent-hook wiring and the edit and pre-handoff adapters.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{fs::OpenOptionsExt, fs::PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::json::parse_unique_json;

mod diagnostics;
mod feedback;
mod host_version;
pub(crate) mod remediation;
mod session;

pub(crate) use diagnostics::diagnose;

const MAX_HOOK_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_AGENT_CONFIG_BYTES: usize = 1024 * 1024;
const RECEIPT_SCHEMA: &str = "opcore.hook-install.v2";
/// Names receipts with a failed-call entry, which earlier releases cannot remove.
const FAILED_CALL_RECEIPT_SCHEMA: &str = "opcore.hook-install.v3";
/// Two complete installations, because an upgrade owns the old and new entries until it finishes.
const MAX_OWNED_HOOKS: usize = 6;
const EDIT_EVENT: &str = "PostToolUse";
const FAILED_CALL_EVENT: &str = "PostToolUseFailure";
const STOP_EVENT: &str = "Stop";
const COMMAND_MARKER: &str = "opcore agent-gate";

/// Agent whose global hook configuration is managed by the installer.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    /// Codex user-level hooks.
    Codex,
    /// Claude Code user-level hooks.
    Claude,
}

/// Installer arguments for receipt-owned global edit and Stop hooks.
#[derive(Clone, Debug, Args)]
pub struct ConfigureHookArgs {
    /// Agent whose configuration receives the hook.
    #[arg(long, value_enum)]
    pub agent: Agent,
    /// Absolute agent configuration file path.
    #[arg(long)]
    pub config: PathBuf,
    /// Absolute installed executable path embedded in the hook.
    #[arg(long)]
    pub binary: PathBuf,
    /// Absolute path to the hook ownership receipt.
    #[arg(long)]
    pub receipt: PathBuf,
    /// Remove only the exact receipt-owned hook entries.
    #[arg(long)]
    pub remove: bool,
    /// Validate hook enrollment without writing configuration or receipts.
    #[arg(long, conflicts_with = "remove")]
    pub check: bool,
}

mod gate;
pub use gate::{agent_gate, agent_stop};

pub(crate) fn read_payload() -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take((MAX_HOOK_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_HOOK_INPUT_BYTES,
        "hook input exceeds byte bound"
    );
    if bytes.is_empty() {
        return Ok(None);
    }
    let payload = parse_unique_json(&bytes)?;
    ensure!(payload.is_object(), "hook payload must be an object");
    Ok(Some(payload))
}

/// Adds or removes the installer-owned edit, failed-call and Stop entries.
///
/// # Errors
///
/// Returns an error for unsafe paths, malformed configuration, ownership conflicts, or failed
/// filesystem operations.
pub fn configure(args: &ConfigureHookArgs) -> Result<()> {
    ensure!(
        args.config.is_absolute(),
        "hook config path must be absolute"
    );
    ensure!(args.binary.is_absolute(), "binary path must be absolute");
    ensure!(args.receipt.is_absolute(), "receipt path must be absolute");
    if args.check {
        preflight(args)
    } else if args.remove {
        uninstall(args)
    } else {
        install(args)
    }
}

fn preflight(args: &ConfigureHookArgs) -> Result<()> {
    let (mut config, exists) = read_config(&args.config)?;
    let receipt = read_receipt(&args.receipt)?;
    let (_, owned) = prior_install_state(receipt.as_ref(), args, exists)?;
    replace_hooks(&mut config, &owned, &installed_hooks(args)?)
}

fn install(args: &ConfigureHookArgs) -> Result<()> {
    ensure!(
        args.binary.is_file(),
        "installed hook binary must be a regular file"
    );
    let _lock = lock_receipt_parent(&args.receipt)?;
    let original = read_config(&args.config)?;
    let (mut config, currently_exists) = original.clone();
    let prior = read_receipt(&args.receipt)?;
    let (config_existed, prior_entries) =
        prior_install_state(prior.as_ref(), args, currently_exists)?;
    let installed_entries = installed_hooks(args)?;
    let journal_entries = journal_entries(&prior_entries, &installed_entries)?;
    write_receipt(&args.receipt, args, config_existed, journal_entries)?;
    replace_hooks(&mut config, &prior_entries, &installed_entries)?;
    publish_config_if_current(args, &original, &config, "installation")?;
    write_receipt(&args.receipt, args, config_existed, installed_entries)
}

fn uninstall(args: &ConfigureHookArgs) -> Result<()> {
    let _lock = lock_receipt_parent(&args.receipt)?;
    let receipt = read_receipt(&args.receipt)?.context("hook install receipt is missing")?;
    validate_receipt(&receipt, args)?;
    let entries = receipt_entries(&receipt, args)?;
    let original = read_config(&args.config)?;
    let (mut config, currently_exists) = original.clone();
    remove_owned_hooks(&mut config, &entries);
    ensure_config_current(args, &original, "uninstallation")?;
    publish_uninstalled_config(args, &config, currently_exists, receipt.config_existed)?;
    remove_regular_file(&args.receipt)
}

fn prior_install_state(
    prior: Option<&HookReceipt>,
    args: &ConfigureHookArgs,
    currently_exists: bool,
) -> Result<(bool, Vec<OwnedHook>)> {
    let Some(receipt) = prior else {
        return Ok((currently_exists, Vec::new()));
    };
    validate_receipt(receipt, args)?;
    Ok((receipt.config_existed, receipt_entries(receipt, args)?))
}

fn journal_entries(prior: &[OwnedHook], installed: &[OwnedHook]) -> Result<Vec<OwnedHook>> {
    let mut entries = prior.to_vec();
    for entry in installed {
        if !entries.contains(entry) {
            entries.push(entry.clone());
        }
    }
    ensure!(
        entries.len() <= MAX_OWNED_HOOKS,
        "finish the pending hook installation before changing its binary or entries"
    );
    Ok(entries)
}

fn publish_config_if_current(
    args: &ConfigureHookArgs,
    original: &(Value, bool),
    config: &Value,
    operation: &str,
) -> Result<()> {
    ensure_config_current(args, original, operation)?;
    write_json(&args.config, config)
}

fn ensure_config_current(
    args: &ConfigureHookArgs,
    original: &(Value, bool),
    operation: &str,
) -> Result<()> {
    ensure!(
        read_config(&args.config)? == *original,
        "agent hook config changed while {operation} was prepared"
    );
    Ok(())
}

fn publish_uninstalled_config(
    args: &ConfigureHookArgs,
    config: &Value,
    currently_exists: bool,
    config_existed: bool,
) -> Result<()> {
    if !currently_exists || (!config_existed && empty_object(config)) {
        remove_regular_file(&args.config)
    } else {
        write_json(&args.config, config)
    }
}

fn read_receipt(path: &Path) -> Result<Option<HookReceipt>> {
    read_optional_json(path)?
        .map(|value| serde_json::from_value(value).context("validate hook install receipt"))
        .transpose()
}

fn validate_receipt(receipt: &HookReceipt, args: &ConfigureHookArgs) -> Result<()> {
    ensure!(
        matches!(
            receipt.schema.as_str(),
            FAILED_CALL_RECEIPT_SCHEMA | RECEIPT_SCHEMA | "opcore.hook-install.v1"
        ),
        "unsupported hook receipt schema"
    );
    ensure!(
        receipt.agent == args.agent,
        "hook receipt agent does not match"
    );
    ensure!(
        receipt.config == args.config,
        "hook receipt config path does not match"
    );
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HookReceipt {
    schema: String,
    agent: Agent,
    config: PathBuf,
    config_existed: bool,
    #[serde(default)]
    owned_entries: Vec<OwnedHook>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct OwnedHook {
    #[serde(default = "post_tool_event")]
    event: String,
    matcher: String,
    entry: Value,
}

fn post_tool_event() -> String {
    EDIT_EVENT.into()
}

fn installed_hooks(args: &ConfigureHookArgs) -> Result<Vec<OwnedHook>> {
    let mut edit = hook_with_status(args, "Running Opcore edit checks")?;
    // Match all host tools so repository matchReadCalls changes need no global reinstall.
    // The event adapter admits only known edits with exact paths by default.
    edit.matcher = ".*".into();
    let stop = OwnedHook {
        event: STOP_EVENT.into(),
        matcher: String::new(),
        entry: json!({"type":"command", "command":format!("{} agent-stop # opcore agent-stop", shell_quote(args.binary.to_str().context("binary path is not valid UTF-8")?)),
            "timeout":120, "statusMessage":"Running Opcore pre-handoff checks"}),
    };
    let mut entries = vec![edit, stop];
    if matches!(args.agent, Agent::Claude) && host_version::claude_reports_failed_calls() {
        entries.push(OwnedHook {
            event: FAILED_CALL_EVENT.into(),
            matcher: "Bash|mcp__.*".into(),
            ..hook_with_status(args, "Recording the failed call for Opcore")?
        });
    }
    Ok(entries)
}

fn legacy_installed_hook(args: &ConfigureHookArgs) -> Result<OwnedHook> {
    let mut owned = hook_with_status(args, "Running Opcore Verify")?;
    owned.matcher = match args.agent {
        Agent::Codex => "apply_patch|Edit|Write",
        Agent::Claude => "Edit|MultiEdit|Write",
    }
    .into();
    Ok(owned)
}

fn hook_with_status(args: &ConfigureHookArgs, status_message: &str) -> Result<OwnedHook> {
    Ok(OwnedHook {
        event: post_tool_event(),
        matcher: match args.agent {
            Agent::Codex => "apply_patch|Edit|Write|Bash|mcp__.*",
            Agent::Claude => "Edit|MultiEdit|Write|Bash|mcp__.*",
        }
        .into(),
        entry: json!({
            "type": "command",
            "command": hook_command(&args.binary)?,
            "timeout": 30,
            "statusMessage": status_message,
        }),
    })
}

fn receipt_entries(receipt: &HookReceipt, args: &ConfigureHookArgs) -> Result<Vec<OwnedHook>> {
    ensure!(
        receipt.schema == "opcore.hook-install.v1" || !receipt.owned_entries.is_empty(),
        "hook receipt is missing its owned entries"
    );
    let entries = if receipt.owned_entries.is_empty() {
        vec![legacy_installed_hook(args)?]
    } else {
        receipt.owned_entries.clone()
    };
    ensure!(
        entries.len() <= MAX_OWNED_HOOKS,
        "hook receipt owns too many entries"
    );
    ensure!(
        entries.iter().all(|owned| owned.entry.is_object()
            && matches!(
                owned.event.as_str(),
                EDIT_EVENT | FAILED_CALL_EVENT | STOP_EVENT
            )),
        "hook receipt entry must be an object"
    );
    Ok(entries)
}

fn write_receipt(
    path: &Path,
    args: &ConfigureHookArgs,
    config_existed: bool,
    owned_entries: Vec<OwnedHook>,
) -> Result<()> {
    let owns_failed_calls = owned_entries
        .iter()
        .any(|owned| owned.event == FAILED_CALL_EVENT);
    let receipt = HookReceipt {
        schema: if owns_failed_calls {
            FAILED_CALL_RECEIPT_SCHEMA
        } else {
            RECEIPT_SCHEMA
        }
        .into(),
        agent: args.agent,
        config: args.config.clone(),
        config_existed,
        owned_entries,
    };
    write_json(path, &serde_json::to_value(receipt)?)
}

fn lock_receipt_parent(receipt: &Path) -> Result<File> {
    let parent = receipt.parent().context("receipt path has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let directory = File::open(parent).context("open hook receipt directory")?;
    fs2::FileExt::lock_exclusive(&directory).context("lock hook receipt directory")?;
    Ok(directory)
}

fn read_config(path: &Path) -> Result<(Value, bool)> {
    match read_optional_json(path)? {
        Some(value) => {
            ensure!(value.is_object(), "agent hook config must be a JSON object");
            validate_hook_groups(&value)?;
            Ok((value, true))
        }
        None => Ok((Value::Object(Map::new()), false)),
    }
}

fn validate_hook_groups(config: &Value) -> Result<()> {
    let Some(hooks) = config.get("hooks") else {
        return Ok(());
    };
    let hooks = hooks
        .as_object()
        .context("agent config hooks must be an object")?;
    for (event, groups) in hooks {
        let groups = groups
            .as_array()
            .with_context(|| format!("agent hook event {event} must be an array"))?;
        for group in groups {
            let handlers = group
                .get("hooks")
                .and_then(Value::as_array)
                .with_context(|| {
                    format!("agent hook event {event} requires a hooks array in each group")
                })?;
            ensure!(
                handlers.iter().all(Value::is_object),
                "agent hook handlers must be objects"
            );
        }
    }
    Ok(())
}

fn read_optional_json(path: &Path) -> Result<Option<Value>> {
    read_optional_bytes(path)?
        .map(|bytes| parse_unique_json(&bytes).context("parse unique agent hook JSON"))
        .transpose()
}

fn read_optional_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
    };
    let metadata = file.metadata().context("inspect agent hook config")?;
    ensure!(
        metadata.is_file(),
        "agent hook config must be a regular file"
    );
    ensure!(
        metadata.len() <= MAX_AGENT_CONFIG_BYTES as u64,
        "agent hook config exceeds {MAX_AGENT_CONFIG_BYTES} bytes"
    );
    let mut bytes = Vec::new();
    file.take((MAX_AGENT_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .context("read agent hook config")?;
    ensure!(
        bytes.len() <= MAX_AGENT_CONFIG_BYTES,
        "agent hook config exceeds {MAX_AGENT_CONFIG_BYTES} bytes"
    );
    Ok(Some(bytes))
}

fn replace_hooks(config: &mut Value, prior: &[OwnedHook], installed: &[OwnedHook]) -> Result<()> {
    remove_owned_hooks(config, prior);
    for entry in installed {
        add_hook(config, entry)?;
    }
    Ok(())
}

fn add_hook(config: &mut Value, owned: &OwnedHook) -> Result<()> {
    let root = config
        .as_object_mut()
        .context("agent config is not an object")?;
    let hooks = object_entry(root, "hooks")?;
    let groups = array_entry(hooks, &owned.event)?;
    let group_index = groups
        .iter()
        .position(|group| group.get("matcher").and_then(Value::as_str) == Some(&owned.matcher));
    if let Some(index) = group_index {
        let group = groups[index]
            .as_object_mut()
            .context("matching hook group must be an object")?;
        array_entry(group, "hooks")?.push(owned.entry.clone());
    } else {
        groups.push(json!({ "matcher": owned.matcher, "hooks": [owned.entry] }));
    }
    Ok(())
}

fn remove_owned_hooks(config: &mut Value, owned: &[OwnedHook]) {
    let Some(root) = config.as_object_mut() else {
        return;
    };
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for event in [EDIT_EVENT, FAILED_CALL_EVENT, STOP_EVENT] {
        let Some(groups) = hooks.get_mut(event).and_then(Value::as_array_mut) else {
            continue;
        };
        for group in groups.iter_mut() {
            let matcher = group
                .get("matcher")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(entries) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                entries.retain(|entry| {
                    !owned.iter().any(|owned| {
                        owned.event == event
                            && matcher.as_deref() == Some(owned.matcher.as_str())
                            && entry == &owned.entry
                    })
                });
            }
        }
        groups.retain(|group| {
            group
                .get("hooks")
                .and_then(Value::as_array)
                .is_none_or(|entries| {
                    !entries.is_empty() || group.as_object().is_some_and(|v| v.len() > 2)
                })
        });
        if groups.is_empty() {
            hooks.remove(event);
        }
    }
    if hooks.is_empty() {
        root.remove("hooks");
    }
}

fn object_entry<'a>(
    object: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>> {
    let value = object
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    value
        .as_object_mut()
        .with_context(|| format!("agent config {key} must be an object"))
}

fn array_entry<'a>(object: &'a mut Map<String, Value>, key: &str) -> Result<&'a mut Vec<Value>> {
    let value = object
        .entry(key.to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    value
        .as_array_mut()
        .with_context(|| format!("agent config {key} must be an array"))
}

fn hook_command(binary: &Path) -> Result<String> {
    let binary = binary.to_str().context("binary path is not valid UTF-8")?;
    Ok(format!(
        "{} agent-gate # {COMMAND_MARKER}",
        shell_quote(binary)
    ))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .context("JSON target has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let mode = json_target_mode(path)?;
    let mut temporary = temporary_json(parent, mode)?;
    serde_json::to_writer_pretty(&mut temporary, value).context("serialize JSON")?;
    temporary.write_all(b"\n").context("finish JSON")?;
    temporary.as_file().sync_all().context("sync JSON")?;
    temporary
        .persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("publish {}", path.display()))?;
    Ok(())
}

fn json_target_mode(path: &Path) -> Result<u32> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(metadata.permissions().mode() & 0o777),
        Ok(_) => anyhow::bail!("JSON target must be a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0o600),
        Err(error) => Err(error).context("inspect JSON target"),
    }
}

fn temporary_json(parent: &Path, mode: u32) -> Result<tempfile::NamedTempFile> {
    let temporary = tempfile::NamedTempFile::new_in(parent).context("create temporary JSON")?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))
        .context("set private JSON permissions")?;
    Ok(temporary)
}

fn remove_regular_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(metadata.is_file(), "refusing to remove a non-file target"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("inspect removal target"),
    }
    fs::remove_file(path).with_context(|| format!("remove {}", path.display()))
}

fn empty_object(value: &Value) -> bool {
    value.as_object().is_some_and(Map::is_empty)
}
