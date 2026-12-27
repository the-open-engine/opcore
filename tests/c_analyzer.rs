mod support;

use opcore::api::test_support::{
    AnalysisError, CancelToken, DependencyExtractionStatus, FileFacts, FingerprintExtractionStatus,
    InterfaceExtractionStatus, Language, RepoPath, RuleLimits, SourceFile, analyze,
};

fn source(path: &str, bytes: impl AsRef<[u8]>) -> SourceFile {
    SourceFile::new(
        RepoPath::from_protocol(path).unwrap(),
        bytes.as_ref(),
        Language::C,
        if std::path::Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("h"))
        {
            "c:header"
        } else {
            "c:source"
        }
        .into(),
    )
}

fn facts(text: &str, limits: &RuleLimits) -> FileFacts {
    analyze(&source("module.c", text), limits, &CancelToken::new()).unwrap()
}

fn actual(text: &str, rule: &str) -> u64 {
    let limits = RuleLimits {
        max_parameters: 0,
        max_function_lines: 0,
        max_nesting: 0,
        max_cyclomatic_complexity: 0,
        ..RuleLimits::default()
    };
    let result = facts(text, &limits);
    assert!(
        !result.diagnostics.iter().any(|d| d.rule_id == "c.syntax"),
        "{result:?}"
    );
    result
        .diagnostics
        .iter()
        .find(|d| d.rule_id == format!("complexity.{rule}"))
        .map_or(0, |d| d.evidence["actual"].as_u64().unwrap())
}

#[test]
fn parses_sources_headers_and_preprocessor_guards_without_execution() {
    let text = r"#ifndef API_H
#define API_H
#include <stddef.h>
typedef struct Item { int value; struct Item *next; } Item;
union Value { int number; char *text; };
enum Color { RED, GREEN, BLUE };
typedef int (*Callback)(int, int);
static inline int apply(Callback callback, int value) {
#ifdef DEBUG
    return callback(value, 1);
#elif defined(FAST)
    return value;
#else
    return callback(value, 0);
#endif
}
#if VERSION > 1
extern int feature(void);
#endif
#endif
";
    for path in ["api.c", "api.h"] {
        let result = analyze(
            &source(path, text),
            &RuleLimits::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(result.diagnostics.is_empty(), "{result:?}");
        assert_eq!(result.parser, "tree-sitter-c");
        assert_eq!(result.parser_version, "0.24.2");
        assert_eq!(
            result.dependencies.status,
            DependencyExtractionStatus::Unsupported
        );
        assert_eq!(
            result.interfaces.status,
            InterfaceExtractionStatus::Unsupported
        );
        assert_eq!(
            result.region_fingerprints.status,
            FingerprintExtractionStatus::Complete
        );
    }
}

#[test]
fn counts_void_variadic_callback_and_returned_function_pointer_parameters() {
    for (text, expected) in [
        ("int f(void) { return 0; }\n", 0),
        ("int f() { return 0; }\n", 0),
        ("int f(int a, ...) { return a; }\n", 2),
        ("int f(void *pointer) { return pointer != 0; }\n", 1),
        (
            "int f(int (*callback)(int, int), int x) { return callback(x, x); }\n",
            2,
        ),
        ("int (*factory(int a))(int x, int y) { return 0; }\n", 1),
        ("static inline int *f(int a[3], int b) { return 0; }\n", 2),
        ("int f(void /* empty */) { return 0; }\n", 0),
        ("int f(a, b) int a; int b; { return a + b; }\n", 2),
    ] {
        assert_eq!(actual(text, "max-parameters"), expected, "{text}");
    }
}

#[test]
fn counts_each_decision_and_else_if_without_extra_nesting() {
    for (body, expected) in [
        ("return 0;", 1),
        (
            "\n#if ENABLED && OTHER || FALLBACK\nif (x) return 1;\n#endif\nreturn 0;",
            2,
        ),
        (
            "if (x) return 1; else if (x > 1) return 2; else return 0;",
            3,
        ),
        ("for (;;) break; while (x) break; do { x--; } while (x);", 4),
        (
            "switch (x) { case 1: break; case 2: break; default: break; }",
            3,
        ),
        ("return x && x || x ? 1 : 0;", 4),
    ] {
        let text = format!("int f(int x) {{ {body} }}\n");
        assert_eq!(
            actual(&text, "max-cyclomatic-complexity"),
            expected,
            "{text}"
        );
    }
    assert_eq!(
        actual(
            "int f(int x) { if (x) return 1; else if (x) return 2; return 0; }\n",
            "max-nesting"
        ),
        1
    );
    assert_eq!(
        actual(
            "void f(int x) { if (x) { for (;;) { while (x) { break; } } } }\n",
            "max-nesting"
        ),
        3
    );
    assert_eq!(
        actual("int f(void) {\n return 1;\n}\n", "max-function-lines"),
        3
    );
}

#[test]
fn rejects_syntax_errors_and_suppresses_recovered_fingerprints() {
    for text in [
        "int f(void) {\n",
        "int f(void) { return 1 }\n",
        "int = ;\n",
        "struct Broken { int value }\n",
        "int f( { return 0; }\n",
    ] {
        let result = facts(text, &RuleLimits::default());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.rule_id == "c.syntax" && d.range.is_some()),
            "{text}: {result:?}"
        );
        support::assert_fingerprints_parser_failed(&result);
    }
    let result = analyze(
        &source("bad.h", b"int \xff;\n"),
        &RuleLimits::default(),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.cause_key == "invalid_utf8")
    );
}

#[test]
fn respects_hygiene_limits_and_maps_bom_crlf_positions() {
    let limits = RuleLimits {
        max_file_lines: 1,
        max_line_bytes: 12,
        ..RuleLimits::default()
    };
    let result = facts("int f(void) {  \n    return 0;\n}\n", &limits);
    for rule in ["hygiene.max-file-lines", "hygiene.max-line-bytes"] {
        assert!(
            result.diagnostics.iter().any(|d| d.rule_id == rule),
            "{rule}: {result:?}"
        );
    }
    let result = analyze(
        &source("bom.h", b"\xef\xbb\xbfint f(void) {\r\n return 1\r\n}\r\n"),
        &RuleLimits::default(),
        &CancelToken::new(),
    )
    .unwrap();
    let range = result
        .diagnostics
        .iter()
        .find(|d| d.rule_id == "c.syntax")
        .unwrap()
        .range
        .unwrap();
    assert!(range.start.byte >= 3);
    assert!(range.start.line >= 2);
}

#[test]
fn bounds_deep_inputs_and_honors_cancellation_and_modes() {
    for expression in [
        format!("{}1{}", "(".repeat(300), ")".repeat(300)),
        format!("{}1", "!\n".repeat(300)),
        format!("1{}", "+\n1".repeat(300)),
        format!("x{}", "->x\n".repeat(300)),
    ] {
        let file = source(
            "deep.c",
            format!("int f(void) {{ return {expression}; }}\n"),
        );
        assert!(matches!(
            analyze(&file, &RuleLimits::default(), &CancelToken::new()),
            Err(AnalysisError::Unsupported(_))
        ));
    }
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(matches!(
        analyze(&source("a.c", ""), &RuleLimits::default(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let mut file = source("a.c", "int x;\n");
    file.language_mode = "c:unknown".into();
    assert!(matches!(
        analyze(&file, &RuleLimits::default(), &CancelToken::new()),
        Err(AnalysisError::Unsupported(_))
    ));
    let harmless = format!(
        "/* {} */\nconst char *x = \"{}\";\n",
        "!".repeat(1000),
        "(".repeat(1000)
    );
    assert!(
        !facts(&harmless, &RuleLimits::default())
            .diagnostics
            .iter()
            .any(|d| d.rule_id == "c.syntax")
    );
}

#[test]
fn token_fingerprints_ignore_comments_and_spacing_but_preserve_values() {
    let original = "int calculate(int value) { int total = value + 1; total *= 2; total -= 3; total += 4; total *= 5; total -= 6; total += 7; total *= 8; total -= 9; total += 10; return total; }\n";
    let formatted = original
        .replace("int total", "/* note */\nint  total")
        .replace("; ", ";\n");
    let first = facts(original, &RuleLimits::default()).region_fingerprints;
    let second = facts(&formatted, &RuleLimits::default()).region_fingerprints;
    assert!(!first.anchors.is_empty());
    assert_eq!(first.anchors, second.anchors);
    assert_ne!(
        first.anchors,
        facts(&original.replace("+ 1", "+ 9"), &RuleLimits::default())
            .region_fingerprints
            .anchors
    );
}

#[test]
fn diagnostic_overflow_fails_instead_of_reporting_unsupported_clean_coverage() {
    let limits = RuleLimits {
        max_function_lines: 0,
        max_parameters: 0,
        max_nesting: 0,
        max_cyclomatic_complexity: 0,
        ..RuleLimits::default()
    };
    let file = source(
        "many.c",
        "int f(int x) { if (x) return 1; return 0; }\n".repeat(2_501),
    );
    assert!(
        matches!(analyze(&file, &limits, &CancelToken::new()), Err(AnalysisError::Parser(reason)) if reason.contains("diagnostics exceed"))
    );
}
