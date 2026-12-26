//! Explicit, bounded edits to documentation ownership in the worktree configuration.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::json;

use crate::{
    documentation::{DocumentationBinding, MAX_DOCUMENTATION_BINDINGS, validate_bindings},
    json::parse_unique_json,
    path::RepoPath,
    policy::{MAX_POLICY_BYTES, parse_policy},
    source::git::GitRepository,
};

mod transaction;

/// Adds or replaces one exact or directory-prefix documentation binding in `.opcore.json`.
///
/// Paths are normalized repository-relative paths, even when invoked from a subdirectory.
/// Other configuration settings retain their values; JSON formatting may change.
///
/// # Errors
///
/// Returns an error for invalid configuration, conflicting unrelated bindings, unsafe paths,
/// concurrent modification, or filesystem failures. Does not stage any changes.
pub fn bind_documentation(repo: &Path, source: &str, document: &str, prefix: bool) -> Result<()> {
    let binding = DocumentationBinding {
        source: RepoPath::from_protocol(source)?,
        document: RepoPath::from_protocol(document)?,
        prefix,
    };
    validate_bindings(std::slice::from_ref(&binding))?;
    edit(repo, Some(binding))
}

/// Sorts and deduplicates documentation bindings without changing other configuration values.
///
/// Identical declarations collapse to one entry. Conflicting owners require an explicit
/// `docs bind` replacement. No source files are enumerated or inferred.
///
/// # Errors
///
/// Returns an error for invalid or conflicting configuration, concurrent modification,
/// or filesystem failures. A missing configuration remains absent.
pub fn sync_documentation(repo: &Path) -> Result<()> {
    edit(repo, None)
}

fn edit(repo: &Path, replacement: Option<DocumentationBinding>) -> Result<()> {
    let repository = GitRepository::discover(repo)?;
    let transaction = transaction::Transaction::capture(repository.root())?;
    let candidate = normalize(transaction.bytes(), replacement)?;
    if let Some(candidate) = candidate {
        transaction.publish(&candidate)?;
    }
    Ok(())
}

fn normalize(
    bytes: Option<&[u8]>,
    replacement: Option<DocumentationBinding>,
) -> Result<Option<Vec<u8>>> {
    let value = bytes
        .map(parse_unique_json)
        .transpose()?
        .unwrap_or_else(|| json!({"schemaVersion":1}));
    if replacement.is_none() && value.pointer("/documentation/bindings").is_none() {
        if let Some(bytes) = bytes {
            parse_policy(bytes)?;
        }
        return Ok(None);
    }
    let bindings = updated_bindings(&value, replacement)?;
    serialize_candidate(value, bindings).map(Some)
}

fn updated_bindings(
    value: &serde_json::Value,
    replacement: Option<DocumentationBinding>,
) -> Result<Vec<DocumentationBinding>> {
    let mut bindings: Vec<DocumentationBinding> = value
        .pointer("/documentation/bindings")
        .map(|raw| serde_json::from_value(raw.clone()))
        .transpose()
        .context("parse documentation.bindings")?
        .unwrap_or_default();
    ensure!(
        bindings.len() <= MAX_DOCUMENTATION_BINDINGS,
        "too many documentation bindings"
    );
    // Validate every declaration before replacing/deduplicating so invalid entries cannot vanish.
    for binding in &bindings {
        validate_bindings(std::slice::from_ref(binding))?;
    }
    if let Some(binding) = replacement {
        bindings.retain(|entry| entry.source != binding.source || entry.prefix != binding.prefix);
        bindings.push(binding);
    }
    bindings.sort();
    bindings.dedup();
    validate_bindings(&bindings)?;
    Ok(bindings)
}

fn serialize_candidate(
    mut value: serde_json::Value,
    bindings: Vec<DocumentationBinding>,
) -> Result<Vec<u8>> {
    let root = value
        .as_object_mut()
        .context("configuration must be an object")?;
    let documentation = root.entry("documentation").or_insert_with(|| json!({}));
    documentation
        .as_object_mut()
        .context("documentation must be an object")?
        .insert("bindings".into(), serde_json::to_value(bindings)?);
    let mut candidate = serde_json::to_vec_pretty(&value)?;
    candidate.push(b'\n');
    ensure!(
        candidate.len() <= MAX_POLICY_BYTES,
        "configuration exceeds {MAX_POLICY_BYTES} bytes"
    );
    parse_policy(&candidate)?;
    Ok(candidate)
}
