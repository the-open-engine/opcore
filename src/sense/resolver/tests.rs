use super::*;
use crate::{
    limits::RuleLimits,
    model::{
        DependencyFacts, DependencyReference, InterfaceExtractionStatus, InterfaceImportFact,
        InterfaceImportRole, InterfaceNamespace, InterfaceSelector, InterfaceSelectorKind,
        InterfaceSurfaceStatus,
    },
};
use std::sync::Arc;

fn source(path: &str, language: Language) -> SourceFile {
    SourceFile::new(
        RepoPath::from_protocol(path).unwrap(),
        format!("// {path}\n").into_bytes(),
        language,
        language.family().into(),
    )
}

fn dependency(kind: DependencyReferenceKind, specifier: &str, level: u32) -> DependencyReference {
    DependencyReference {
        kind,
        specifier: specifier.into(),
        level,
    }
}

fn facts_for(
    files: &[SourceFile],
    dependencies: &[(&str, Vec<DependencyReference>)],
    parser_options: &[u8],
) -> facts::FactMap {
    files
        .iter()
        .map(|file| {
            let references = dependencies
                .iter()
                .find(|(path, _)| file.path.as_utf8() == Some(*path))
                .map_or_else(Vec::new, |(_, references)| references.clone());
            (
                facts::key(file, parser_options),
                Arc::new(FileFacts {
                    dependencies: DependencyFacts {
                        status: DependencyExtractionStatus::Complete,
                        references,
                    },
                    ..FileFacts::default()
                }),
            )
        })
        .collect()
}

fn project_test_pair(
    before: &SourceSnapshot,
    after: &SourceSnapshot,
    file_facts: &facts::FactMap,
    parser_options: &[u8],
) -> (Projection, Projection) {
    let interface_paths = before.paths().chain(after.paths()).cloned().collect();
    let go_modules = super::super::engine::GoModuleViews::default();
    let (before_projection, after_projection, _) = project_pair(PairInput {
        before,
        after,
        file_facts,
        parser_options,
        interface_paths: &interface_paths,
        go_modules: &go_modules,
    });
    (before_projection, after_projection)
}

fn project_single_dependency(
    files: Vec<SourceFile>,
    importer: &str,
    kind: DependencyReferenceKind,
    specifier: &str,
    level: u32,
) -> Projection {
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[(importer, vec![dependency(kind, specifier, level)])],
        &parser_options,
    );
    project(&SourceSnapshot::new(files), &facts, &parser_options)
}

#[test]
fn resolves_only_unique_node_candidates_and_keeps_type_edges_distinct() {
    let files = vec![
        source("src/a.ts", Language::TypeScript),
        source("src/b.ts", Language::TypeScript),
        source("src/c.ts", Language::TypeScript),
        source("src/ambiguous.ts", Language::TypeScript),
        source("src/ambiguous.js", Language::JavaScript),
        source("src/package.ts", Language::TypeScript),
        source("src/package/index.ts", Language::TypeScript),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[
            (
                "src/a.ts",
                vec![
                    dependency(DependencyReferenceKind::NodeRuntime, "./b", 0),
                    dependency(DependencyReferenceKind::NodeType, "./c", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./ambiguous", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./package", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "react", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "../../../escape", 0),
                    dependency(DependencyReferenceKind::NodeUnsupportedDynamic, "", 0),
                ],
            ),
            (
                "src/b.ts",
                vec![dependency(
                    DependencyReferenceKind::NodeRuntime,
                    "./a.ts",
                    0,
                )],
            ),
        ],
        &parser_options,
    );
    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.edges.len(), 3);
    assert!(projection.edges.contains(&DependencyEdge {
        from: RepoPath::from_protocol("src/a.ts").unwrap(),
        to: RepoPath::from_protocol("src/b.ts").unwrap(),
        kind: EdgeKind::Runtime,
    }));
    assert!(projection.edges.contains(&DependencyEdge {
        from: RepoPath::from_protocol("src/a.ts").unwrap(),
        to: RepoPath::from_protocol("src/c.ts").unwrap(),
        kind: EdgeKind::TypeOnly,
    }));
    assert_eq!(projection.coverage.ambiguous_references, 2);
    assert_eq!(projection.coverage.external_references, 1);
    assert_eq!(projection.coverage.unresolved_references, 1);
    assert_eq!(projection.coverage.unsupported_dynamic_references, 1);
}

#[test]
fn resolves_declaration_and_mixed_case_node_suffixes() {
    let files = vec![
        source("src/importer.ts", Language::TypeScript),
        source("src/types.d.ts", Language::TypeScript),
        source("src/EXACT.TS", Language::TypeScript),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[(
            "src/importer.ts",
            vec![
                dependency(DependencyReferenceKind::NodeType, "./types", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./EXACT.TS", 0),
            ],
        )],
        &parser_options,
    );
    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.edges.len(), 2);
    assert_eq!(projection.coverage.unresolved_references, 0);
}

fn edge(from: &str, to: &str, kind: EdgeKind) -> DependencyEdge {
    DependencyEdge {
        from: RepoPath::from_protocol(from).unwrap(),
        to: RepoPath::from_protocol(to).unwrap(),
        kind,
    }
}

#[test]
fn resolves_emitted_javascript_specifiers_to_typescript_sources() {
    let files = vec![
        source("src/importer.ts", Language::TypeScript),
        source("src/plain.ts", Language::TypeScript),
        source("src/view.tsx", Language::TypeScript),
        source("src/jsx-view.tsx", Language::TypeScript),
        source("src/esm.mts", Language::TypeScript),
        source("src/common.cts", Language::TypeScript),
        source("src/types.d.ts", Language::TypeScript),
        source("src/module-types.d.mts", Language::TypeScript),
        source("src/dir/index.ts", Language::TypeScript),
        source("src/Upper.ts", Language::TypeScript),
        source("src/legacy.js", Language::JavaScript),
        source("src/caller.js", Language::JavaScript),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[
            (
                "src/importer.ts",
                vec![
                    dependency(DependencyReferenceKind::NodeRuntime, "./plain.js", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./view.js", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./jsx-view.jsx", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./esm.mjs", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./common.cjs", 0),
                    dependency(DependencyReferenceKind::NodeType, "./types.js", 0),
                    dependency(DependencyReferenceKind::NodeType, "./module-types.mjs", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./dir/index.js", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./Upper.JS", 0),
                    dependency(DependencyReferenceKind::NodeRuntime, "./legacy.js", 0),
                ],
            ),
            (
                "src/caller.js",
                vec![dependency(
                    DependencyReferenceKind::NodeRuntime,
                    "./plain.js",
                    0,
                )],
            ),
        ],
        &parser_options,
    );
    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    let expected = [
        edge("src/importer.ts", "src/plain.ts", EdgeKind::Runtime),
        edge("src/importer.ts", "src/view.tsx", EdgeKind::Runtime),
        edge("src/importer.ts", "src/jsx-view.tsx", EdgeKind::Runtime),
        edge("src/importer.ts", "src/esm.mts", EdgeKind::Runtime),
        edge("src/importer.ts", "src/common.cts", EdgeKind::Runtime),
        edge("src/importer.ts", "src/types.d.ts", EdgeKind::TypeOnly),
        edge(
            "src/importer.ts",
            "src/module-types.d.mts",
            EdgeKind::TypeOnly,
        ),
        edge("src/importer.ts", "src/dir/index.ts", EdgeKind::Runtime),
        edge("src/importer.ts", "src/Upper.ts", EdgeKind::Runtime),
        edge("src/importer.ts", "src/legacy.js", EdgeKind::Runtime),
        edge("src/caller.js", "src/plain.ts", EdgeKind::Runtime),
    ];
    assert_eq!(projection.edges.len(), expected.len());
    for edge in &expected {
        assert!(projection.edges.contains(edge), "missing {edge:?}");
    }
    assert_eq!(projection.coverage.unresolved_references, 0);
    assert_eq!(projection.coverage.ambiguous_references, 0);
}

#[test]
fn existing_javascript_wins_and_typescript_source_collisions_stay_ambiguous() {
    let files = vec![
        source("src/importer.ts", Language::TypeScript),
        source("src/both.js", Language::JavaScript),
        source("src/both.ts", Language::TypeScript),
        source("src/split.ts", Language::TypeScript),
        source("src/split.tsx", Language::TypeScript),
        source("src/declared.ts", Language::TypeScript),
        source("src/declared.d.ts", Language::TypeScript),
        source("src/dir/index.ts", Language::TypeScript),
        source("src/wrong.mts", Language::TypeScript),
        source("src/plain.ts", Language::TypeScript),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[(
            "src/importer.ts",
            vec![
                dependency(DependencyReferenceKind::NodeRuntime, "./both.js", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./split.js", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./declared.js", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./dir.js", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./wrong.js", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./plain.mjs", 0),
                dependency(DependencyReferenceKind::NodeRuntime, "./missing.js", 0),
            ],
        )],
        &parser_options,
    );
    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.edges.len(), 1);
    assert!(
        projection
            .edges
            .contains(&edge("src/importer.ts", "src/both.js", EdgeKind::Runtime))
    );
    assert_eq!(projection.coverage.ambiguous_references, 2);
    assert_eq!(projection.coverage.unresolved_references, 4);
}

#[test]
fn mixed_node_import_keeps_one_runtime_dependency_and_both_selector_namespaces() {
    let files = vec![
        source("src/importer.ts", Language::TypeScript),
        source("src/target.ts", Language::TypeScript),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let mut file_facts = facts_for(
        &files,
        &[(
            "src/importer.ts",
            vec![dependency(
                DependencyReferenceKind::NodeRuntime,
                "./target",
                0,
            )],
        )],
        &parser_options,
    );
    let importer = &files[0];
    Arc::make_mut(
        file_facts
            .get_mut(&facts::key(importer, &parser_options))
            .unwrap(),
    )
    .interfaces = InterfaceFacts {
        status: InterfaceExtractionStatus::Complete,
        public_surface_status: InterfaceSurfaceStatus::Complete,
        imports: vec![
            InterfaceImportFact {
                specifier: "./target".into(),
                level: 0,
                role: InterfaceImportRole::Import,
                namespace: InterfaceNamespace::Runtime,
                selector: InterfaceSelector {
                    kind: InterfaceSelectorKind::Named,
                    name: "value".into(),
                },
            },
            InterfaceImportFact {
                specifier: "./target".into(),
                level: 0,
                role: InterfaceImportRole::Import,
                namespace: InterfaceNamespace::TypeOnly,
                selector: InterfaceSelector {
                    kind: InterfaceSelectorKind::Named,
                    name: "Shape".into(),
                },
            },
        ],
        ..InterfaceFacts::default()
    };

    let projection = project(&SourceSnapshot::new(files), &file_facts, &parser_options);
    assert_eq!(projection.edges.len(), 1);
    assert_eq!(projection.runtime_edges().count(), 1);
    assert_eq!(projection.interface_edges.len(), 2);
    assert_eq!(projection.interface_coverage.resolved_selectors, 2);
    assert_eq!(
        projection
            .interface_edges
            .iter()
            .map(|(key, edge)| (key.namespace, edge.selectors.len()))
            .collect::<BTreeMap<_, _>>(),
        BTreeMap::from([
            (InterfaceNamespace::Runtime, 1),
            (InterfaceNamespace::TypeOnly, 1),
        ])
    );
}

#[test]
fn resolves_python_sibling_absolute_and_explicit_relative_modules() {
    let files = vec![
        source("pkg/sub/a.py", Language::Python),
        source("pkg/sub/b.py", Language::Python),
        source("pkg/sub/local.pyi", Language::Python),
        source("pkg/tools/__init__.py", Language::Python),
        source("src/lib.rs", Language::Rust),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[(
            "pkg/sub/a.py",
            vec![
                dependency(DependencyReferenceKind::PythonRelative, "b", 1),
                dependency(DependencyReferenceKind::PythonRelative, "tools", 2),
                dependency(DependencyReferenceKind::PythonRelative, "local", 1),
                dependency(DependencyReferenceKind::PythonAbsolute, "b", 0),
                dependency(DependencyReferenceKind::PythonAbsolute, "requests", 0),
                dependency(DependencyReferenceKind::PythonAbsolute, "pkg.nested", 0),
            ],
        )],
        &parser_options,
    );
    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.edges.len(), 3);
    assert_eq!(projection.coverage.resolved_references, 4);
    assert_eq!(projection.coverage.ambiguous_references, 2);
    assert_eq!(projection.coverage.unresolved_references, 0);
    assert_eq!(projection.coverage.external_references, 0);
    assert_eq!(projection.coverage.unsupported_files, 0);
    assert!(
        projection
            .resolution_gaps
            .iter()
            .any(|gap| { gap.specifier == "requests" && gap.kind == ResolutionGapKind::Ambiguous })
    );
    assert!(
        projection.resolution_gaps.iter().any(|gap| {
            gap.specifier == "pkg.nested" && gap.kind == ResolutionGapKind::Ambiguous
        })
    );
}

#[test]
fn reports_python_sibling_file_package_collisions_as_ambiguous() {
    let projection = project_single_dependency(
        vec![
            source("pkg/a.py", Language::Python),
            source("pkg/target.py", Language::Python),
            source("pkg/target/__init__.py", Language::Python),
        ],
        "pkg/a.py",
        DependencyReferenceKind::PythonAbsolute,
        "target",
        0,
    );

    assert!(projection.edges.is_empty());
    assert_eq!(projection.coverage.ambiguous_references, 1);
    assert_eq!(projection.coverage.unresolved_references, 0);
    assert!(
        projection
            .resolution_gaps
            .iter()
            .any(|gap| { gap.specifier == "target" && gap.kind == ResolutionGapKind::Ambiguous })
    );
}

#[test]
fn resolves_conventional_rust_modules_and_keeps_structural_cycles_non_runtime() {
    let files = vec![
        source("src/lib.rs", Language::Rust),
        source("src/api.rs", Language::Rust),
        source("src/api/service.rs", Language::Rust),
        source("src/shared.rs", Language::Rust),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[
            (
                "src/lib.rs",
                vec![
                    dependency(DependencyReferenceKind::RustModule, "api", 0),
                    dependency(DependencyReferenceKind::RustModule, "shared", 0),
                ],
            ),
            (
                "src/api.rs",
                vec![
                    dependency(DependencyReferenceKind::RustModule, "service", 0),
                    dependency(DependencyReferenceKind::RustUse, "crate::shared::Value", 0),
                    dependency(DependencyReferenceKind::RustUse, "self::service::Thing", 0),
                    dependency(DependencyReferenceKind::RustUse, "crate::api::Own", 0),
                    dependency(DependencyReferenceKind::RustUse, "serde::Serialize", 0),
                ],
            ),
            (
                "src/api/service.rs",
                vec![dependency(
                    DependencyReferenceKind::RustUse,
                    "super::Sibling",
                    0,
                )],
            ),
        ],
        &parser_options,
    );

    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.coverage.complete_files, 4);
    assert_eq!(projection.coverage.structural_references, 8);
    assert_eq!(projection.coverage.resolved_references, 7);
    assert_eq!(projection.coverage.external_references, 1);
    assert_eq!(projection.edges.len(), 5);
    assert_eq!(projection.runtime_edges().count(), 0);
    assert_eq!(projection.dependency_edges().count(), 5);
    assert!(projection.edges.contains(&DependencyEdge {
        from: RepoPath::from_protocol("src/lib.rs").unwrap(),
        to: RepoPath::from_protocol("src/api.rs").unwrap(),
        kind: EdgeKind::Structural,
    }));
    assert!(projection.edges.contains(&DependencyEdge {
        from: RepoPath::from_protocol("src/api/service.rs").unwrap(),
        to: RepoPath::from_protocol("src/api.rs").unwrap(),
        kind: EdgeKind::Structural,
    }));
}

#[test]
fn ambiguous_rust_module_file_forms_never_become_an_edge() {
    let projection = project_single_dependency(
        vec![
            source("src/lib.rs", Language::Rust),
            source("src/duplicate.rs", Language::Rust),
            source("src/duplicate/mod.rs", Language::Rust),
        ],
        "src/lib.rs",
        DependencyReferenceKind::RustModule,
        "duplicate",
        0,
    );

    assert!(projection.edges.is_empty());
    assert_eq!(projection.coverage.ambiguous_references, 1);
}

#[test]
fn rust_orphans_and_undeclared_targets_remain_unresolved() {
    let files = vec![
        source("src/lib.rs", Language::Rust),
        source("src/orphan.rs", Language::Rust),
        source("src/target.rs", Language::Rust),
    ];
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let facts = facts_for(
        &files,
        &[
            (
                "src/lib.rs",
                vec![dependency(DependencyReferenceKind::RustModule, "orphan", 0)],
            ),
            (
                "src/orphan.rs",
                vec![dependency(
                    DependencyReferenceKind::RustUse,
                    "crate::target::Value",
                    0,
                )],
            ),
        ],
        &parser_options,
    );

    let projection = project(&SourceSnapshot::new(files), &facts, &parser_options);

    assert_eq!(projection.edges.len(), 1);
    assert_eq!(projection.coverage.resolved_references, 1);
    assert_eq!(projection.coverage.unresolved_references, 1);
    assert!(projection.edges.contains(&DependencyEdge {
        from: RepoPath::from_protocol("src/lib.rs").unwrap(),
        to: RepoPath::from_protocol("src/orphan.rs").unwrap(),
        kind: EdgeKind::Structural,
    }));
}

#[test]
fn custom_rust_roots_are_not_guessed_without_project_context() {
    let projection = project_single_dependency(
        vec![
            source("custom/entry.rs", Language::Rust),
            source("custom/entry/child.rs", Language::Rust),
        ],
        "custom/entry.rs",
        DependencyReferenceKind::RustModule,
        "child",
        0,
    );

    assert!(projection.edges.is_empty());
    assert_eq!(projection.coverage.unresolved_references, 1);
}

#[test]
fn pair_projection_reuses_only_when_target_universe_is_unchanged() {
    let parser_options = serde_json::to_vec(&RuleLimits::default()).unwrap();
    let old_a = source("src/a.ts", Language::TypeScript);
    let new_a = SourceFile::new(
        RepoPath::from_protocol("src/a.ts").unwrap(),
        b"// changed a\n".as_slice(),
        Language::TypeScript,
        "node".into(),
    );
    let b = source("src/b.ts", Language::TypeScript);
    let c = source("src/c.ts", Language::TypeScript);
    let before_files = vec![old_a.clone(), b.clone(), c.clone()];
    let after_files = vec![new_a.clone(), b, c];
    let mut file_facts = facts_for(
        &before_files,
        &[(
            "src/a.ts",
            vec![dependency(DependencyReferenceKind::NodeRuntime, "./b", 0)],
        )],
        &parser_options,
    );
    file_facts.extend(facts_for(
        &after_files,
        &[(
            "src/a.ts",
            vec![dependency(DependencyReferenceKind::NodeRuntime, "./c", 0)],
        )],
        &parser_options,
    ));
    let before = SourceSnapshot::new(before_files);
    let after = SourceSnapshot::new(after_files);
    let (_, incremental) = project_test_pair(&before, &after, &file_facts, &parser_options);
    let full = project(&after, &file_facts, &parser_options);
    assert_projection_eq(&incremental, &full);

    let typescript_target = source("src/target.ts", Language::TypeScript);
    let javascript_target = source("src/target.js", Language::JavaScript);
    let importer = source("src/importer.ts", Language::TypeScript);
    let before_files = vec![importer.clone(), typescript_target.clone()];
    let after_files = vec![importer, typescript_target, javascript_target];
    let file_facts = facts_for(
        &after_files,
        &[(
            "src/importer.ts",
            vec![dependency(
                DependencyReferenceKind::NodeRuntime,
                "./target",
                0,
            )],
        )],
        &parser_options,
    );
    let before = SourceSnapshot::new(before_files);
    let after = SourceSnapshot::new(after_files);
    let (_, projected) = project_test_pair(&before, &after, &file_facts, &parser_options);
    assert!(projected.edges.is_empty());
    assert_eq!(projected.coverage.ambiguous_references, 1);
}

#[test]
fn incremental_projection_requires_stable_topology_and_complete_change_paths() {
    let baseline = SourceSnapshot::new([
        source("src/a.ts", Language::TypeScript),
        source("src/b.py", Language::Python),
    ]);
    let content_only = SourceSnapshot::new([
        SourceFile::new(
            RepoPath::from_protocol("src/a.ts").unwrap(),
            b"// changed\n".as_slice(),
            Language::TypeScript,
            "node".into(),
        ),
        source("src/b.py", Language::Python),
    ]);
    let changed = BTreeSet::from([RepoPath::from_protocol("src/a.ts").unwrap()]);
    assert!(can_incrementally_project(
        &baseline,
        &content_only,
        &changed
    ));
    assert!(!can_incrementally_project(
        &baseline,
        &content_only,
        &BTreeSet::new()
    ));

    let language_changed = SourceSnapshot::new([
        source("src/a.ts", Language::JavaScript),
        source("src/b.py", Language::Python),
    ]);
    assert!(!can_incrementally_project(
        &baseline,
        &language_changed,
        &changed
    ));

    let path_changed = SourceSnapshot::new([
        source("src/a.ts", Language::TypeScript),
        source("src/c.py", Language::Python),
    ]);
    assert!(!can_incrementally_project(
        &baseline,
        &path_changed,
        &changed
    ));
}

fn assert_projection_eq(left: &Projection, right: &Projection) {
    assert_eq!(left.nodes, right.nodes);
    assert_eq!(left.edges, right.edges);
    assert_eq!(left.coverage, right.coverage);
    assert_eq!(left.interface_coverage, right.interface_coverage);
    assert_eq!(
        left.interfaces.keys().collect::<Vec<_>>(),
        right.interfaces.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        left.interface_edges.keys().collect::<Vec<_>>(),
        right.interface_edges.keys().collect::<Vec<_>>()
    );
    for key in left.interface_edges.keys() {
        let left_edge = &left.interface_edges[key];
        let right_edge = &right.interface_edges[key];
        assert_eq!(left_edge.selectors, right_edge.selectors);
        assert_eq!(left_edge.unknown_width, right_edge.unknown_width);
    }
}
