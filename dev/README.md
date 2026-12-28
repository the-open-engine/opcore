<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/opcore-lockup-dark.png" />
  <img src="docs/brand/opcore-lockup-light.png" alt="Opcore" width="840" />
</picture>

**Tests check behavior. Opcore enforces architecture.**

Keep agent-built codebases clean at scale. Opcore runs deterministic code-health and architecture checks across coding agents, `pre-commit`, and CI — in milliseconds, with zero tokens, no account, and no telemetry.

<p>
  <a href="https://github.com/the-open-engine/opcore/actions/workflows/opcore.yml?query=branch%3Amain+event%3Apush"><img alt="Opcore full repository verification" src="https://raw.githubusercontent.com/the-open-engine/opcore/opcore-badge/opcore.svg" height="34" /></a>
  &nbsp;
  <a href="https://theopenengine.com/discord"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/brand/social/discord-cta-dark.png" /><img alt="Join The Open Engine community on Discord" src="docs/brand/social/discord-cta-light.png" height="34" /></picture></a>
</p>

<p>
  <a href="https://the-open-engine.github.io/opcore/dev/"><img src="docs/brand/badges/docs.svg" alt="Docs" height="26" /></a>
  <a href="https://www.npmjs.com/package/@the-open-engine-company/opcore"><img src="docs/brand/badges/npm.svg" alt="npm" height="26" /></a>
  <a href="LICENSE"><img src="docs/brand/badges/license.svg" alt="License: Apache-2.0" height="26" /></a>
</p>

</div>

```sh
npm install -g --foreground-scripts @the-open-engine-company/opcore
```

Coding agents pass your tests while quietly rotting your architecture: 20,000-line god-files, circular imports, copy-paste drift, and docs that go stale after the first refactor.

**Opcore** is a local Rust binary that enforces per-file code health and repo-wide architecture against your Git baseline — so existing debt never blocks you and only new regressions fail. It never executes your project's code. Works with any coding agent, Git `pre-commit`, or CI pipeline, with automatic hook setup for Claude Code and Codex.

Built by [The Open Engine](https://theopenengine.com/?utm_source=github&utm_medium=readme&utm_campaign=opcore). Pairs with [Zeroshot](https://zeroshot.sh/?utm_source=github&utm_medium=readme&utm_campaign=opcore): Opcore checks each change as code is written, and Zeroshot runs independent agent reviewers before it lands.

## How it works

Two-tier enforcement from one root `.opcore.json`: a ~3 ms single-file check on every edit, and a ~80 ms whole-repo check before handoff, commit, or merge.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/opcore-loop-dark.png" />
    <img src="docs/brand/opcore-loop-light.png" alt="Two-tier deterministic feedback loop: an agent or developer edits code, Fast Verify checks the edited file in ~3 ms on post-edit, Project Sense checks the whole repo in ~80 ms on stop, pre-commit, or CI, and any finding returns exact file, line, and rule for immediate in-session repair." width="840" />
  </picture>
</p>

<details>
<summary>Read the loop as text</summary>

1. Any coding agent or developer writes or edits code.
2. **Fast Verify (`post-edit`, ~3 ms)** checks the edited file for file length, function length, parameter count, nesting depth, cyclomatic complexity, and proactive headroom warnings.
3. **Project Sense (`stop`, `pre-commit`, `ci`, ~80 ms)** diffs the whole repo against your Git baseline for runtime import cycles, cross-file duplication, growing public interfaces, dependency blast-radius caps, and stale bound docs.
4. Any finding returns the exact file, line, and rule so it gets repaired in the same session before handoff.

</details>

<a id="examples"></a>

```text
$ opcore run pre-commit
opcore: Clean (0 diagnostics, 8/8 files covered, 3 ms)
opcore sense: Findings (1 cycle, 0 duplicates, 1 doc requirement, 84 ms)
  cycle: src/billing/tax.ts -> src/billing/ledger.ts (2 files)
  documentation: src/billing/tax.ts changed without updating docs/billing.md
```

## What it prevents

Over 100 consecutive feature changes on the same codebase, an unguarded coding agent passes every test while collapsing 39% of the repo into a single 20,161-line file. With Opcore enabled, every file stays bounded with zero introduced cycles and docs in sync.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/opcore-before-after-dark.png" />
    <img src="docs/brand/opcore-before-after-light.png" alt="Relay 100 longitudinal benchmark comparison: without Opcore, 35 files total 52,229 lines with src/store.ts reaching 20,161 lines (39% of the repo); with Opcore, 326 modular files stay at or below 1,500 lines (average 184 lines), with 0 import cycles and bound docs in sync." width="840" />
  </picture>
</p>

<details>
<summary>Read the benchmark summary as text</summary>

- **Without Opcore:** 35 files, 52,229 `src` LOC. `src/store.ts` grew to 20,161 lines (39% of the repository); average file size reached 1,492 lines.
- **With Opcore (≤1,500-line cap):** 326 modular files, largest file 1,500 lines, average file 184 lines, 0 import cycles, bound docs in sync. Both runs passed 100/100 feature changes and full test suites.

</details>

## What Opcore enforces

| Layer | What it enforces | How |
|---|---|---|
| **Fast Verify** (~3 ms) | File length, function length, parameters, nesting, cyclomatic complexity, proactive headroom warnings (`opcore headroom`) | Single-file AST via Tree-sitter (`TS/JS`, `Python`, `Rust`, `Go`, `C`, `HCL/Terraform`, `Shell`, `Protobuf`) |
| **Project Sense** (~80 ms) | Runtime import cycles, cross-file duplication (language-aware test exclusion on by default), public interface growth, repo-scaled blast radius (`maxReachableDependents`) | Whole-repo static graph diffed against Git baseline (existing debt never blocks) |
| **Doc Sync** | Markdown docs stay updated when bound files or directories (`"prefix": true`) change | Declarative bindings in `.opcore.json`, maintained with `opcore docs bind` and `opcore docs sync` |
| **Workflows** | `post-edit`, `stop`, `pre-commit`, and `ci` with per-rule severities (`off \| warn \| error`) | One root `.opcore.json` shared across agents, hooks, and CI |

## Zero-risk first run

Inspect any existing repository in read-only mode without installing hooks or failing a build:

```sh
npm install -g @the-open-engine-company/opcore
opcore check --repo . --all --advisory
```

Requires Node.js 18+, Git, and Bash on Apple Silicon macOS or Linux x86-64 (glibc 2.39+). When you are ready to wire automatic agent hooks (Claude Code and Codex), run `opcore setup` (or `opcore doctor --repo .` to verify your setup).

## Configure everything in `.opcore.json`

Every rule is optional and configurable in one root `.opcore.json` (generate editor completion with `opcore rules --schema > .opcore.schema.json`):

```json
{
  "schemaVersion": 1,
  "verify": { "maxFileLines": 1500, "maxCyclomaticComplexity": 10 },
  "headroom": { "enabled": true, "thresholdPercent": 85 },
  "sense": {
    "maxReachableDependents": { "percent": 10, "minimum": 15, "maximum": 100 }
  },
  "rules": {
    "sense.duplication.token_region": { "severity": "warn", "excludeTests": true }
  },
  "documentation": {
    "bindings": [
      { "source": "src/billing", "prefix": true, "document": "docs/billing.md" }
    ]
  }
}
```

See [Configuration](docs/configuration.md) for per-workflow overrides (`post-edit`, `stop`, `pre-commit`, `ci`), per-rule severities (`off | warn | error`), shared-layer overrides, and target exclusions.

## Workflows

```sh
opcore run post-edit                           # fast edit-only check (PostToolUse hook)
opcore run stop                                # full pre-handoff gate (Stop hook)
opcore run pre-commit                          # staged changes (Git pre-commit hook)
opcore run pre-commit --comparison introduced  # existing repos: block only new issues
opcore run ci --base <base-commit>             # branch diff gate in CI
```

Run `opcore check --repo . --all` or `opcore sense --repo .` directly for ad-hoc checks, and add `--json` or `--advisory` for structured or report-only output.

## Native compiler checks & ASP

- **Opt-in native providers:** Add `rust-native` (`cargo check`), `node-native` (TypeScript), or `python-native` (Pyright/mypy) to `stop`, `pre-commit`, or `ci` workflows. Automatic `post-edit` hooks never execute repository code. See [Providers](docs/providers.md).
- **Agent Server Protocol (ASP v1.0):** Opcore includes the pinned ASP v1.0 definition and four check providers for external hosts and orchestrators. See [asp/README.md](asp/README.md).

## Documentation & community

- [Getting started](docs/getting-started.md) — source/archive installs, pre-commit and CI recipes, exit statuses, and `0.2.x` migration
- [Configuration](docs/configuration.md) — full `.opcore.json` reference, headroom advisories, and rule tuning
- [Full documentation site](https://the-open-engine.github.io/opcore/dev/) — CLI reference, [Sense dependency envelope](https://the-open-engine.github.io/opcore/dev/docs/sense.html#dependency-envelope), and public Rust API
- [Contributing](CONTRIBUTING.md) · [Discord](https://theopenengine.com/discord) · [Issues](https://github.com/the-open-engine/opcore/issues)

[The Open Engine](https://theopenengine.com/?utm_source=github&utm_medium=readme&utm_campaign=opcore) · [Zeroshot](https://zeroshot.sh/?utm_source=github&utm_medium=readme&utm_campaign=opcore) · [Research blog](https://zeroshot.sh/blog/?utm_source=github&utm_medium=readme&utm_campaign=opcore) · [X](https://x.com/OpenEngineHQ) · [LinkedIn](https://www.linkedin.com/company/the-open-engine-company/)

<details>
<summary>Uninstall</summary>

```sh
opcore uninstall
npm uninstall -g @the-open-engine-company/opcore
```

</details>
