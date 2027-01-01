<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/opcore-lockup-dark.png" />
  <img src="docs/brand/opcore-lockup-light.png" alt="Opcore" width="840" />
</picture>

**Tests check behavior. Opcore enforces architecture.**

Deterministic code-health and architecture checks for coding agents, `pre-commit`, and CI. Local Rust binary — milliseconds, zero tokens, no account, no telemetry.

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

Coding agents pass your tests while quietly rotting your architecture: 20,000-line god-files, circular imports, copy-paste drift, and stale docs. **Opcore** checks per-file code health and repo-wide architecture against your Git baseline — existing debt never blocks you, only new regressions fail, and your project's code is never executed. Automatic hook setup is included for Claude Code and Codex; use the same CLI and `.opcore.json` with any other agent, `pre-commit`, or CI.

Built by [The Open Engine](https://theopenengine.com/?utm_source=github&utm_medium=readme&utm_campaign=opcore). Pairs with [Zeroshot](https://zeroshot.sh/?utm_source=github&utm_medium=readme&utm_campaign=opcore): Opcore checks each change as code is written, and Zeroshot runs independent agent reviewers before it lands.

## How it works

One root `.opcore.json` drives two tiers: **Fast Verify** (~3 ms single-file AST check on every edit) and **Project Sense** (~80 ms whole-repo graph diff on `stop`, `pre-commit`, or `ci`). Findings return the exact file, line, and rule so they get repaired in the same session.

<a id="examples"></a>

```text
$ opcore run pre-commit
opcore: Clean (0 diagnostics, 8/8 files covered, 3 ms)
opcore sense: Findings (1 cycle, 0 duplicates, 1 doc requirement, 84 ms)
  cycle: src/billing/tax.ts -> src/billing/ledger.ts (2 files)
  documentation: src/billing/tax.ts changed without updating docs/billing.md
```

## What it prevents

Measured across 100 consecutive feature changes on the same repository — enforcing complexity, import cycles, duplication, doc sync, and file caps (every run passed 100/100 changes and full test suites):

| Configuration | Files | Largest file | Share in 1 file | Avg file |
|---|---:|---:|---:|---:|
| **Without Opcore** | 35 | **20,161 lines** | **39%** | 1,492 lines |
| **Opcore (1,500-line cap)** | 326 | 1,500 lines | 2.5% | 184 lines |
| **Opcore (200-line cap)** | 334 | 200 lines | 0.6% | 104 lines |

## What Opcore enforces

| Layer | What it enforces | How |
|---|---|---|
| **Fast Verify** (~3 ms) | File & function size, params, nesting, cyclomatic complexity, headroom warnings | Tree-sitter AST (`TS/JS`, `Python`, `Rust`, `Go`, `C`, `HCL`, `Shell`, `Protobuf`) |
| **Project Sense** (~80 ms) | Runtime import cycles, cross-file duplication, public interface growth, blast-radius cap | Whole-repo static graph diffed against Git baseline |
| **Doc Sync** | Bound Markdown docs stay updated when files or directories (`"prefix": true`) change | Declarative bindings in `.opcore.json` (`opcore docs bind` / `sync`) |

## Zero-risk first run

Inspect any existing repository in read-only mode without failing a build or modifying files:

```sh
opcore check --repo . --all --advisory
```

Requires Node.js 18+, Git, and Bash on Apple Silicon macOS or Linux x86-64 (glibc 2.39+). Run `opcore setup` to wire agent hooks (`opcore setup --no-hooks` for CLI-only), or `opcore doctor --repo .` to verify your setup.

## Configure everything in `.opcore.json`

Every rule is optional and configurable in one root `.opcore.json` (generate editor completion with `opcore rules --schema > .opcore.schema.json`):

```json
{
  "schemaVersion": 1,
  "verify": { "maxFileLines": 1500, "maxCyclomaticComplexity": 20 },
  "headroom": { "enabled": true, "thresholdPercent": 85 },
  "sense": {
    "maxReachableDependents": { "percent": 10, "minimum": 15, "maximum": 100 }
  },
  "rules": {
    "sense.duplication.token_region": { "severity": "error", "excludeTests": true }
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
opcore run stop                                # worktree changes before handoff (Stop hook)
opcore run pre-commit                          # staged changes (Git pre-commit hook)
opcore run pre-commit --comparison introduced  # existing repos: block only new issues
opcore run ci --base <base-commit>             # branch diff gate in CI
```

Run `opcore check --repo . --all` or `opcore sense --repo .` directly for ad-hoc checks, and add `--json` or `--advisory` for structured or report-only output.

## Native compiler checks & ASP

- **Opt-in native providers:** Add `rust-native` (`cargo check`), `node-native` (TypeScript), or `python-native` (Pyright/mypy) to `stop`, `pre-commit`, or `ci`. Automatic `post-edit` hooks never execute repository code. See [Providers](docs/providers.md).
- **Agent Server Protocol (ASP v1.0):** Includes the pinned ASP v1.0 definition and four check providers for external hosts and orchestrators. See [asp/README.md](asp/README.md).

## Documentation & community

- [Getting started](docs/getting-started.md) — source/archive installs, pre-commit and CI recipes, and exit statuses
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
