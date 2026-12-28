use crate::{
    analysis::{
        AnalysisError, C_GRAMMAR_VERSION, InvalidUtf8Diagnostic, invalid_utf8_diagnostic,
        line_index::LineIndex,
        parser_evidence, parser_failure_facts, source_without_utf8_bom,
        tree_walk::{self, WalkEvent},
    },
    cancel::CancelToken,
    limits::RuleLimits,
    model::{FileFacts, Language, RawDiagnostic, Severity, SourceFile},
};

mod input;
mod interfaces;
mod metrics;

const PARSER: &str = "tree-sitter-c";

pub(crate) fn analyze(
    file: &SourceFile,
    limits: &RuleLimits,
    cancel: &CancelToken,
) -> Result<FileFacts, AnalysisError> {
    tree_walk::check_cancel(cancel)?;
    validate_mode(file)?;
    let (source, byte_base) = source_without_utf8_bom(&file.bytes);
    let lines = LineIndex::new(source, byte_base);
    if let Some(failure) = invalid_utf8_facts(source, &lines) {
        return Ok(failure);
    }
    input::scan(source, cancel)?;
    let tree = input::parse(source, cancel)?;
    if let Some(diagnostic) = syntax_error(tree.root_node(), source, &lines, cancel)? {
        return Ok(parser_failure_facts(
            PARSER,
            C_GRAMMAR_VERSION,
            vec![diagnostic],
        ));
    }
    let diagnostics = metrics::extract(tree.root_node(), source, &lines, limits, cancel)?;
    let mut facts = semantic_facts(
        tree.root_node(),
        source,
        &lines,
        file.language_mode == "c:header",
        cancel,
    )?;
    facts.diagnostics = diagnostics;
    Ok(facts)
}

fn semantic_facts(
    root: tree_sitter::Node<'_>,
    source: &[u8],
    lines: &LineIndex,
    header: bool,
    cancel: &CancelToken,
) -> Result<FileFacts, AnalysisError> {
    let (dependencies, interfaces) = interfaces::extract(root, source, header, cancel)?;
    Ok(FileFacts {
        parser: PARSER.into(),
        parser_version: C_GRAMMAR_VERSION.into(),
        dependencies,
        interfaces,
        region_fingerprints: input::regions(root, source, lines, cancel)?,
        ..FileFacts::default()
    })
}

fn invalid_utf8_facts(source: &[u8], lines: &LineIndex) -> Option<FileFacts> {
    let error = std::str::from_utf8(source).err()?;
    Some(parser_failure_facts(
        PARSER,
        C_GRAMMAR_VERSION,
        vec![invalid_utf8_diagnostic(InvalidUtf8Diagnostic {
            language: "C",
            rule_id: "c.syntax",
            source,
            lines,
            error,
            evidence: parser_evidence(PARSER, C_GRAMMAR_VERSION),
        })],
    ))
}

fn validate_mode(file: &SourceFile) -> Result<(), AnalysisError> {
    if file.language != Language::C
        || !matches!(file.language_mode.as_str(), "c:source" | "c:header")
    {
        return Err(AnalysisError::Unsupported(format!(
            "unsupported C language mode '{}'",
            file.language_mode
        )));
    }
    Ok(())
}

fn syntax_error(
    root: tree_sitter::Node<'_>,
    source: &[u8],
    lines: &LineIndex,
    cancel: &CancelToken,
) -> Result<Option<RawDiagnostic>, AnalysisError> {
    let mut diagnostic = None;
    tree_walk::walk(root, cancel, |event| {
        let WalkEvent::Enter(node) = event else {
            return Ok(true);
        };
        if diagnostic.is_some() {
            return Ok(false);
        }
        if node.is_error() || node.is_missing() {
            let kind = if node.is_missing() {
                "missing"
            } else {
                "syntax"
            };
            let mut evidence = parser_evidence(PARSER, C_GRAMMAR_VERSION);
            evidence.insert("nodeKind".into(), serde_json::json!(node.kind()));
            evidence.insert("errorKind".into(), serde_json::json!(kind));
            diagnostic = Some(RawDiagnostic {
                rule_id: "c.syntax".into(),
                severity: Severity::Error,
                message: format!("Invalid C syntax near {}", node.kind()),
                range: Some(lines.byte_range(node.start_byte(), node.end_byte())),
                entity_key: format!(
                    "syntax:{kind}:{}",
                    super::line_anchor(source, node.start_byte())
                ),
                cause_key: format!("parser:{C_GRAMMAR_VERSION}:{kind}"),
                evidence,
            });
            return Ok(false);
        }
        Ok(node.has_error())
    })?;
    Ok(diagnostic)
}
