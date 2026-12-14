use crate::{
    model::Language,
    path::RepoPath,
    source::{has_extension, strip_language_suffix},
};

use super::{Resolution, ResolutionIndex, alias_resolution, normalized_relative};

pub(super) fn resolve(importer: &RepoPath, specifier: &str, index: &ResolutionIndex) -> Resolution {
    if is_pinned_builtin(specifier) {
        return Resolution::NodeBuiltin;
    }
    if !is_relative_specifier(specifier) {
        return Resolution::External;
    }
    if specifier.contains(['?', '#', '\\']) {
        return Resolution::Unresolved;
    }
    let Some(base) = normalized_relative(importer, specifier, 0) else {
        return Resolution::Unresolved;
    };
    if strip_language_suffix(&base, Language::TypeScript).is_some()
        || strip_language_suffix(&base, Language::JavaScript).is_some()
    {
        match exact_resolution(&base, index, Language::JavaScript.family()) {
            Resolution::Unresolved => typescript_source_resolution(&base, index),
            resolution => resolution,
        }
    } else {
        alias_resolution(index.node_aliases.get(&base))
    }
}

/// TypeScript's node16/nodenext/bundler resolution lets a relative specifier
/// name the emitted JavaScript file while the repository holds only its
/// TypeScript source. An existing JavaScript file always wins; otherwise the
/// output suffix maps to every TypeScript source or declaration suffix that
/// can emit it, and only one present candidate becomes a fact.
fn typescript_source_resolution(base: &str, index: &ResolutionIndex) -> Resolution {
    const SOURCE_SUFFIXES: [(&str, &[&str]); 4] = [
        (".js", &[".ts", ".tsx", ".d.ts"]),
        (".jsx", &[".tsx", ".d.ts"]),
        (".mjs", &[".mts", ".d.mts"]),
        (".cjs", &[".cts", ".d.cts"]),
    ];
    let Some((stem, sources)) = SOURCE_SUFFIXES.iter().find_map(|(output, sources)| {
        has_extension(base.as_bytes(), output.as_bytes())
            .then(|| (&base[..base.len() - output.len()], *sources))
    }) else {
        return Resolution::Unresolved;
    };
    let mut resolved = None;
    for suffix in sources {
        let candidate = format!("{stem}{suffix}");
        let Resolution::Resolved(path) =
            exact_resolution(&candidate, index, Language::TypeScript.family())
        else {
            continue;
        };
        if resolved.replace(path).is_some() {
            return Resolution::Ambiguous;
        }
    }
    resolved.map_or(Resolution::Unresolved, Resolution::Resolved)
}

fn exact_resolution(path: &str, index: &ResolutionIndex, family: &str) -> Resolution {
    let Some(path) = RepoPath::from_protocol(path).ok() else {
        return Resolution::Unresolved;
    };
    index
        .languages
        .get(&path)
        .map_or(Resolution::Unresolved, |language| {
            if language.family() == family {
                Resolution::Resolved(path)
            } else {
                Resolution::Unresolved
            }
        })
}

fn is_relative_specifier(specifier: &str) -> bool {
    specifier == "."
        || specifier == ".."
        || specifier.starts_with("./")
        || specifier.starts_with("../")
}

pub(super) fn is_pinned_builtin(specifier: &str) -> bool {
    let Some(module) = specifier.strip_prefix("node:") else {
        return false;
    };
    // Public built-in identifiers from Node v24.16.0; underscore-prefixed internals are excluded.
    matches!(
        module,
        "assert"
            | "assert/strict"
            | "async_hooks"
            | "buffer"
            | "child_process"
            | "cluster"
            | "console"
            | "constants"
            | "crypto"
            | "dgram"
            | "diagnostics_channel"
            | "dns"
            | "dns/promises"
            | "domain"
            | "events"
            | "fs"
            | "fs/promises"
            | "http"
            | "http2"
            | "https"
            | "inspector"
            | "inspector/promises"
            | "module"
            | "net"
            | "os"
            | "path"
            | "path/posix"
            | "path/win32"
            | "perf_hooks"
            | "process"
            | "punycode"
            | "querystring"
            | "readline"
            | "readline/promises"
            | "repl"
            | "sea"
            | "sqlite"
            | "stream"
            | "stream/consumers"
            | "stream/promises"
            | "stream/web"
            | "string_decoder"
            | "sys"
            | "test"
            | "test/reporters"
            | "timers"
            | "timers/promises"
            | "tls"
            | "trace_events"
            | "tty"
            | "url"
            | "util"
            | "util/types"
            | "v8"
            | "vm"
            | "wasi"
            | "worker_threads"
            | "zlib"
    )
}

#[cfg(test)]
mod tests {
    use super::is_pinned_builtin;

    #[test]
    fn accepts_only_explicit_pinned_names() {
        for specifier in ["node:fs", "node:fs/promises", "node:test/reporters"] {
            assert!(is_pinned_builtin(specifier));
        }
        for specifier in ["fs", "node:", "node:not-real", "node:fs/unknown"] {
            assert!(!is_pinned_builtin(specifier));
        }
    }
}
