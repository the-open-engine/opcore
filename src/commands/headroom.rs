//! Targeted, advisory-only worktree headroom queries.
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Args;

use crate::{
    engine::LimitsPlan,
    path::RepoPath,
    policy::{ConfigView, HeadroomMetric, PolicySnapshot, Workflow},
    sense::headroom,
    source::git::{GitAuxiliaryCapture, GitRepository, detect_language},
};

/// Arguments for a read-only pre-edit headroom advisory.
#[derive(Clone, Debug, Args)]
pub struct HeadroomArgs {
    /// Literal repository-relative file path (absolute paths inside the worktree also work).
    #[arg(required_unless_present = "hook", conflicts_with = "hook")]
    pub path: Option<PathBuf>,
    /// Repository directory; nested directories resolve to their worktree root.
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Resolve the selected workflow's limits against the current worktree configuration.
    #[arg(long, value_enum)]
    pub workflow: Option<Workflow>,
    /// Read cwd and `tool_input.file_path` (or path) from hook JSON on stdin; always exit zero.
    #[arg(long)]
    pub hook: bool,
}

/// Prints at most one advisory line for a targeted file. Never writes source, Git, or caches.
///
/// # Errors
/// Returns an error for invalid paths, unavailable inputs, invalid configuration, or stale captures.
/// Hook mode converts all such errors to non-blocking advisory feedback.
pub fn run(args: &HeadroomArgs) -> Result<()> {
    if args.hook {
        match hook_query(args.workflow) {
            Ok(Some((event, message))) => println!(
                "{}",
                serde_json::json!({
                    "hookSpecificOutput": {"hookEventName":event,"additionalContext":message}
                })
            ),
            Ok(None) => {}
            Err(_) => eprintln!(
                "Opcore headroom unavailable; reading and editing may continue. Run opcore headroom <path> for details."
            ),
        }
    } else if let Some(path) = &args.path
        && let Some(message) = query(&args.repo, path, args.workflow)?
    {
        println!("{message}");
    }
    Ok(())
}

fn hook_query(workflow: Option<Workflow>) -> Result<Option<(String, String)>> {
    const MAX_INPUT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    std::io::stdin()
        .take((MAX_INPUT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_INPUT, "hook input exceeds byte bound");
    let payload = crate::json::parse_unique_json(&bytes)?;
    let event = payload
        .get("hook_event_name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("PreToolUse");
    ensure!(
        matches!(event, "PreToolUse" | "PostToolUse"),
        "unsupported hook event"
    );
    let Some(path) = payload
        .get("tool_input")
        .and_then(|input| input.get("file_path").or_else(|| input.get("path")))
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(None);
    };
    let cwd = Path::new(
        payload
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("."),
    );
    // Hook-relative paths belong to the invoking tool's cwd, not the repository root.
    let target = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::path::absolute(cwd)?.join(path)
    };
    Ok(query(cwd, &target, workflow)?.map(|message| (event.to_owned(), message)))
}

fn query(repo: &Path, input: &Path, workflow: Option<Workflow>) -> Result<Option<String>> {
    let repository = GitRepository::discover(repo)?;
    let path = target_path(repository.root(), input)?;
    for _ in 0..2 {
        let attempt = Attempt::new(&repository, &path, workflow)?;
        if attempt.is_current()? {
            return Ok(attempt.rendered);
        }
    }
    anyhow::bail!("repository changed while measuring headroom")
}

// Resolve only the outermost spelling of the repository root. Canonicalizing the
// complete target would hide source symlinks from the no-follow capture reader.
fn target_path(root: &Path, input: &Path) -> Result<RepoPath> {
    let relative = if input.is_absolute() {
        let parents = input
            .parent()
            .context("target must name a file")?
            .ancestors()
            .collect::<Vec<_>>();
        let spelling = parents
            .into_iter()
            .rev()
            .find(|parent| {
                parent
                    .canonicalize()
                    .is_ok_and(|canonical| canonical == root)
            })
            .context("target must be inside the worktree")?;
        input
            .strip_prefix(spelling)
            .context("strip repository root")?
    } else {
        input
    };
    Ok(RepoPath::from_protocol(
        relative.to_str().context("target must be UTF-8")?,
    )?)
}

struct Attempt {
    repository: GitRepository,
    policy: PolicySnapshot,
    capture: Option<GitAuxiliaryCapture>,
    semantic: Option<headroom::Measurement>,
    rendered: Option<String>,
}

impl Attempt {
    fn new(
        repository: &GitRepository,
        path: &RepoPath,
        workflow: Option<Workflow>,
    ) -> Result<Self> {
        let policy = PolicySnapshot::capture(repository, ConfigView::Worktree, workflow)?;
        let mut attempt = Self {
            repository: repository.with_targets(&policy.policy.targets),
            policy,
            capture: None,
            semantic: None,
            rendered: None,
        };
        if attempt.includes(path) {
            attempt.measure(path)?;
        }
        Ok(attempt)
    }

    fn includes(&self, path: &RepoPath) -> bool {
        let settings = &self.policy.policy;
        settings.headroom.enabled
            && !settings.headroom.metrics.is_empty()
            && settings.targets.includes(path)
            && detect_language(path).is_some()
    }

    fn measure(&mut self, path: &RepoPath) -> Result<()> {
        let capture = self
            .repository
            .capture_auxiliary(&BTreeSet::from([path.clone()]))?;
        if let Some(blob) = capture
            .paths
            .get(path)
            .and_then(|state| state.after.as_ref())
        {
            self.measure_file(path, &blob.bytes)?;
        }
        self.capture = Some(capture);
        Ok(())
    }

    fn measure_file(&mut self, path: &RepoPath, bytes: &[u8]) -> Result<()> {
        let settings = &self.policy.policy;
        let plan = LimitsPlan::build(settings.verify, &settings.targets.overrides)?;
        let cap = plan.resolve(path).0.max_file_lines as usize;
        let mut values = vec![(HeadroomMetric::FileLines, headroom::count_lines(bytes), cap)];
        self.semantic = headroom::needs_projection(settings)
            .then(|| headroom::measure(&self.repository, path, settings))
            .transpose()?;
        if let Some(measurement) = &self.semantic {
            values.extend_from_slice(&measurement.values);
        }
        self.rendered = render(path, &settings.headroom, values)?;
        Ok(())
    }

    fn is_current(&self) -> Result<bool> {
        Ok(self.policy.is_current()?
            && self
                .capture
                .as_ref()
                .map(|capture| self.repository.is_auxiliary_current(capture))
                .transpose()?
                .unwrap_or(true)
            && self
                .semantic
                .as_ref()
                .map(|measurement| measurement.is_current(&self.repository))
                .transpose()?
                .unwrap_or(true))
    }
}

fn render(
    path: &RepoPath,
    policy: &crate::policy::HeadroomPolicy,
    values: Vec<(HeadroomMetric, usize, usize)>,
) -> Result<Option<String>> {
    let mut caps = std::collections::BTreeMap::new();
    for (metric, actual, cap) in values {
        caps.entry((metric, actual))
            .and_modify(|prior: &mut usize| *prior = (*prior).min(cap))
            .or_insert(cap);
    }
    let warnings = caps
        .into_iter()
        .map(|((metric, actual), cap)| (metric, actual, cap))
        .filter(|(metric, actual, cap)| policy.warns(*metric, *actual, *cap))
        .map(|(metric, actual, cap)| format!("{} {actual}/{cap}", metric.label()))
        .collect::<Vec<_>>();
    // JSON quoting keeps control characters in literal Git filenames on one output line.
    let quoted_path = serde_json::to_string(path)?;
    Ok((!warnings.is_empty()).then(|| format!(
        "Opcore headroom {quoted_path}, {}. Consider extracting a new module before adding more.", warnings.join(", ")
    )))
}
