//! Limits Sense findings to the uncommitted changes of one agent session.

use std::collections::BTreeSet;

use crate::path::RepoPath;

use super::{model::SenseReport, rules};

/// The uncommitted changes of one session among all uncommitted changes.
#[derive(Debug)]
pub(crate) struct ChangeScope {
    pub(crate) owned: BTreeSet<RepoPath>,
    pub(crate) changed: BTreeSet<RepoPath>,
}

impl ChangeScope {
    /// Drops the findings that only concern files changed by someone else.
    pub(crate) fn retain(&self, report: &mut SenseReport) {
        report
            .introduced_cycles
            .retain(|item| self.concerns(item.members.iter().chain([&item.trigger.from])));
        report
            .introduced_directory_cycles
            .retain(|item| self.concerns([&item.trigger.from, &item.trigger.to]));
        report
            .introduced_duplicates
            .retain(|item| self.concerns(item.occurrences.iter().map(|found| &found.path)));
        report
            .interface_findings
            .retain(|item| self.concerns([&item.path].into_iter().chain(&item.target)));
        report
            .introduced_resolution_gaps
            .retain(|item| self.concerns([&item.path]));
        report.documentation_requirements.retain(|item| {
            self.concerns(
                [&item.path]
                    .into_iter()
                    .chain(&item.before_path)
                    .chain(&item.document),
            )
        });
        rules::clear_resolved_status(report);
    }

    /// A finding whose files nobody changed is a side effect of a change elsewhere, such as a
    /// deleted import target. Nothing shows whose change caused it, so it concerns every session.
    fn concerns<'a>(&self, subjects: impl IntoIterator<Item = &'a RepoPath>) -> bool {
        let mut changed_by_others = false;
        for subject in subjects {
            if contains(&self.owned, subject) {
                return true;
            }
            changed_by_others |= contains(&self.changed, subject);
        }
        !changed_by_others
    }
}

/// Matches the path itself or, for findings about a directory, any file below it.
fn contains(paths: &BTreeSet<RepoPath>, subject: &RepoPath) -> bool {
    let subject = subject.as_bytes();
    paths.iter().any(|path| {
        path.as_bytes()
            .strip_prefix(subject)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(values: &[&str]) -> BTreeSet<RepoPath> {
        values
            .iter()
            .map(|value| RepoPath::from_protocol(value).unwrap())
            .collect()
    }

    #[test]
    fn a_finding_concerns_its_author_or_everyone_when_it_names_no_changed_file() {
        let scope = ChangeScope {
            owned: paths(&["src/mine.ts"]),
            changed: paths(&["src/mine.ts", "lib/theirs.ts"]),
        };
        for (subjects, expected) in [
            (&["src/mine.ts"][..], true),
            (&["lib/theirs.ts"], false),
            (&["lib/theirs.ts", "src/mine.ts"], true),
            (&["lib/theirs.ts", "src/unchanged.ts"], false),
            (&["src/unchanged.ts"], true),
            (&["src"], true),
            (&["lib"], false),
            (&["src/mine"], true),
        ] {
            assert_eq!(scope.concerns(&paths(subjects)), expected, "{subjects:?}");
        }
    }
}
