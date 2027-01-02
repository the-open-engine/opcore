//! Finds changed agent instruction files. Agents load these without a documentation binding.

use std::{collections::BTreeSet, fs};

use crate::{path::RepoPath, policy::ConfigView, source::SourceError};

use super::{
    GitRepository, head_tree_or_empty, index_entries,
    paths::{
        DiffTarget, changed_paths_filtered, diff_paths, is_regular_mode, staged_paths_filtered,
    },
    resolve_tree, tree_entries,
};

/// Reports whether agents load this file on their own, by its exact name at any depth.
pub(crate) fn is_instruction_file(path: &RepoPath) -> bool {
    matches!(
        path.as_bytes().rsplit(|byte| *byte == b'/').next(),
        Some(b"AGENTS.md" | b"CLAUDE.md")
    )
}

impl GitRepository {
    pub(crate) fn selects_instruction_file(&self, path: &RepoPath) -> bool {
        is_instruction_file(path) && self.targets.includes(path)
    }

    /// Lists the instruction files that differ between the base and one view.
    ///
    /// A link, such as a `CLAUDE.md` that points to `AGENTS.md`, has no text of its own and is left
    /// out, because captures refuse to follow it.
    pub(crate) fn changed_instruction_files(
        &self,
        view: &ConfigView,
        base_ref: Option<&str>,
    ) -> Result<BTreeSet<RepoPath>, SourceError> {
        let root = &self.root;
        let selected = |path: &RepoPath| self.selects_instruction_file(path);
        let base = match (base_ref, view) {
            (Some(reference), _) => resolve_tree(root, reference)?,
            // Without a base, a tree is compared with itself.
            (None, ConfigView::Tree(_)) => return Ok(BTreeSet::new()),
            (None, _) => head_tree_or_empty(root)?,
        };
        let (mut paths, after) = match view {
            ConfigView::Worktree => {
                let mut paths = changed_paths_filtered(root, &base, &selected)?;
                paths.retain(|path| {
                    fs::symlink_metadata(root.join(path.to_path_buf()))
                        .map_or(true, |metadata| metadata.is_file())
                });
                (paths, None)
            }
            ConfigView::Index => {
                let paths = staged_paths_filtered(root, &base, &selected)?;
                let after = index_entries(root, &paths)?;
                (paths, Some(after))
            }
            ConfigView::Tree(reference) => {
                let target = resolve_tree(root, reference)?;
                let paths = diff_paths(root, &base, DiffTarget::Tree(&target), &selected)?;
                let after = tree_entries(root, &target, &paths)?;
                (paths, Some(after))
            }
        };
        let before = tree_entries(root, &base, &paths)?;
        paths.retain(|path| {
            [Some(&before), after.as_ref()]
                .into_iter()
                .flatten()
                .filter_map(|entries| entries.get(path))
                .all(|entry| is_regular_mode(&entry.mode))
        });
        Ok(paths)
    }
}
