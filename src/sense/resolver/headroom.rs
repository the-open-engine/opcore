//! Project only the requested module, using the same resolver as Sense enforcement.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::Result;

use super::{
    Projection, RepoPath, ResolutionContext, ResolutionIndex, SourceSnapshot, observe_file,
};
use crate::{analysis, cancel::CancelToken, facts, model::Language, policy::Policy};

pub(crate) fn project(
    snapshot: &SourceSnapshot,
    path: &RepoPath,
    modules: &BTreeMap<RepoPath, Arc<[u8]>>,
    policy: &Policy,
    include_dependents: bool,
) -> Result<(Projection, RepoPath)> {
    let limits = &policy.verify;
    let parser_options = serde_json::to_vec(limits)?;
    let mut file_facts = facts::FactMap::new();
    // Rust reachability requires ancestor module declarations. Other families need only
    // the selected file, or the production files contributing to its Go package.
    let rust = snapshot
        .read(path)
        .is_some_and(|file| file.language == Language::Rust);
    if rust || include_dependents {
        for file in snapshot
            .files()
            .filter(|file| include_dependents || file.language == Language::Rust)
        {
            file_facts.insert(
                facts::key(file, &parser_options),
                Arc::new(analysis::analyze(file, limits, &CancelToken::default())?),
            );
        }
    }
    let index = ResolutionIndex::new(
        snapshot,
        &file_facts,
        &parser_options,
        modules,
        &policy.sense.c_include_paths,
    );
    let logical_path = index.go.logical_path_for(path);
    let selected = snapshot
        .files()
        .filter(|file| include_dependents || index.go.logical_path(file) == logical_path)
        .collect::<Vec<_>>();
    for file in &selected {
        let key = facts::key(file, &parser_options);
        if let std::collections::btree_map::Entry::Vacant(entry) = file_facts.entry(key) {
            entry.insert(Arc::new(analysis::analyze(
                file,
                limits,
                &CancelToken::default(),
            )?));
        }
    }
    let interface_paths = BTreeSet::from([logical_path.clone()]);
    let context = ResolutionContext {
        file_facts: &file_facts,
        parser_options: &parser_options,
        index: &index,
        interface_paths: &interface_paths,
    };
    let mut projection = Projection {
        nodes: snapshot.paths().cloned().collect(),
        ..Projection::default()
    };
    for file in selected {
        observe_file(&mut projection, file, &context);
    }
    Ok((projection, logical_path))
}
