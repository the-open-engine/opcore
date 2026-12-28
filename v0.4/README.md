<picture>
  <source media="(max-width: 640px) and (prefers-color-scheme: dark)" srcset="docs/brand/opcore-hero-mobile-dark.png">
  <source media="(max-width: 640px)" srcset="docs/brand/opcore-hero-mobile-light.png">
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/opcore-hero-dark.png">
  <img alt="Opcore: architectural guardrails for coding agents. No god-files, no cycles, docs in sync." src="docs/brand/opcore-hero-light.png" width="100%">
</picture>

# Opcore

<a href="https://github.com/the-open-engine/opcore/actions/workflows/opcore.yml?query=branch%3Amain+event%3Apush"><img alt="Opcore full repository verification" src="https://raw.githubusercontent.com/the-open-engine/opcore/opcore-badge/opcore.svg" height="34"></a>
<a href="https://theopenengine.com/discord"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/brand/social/discord-cta-dark.png"><img alt="Join The Open Engine community on Discord" src="docs/brand/social/discord-cta-light.png" height="34"></picture></a>

Coding agents pass your tests while quietly rotting your architecture: 15,000-line god-files, circular imports, copy-paste drift, and docs that go stale after the first refactor.

**Opcore** runs deterministic code-health and architecture checks natively inside **Claude Code** and **Codex**, in milliseconds, without running your project's code. Use the exact same `.opcore.json` rules in agent hooks, `pre-commit`, and CI.

Built by [The Open Engine](https://theopenengine.com/?utm_source=github&utm_medium=readme&utm_campaign=opcore). Pairs with [Zeroshot](https://zeroshot.sh/?utm_source=github&utm_medium=readme&utm_campaign=opcore): Opcore checks each change while an agent writes code, and Zeroshot runs independent agent reviewers before it lands.

## Quickstart

Requires Node.js 18+, Git, and Bash on Apple Silicon macOS or Linux x86-64 (glibc 2.39+).

```sh
npm install -g --foreground-scripts @the-open-engine-company/opcore
opcore doctor --repo .
opcore check --repo . --all
```

The installer hooks into every detected Claude Code and Codex setup automatically (for Codex, restart and trust the hook in `/hooks`). For the CLI without agent hooks, run `opcore setup --no-hooks`.

## What Opcore catches

Linters check one file in isolation. Opcore checks **per-file code health** and **repo-wide architecture** against your Git baseline, so existing debt never blocks you and only new regressions fail.

- **Prevents god-files and bloat:** Enforces file size, function size, parameter count, nesting, and cyclomatic complexity across **TypeScript/JavaScript, Python, Rust, Go, C, HCL/Terraform, Shell, and Protocol Buffers**, with proactive **headroom warnings** (`opcore headroom`) before a file hits its cap.
- **Guards repo architecture:** Catches introduced runtime import cycles, cross-file duplication (with language-aware test exclusion on by default for token-region duplication), growing public interfaces, and repo-scaled dependency blast-radius (`maxReachableDependents`).
- **Keeps docs in sync with code:** Bind exact files or whole directories (`"prefix": true`) to Markdown docs in `.opcore.json`, and maintain bindings with `opcore docs bind` and `opcore docs sync`.
- **Fits agent loops:** Two-tier hooks by default: a fast edit-only `PostToolUse` check while coding, and a full `Stop` pre-handoff gate before the agent finishes so findings get repaired in the same session.

<a id="examples"></a>

```text
$ opcore run pre-commit
opcore: Clean (0 diagnostics, 8/8 files covered, 3 ms)
opcore sense: Findings (1 cycle, 0 duplicates, 1 doc requirement, 84 ms)
  cycle: src/billing/tax.ts -> src/billing/ledger.ts (2 files)
  documentation: src/billing/tax.ts changed without updating docs/billing.md
```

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
