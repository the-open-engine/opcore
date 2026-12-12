use super::*;
use crate::{
    path::{MAX_REPOSITORY_PATH_BYTES, RepoPath},
    sense::model::{DependencyEdge, EdgeKind, IntroducedCycle},
};

#[test]
fn graph_output_overflow_is_explicit_and_blocks_even_with_acknowledgments() {
    use crate::sense::export::{GraphEdge, GraphExport};

    let started = Instant::now();
    let mut report = incomplete_report("padding", String::new(), started);
    report.status = SenseStatus::Clean;
    report.after.graph = Some(GraphExport {
        file_paths: Vec::new(),
        edges: Vec::new(),
        files_truncated: false,
        edges_truncated: false,
    });
    let overhead = render_output(&report, true).unwrap().len();
    report.issues[0].message = "x".repeat(MAX_ASSESSMENT_BYTES - overhead - 128);
    let rendered = prepare_output(&mut report, true, started).unwrap();
    assert!(rendered.len() <= MAX_ASSESSMENT_BYTES);
    assert_eq!(report.status, SenseStatus::Clean);

    let path = RepoPath::new(vec![b'x'; MAX_REPOSITORY_PATH_BYTES]).unwrap();
    report.after.graph.as_mut().unwrap().edges.push(GraphEdge {
        source: path.clone(),
        target: path,
        kind: "runtime".into(),
    });
    report.after.runtime_edges = 1;
    assert!(render_output(&report, true).unwrap().len() > MAX_ASSESSMENT_BYTES);
    let rendered = prepare_output(&mut report, true, started).unwrap();
    let emitted: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    assert!(rendered.len() <= MAX_ASSESSMENT_BYTES);
    assert_eq!(emitted["after"]["edgesTruncated"], true);
    assert_eq!(emitted["after"]["runtimeEdges"], 1);
    assert_eq!(emitted["after"]["edges"], serde_json::json!([]));
    assert_eq!(emitted["status"], "incomplete");
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.code == "output_truncated")
    );
    assert!(enforce_report(&report, true, true, true).is_err());
}

#[test]
fn final_json_bytes_are_bounded_after_timings_are_populated() {
    let mut report = incomplete_report("test", "test".into(), Instant::now());
    report.status = SenseStatus::Findings;
    report.issues.clear();
    let path = RepoPath::new(vec![0xff; MAX_REPOSITORY_PATH_BYTES]).unwrap();
    for _ in 0..32 {
        report.introduced_cycles.push(IntroducedCycle {
            member_count: 10,
            members: vec![path.clone(); 10],
            members_truncated: false,
            trigger: DependencyEdge {
                from: path.clone(),
                to: path.clone(),
                kind: EdgeKind::Runtime,
            },
            witness: vec![path.clone(); 10],
            witness_truncated: false,
        });
    }

    let started = Instant::now();
    let rendered = prepare_output(&mut report, true, started).unwrap();
    assert_eq!(report.status, SenseStatus::Incomplete);
    assert!(rendered.len() <= MAX_ASSESSMENT_BYTES);
    let emitted: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(emitted["timing"]["totalUs"], report.timing.total_us);
    assert_eq!(emitted["timing"]["renderUs"], report.timing.render_us);
    assert!(report.introduced_cycles[0].members.is_empty());
}

#[test]
fn irreducible_oversize_is_a_bounded_structured_failure() {
    for json in [false, true] {
        let started = Instant::now();
        let mut report =
            incomplete_report("oversize", "x".repeat(MAX_ASSESSMENT_BYTES + 1), started);
        let rendered = prepare_output(&mut report, json, started).unwrap();

        assert!(rendered.len() <= MAX_ASSESSMENT_BYTES);
        assert_eq!(report.status, SenseStatus::Incomplete);
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].code, "output_too_large");
        if json {
            let emitted: SenseReport = serde_json::from_str(&rendered).unwrap();
            assert_eq!(emitted.status, SenseStatus::Incomplete);
            assert_eq!(emitted.issues[0].code, "output_too_large");
            assert_eq!(emitted.timing.total_us, report.timing.total_us);
            assert_eq!(emitted.timing.render_us, report.timing.render_us);
        } else {
            assert!(rendered.contains("output_too_large"));
        }
    }
}

#[test]
fn human_output_rejects_complete_paths_that_cannot_fit_json() {
    let started = Instant::now();
    let mut report = incomplete_report("limit", "limit".into(), started);
    report.issues[0].paths = (0..2_100)
        .map(|index| {
            let mut bytes = format!("path-{index:04}-").into_bytes();
            bytes.resize(MAX_REPOSITORY_PATH_BYTES, b'x');
            RepoPath::new(bytes).unwrap()
        })
        .collect();

    let rendered = prepare_output(&mut report, false, started).unwrap();
    assert_eq!(report.status, SenseStatus::Incomplete);
    assert_eq!(report.issues.len(), 1);
    assert_eq!(report.issues[0].code, "output_too_large");
    assert!(rendered.contains("output_too_large"));
    assert!(!rendered.contains("complete bounded evidence is available with --json"));
}

#[test]
fn human_issue_paths_only_advertise_complete_json_when_retained() {
    let started = Instant::now();
    let paths = (0..6)
        .map(|index| RepoPath::new(format!("path-{index}.js").into_bytes()).unwrap())
        .collect::<Vec<_>>();
    let mut complete = incomplete_report("complete", "complete".into(), started);
    complete.issues[0].paths = paths.clone();
    let rendered = human_output(&complete);
    assert!(rendered.contains("showing 5 of 6"));
    assert!(rendered.contains("complete bounded evidence is available with --json"));
    complete.issues[0].paths = paths;
    complete.issues[0].paths_truncated = true;
    let rendered = human_output(&complete);
    assert!(rendered.contains(
        "affected: path-0.js, path-1.js, path-2.js, path-3.js, path-4.js (sample truncated)"
    ));
    assert!(!rendered.contains("JSON evidence"));
}
