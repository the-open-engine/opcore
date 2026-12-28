#![cfg(unix)]
//! The library graph must stay identical to `sense --tree <REF> --edges --json`, which hosts used
//! before linking Opcore. A drift (dropped files, edges, kinds or truncation) would silently change
//! every host's dependency layout.

use opcore::api::{DependencyKind, dependency_graph};
use serde_json::{Value, json};

mod support;
use support::{RepositoryFixture, opcore};

#[tokio::test]
async fn library_graph_matches_cli_tree_export() {
    let fixture = RepositoryFixture::new(&[
        (
            "a.ts",
            "import { b } from './b';\nimport type { B } from './b';\nexport const a: B = b;\n",
        ),
        ("b.ts", "export type B = number;\nexport const b = 1;\n"),
        ("src/lib.rs", "mod child;\n"),
        ("src/child.rs", "pub const VALUE: u8 = 1;\n"),
        ("dynamic.js", "import(process.env.X);\n"),
        (
            ".opcore.json",
            r#"{"schemaVersion":1,"sense":{"cIncludePaths":["include"]}}"#,
        ),
        ("consumer.c", "#include \"api.h\"\n"),
        ("include/api.h", "int api(void);\n"),
    ]);
    let head = std::process::Command::new("git")
        .arg("-C")
        .arg(fixture.repo())
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap();
    let head = head.trim();
    // Changing the worktree must not affect a tree export.
    std::fs::write(fixture.repo().join("b.ts"), "export const changed = 1;\n").unwrap();

    let output = opcore(
        fixture.repo(),
        fixture.cache(),
        "sense",
        &["--tree", head, "--edges", "--json", "--allow-partial"],
    );
    let cli: Value = support::json(&output);
    let graph = dependency_graph(fixture.repo(), head).await.unwrap();

    let after = &cli["after"];
    assert_eq!(json!(graph.file_paths), after["filePaths"]);
    assert_eq!(serde_json::to_value(&graph.edges).unwrap(), after["edges"]);
    assert_eq!(json!(graph.coverage), after["coverage"]);
    assert_eq!(graph.partial, cli["status"] == "partial");
    assert!(graph.partial, "the dynamic import is an explicit gap");
    assert!(!graph.files_truncated && !graph.edges_truncated);
    assert!(graph.edges.iter().any(|edge| edge.source == "consumer.c"
        && edge.target == "include/api.h"
        && edge.kind == DependencyKind::Runtime));
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.kind == DependencyKind::TypeOnly)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.kind == DependencyKind::Structural)
    );
}

#[tokio::test]
async fn unknown_revision_is_an_error() {
    let fixture = RepositoryFixture::new(&[("a.ts", "export const a = 1;\n")]);
    assert!(
        dependency_graph(fixture.repo(), "no-such-ref")
            .await
            .is_err()
    );
}
