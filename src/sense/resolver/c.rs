//! Exact snapshot-only C include lookup. No host include paths or compiler invocation.
use std::collections::BTreeSet;

use super::{Language, RepoPath, Resolution, ResolutionIndex};

pub(super) fn resolve(from: &RepoPath, specifier: &str, index: &ResolutionIndex) -> Resolution {
    let Some(from) = from.as_utf8() else {
        return Resolution::Unresolved;
    };
    let directory = from.rsplit_once('/').map_or("", |(directory, _)| directory);
    let Some(local) = candidate(directory, specifier) else {
        return Resolution::Unresolved;
    };
    if index.languages.get(&local) == Some(&Language::C) {
        return Resolution::Resolved(local);
    }
    // Root has a fixed precedence. Configured search roots form one fallback tier;
    // collisions stay ambiguous rather than depending on machine or list order.
    if let Some(root) = candidate("", specifier)
        && index.languages.get(&root) == Some(&Language::C)
    {
        return Resolution::Resolved(root);
    }
    let targets = index
        .c_include_paths
        .iter()
        .filter_map(|root| root.as_utf8())
        .filter_map(|root| candidate(root, specifier))
        .filter(|path| index.languages.get(path) == Some(&Language::C))
        .collect::<BTreeSet<_>>();
    match targets.len() {
        0 => Resolution::Unresolved,
        1 => targets
            .into_iter()
            .next()
            .map_or(Resolution::Unresolved, Resolution::Resolved),
        _ => Resolution::Ambiguous,
    }
}

fn candidate(directory: &str, specifier: &str) -> Option<RepoPath> {
    if specifier.is_empty() || specifier.starts_with('/') || specifier.contains(['\\', '\0', ':']) {
        return None;
    }
    let mut parts = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for part in specifier.split('/') {
        match part {
            "" => return None,
            "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    RepoPath::from_protocol(&parts.join("/")).ok()
}
