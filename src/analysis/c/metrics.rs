use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::{
    analysis::{
        AnalysisError, C_GRAMMAR_VERSION,
        line_index::LineIndex,
        metric_evidence, parser_evidence,
        tree_walk::{self, WalkEvent},
    },
    cancel::CancelToken,
    identity::hash_domain,
    limits::{MAX_DIAGNOSTICS, RuleLimits},
    model::{RawDiagnostic, Severity},
};

use super::PARSER;

pub(super) fn extract(
    root: Node<'_>,
    source: &[u8],
    lines: &LineIndex,
    limits: &RuleLimits,
    cancel: &CancelToken,
) -> Result<Vec<RawDiagnostic>, AnalysisError> {
    let mut diagnostics = Vec::new();
    let mut entities = BTreeMap::<String, usize>::new();
    tree_walk::walk(root, cancel, |event| {
        let WalkEvent::Enter(node) = event else {
            return Ok(true);
        };
        if node.kind() != "function_definition" {
            return Ok(true);
        }
        let Some(body) = node.child_by_field_name("body") else {
            return Ok(false);
        };
        let (name, parameters) = signature(node, source);
        let digest = hash_domain("c-callable-entity/v1", &[name]);
        let base = hex::encode(&digest[..12]);
        let occurrence = entities.entry(base.clone()).or_default();
        let entity = format!("c:{base}:{occurrence}");
        *occurrence += 1;
        let range = lines.byte_range(node.start_byte(), node.end_byte());
        let (complexity, nesting) = measure(body, cancel)?;
        for (rule, label, actual, limit) in [
            (
                "max-function-lines",
                "function lines",
                range.end.line.saturating_sub(range.start.line) + 1,
                limits.max_function_lines,
            ),
            (
                "max-parameters",
                "function parameters",
                parameters,
                limits.max_parameters,
            ),
            (
                "max-nesting",
                "function nesting",
                nesting,
                limits.max_nesting,
            ),
            (
                "max-cyclomatic-complexity",
                "cyclomatic complexity",
                complexity,
                limits.max_cyclomatic_complexity,
            ),
        ] {
            if actual <= limit {
                continue;
            }
            if diagnostics.len() >= MAX_DIAGNOSTICS {
                return Err(AnalysisError::Parser(
                    "C callable diagnostics exceed the safety limit".into(),
                ));
            }
            let mut evidence =
                metric_evidence(parser_evidence(PARSER, C_GRAMMAR_VERSION), actual, limit);
            evidence.insert(
                "metricSemantics".into(),
                serde_json::json!("opcore.c-metrics.v1"),
            );
            evidence.insert(
                "entityKind".into(),
                serde_json::json!("function_definition"),
            );
            diagnostics.push(RawDiagnostic {
                rule_id: format!("complexity.{rule}"),
                severity: Severity::Warning,
                message: format!("C callable has {actual} {label}; configured maximum is {limit}"),
                range: Some(range),
                entity_key: entity.clone(),
                cause_key: format!("limit:{limit}"),
                evidence,
            });
        }
        Ok(true)
    })?;
    Ok(diagnostics)
}

// Follow only the declared name's spine. A callback's parameter list, or the return type's
// function-pointer parameter list, must never be counted as parameters of this definition.
fn signature<'a>(node: Node<'_>, source: &'a [u8]) -> (&'a [u8], u32) {
    let mut current = node.child_by_field_name("declarator");
    let mut parameters = 0;
    while let Some(declarator) = current {
        if declarator.kind() == "identifier" {
            return (text(declarator, source), parameters);
        }
        if declarator.kind() == "function_declarator" {
            parameters = declarator
                .child_by_field_name("parameters")
                .map_or(0, |list| parameter_count(list, source));
        }
        current = declarator.child_by_field_name("declarator").or_else(|| {
            let mut cursor = declarator.walk();
            declarator
                .named_children(&mut cursor)
                .find(|child| child.kind() == "identifier" || child.kind().ends_with("_declarator"))
        });
    }
    (b"<anonymous>", parameters)
}

fn parameter_count(list: Node<'_>, source: &[u8]) -> u32 {
    let mut cursor = list.walk();
    let parameters = list
        .named_children(&mut cursor)
        .filter(|node| {
            matches!(
                node.kind(),
                "parameter_declaration" | "variadic_parameter" | "identifier"
            )
        })
        .collect::<Vec<_>>();
    if let [parameter] = parameters.as_slice()
        && parameter.kind() == "parameter_declaration"
        && parameter.child_by_field_name("declarator").is_none()
        && parameter
            .child_by_field_name("type")
            .is_some_and(|ty| text(ty, source) == b"void")
    {
        return 0;
    }
    u32::try_from(parameters.len()).unwrap_or(u32::MAX)
}

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a [u8] {
    source
        .get(node.start_byte()..node.end_byte())
        .unwrap_or_default()
}

fn measure(body: Node<'_>, cancel: &CancelToken) -> Result<(u32, u32), AnalysisError> {
    let mut complexity = 1u32;
    let mut nesting = 0u32;
    let mut maximum = 0;
    tree_walk::walk(body, cancel, |event| {
        let node = match event {
            WalkEvent::Enter(node) | WalkEvent::Leave(node) => node,
        };
        if node.kind() == "function_definition" || preprocessor_condition(node) {
            return Ok(false);
        }
        match event {
            WalkEvent::Enter(node) => {
                complexity = complexity.saturating_add(u32::from(is_decision(node)));
                if is_nested(node) {
                    nesting += 1;
                    maximum = maximum.max(nesting);
                }
            }
            WalkEvent::Leave(node) => {
                if is_nested(node) {
                    nesting = nesting.saturating_sub(1);
                }
            }
        }
        Ok(true)
    })?;
    Ok((complexity, maximum))
}

fn preprocessor_condition(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind().starts_with("preproc_")
            && parent
                .child_by_field_name("condition")
                .is_some_and(|condition| condition.id() == node.id())
    })
}

fn is_decision(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "if_statement"
            | "for_statement"
            | "while_statement"
            | "do_statement"
            | "conditional_expression"
    ) || (node.kind() == "case_statement" && node.child_by_field_name("value").is_some())
        || (node.kind() == "binary_expression"
            && node
                .child_by_field_name("operator")
                .is_some_and(|operator| matches!(operator.kind(), "&&" | "||")))
}

fn is_nested(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "if_statement"
            | "for_statement"
            | "while_statement"
            | "do_statement"
            | "switch_statement"
            | "conditional_expression"
    ) && !is_else_if(node)
}

fn is_else_if(node: Node<'_>) -> bool {
    node.kind() == "if_statement"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "else_clause")
}
