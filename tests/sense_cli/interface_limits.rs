use super::*;

#[test]
fn introduced_module_surface_blocks_with_effective_policy_and_coverage() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let cache = temp.path().join("cache");
    let exports = |count: usize| {
        (0..count).fold(String::new(), |mut source, index| {
            writeln!(source, "export const value_{index:02} = {index};").unwrap();
            source
        })
    };
    initialize(&repo, &[("src/api.ts", &exports(20))]);

    fs::write(repo.join("src/api.ts"), exports(21)).unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"rules":{"sense.interface.module_exports":{"severity":"error"}}}"#,
    )
    .unwrap();
    let report = blocking_sense(&repo, &cache);
    assert_eq!(report["status"], "findings");
    assert_eq!(report["interfaceFindings"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["interfaceFindings"][0]["code"],
        "sense.interface.module_exports"
    );
    assert_eq!(report["interfaceFindings"][0]["before"], 20);
    assert_eq!(report["interfaceFindings"][0]["after"], 21);
    assert_eq!(report["interfaceFindings"][0]["basis"], "confirmed");
    assert_eq!(report["effectivePolicy"]["maxModuleExports"], 20);
    assert_eq!(report["effectivePolicy"]["minimumCallableTokens"], 48);
    assert_eq!(report["after"]["interfaceCoverage"]["completeFiles"], 1);
    assert_eq!(
        report["after"]["interfaceCoverage"]["completePublicSurfaces"],
        1
    );
    assert!(sense(&repo, &cache, true).status.success());

    git(&repo, &["add", "src/api.ts"]);
    git(&repo, &["commit", "-qm", "accept broad surface"]);
    let baseline_debt = sense(&repo, &cache, false);
    assert!(baseline_debt.status.success());
    assert_eq!(json(&baseline_debt)["status"], "clean");
}

#[test]
fn confirmed_module_export_lower_bound_blocks_under_partial_surface_coverage() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let cache = temp.path().join("cache");
    let exports = |count: usize| {
        (0..count).fold(String::new(), |mut source, index| {
            writeln!(source, "export const value_{index:02} = {index};").unwrap();
            source
        })
    };
    initialize(
        &repo,
        &[
            ("src/api.ts", &exports(20)),
            ("src/more.ts", "export const more = 1;\n"),
        ],
    );

    fs::write(
        repo.join("src/api.ts"),
        format!("{}export * from './more';\n", exports(21)),
    )
    .unwrap();
    fs::write(
        repo.join(".opcore.json"),
        r#"{"schemaVersion":1,"rules":{"sense.interface.module_exports":{"severity":"error"}}}"#,
    )
    .unwrap();
    let report = blocking_sense(&repo, &cache);
    assert_eq!(report["status"], "partial");
    assert_eq!(
        report["after"]["interfaceCoverage"]["partialPublicSurfaces"],
        1
    );
    assert_eq!(
        report["interfaceFindings"][0]["code"],
        "sense.interface.module_exports"
    );
    assert_eq!(report["interfaceFindings"][0]["before"], 20);
    assert_eq!(report["interfaceFindings"][0]["after"], 21);
}
