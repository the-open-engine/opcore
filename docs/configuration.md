# Configuration

[Overview](../README.md) · [Getting started](getting-started.md) · [Providers](providers.md)

## One repository file

Check, Sense, hooks, and workflows share root `.opcore.json`. Every section is optional; omitting the file uses built-in defaults. Cargo, TypeScript, and Python keep their own compiler configuration.

```json
{
  "schemaVersion": 1,
  "verify": { "maxParameters": 5 },
  "targets": { "exclude": ["vendor", "generated"] },
  "providers": {
    "node-native": { "roots": ["apps/web"] }
  },
  "workflows": {
    "post-edit": {
      "verify": { "maxParameters": 8 },
      "targets": { "exclude": ["vendor", "generated", "legacy"] }
    },
    "pre-commit": { "native": ["node-native"] },
    "ci": {
      "native": ["node-native"],
      "targets": { "exclude": ["vendor"] }
    }
  }
}
```

Post-edit permits eight parameters and excludes legacy code. Pre-commit inherits the five-parameter limit and checks the selected TypeScript project too. CI also includes generated code.

| Section | Settings |
| --- | --- |
| `verify` | `maxFileLines`, `maxLineBytes`, `maxFunctionLines`, `maxParameters`, `maxNesting`, `maxCyclomaticComplexity`. |
| `sense` | `cIncludePaths`, `importantFanIn`, `importantMaxFileLines`, `maxGrowingFileLines`, `maxDirectoryFiles`, `importantMaxDependencyTargets`, `maxReachableDependents`, `reachableDependentsOverrides`, `blockStructuralCycles`, `blockDirectoryCycles`, `minimumIdenticalBytes`, `maxDependencyTargets`, `maxEdgeSelectors`, `maxModuleExports`, `maxShapeMembers`. |
| `rules` | Per-rule `severity` and literal `exclude` paths for Sense. Duplication rules also accept `excludeTests` and `testPatterns`. |
| `documentation` | Exact-file and directory-prefix source-to-document `bindings`, plus optional `maxDocumentLines`, `maxRootInstructionLines` and `maxBindingsPerDocument` caps (all `0` / disabled by default), shared by every workflow. See [document size limits](#limit-document-size). |
| `targets` | Literal excluded file/subtree paths (`exclude`) and per-subtree Verify threshold `overrides` (`[{ "paths": [...], "verify": {...} }]`, longest matching prefix wins). |
| `providers` | Project `roots` for `rust-native`, `node-native`, and `python-native`; each defaults to `["."]`. |
| `native` | Required native providers for Stop, pre-commit, and CI; defaults to `[]`. Stop inherits pre-commit selection unless overridden. |
| `coverage` | `allowPartial`, `allowNodeBuiltins`, and opt-in `blockIntroducedGaps` (blocks newly introduced ambiguous, unresolved, or unsupported dynamic Sense references even when `allowPartial` is enabled). |
| `workflows` | Overrides for `post-edit`, `stop`, `pre-commit`, and `ci`. Both hook tiers accept `enabled` (default `true`) and `checks` (post-edit defaults to `["verify"]`, Stop to `["verify", "sense"]`). Post-edit also accepts `matchReadCalls` (default `false`). |

For Python callables, cyclomatic complexity starts at 1 and adds one decision
for each `assert`, `if`, and `elif`. An `else` adds no decision, and an `elif`
does not add a nesting level.

C `.c` and `.h` files use the same `verify` thresholds and literal `targets.overrides` as Node, Rust, Python, and Go. A sole `void` parameter counts as zero and a variadic `...` counts as one. Callback signatures count as one parameter. C complexity starts at one and adds one for each `if`, `else if`, `for`, `while`, `do`, non-default `case`, `&&`, `||`, and ternary expression. An `else if` does not add a nesting level. Preprocessor conditions are not runtime decisions and no branch is evaluated or expanded.

Inspect settings and generate the editor schema from the installed definitions:

```sh
opcore rules
opcore rules --schema > .opcore.schema.json
opcore status --workflow pre-commit --json
opcore doctor --workflow pre-commit
```

Add `"$schema": "./.opcore.schema.json"` to the configuration for editor completion and validation. Regenerate the schema after upgrading Opcore. `rules` also contains `policy.defaults` in the configuration-file shape; the outer rule manifest is not a valid configuration file.

Unknown or duplicate fields, explicit `null`, unsafe paths, unsupported schema versions, symlinks, files over 256 KiB, and settings outside hard bounds fail validation. Doctor identifies configuration errors without evaluating source. The entire file must be valid, including unselected workflows.

### C include search paths

`sense.cIncludePaths` defaults to `[]`. It accepts at most 256 unique literal repository-relative
directory paths, each at most 4096 bytes. Paths cannot contain empty, dot or parent components,
absolute paths, backslashes or NUL. The repository root is already searched, so `"."` is unnecessary
and rejected. Non-directory and symlink components are rejected in the selected worktree, index
or tree view and checked again before returning output. Missing directories are allowed but
supply no targets. No host include directory is read.

```json
{
  "schemaVersion": 1,
  "sense": { "cIncludePaths": ["include", "vendor/public"] },
  "workflows": { "ci": { "sense": { "cIncludePaths": [] } } }
}
```

Quoted includes resolve relative to the including file, then the repository root, then the
configured directories as one fallback tier. Multiple fallback matches are ambiguous. Workflow
arrays replace the inherited list, and `[]` clears it. Settings affect resolution only, so cached
file facts remain independent of search paths. Angle includes are external coverage boundaries;
unmatched quoted includes remain unresolved. See [C Sense semantics](sense.md#c-includes-and-header-interfaces).
C headers participate in dependency and export headroom using the same rules and test exclusions
as Sense. Verify file-line advisories remain available for both `.c` and `.h` files.

## Pre-edit headroom advisories

Run `opcore headroom src/requests.ts` before adding code to an existing file. The query emits one advisory line when any enabled metric reaches its configured percentage of the cap, including at or above the cap. It exits successfully for warnings and prints nothing below the threshold. Invalid configuration, unsafe paths, or unavailable capture produce an error instead of claiming spare capacity.

```json
{
  "schemaVersion": 1,
  "headroom": {
    "enabled": true,
    "thresholdPercent": 85,
    "metrics": ["fileLines"]
  }
}
```

These are the defaults. `thresholdPercent` is an integer from 1 through 100, so `85` represents a fraction of `0.85`. Set `headroom.enabled` to `false` or `headroom.metrics` to `[]` to disable advisories, or add `"dependencyTargets"` and `"moduleExports"` when opting into those Sense interface rules. Unknown or duplicate metrics, null values, and out-of-range thresholds are rejected. Workflow overrides merge these fields, and a workflow's metric array replaces the inherited list. `opcore status --json` reports effective settings and origins, while human status also shows the advisory threshold and metric list.

| Metric | Cap and measurement |
| --- | --- |
| `fileLines` | `verify.maxFileLines`, including the longest matching literal `targets.overrides` entry. Counts CR, LF, and CRLF like Verify, without counting a trailing newline as an extra line. |
| `dependencyTargets` | `sense.maxDependencyTargets`. Counts distinct confirmed local targets across runtime, type-only, and structural edges using Sense resolution. Partial resolution remains a lower bound, identified as confirmed targets in the advisory. |
| `moduleExports` | `sense.maxModuleExports`. Counts Sense's explicit export identities only when the public surface is authoritative. Go uses the production package aggregate, Python requires its supported explicit public surface, and C counts header exports while implementation files have empty surfaces. |

Dependency-target and module-export advisories share Sense enforcement eligibility, so tests and declaration files are exempt. Pure re-export barrels are also exempt from the module-export cap, while their dependency caps still apply. Verify file-line advisories remain applicable to these files. Sense rule severity `off` and per-rule exclusions suppress the corresponding semantic advisory. Target exclusions suppress all metrics. A zero cap means no capacity for that metric, as in Verify and the two Sense interface rules. File-line advisories also use enabled `sense.maxGrowingFileLines` and applicable `sense.importantMaxFileLines` caps, respecting Sense test/declaration eligibility and rule exclusions. The tightest cap for the same measurement is reported. Hub dependency advisories use `sense.importantMaxDependencyTargets` and Sense's distinct non-type-only targets. Go Sense caps apply to the deterministic package representative, matching enforcement. Hub eligibility uses confirmed current fan-in against `sense.importantFanIn`. These opt-in Sense caps are disabled at zero, while the base Verify and interface caps retain their existing zero semantics.

Paths are literal and relative to the repository root, even with `--repo` pointing to a nested directory. Absolute paths inside the worktree are accepted, including alternate spellings of a symlinked repository root. Only that root spelling is resolved, so source-file and source-directory symlinks remain subject to no-follow capture checks. New files and unsupported source suffixes produce no advisory, and symlinks are never followed. `--workflow post-edit` selects that workflow's caps and advisory settings from current worktree configuration. This query always measures current worktree bytes, including when another workflow is selected.

### Read and pre-edit hooks

`opcore headroom --hook --workflow post-edit` accepts bounded hook JSON with `cwd`, `hook_event_name` (`PreToolUse` or `PostToolUse`), and `tool_input.file_path` or `tool_input.path`. Relative hook paths resolve from `cwd`. A warning is returned as `hookSpecificOutput.additionalContext` for that event, with no permission or blocking decision. The adapter always exits zero, including on malformed input or unavailable measurements, so it never prevents a read or edit. Payloads without a direct file target are ignored, and shell commands and patches are not parsed for paths.

Hosts can invoke this adapter before file edits or after file reads to provide context before the next edit. Enrollment is host-owned and opt-in. The installer continues to own its existing post-edit gate, which enforces findings independently of these advisories. The installed skill also directs agents to run the query before editing.

The query writes no source, Git objects, or cache entries. Selecting only `fileLines` without additional Sense line or hub caps uses a bounded exact-file capture without parsing or building a graph. Semantic metrics capture bounded workspace source for resolution, parse the target module (the Go package or Rust reachability context where required), and build only the requested module's projection unless configured hub caps require workspace dependency projection to establish fan-in. Captures and configuration are revalidated after rendering, with one retry on concurrent changes.

## Repository-scaled blast-radius budgets

`sense.maxReachableDependents` accepts an integer or a scaling object. The default
remains `0`, which disables the cap. Existing integer configurations keep their
exact limit regardless of repository size. An empty object opts into scaling with
`percent` of 10, `minimum` of 15, and `maximum` of 10000.

```json
{
  "schemaVersion": 1,
  "sense": {
    "maxReachableDependents": { "percent": 10, "minimum": 15, "maximum": 100 },
    "reachableDependentsOverrides": [
      { "path": "src/foundation", "maxReachableDependents": { "percent": 25, "minimum": 30 } },
      { "path": "src/foundation/contracts.ts", "maxReachableDependents": 60 }
    ]
  }
}
```

The scaled limit is `min(maximum, max(minimum, ceil(N * percent / 100)))`.
`N` counts supported-language source files in the selected candidate view after
`targets.exclude`, including test and declaration files. Documentation, unknown
or unsupported-language files, and Sense-only metadata such as `go.mod` do not
increase the budget. The count is taken before parsing, so syntax errors and
unresolved dependencies do not shrink it. With the scaling defaults, 20 files
resolve to 15 dependents and 250 files resolve to 25.

`percent` must be an integer from 1 through 100, and the bounds must satisfy
`1 <= minimum <= maximum <= 10000`. Each path override uses the same integer or
scaling syntax. Paths are literal repository-relative files or subtrees, matched
on component boundaries. The longest matching path wins, independently of array
order. There may be at most 256 overrides, with no duplicate paths. A path budget
of `0` exempts that path from this rule. An override can also enable the rule on a
subtree when the repository cap is disabled. Other rules still apply.

Workflow scaling objects merge individual fields. Switching between an integer
and an object replaces the previous mode, with omitted object fields using scaling
defaults. Override arrays replace as a whole, and `[]` clears them. The candidate
view's resolved budget applies to the comparison, and only increased transitive
dependent counts above it produce findings. Unchanged or reduced baseline debt
remains non-blocking even if a smaller repository lowers the scaled budget.

`opcore status` reports the resolved limit, source count, path budgets, and field
origins in `policy.resolvedReachableDependents`. Fixed-only configurations need no
source count and report `sourceFiles` as `null`. Scaling inspection lists bounded
Git paths and file metadata in the selected worktree, index, or tree view without
reading source contents, evaluating source, creating cache state, or building a
graph. Sense JSON retains the numeric `effectivePolicy.maxReachableDependents`
and adds resolved `reachableDependentsOverrides` only when configured.

## Rule severity and duplication scope

Every Sense rule listed by `opcore rules` accepts `off`, `warn`, or `error` under
`rules.<rule-id>.severity`. `error` retains blocking introduced-only enforcement.
`warn` reports advisory findings in human output and in the JSON `warnings` array,
with the rule code, severity, and typed evidence. Warnings alone never produce
`requires_attention` in workflows or intervention in hooks. `off` suppresses that
rule's findings. Coverage and infrastructure failures remain independent of rule
severity, so unavailable required evidence still cannot become a clean result.

`sense.duplication.callable_body`, `sense.duplication.token_region`,
`sense.interface.dependency_targets`, `sense.interface.edge_selectors`,
`sense.interface.module_exports`, `sense.interface.shape_members`, and
`sense.documentation.missing_binding` default to `off` so out-of-the-box runs
avoid high-friction churn and warning-driven agent loops. Enable any of them
explicitly with `"severity": "error"` or `"severity": "warn"`. Other Sense rules
default to `error`, subject to their existing thresholds, explicit documentation
bindings, and opt-in switches (`sense.runtime_cycle` and
`sense.duplication.identical_file` block out of the box). Fast Verify defaults to
`maxFileLines: 1500`, `maxLineBytes: 1024`, `maxFunctionLines: 200`,
`maxParameters: 8`, `maxNesting: 6`, and `maxCyclomaticComplexity: 40`. Native
provider diagnostics retain their existing enforcement settings. Workflow runs
keep `sense.status` honest while skipping partial-coverage blocks when only
disabled interface rules lack full coverage, and `--comparison introduced`
workflow runs block on partial coverage only when the change introduces a new
coverage gap.
provider diagnostics retain their existing enforcement settings.

```json
{
  "schemaVersion": 1,
  "rules": {
    "sense.interface.module_exports": { "severity": "warn", "exclude": ["migrations"] },
    "sense.duplication.token_region": {
      "severity": "error",
      "excludeTests": true,
      "testPatterns": ["**/checks/*.ts", "quality/check_*.py"],
      "exclude": ["generated"]
    }
  },
  "workflows": {
    "ci": {
      "rules": {
        "sense.interface.module_exports": { "severity": "error", "exclude": [] },
        "sense.duplication.token_region": { "excludeTests": false }
      }
    }
  }
}
```

Rule `exclude` entries are literal repository-relative files or subtrees, with
path-component matching and a maximum of 256 unique entries. They affect only
that rule and leave source parsing, dependency graphs, and other rules intact.
Interface, documentation, and coverage findings use their subject path. Cycle
findings use the triggering edge's source path. Duplication exclusions remove
occurrences from both comparison views before grouping and counting, using exact
rename continuity to avoid fabricated growth.

All three duplication rules accept `excludeTests` and `testPatterns`.
`excludeTests` defaults to `true` only for `sense.duplication.token_region`.
The shared source classifier recognizes Node `.test.*`, `.spec.*`, `test_*.*`, and
`*_test.*` names, Python `test_*.py` and `*_test.py` names including `.pyi`, Rust
`test.rs`, `tests.rs`, `test_*.rs`, `*_test.rs`, and `*_tests.rs`, Go `*_test.go`, and C `test_*`, `*_test`, and `*_tests` names with `.c` or `.h` suffixes.
Recognized source under `test`, `tests`, or `__tests__` components is also classified
as test code. Inline Rust test modules do not exclude their surrounding production
file. Classification does not execute tests or read framework configuration.

`testPatterns` adds case-sensitive patterns to this classification when
`excludeTests` is enabled. Patterns match the whole repository-relative path.
`*` matches bytes within a component, `?` matches one byte, and a complete `**`
component matches zero or more directory components. Each rule permits up to 256
unique patterns of at most 256 bytes. Absolute paths, parent/dot components,
backslashes, character classes, braces, and embedded `**` are rejected.
Setting `excludeTests` to `false` includes classified tests and ignores custom
patterns. An empty workflow array clears inherited exclusions or custom patterns,
and omitted fields inherit individually within each rule.

The JSON `effectivePolicy.rules` records resolved Sense settings. Existing finding
arrays contain blocking findings, while `warnings` carries advisory evidence and
is omitted when empty. Rule settings are request-local and do not alter cached
parser facts or the public ASP assessment format.

## Workflow overrides

Resolution is built-in defaults, then repository settings, then the selected workflow, then explicitly supplied CLI options. Objects merge by their defined fields; scalar values and arrays replace inherited values. Omission inherits, and `[]` clears a list. Post-edit, pre-commit, and CI inherit repository settings directly. Stop has one fixed fallback to pre-commit settings, then applies its own overrides. Arbitrary workflow inheritance is not supported.

Workflows may override `verify`, `sense`, `rules`, `targets`, `providers`, `native`, and `coverage`. Documentation ownership remains repository-wide. Configuration cannot select executable commands, grant native execution permission, or change hard resource limits. Post-edit defaults to Fast Verify only, and selecting native providers inside `workflows.post-edit` is invalid. Stop defaults to Verify, Sense including documentation rules, and the native providers configured for pre-commit.

Set `workflows.post-edit.enabled` to `false` to opt a repository out of automatic post-edit hooks and `opcore run post-edit` while keeping `pre-commit` and `ci` active:

```json
{
  "schemaVersion": 1,
  "workflows": {
    "post-edit": { "enabled": false }
  }
}
```

When `workflows.post-edit.enabled` is `false`, `opcore agent-gate` exits `0` with no output and `opcore run post-edit` reports `disabled` without reading source or creating cache state. `enabled` is supported independently for `workflows.post-edit` and `workflows.stop`. Pre-commit, CI, and explicit `check` or `sense` commands still run normally.

Both hook tiers accept `checks`, a unique list of `"verify"` and `"sense"`. Post-edit defaults to `["verify"]` and Stop to `["verify", "sense"]`. An empty list disables those two evaluators, while Stop's configured `native` list remains required independently. Thresholds, exclusions, rule severities, and coverage settings use the existing workflow fields. Disabled evaluator reports are `null` in workflow JSON.

```json
{
  "schemaVersion": 1,
  "workflows": {
    "post-edit": {
      "enabled": true,
      "checks": ["verify"],
      "matchReadCalls": false,
      "verify": { "maxFunctionLines": 60 }
    },
    "stop": {
      "enabled": true,
      "checks": ["verify", "sense"]
    }
  }
}
```

The installer enrolls both `PostToolUse` (`opcore agent-gate`) and `Stop` (`opcore agent-stop`). For Claude Code 2.0.56 and later, it also enrolls `PostToolUseFailure`, which tells Stop when a failed command ran and never reports findings itself. The version comes from `claude --version` during installation. If you update Claude Code from an earlier version, run the installer again. The global PostToolUse matcher allows repository settings to take effect without reinstalling, but the adapter skips read-only and unclassified tools by default. It admits `Edit`, `MultiEdit`, `Write`, and `apply_patch`. Direct paths come from `tool_input.file_path` or `tool_input.path`, or a `tool_response.files` array. For `apply_patch`, the standard successful response's `A`, `M`, and `D` file list is also accepted, with or without the status lines Codex puts before it. It never parses patch input or shell commands. Tools without exact target metadata are deferred to Stop. Edits outside the repository that contains `cwd` are not checked. `matchReadCalls: true` also admits other tools with exact target metadata, including reads. Relative paths resolve from the payload's `cwd`, and source symlinks and traversal remain rejected.

PostToolUse filters edited paths through the shared source classifier before capture and runs Fast only on selected source files against HEAD. Unrelated data and documentation edits are skipped without reading their contents, while recognized unsupported source retains its coverage warning. Configuration and documents required by selected checks remain separate bounded inputs. Opting into Sense runs its whole-worktree comparison. `run post-edit` remains available for all worktree changes when no hook event supplies paths. Existing `workflows.post-edit.enabled: false` settings continue to skip the edit tier without disabling Stop.

`opcore run stop --json` runs the pre-commit sequence on the current worktree changes against HEAD, including unstaged and non-ignored untracked source. It reads worktree configuration and leaves the index unchanged. Verify, native checks, and Sense report introduced findings by default, so problems committed earlier do not hold up an unrelated task. Pass `--comparison all` to check the full worktree. `agent-stop` emits a bounded `{"decision":"block","reason":"..."}` response with exit zero when handoff requires repair, including infrastructure failures. It sends the agent back at most once. When the host marks the attempt `stop_hook_active`, or the payload cannot be read, unresolved problems go to the user as `{"systemMessage":"..."}` and the agent may finish. An agent that only reads, or cannot repair a problem, therefore never loops. A passing or disabled Stop, and one in a worktree without changes, is silent. Each attempt evaluates current content once with the existing single freshness retry; no verdict is cached. Pre-commit and CI remain the enforcing gates.

Agents often share a checkout, so `agent-stop` reports only on files that its own session changed. A session that changed nothing finishes silently. `opcore run stop` has no session and always covers every uncommitted change. The PostToolUse hook logs what each `session_id` does:

- A direct edit belongs to the session that made it.
- A `Bash` or `mcp__*` call does not name its files. A file belongs to the session whose call was running when the file last changed. Claude Code reports how long a call ran. Codex does not, so its calls count from the start of the turn.
- When several sessions could have made a change, the most precise evidence wins: a direct edit, then a call with a known duration, then a turn. Between overlapping calls, the change counts for the one that was clearly shortest, and otherwise for none.

A project finding counts when it involves one of the session's files. One in files that nobody changed, such as an import of a deleted file, counts for every session with changes, because nothing shows who caused it. After the user has been told about a set of problems, later turns stay silent until the set changes.

Some changes cannot be tied to a session: those made by a background process after its call returned, by a command that failed in Claude Code before 2.0.56, or while the PostToolUse hook was inactive. Stop does not report those, and pre-commit and CI still do. If the host sends no `session_id`, or the log cannot be read, Stop covers every uncommitted change. The logs hold file paths and times, never contents. They stay in the `sessions` directory of the Opcore user cache, readable only by you, and are removed after 14 days without use.

Installed hooks never authorize native execution. If Stop selects native providers, it reports an authorization explanation until the host explicitly invokes `agent-stop --allow-unsandboxed-native` in a trusted or externally isolated environment. The manual equivalent is `run stop --allow-unsandboxed-native --json`. Repository configuration cannot grant that permission. Doctor checks the receipt-owned events without claiming live activation. Generate the editor schema with `opcore rules --schema > .opcore.schema.json` to validate these settings.

`status --workflow <name>` reports the effective settings and their origins. Use `check --workflow <name>` or `sense --workflow <name>` to run one evaluator with those settings; their source-selection flags retain their normal meaning. `run <name>` selects the workflow's complete sequence and Git view.

Pre-commit and CI require complete Sense coverage by default. Stop, and post-edit when Sense is selected, allow partial coverage; explicit repository or workflow coverage settings override that default. Set `coverage.allowPartial` only after reviewing the reported gaps. `coverage.allowNodeBuiltins` accepts only known explicit `node:` built-ins; unknown names and unresolved packages still require attention. Neither setting accepts incomplete evaluation.

## Select targets

`targets.exclude` contains up to 256 distinct normalized repository-relative paths. Each entry excludes that exact file or subtree. `legacy` matches `legacy/api.ts`, but not `legacy-utils/api.ts`. Paths are literal: `*`, `?`, and brackets have no wildcard meaning. Absolute paths, `..`, empty components, and `.` are invalid exclusions.

Fast Verify filters excluded paths before reading and parsing source. Sense uses the selected graph and reports any loss of graph coverage; excluded source never becomes evidence that the whole repository is clean. A full check with no source candidates is `not_checked`. Recognized unsupported source remains in Fast coverage as a non-blocking warning and is never counted as covered evidence.

Do not use exclusions to grandfather findings in source the repository still owns. An excluded file is outside both full and introduced checks, including new violations added later. For brownfield Fast adoption, keep the source selected and use `run pre-commit --comparison introduced` or `run ci --comparison introduced --base <base>`.

Native tools need intact compiler inputs. Use provider `roots` to select non-overlapping packages or projects, and override those roots per workflow for monorepos. Opcore retains required ancestor configuration and dependency context. An exclusion that the selected backend cannot honor produces an explanation; it never deletes required compiler inputs or hides a compiler failure. See [native target selection](providers.md#work-in-a-monorepo).

## Match configuration to source

Worktree checks use worktree configuration. Staged checks use the index, and committed checks use the selected commit's file. `run pre-commit` therefore ignores an unstaged threshold change; `run ci --tree <target> --base <base>` reads target-commit settings even in a dirty checkout. `status --workflow ci --tree <target>` inspects that same view.

Introduced comparisons use the selected effective thresholds for both source versions. A threshold change alone does not fabricate a source regression. Pre-commit and CI default to `--comparison all`, which detects existing source that exceeds a stricter limit; opt into `--comparison introduced` to grandfather unchanged Fast Verify findings while retaining coverage requirements. Native findings are subtracted only when the provider establishes a comparison-safe baseline; an unsafe baseline makes the workflow incomplete. See the [Rust-native baseline limitation](providers.md#rust-native). Sense always keeps its introduced-regression semantics: unchanged or reduced baseline debt does not block.

The host resolves configuration once per attempt and supplies each provider's settings explicitly. Direct Fast and ASP Fast use the same thresholds. Reports bind their effective configuration and source identities; concurrent source or configuration changes trigger a retry or an incomplete result.

## Register documentation ownership

Add exact-file or directory-prefix bindings to the same `.opcore.json`.

```json
{
  "schemaVersion": 1,
  "documentation": {
    "bindings": [
      { "source": "src", "document": "docs/architecture.md", "prefix": true },
      { "source": "src/core.ts", "document": "docs/core.md" }
    ]
  }
}
```

Create the referenced documents too. Omitted `prefix` or `prefix: false` keeps the existing exact-file behavior. `prefix: true` matches descendants of the normalized source directory at path-component boundaries. For example, `src/core` covers `src/core/api.ts` but neither `src/core.ts` nor `src/core-other/api.ts`. Write directory paths without a trailing slash. No glob expansion, filesystem inspection, or ownership inference occurs.

An exact-file binding wins over every prefix, then the longest matching prefix wins. Order in the array has no effect. An exact entry and a prefix entry may share a source, but duplicate entries of the same source and match kind are invalid. Paths must be normalized and repository-relative. Empty, absolute, dot, parent, repeated-separator, and backslash paths are rejected. Metacharacters remain literal Git path bytes. Source-to-self bindings and the configuration as a document remain invalid.

The configuration allows at most 4,096 declarations. `maxBindingsPerDocument` counts declarations pointing to a document, with each prefix counting once, rather than expanding into matched source files. `maxDocumentLines` still applies to each registered document. Directory bindings survive individual descendant renames and deletions, while retained exact bindings to renamed or deleted important files still produce stale-binding findings.

Use the CLI helpers to maintain the array.

```sh
opcore docs bind src docs/architecture.md --prefix --repo .
opcore docs bind src/core.ts docs/core.md --repo .
opcore docs sync --repo .
```

`docs bind` adds or replaces the selected source and match kind, including conflicting entries for that key. Both commands sort the array and collapse identical entries. `docs sync` rejects conflicting owners so it cannot silently choose a document. Resolve a conflict with an explicit `docs bind`. Sync never enumerates source files, expands prefixes, removes missing paths, or prunes exact overrides.

These commands edit only the worktree root `.opcore.json`, even from a nested working directory. Source and document arguments are always relative to that root. Bind creates a minimal configuration when absent, while sync leaves an absent configuration or bindings section alone. Other settings and `$schema` retain their values, though JSON formatting and key order may change. Invalid settings, duplicate JSON keys, symlinks, non-regular files, oversized inputs, and detected concurrent edits fail without replacement. Writers use a repository directory lock, preserve existing permissions, revalidate bytes and file generations, and publish through a same-directory atomic replacement. Editors that do not take the lock must not write concurrently. The helpers do not stage changes or create source or document files.

When an important module changes its public surface, its registered document must change in the same selected view. Stage configuration and document updates with the source change for pre-commit. Rebinding to an unchanged document does not satisfy the obligation. [Documentation ownership](agent-signals.md#documentation-ownership) defines the exact triggers.

### Limit document size

Agents load `AGENTS.md` and `CLAUDE.md` at the start of a session, so every line costs context each time. A bound document tends to grow too, because each change to its source asks for an update. Both limits are off by default:

```json
{
  "schemaVersion": 1,
  "documentation": {
    "maxDocumentLines": 300,
    "maxRootInstructionLines": 200
  }
}
```

- `maxDocumentLines` covers every registered document and every `AGENTS.md` and `CLAUDE.md` in the repository, bound or not.
- `maxRootInstructionLines` replaces it for `AGENTS.md` and `CLAUDE.md` in the repository root, which every session loads. With `0`, the root files use `maxDocumentLines`.

Only growth past a limit is a finding. An existing long document can stay as it is or shrink, so you can set the limit you want before you clean up. The finding asks the agent to condense first, moving dated measurements and incident history to the commit or PR, and to split by topic only if the document is still too long.

Other Markdown, such as a changelog or README, is not limited unless you register it. `targets.exclude` also leaves out instruction files, and `rules` can exclude single documents from `sense.documentation.max_document_lines`. Links are skipped, so a `CLAUDE.md` that points to `AGENTS.md` counts once.

## Check proposed changes in memory

`sense --hypothetical` compares the current worktree with exact proposed writes and deletes without applying them. For example, save this as `proposed-changes.json`:

```json
{
  "schemaVersion": 1,
  "changes": [
    { "action": "write", "path": "src/counter.ts", "content": "export const count = 1;\n" },
    { "action": "delete", "path": "src/old-counter.ts" }
  ]
}
```

```sh
opcore sense --hypothetical proposed-changes.json --json
```

Use `--hypothetical -` to read stdin. Writes contain complete UTF-8 contents, including the final newline; deletes have no `content`. Each path must be unique and normalized. The request may change supported source, relevant `go.mod` files, documents, and `documentation.bindings` in the configuration. Other configuration settings must remain unchanged. This mode cannot combine with staged or committed selection; hypothetical Verify uses [ASP](../asp/README.md).
