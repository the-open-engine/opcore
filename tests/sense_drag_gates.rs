#![cfg(unix)]

use serde_json::Value;

mod support;
use support::{RepositoryFixture, git, json, opcore, sense};

fn commit_all(fx: &RepositoryFixture, msg: &str) {
    git(fx.repo(), &["add", "-A"]);
    git(fx.repo(), &["commit", "-qm", msg]);
}

fn run_sense(fx: &RepositoryFixture) -> (bool, Value) {
    let out = sense(fx.repo(), fx.cache(), false);
    (out.status.success(), json(&out))
}

fn assert_drag_finding(report: &Value, code: &str, path: &str, bounds: (usize, usize, usize)) {
    let (before, after, limit) = bounds;
    let found = report["interfaceFindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["code"] == code && item["path"] == path)
        .unwrap_or_else(|| panic!("missing {code} for {path} in {report:#}"));
    assert_eq!(
        (
            found["before"].as_u64(),
            found["after"].as_u64(),
            found["limit"].as_u64(),
            found["basis"].as_str(),
        ),
        (
            Some(before as u64),
            Some(after as u64),
            Some(limit as u64),
            Some("confirmed"),
        )
    );
}

#[test]
fn important_max_file_lines_blocks_hub_growth_and_respects_baseline_debt() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"importantFanIn":2,"importantMaxFileLines":4},"documentation":{"bindings":[{"source":"src/hub.ts","document":"docs/hub.md"}]}}"#,
        ),
        ("docs/hub.md", "# Hub\n"),
        ("src/hub.ts", "export const a = 1;\nexport const b = 2;\n"),
        ("src/leaf.ts", "export const x = 1;\n"),
        (
            "src/c1.ts",
            "import { a } from './hub';\nexport const c1 = a;\n",
        ),
        (
            "src/c2.ts",
            "import { b } from './hub';\nexport const c2 = b;\n",
        ),
    ]);

    fx.write(
        "src/leaf.ts",
        "export const x = 1;\nconst y = 2;\nconst z = 3;\nconst w = 4;\nconst v = 5;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");
    assert_eq!(report["effectivePolicy"]["importantMaxFileLines"], 4);

    fx.write(
        "src/hub.ts",
        "export const a = 1;\nexport const b = 2;\nconst l3 = 3;\nconst l4 = 4;\nconst l5 = 5;\nconst l6 = 6;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "findings");
    assert_drag_finding(
        &report,
        "sense.interface.important_file_lines",
        "src/hub.ts",
        (2, 6, 4),
    );

    commit_all(&fx, "baseline debt");
    fx.write(
        "src/hub.ts",
        "export const a = 1;\nexport const b = 2;\nconst l3 = 3;\nconst l4 = 4;\nconst l5 = 5;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");
}

#[test]
fn important_max_dependency_targets_tightens_hubs_without_duplicate_findings() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"importantFanIn":2,"importantMaxDependencyTargets":1,"maxDependencyTargets":2},"documentation":{"bindings":[{"source":"src/hub.ts","document":"docs/hub.md"}]}}"#,
        ),
        ("docs/hub.md", "# Hub\n"),
        ("src/d1.ts", "export const d1 = 1;\n"),
        ("src/d2.ts", "export const d2 = 2;\n"),
        ("src/d3.ts", "export const d3 = 3;\n"),
        (
            "src/hub.ts",
            "import { d1 } from './d1';\nexport const h = d1;\n",
        ),
        (
            "src/c1.ts",
            "import { h } from './hub';\nexport const c1 = h;\n",
        ),
        (
            "src/c2.ts",
            "import { h } from './hub';\nexport const c2 = h;\n",
        ),
    ]);

    fx.write(
        "src/hub.ts",
        "import { d1 } from './d1';\nimport { d2 } from './d2';\nimport { d3 } from './d3';\nexport const h = d1 + d2 + d3;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "findings");
    assert_eq!(report["interfaceFindings"].as_array().unwrap().len(), 1);
    assert_drag_finding(
        &report,
        "sense.interface.important_dependency_targets",
        "src/hub.ts",
        (1, 3, 1),
    );
}

#[test]
fn max_reachable_dependents_catches_transitive_blast_radius_growth() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"maxReachableDependents":2}}"#,
        ),
        ("src/core.ts", "export const core = 1;\n"),
        (
            "src/mid.ts",
            "import { core } from './core';\nexport const mid = core;\n",
        ),
        (
            "src/leaf1.ts",
            "import { mid } from './mid';\nexport const l1 = mid;\n",
        ),
    ]);

    fx.write(
        "src/leaf2.ts",
        "import { mid } from './mid';\nexport const l2 = mid;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "findings");
    assert_eq!(report["effectivePolicy"]["maxReachableDependents"], 2);
    assert_drag_finding(
        &report,
        "sense.interface.reachable_dependents",
        "src/core.ts",
        (2, 3, 2),
    );

    commit_all(&fx, "baseline cone");
    fx.write("src/unrelated.ts", "export const u = 1;\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");
}

#[test]
fn max_reachable_dependents_does_not_cascade_on_untouched_already_over_limit_files() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"maxReachableDependents":2}}"#,
        ),
        ("src/core.ts", "export const core = 1;\n"),
        (
            "src/mid.ts",
            "import { core } from './core';\nexport const mid = core;\n",
        ),
        (
            "src/leaf1.ts",
            "import { mid } from './mid';\nexport const l1 = mid;\n",
        ),
        (
            "src/leaf2.ts",
            "import { mid } from './mid';\nexport const l2 = mid;\n",
        ),
    ]);

    // src/core.ts already has 3 dependents (> limit 2) in the baseline.
    // Adding a new leaf file must not cascade findings onto untouched already-over-limit core.ts.
    fx.write(
        "src/leaf3.ts",
        "import { mid } from './mid';\nexport const l3 = mid;\n",
    );
    let (ok, report) = run_sense(&fx);
    // src/mid.ts newly crosses 2 -> 3, so mid.ts is flagged, but untouched core.ts (3 -> 4) is not.
    assert!(!ok);
    assert_drag_finding(
        &report,
        "sense.interface.reachable_dependents",
        "src/mid.ts",
        (2, 3, 2),
    );
    let findings = report["interfaceFindings"].as_array().expect("findings");
    assert!(
        !findings.iter().any(|f| f["path"] == "src/core.ts"),
        "untouched already-over-limit core.ts should not cascade: {report:#}"
    );

    // Committing leaf3 puts both core.ts (4) and mid.ts (3) over limit.
    // Adding leaf4 without modifying either must stay clean.
    commit_all(&fx, "both over limit");
    fx.write(
        "src/leaf4.ts",
        "import { mid } from './mid';\nexport const l4 = mid;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(
        ok,
        "expected clean when only untouched over-limit hubs grew: {report:#}"
    );
    assert_eq!(report["status"], "clean");

    // Modifying core.ts itself while adding a new dependent still flags core.ts.
    fx.write("src/core.ts", "export const core = 2;\n");
    let (ok, report) = run_sense(&fx);
    assert!(
        !ok,
        "modifying over-limit hub while its dependents grow should still flag"
    );
    assert_drag_finding(
        &report,
        "sense.interface.reachable_dependents",
        "src/core.ts",
        (4, 5, 2),
    );
}

#[test]
fn block_structural_cycles_gates_rust_use_cycles_but_ignores_parent_child_mod() {
    let fx = RepositoryFixture::new(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"coverage":{"allowPartial":true},"sense":{"blockStructuralCycles":true}}"#,
        ),
        (
            "src/lib.rs",
            "pub mod a;\npub mod b;\npub const SHARED: usize = 1;\n",
        ),
        (
            "src/a.rs",
            "use super::SHARED;\npub fn a() -> usize { SHARED }\n",
        ),
        ("src/b.rs", "pub fn b() -> usize { 2 }\n"),
    ]);

    fx.write(
        "src/b.rs",
        "use super::SHARED;\npub fn b() -> usize { SHARED + 1 }\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert!(report["introducedCycles"].as_array().unwrap().is_empty());
    assert_eq!(report["effectivePolicy"]["blockStructuralCycles"], true);

    fx.write(
        "src/a.rs",
        "use super::b::b;\npub fn a() -> usize { b() }\n",
    );
    fx.write(
        "src/b.rs",
        "use super::a::a;\npub fn b() -> usize { a() }\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "partial");
    let cycles = report["introducedCycles"].as_array().unwrap();
    assert_eq!(cycles.len(), 1, "{report:#}");
    assert_eq!(cycles[0]["memberCount"], 2);
    assert_eq!(cycles[0]["trigger"]["kind"], "structural");

    fx.write(
        ".opcore.json",
        r#"{"schemaVersion":1,"coverage":{"allowPartial":true},"sense":{"blockStructuralCycles":false}}"#,
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert!(report["introducedCycles"].as_array().unwrap().is_empty());
}

fn assert_directory_cycle(
    report: &Value,
    dirs: (&str, &str),
    files: (&str, &str),
    kind: Option<&str>,
) {
    assert!(report["introducedCycles"].as_array().unwrap().is_empty());
    let dir_cycles = report["introducedDirectoryCycles"].as_array().unwrap();
    assert_eq!(dir_cycles.len(), 1, "{report:#}");
    assert_eq!(dir_cycles[0]["memberCount"], 2);
    assert_eq!(dir_cycles[0]["triggerFromDirectory"], dirs.0);
    assert_eq!(dir_cycles[0]["triggerToDirectory"], dirs.1);
    assert_eq!(dir_cycles[0]["trigger"]["from"], files.0);
    assert_eq!(dir_cycles[0]["trigger"]["to"], files.1);
    if let Some(expected_kind) = kind {
        assert_eq!(dir_cycles[0]["trigger"]["kind"], expected_kind);
    }
}

#[test]
fn block_directory_cycles_is_opt_in_catches_sibling_tangles_and_skips_parent_child_or_types() {
    let fx = RepositoryFixture::new(&[
        (
            "web/src/main.ts",
            "import { panel } from './hud/panel';\nexport const app = panel;\n",
        ),
        (
            "web/src/format.ts",
            "export const fmt = (x: number) => String(x);\n",
        ),
        (
            "web/src/hud/panel.ts",
            "import { inspector } from '../layers/collisions/inspector';\nimport { fmt } from '../format';\nexport const panel = fmt(inspector);\n",
        ),
        (
            "web/src/hud/store.ts",
            "export const store = 1;\nexport type Store = number;\n",
        ),
        (
            "web/src/layers/collisions/inspector.ts",
            "export const inspector = 2;\n",
        ),
        (
            "web/src/layers/markers/layer.ts",
            "import type { Store } from '../../hud/store';\nexport const count: Store = 3;\n",
        ),
        (
            "web/src/layers/markers/layer.test.ts",
            "import { store } from '../../hud/store';\nexport const tested = store;\n",
        ),
    ]);

    // Default off: introducing a directory cycle must never affect existing projects.
    fx.write(
        "web/src/layers/markers/layer.ts",
        "import { store } from '../../hud/store';\nexport const count = store + 1;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["effectivePolicy"]["blockDirectoryCycles"], false);
    assert!(report.get("introducedDirectoryCycles").is_none());

    // Reset to clean one-way baseline and enable blockDirectoryCycles.
    fx.write(
        "web/src/layers/markers/layer.ts",
        "import type { Store } from '../../hud/store';\nexport const count: Store = 3;\n",
    );
    fx.write(
        ".opcore.json",
        r#"{"schemaVersion":1,"sense":{"blockDirectoryCycles":true}}"#,
    );
    commit_all(&fx, "enable directory cycles on clean one-way layers");

    // Parent-child, type-only, and test edges must remain clean.
    fx.write(
        "web/src/layers/markers/layer.ts",
        "import type { Store } from '../../hud/store';\nexport const count: Store = 4;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");
    assert!(report.get("introducedDirectoryCycles").is_none());

    // Introducing a runtime back-edge web/src/layers -> web/src/hud (no file cycle!) blocks.
    fx.write(
        "web/src/layers/markers/layer.ts",
        "import { store } from '../../hud/store';\nexport const count = store + 1;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "findings");
    assert_directory_cycle(
        &report,
        ("web/src/layers", "web/src/hud"),
        ("web/src/layers/markers/layer.ts", "web/src/hud/store.ts"),
        Some("runtime"),
    );

    // Baseline directory cycle debt never blocks unrelated edits.
    commit_all(&fx, "existing directory cycle debt");
    fx.write(
        "web/src/format.ts",
        "export const fmt = (x: number) => `${x}`;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");
}

#[test]
fn block_directory_cycles_gates_rust_sibling_module_directories() {
    let fx = RepositoryFixture::new(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"coverage":{"allowPartial":true},"sense":{"blockDirectoryCycles":true}}"#,
        ),
        ("src/lib.rs", "pub mod alpha;\npub mod beta;\n"),
        ("src/alpha/mod.rs", "pub mod a1;\npub mod a2;\n"),
        (
            "src/alpha/a1.rs",
            "use crate::beta::b1::b1;\npub fn a1() -> usize { b1() }\n",
        ),
        ("src/alpha/a2.rs", "pub fn a2() -> usize { 2 }\n"),
        ("src/beta/mod.rs", "pub mod b1;\npub mod b2;\n"),
        ("src/beta/b1.rs", "pub fn b1() -> usize { 1 }\n"),
        ("src/beta/b2.rs", "pub fn b2() -> usize { 3 }\n"),
    ]);

    // No file cycle (a1 -> b1, b2 -> a2), but introduces sibling directory cycle src/alpha <-> src/beta.
    fx.write(
        "src/beta/b2.rs",
        "use crate::alpha::a2::a2;\npub fn b2() -> usize { a2() }\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_directory_cycle(
        &report,
        ("src/beta", "src/alpha"),
        ("src/beta/b2.rs", "src/alpha/a2.rs"),
        Some("structural"),
    );
}

#[test]
fn documentation_caps_block_introduced_doc_growth_and_excess_bindings() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":3,"maxBindingsPerDocument":1,"bindings":[{"source":"src/a.ts","document":"docs/arch.md"}]}}"#,
        ),
        ("docs/arch.md", "# Arch\nline2\n"),
        ("docs/unbound.md", "# Unbound\n"),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.ts", "export const b = 2;\n"),
    ]);

    // Unbound doc growing past maxDocumentLines stays clean.
    fx.write("docs/unbound.md", "1\n2\n3\n4\n5\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["effectivePolicy"]["maxDocumentLines"], 3);
    assert_eq!(report["effectivePolicy"]["maxBindingsPerDocument"], 1);

    // Growing a bound doc from 2 -> 5 lines blocks even on a docs-only edit.
    fx.write("docs/arch.md", "# Arch\nl2\nl3\nl4\nl5\n");
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_eq!(report["status"], "findings");
    let reqs = report["documentationRequirements"].as_array().unwrap();
    assert_eq!(reqs.len(), 1, "{report:#}");
    assert_eq!(reqs[0]["code"], "sense.documentation.max_document_lines");
    assert_eq!(reqs[0]["path"], "docs/arch.md");
    assert_eq!(reqs[0]["before"], 2);
    assert_eq!(reqs[0]["after"], 5);
    assert_eq!(reqs[0]["limit"], 3);

    // Committing baseline debt and shrinking (5 -> 4 lines) stays clean.
    commit_all(&fx, "baseline doc debt");
    fx.write("docs/arch.md", "# Arch\nl2\nl3\nl4\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["status"], "clean");

    // Adding a second binding to docs/arch.md blocks (1 -> 2, limit 1).
    fx.write(
        ".opcore.json",
        r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":3,"maxBindingsPerDocument":1,"bindings":[{"source":"src/a.ts","document":"docs/arch.md"},{"source":"src/b.ts","document":"docs/arch.md"}]}}"#,
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    let reqs = report["documentationRequirements"].as_array().unwrap();
    assert_eq!(reqs.len(), 1, "{report:#}");
    assert_eq!(
        reqs[0]["code"],
        "sense.documentation.max_bindings_per_document"
    );
    assert_eq!(reqs[0]["before"], 1);
    assert_eq!(reqs[0]["after"], 2);
    assert_eq!(reqs[0]["limit"], 1);

    // Disabling both caps (default 0) restores lazy capture and clean pass.
    fx.write(
        ".opcore.json",
        r#"{"schemaVersion":1,"documentation":{"bindings":[{"source":"src/a.ts","document":"docs/arch.md"},{"source":"src/b.ts","document":"docs/arch.md"}]}}"#,
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["documentationCoverage"]["evaluated"], false);
}

#[test]
fn line_limits_cover_agent_instructions_that_no_source_is_bound_to() {
    let limits = |document: usize, root: usize| {
        format!(
            r#"{{"schemaVersion":1,"targets":{{"exclude":["vendor"]}},"documentation":{{"maxDocumentLines":{document},"maxRootInstructionLines":{root}}}}}"#
        )
    };
    let fx = RepositoryFixture::new(&[
        (".opcore.json", &limits(4, 2)),
        ("AGENTS.md", "1\n2\n"),
        ("src/area/AGENTS.md", "1\n"),
        ("README.md", "1\n"),
        ("vendor/CLAUDE.md", "1\n"),
        ("src/a.ts", "export const a = 1;\n"),
    ]);
    let found = |args: &[&str]| {
        let output = opcore(
            fx.repo(),
            fx.cache(),
            "sense",
            &[&["--json"], args].concat(),
        );
        let report = json(&output);
        let found = report["documentationRequirements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                assert_eq!(item["code"], "sense.documentation.max_document_lines");
                let path = item["path"].as_str().unwrap();
                format!("{path} {} > {}", item["after"], item["limit"])
            })
            .collect::<Vec<_>>();
        assert_eq!(output.status.success(), found.is_empty(), "{report:#}");
        found
    };

    // A file at its limit passes, and so do ordinary and excluded Markdown files of any size.
    fx.write("src/area/AGENTS.md", "1\n2\n3\n4\n");
    fx.write("README.md", "1\n2\n3\n4\n5\n6\n");
    fx.write("vendor/CLAUDE.md", "1\n2\n3\n4\n5\n6\n");
    assert!(found(&[]).is_empty());

    // The root has its own limit. A new file counts even before it is tracked.
    fx.write("AGENTS.md", "1\n2\n3\n");
    fx.write("src/area/AGENTS.md", "1\n2\n3\n4\n5\n");
    fx.write("src/other/CLAUDE.md", "1\n2\n3\n4\n5\n");
    let all = [
        "AGENTS.md 3 > 2",
        "src/area/AGENTS.md 5 > 4",
        "src/other/CLAUDE.md 5 > 4",
    ];
    assert_eq!(found(&[]), all);

    // Each view reports its own contents.
    assert!(found(&["--staged"]).is_empty());
    git(fx.repo(), &["add", "AGENTS.md"]);
    assert_eq!(found(&["--staged"]), all[..1]);
    commit_all(&fx, "long instructions");
    assert_eq!(found(&["--tree", "HEAD", "--base", "HEAD~1"]), all);

    // Existing debt may stay or shrink. Without a root limit, the general one applies there too.
    fx.write("src/area/AGENTS.md", "1\n2\n3\n4\n5");
    assert!(found(&[]).is_empty());
    fx.write(".opcore.json", &limits(4, 0));
    fx.write("AGENTS.md", "1\n2\n3\n4\n");
    assert!(found(&[]).is_empty());
    fx.write("AGENTS.md", "1\n2\n3\n4\n5\n");
    assert_eq!(found(&[]), ["AGENTS.md 5 > 4"]);
    fx.write(".opcore.json", &limits(0, 3));
    fx.write("src/area/AGENTS.md", "1\n2\n3\n4\n5\n6\n");
    assert_eq!(found(&[]), ["AGENTS.md 5 > 3"]);
}

#[cfg(unix)]
#[test]
fn line_limits_skip_linked_agent_instructions_in_every_view() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"documentation":{"maxDocumentLines":2}}"#,
        ),
        ("AGENTS.md", "1\n2\n3\n"),
        ("src/a.ts", "export const a = 1;\n"),
    ]);
    let link = fx.repo().join("CLAUDE.md");
    std::os::unix::fs::symlink("AGENTS.md", &link).unwrap();
    let clean = |args: &[&str]| {
        let output = opcore(
            fx.repo(),
            fx.cache(),
            "sense",
            &[&["--json"], args].concat(),
        );
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stdout)
        );
    };
    clean(&[]);
    git(fx.repo(), &["add", "CLAUDE.md"]);
    clean(&["--staged"]);
    commit_all(&fx, "link");
    clean(&["--tree", "HEAD", "--base", "HEAD~1"]);
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, "1\n").unwrap();
    clean(&[]);
}

#[test]
fn max_growing_file_lines_blocks_growth_and_deduplicates_with_hub_lines() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"importantFanIn":2,"importantMaxFileLines":4,"maxGrowingFileLines":4},"documentation":{"bindings":[{"source":"src/hub.ts","document":"docs/hub.md"}]}}"#,
        ),
        ("docs/hub.md", "# Hub\n"),
        (
            "src/big.ts",
            "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n",
        ),
        ("src/hub.ts", "export const h = 1;\n"),
        (
            "src/c1.ts",
            "import { h } from './hub';\nexport const c1 = h;\n",
        ),
        (
            "src/c2.ts",
            "import { h } from './hub';\nexport const c2 = h;\n",
        ),
    ]);

    // Same-length edit on an existing 5-line file above the 4-line no-growth cap passes.
    fx.write(
        "src/big.ts",
        "export const a = 10;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["effectivePolicy"]["maxGrowingFileLines"], 4);

    // Growing src/big.ts from 5 -> 6 lines blocks.
    fx.write(
        "src/big.ts",
        "export const a = 10;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\nexport const f = 6;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_drag_finding(
        &report,
        "sense.interface.growing_file_lines",
        "src/big.ts",
        (5, 6, 4),
    );

    // Restoring src/big.ts and growing a hub emits only important_file_lines (no duplicate).
    fx.write(
        "src/big.ts",
        "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;\n",
    );
    fx.write(
        "src/hub.ts",
        "export const h = 1;\nconst l2 = 2;\nconst l3 = 3;\nconst l4 = 4;\nconst l5 = 5;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    let findings = report["interfaceFindings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report:#}");
    assert_drag_finding(
        &report,
        "sense.interface.important_file_lines",
        "src/hub.ts",
        (1, 5, 4),
    );
}

#[test]
fn max_directory_files_blocks_flat_growth_and_respects_baseline_and_moves() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"maxDirectoryFiles":2}}"#,
        ),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.ts", "export const b = 2;\n"),
        ("src/c.ts", "export const c = 3;\n"),
        ("src/other/x.ts", "export const x = 1;\n"),
    ]);

    // Editing an existing file in baseline over-limit dir `src` (3 files > limit 2) stays clean.
    fx.write("src/a.ts", "export const a = 2;\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["effectivePolicy"]["maxDirectoryFiles"], 2);

    // Adding a test file or declaration file in `src` does not trip maxDirectoryFiles.
    fx.write("src/a.test.ts", "export const t = 1;\n");
    fx.write("src/types.d.ts", "export type T = number;\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");

    // Adding a new production source file into `src` (3 -> 4, limit 2) blocks.
    fx.write("src/d.ts", "export const d = 4;\n");
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_drag_finding(&report, "sense.interface.directory_files", "src", (3, 4, 2));

    // Moving src/d.ts into a fresh subdirectory passes (src stays at 3, src/sub goes 0 -> 1).
    std::fs::remove_file(fx.repo().join("src/d.ts")).unwrap();
    fx.write("src/sub/d.ts", "export const d = 4;\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");

    // Exact-content move from src/other/x.ts into already-full `src` (3 -> 4) still blocks.
    std::fs::remove_file(fx.repo().join("src/other/x.ts")).unwrap();
    fx.write("src/x.ts", "export const x = 1;\n");
    let (ok, report) = run_sense(&fx);
    assert!(!ok);
    assert_drag_finding(&report, "sense.interface.directory_files", "src", (3, 4, 2));
}

#[test]
fn block_introduced_gaps_ratchets_new_unresolved_and_dynamic_refs_under_allow_partial() {
    let fx = RepositoryFixture::new(&[
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"coverage":{"allowPartial":true,"blockIntroducedGaps":true}}"#,
        ),
        (
            "src/legacy.ts",
            "import { ext } from 'some-external-pkg';\nimport { old } from './missing-legacy';\nexport const v = ext + old;\n",
        ),
        ("src/clean.ts", "export const ok = 1;\n"),
    ]);

    // Existing unresolved + external baseline gaps do not block when editing a clean file.
    fx.write("src/clean.ts", "export const ok = 2;\n");
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");
    assert_eq!(report["effectivePolicy"]["blockIntroducedGaps"], true);
    assert!(
        report.get("introducedResolutionGaps").is_none()
            || report["introducedResolutionGaps"]
                .as_array()
                .unwrap()
                .is_empty()
    );

    // Introducing a new external package import stays allowed under allowPartial + blockIntroducedGaps.
    fx.write(
        "src/clean.ts",
        "import { another } from 'another-external-pkg';\nexport const ok = another;\n",
    );
    let (ok, report) = run_sense(&fx);
    assert!(ok, "{report:#}");

    // Introducing a new unresolved local import or unsupported dynamic import blocks even with allowPartial.
    for (source, expected_kind, expected_specifier) in [
        (
            "import { ghost } from './does-not-exist';\nexport const ok = ghost;\n",
            "unresolved",
            Some("./does-not-exist"),
        ),
        (
            "export async function load(name: string) { return import(name); }\n",
            "unsupported_dynamic",
            None,
        ),
    ] {
        fx.write("src/clean.ts", source);
        let (ok, report) = run_sense(&fx);
        assert!(!ok, "{report:#}");
        let gaps = report["introducedResolutionGaps"].as_array().unwrap();
        assert_eq!(gaps.len(), 1, "{report:#}");
        assert_eq!(gaps[0]["path"], "src/clean.ts");
        assert_eq!(gaps[0]["kind"], expected_kind);
        if let Some(specifier) = expected_specifier {
            assert_eq!(gaps[0]["specifier"], specifier);
        }
    }
}
