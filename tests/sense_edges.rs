#![cfg(unix)]

use serde_json::{Value, json};

mod support;
use support::{RepositoryFixture, git, opcore};

fn run(fixture: &RepositoryFixture, options: &[&str]) -> Value {
    let output = opcore(fixture.repo(), fixture.cache(), "sense", options);
    assert!(output.status.success(), "{output:?}");
    support::json(&output)
}

fn normalized(mut report: Value) -> Value {
    for field in ["timing", "cache", "validAsOf"] {
        report.as_object_mut().unwrap().remove(field);
    }
    report
}

fn assert_graph(report: &Value, files: &[&str], edges: &Value) {
    let after = &report["after"];
    assert_eq!(after["filePaths"], json!(files));
    assert_eq!(&after["edges"], edges);
    assert_eq!(after["filesTruncated"], false);
    assert_eq!(after["edgesTruncated"], false);
    for (kind, count) in [
        ("runtime", "runtimeEdges"),
        ("type_only", "typeOnlyEdges"),
        ("structural", "structuralEdges"),
    ] {
        let actual = edges
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["kind"] == kind)
            .count();
        assert_eq!(after[count], json!(actual));
    }
    assert!(report["before"].get("edges").is_none());
}

#[test]
fn exports_confirmed_node_rust_python_and_go_edges_and_isolated_files() {
    let fixture = RepositoryFixture::new(&[
        (
            "a.ts",
            "import { b } from './b';\nimport type { B } from './b';\nexport const a: B = b;\n",
        ),
        ("b.ts", "export type B = number;\nexport const b = 1;\n"),
        ("isolated.ts", "export const isolated = 2;\n"),
        ("pkg/a.py", "from .b import value\n"),
        ("pkg/b.py", "value = 1\n"),
        ("src/lib.rs", "mod child;\n"),
        ("src/child.rs", "pub const VALUE: u8 = 1;\n"),
        ("go.mod", "module example.com/project\n"),
        (
            "a/a.go",
            "package a\nimport \"example.com/project/b\"\nfunc A() { b.B() }\n",
        ),
        ("b/b.go", "package b\nfunc B() {}\n"),
    ]);
    let report = run(&fixture, &["--edges", "--json", "--allow-partial"]);
    assert_graph(
        &report,
        &[
            "a.ts",
            "a/a.go",
            "b.ts",
            "b/b.go",
            "isolated.ts",
            "pkg/a.py",
            "pkg/b.py",
            "src/child.rs",
            "src/lib.rs",
        ],
        &json!([
            {"source": "a.ts", "target": "b.ts", "kind": "runtime"},
            {"source": "a.ts", "target": "b.ts", "kind": "type_only"},
            {"source": "a/a.go", "target": "b/b.go", "kind": "runtime"},
            {"source": "pkg/a.py", "target": "pkg/b.py", "kind": "runtime"},
            {"source": "src/lib.rs", "target": "src/child.rs", "kind": "structural"},
        ]),
    );
    let plain = run(&fixture, &["--json", "--allow-partial"]);
    let mut stripped = report;
    for field in ["filePaths", "edges", "filesTruncated", "edgesTruncated"] {
        assert!(plain["after"].get(field).is_none());
        stripped["after"].as_object_mut().unwrap().remove(field);
    }
    assert_eq!(normalized(stripped), normalized(plain));
}

#[test]
fn tree_export_without_base_ignores_index_worktree_and_existing_cycles() {
    let fixture =
        RepositoryFixture::new(&[("a.ts", "import './b';\n"), ("b.ts", "import './a';\n")]);
    fixture.write("a.ts", "export const changed = 1;\n");
    git(fixture.repo(), &["add", "a.ts"]);
    fixture.write("b.ts", "import './missing';\n");
    fixture.write("untracked.ts", "import './a';\n");
    fixture.write(".opcore.json", "invalid worktree configuration");
    let report = run(&fixture, &["--tree", "HEAD", "--edges", "--json"]);
    assert_eq!(report["changedFiles"], 0);
    assert_eq!(report["status"], "clean");
    assert_eq!(report["introducedCycles"], json!([]));
    assert_eq!(report["before"]["viewId"], report["after"]["viewId"]);
    assert_graph(
        &report,
        &["a.ts", "b.ts"],
        &json!([
            {"source": "a.ts", "target": "b.ts", "kind": "runtime"},
            {"source": "b.ts", "target": "a.ts", "kind": "runtime"},
        ]),
    );
}

#[test]
fn empty_graph_is_explicit_and_human_output_ignores_edges_flag() {
    let fixture = RepositoryFixture::new(&[("README.md", "No source files\n")]);
    let report = run(&fixture, &["--edges", "--json"]);
    assert_graph(&report, &[], &json!([]));
    let human = |options: &[&str]| {
        let output = opcore(fixture.repo(), fixture.cache(), "sense", options);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    // Only the elapsed time in the first line varies between invocations.
    assert_eq!(
        human(&[]).lines().skip(1).collect::<Vec<_>>(),
        human(&["--edges"]).lines().skip(1).collect::<Vec<_>>()
    );
}

#[test]
fn typescript_emitted_javascript_specifiers_resolve_to_sources_unless_javascript_exists() {
    let fixture = RepositoryFixture::new(&[
        (
            "src/main.ts",
            "import { a } from './a.js';\nimport { b } from './both.js';\nimport type { V } from './view.jsx';\nimport { m } from './esm.mjs';\nimport { c } from './common.cjs';\nimport { d } from './dir/index.js';\nexport const all = [a, b, m, c, d] as V[];\n",
        ),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/both.ts", "export const b = 2;\n"),
        ("src/both.js", "export const b = 3;\n"),
        ("src/view.tsx", "export type V = unknown;\n"),
        ("src/esm.mts", "export const m = 4;\n"),
        ("src/common.cts", "export const c = 5;\n"),
        ("src/dir/index.ts", "export const d = 6;\n"),
    ]);
    let report = run(&fixture, &["--edges", "--json", "--allow-partial"]);
    assert_graph(
        &report,
        &[
            "src/a.ts",
            "src/both.js",
            "src/both.ts",
            "src/common.cts",
            "src/dir/index.ts",
            "src/esm.mts",
            "src/main.ts",
            "src/view.tsx",
        ],
        &json!([
            {"source": "src/main.ts", "target": "src/a.ts", "kind": "runtime"},
            {"source": "src/main.ts", "target": "src/both.js", "kind": "runtime"},
            {"source": "src/main.ts", "target": "src/common.cts", "kind": "runtime"},
            {"source": "src/main.ts", "target": "src/dir/index.ts", "kind": "runtime"},
            {"source": "src/main.ts", "target": "src/esm.mts", "kind": "runtime"},
            {"source": "src/main.ts", "target": "src/view.tsx", "kind": "type_only"},
        ]),
    );
    assert_eq!(report["after"]["coverage"]["unresolvedReferences"], 0);
}

#[test]
fn typescript_emitted_javascript_specifier_with_multiple_source_candidates_stays_ambiguous() {
    let fixture = RepositoryFixture::new(&[
        (
            "src/main.ts",
            "import { x } from './dup.js';\nexport const out = x;\n",
        ),
        ("src/dup.ts", "export const x = 1;\n"),
        ("src/dup.tsx", "export const x = 2;\n"),
    ]);
    let report = run(&fixture, &["--edges", "--json", "--allow-partial"]);
    assert_eq!(report["after"]["coverage"]["ambiguousReferences"], 1);
    assert_eq!(report["after"]["coverage"]["unresolvedReferences"], 0);
}
