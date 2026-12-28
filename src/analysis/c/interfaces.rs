//! Syntactic C interfaces and include facts, without preprocessing or execution.
use tree_sitter::Node;

use crate::{
    analysis::{
        AnalysisError, sort_and_dedup,
        tree_walk::{self, WalkEvent},
    },
    cancel::CancelToken,
    identity::hash_domain,
    limits::{MAX_DEPENDENCY_FACTS_PER_FILE, MAX_INTERFACE_FACTS_PER_FILE},
    model::{
        DependencyExtractionStatus, DependencyFacts, DependencyReference, DependencyReferenceKind,
        InterfaceDeclarationKind, InterfaceExportFact, InterfaceExportNamespace,
        InterfaceExportOrigin, InterfaceExtractionStatus, InterfaceFacts, InterfaceShapeFact,
        InterfaceShapeKind, InterfaceSurfaceStatus,
    },
};

pub(super) fn extract(
    root: Node<'_>,
    source: &[u8],
    header: bool,
    cancel: &CancelToken,
) -> Result<(DependencyFacts, InterfaceFacts), AnalysisError> {
    let mut collector = Collector {
        dependencies: DependencyFacts {
            status: DependencyExtractionStatus::Complete,
            references: Vec::new(),
        },
        interfaces: InterfaceFacts {
            status: InterfaceExtractionStatus::Complete,
            public_surface_status: InterfaceSurfaceStatus::Complete,
            ..InterfaceFacts::default()
        },
    };
    collector.collect_dependencies(root, source, cancel)?;
    if header {
        walk_nodes(root, cancel, |node| {
            collector.visit_header(node, root, source, cancel)
        })?;
    }
    sort_and_dedup(&mut collector.dependencies.references);
    sort_and_dedup(&mut collector.interfaces.exports);
    sort_and_dedup(&mut collector.interfaces.shapes);
    Ok((collector.dependencies, collector.interfaces))
}

struct Collector {
    dependencies: DependencyFacts,
    interfaces: InterfaceFacts,
}

impl Collector {
    fn visit_conditional(&mut self, node: Node<'_>, root: Node<'_>, source: &[u8]) -> bool {
        if include_guard(node, root, source) {
            return true;
        }
        self.partial_interface();
        false
    }

    fn visit_header(
        &mut self,
        node: Node<'_>,
        root: Node<'_>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<bool, AnalysisError> {
        match node.kind() {
            "preproc_if" | "preproc_ifdef" => Ok(self.visit_conditional(node, root, source)),
            "preproc_call" | "expression_statement" => {
                if text(node, source).trim() != "#pragma once" {
                    self.partial_interface();
                }
                Ok(false)
            }
            "declaration" | "type_definition" => {
                self.declaration(node, source, cancel)?;
                Ok(false)
            }
            "struct_specifier" | "union_specifier" | "enum_specifier" => {
                self.shape_tree(node, None, source, cancel)?;
                Ok(false)
            }
            "function_definition" | "preproc_def" | "preproc_function_def" => Ok(false),
            _ => Ok(true),
        }
    }

    fn collect_dependencies(
        &mut self,
        root: Node<'_>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), AnalysisError> {
        walk_nodes(root, cancel, |node| match node.kind() {
            "preproc_include" => {
                self.include(node, source);
                Ok(false)
            }
            "preproc_if" | "preproc_ifdef" => {
                if include_guard(node, root, source) {
                    return Ok(true);
                }
                self.dependency(
                    DependencyReferenceKind::CUnsupportedInclude,
                    "conditional_preprocessor".into(),
                );
                Ok(false)
            }
            "preproc_call" => {
                if text(node, source).trim() != "#pragma once" {
                    self.dependency(
                        DependencyReferenceKind::CUnsupportedInclude,
                        "preprocessor_directive".into(),
                    );
                }
                Ok(false)
            }
            "preproc_def" | "preproc_function_def" => Ok(false),
            _ => Ok(true),
        })
    }

    fn dependency(&mut self, kind: DependencyReferenceKind, specifier: String) {
        if self.dependencies.references.len() >= MAX_DEPENDENCY_FACTS_PER_FILE {
            self.dependencies.status = DependencyExtractionStatus::Truncated;
        } else {
            self.dependencies.references.push(DependencyReference {
                kind,
                specifier,
                level: 0,
            });
        }
    }

    fn include(&mut self, node: Node<'_>, source: &[u8]) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let raw = text(path, source);
        let (kind, value) = match path.kind() {
            "string_literal" if !raw.contains('\\') && !raw.contains('\n') => (
                DependencyReferenceKind::CInclude,
                raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')),
            ),
            "system_lib_string" => (
                DependencyReferenceKind::CSystemInclude,
                raw.strip_prefix('<').and_then(|s| s.strip_suffix('>')),
            ),
            _ => (DependencyReferenceKind::CUnsupportedInclude, None),
        };
        self.dependency(kind, value.unwrap_or("macro_or_nonliteral_include").into());
    }

    fn partial_interface(&mut self) {
        if self.interfaces.status != InterfaceExtractionStatus::Truncated {
            self.interfaces.status = InterfaceExtractionStatus::Partial;
            self.interfaces.public_surface_status = InterfaceSurfaceStatus::Partial;
        }
        self.interfaces.gaps.unsupported_patterns =
            self.interfaces.gaps.unsupported_patterns.saturating_add(1);
    }

    fn reserve_interface(&mut self) -> bool {
        if self.interfaces.exports.len() + self.interfaces.shapes.len()
            < MAX_INTERFACE_FACTS_PER_FILE
        {
            return true;
        }
        self.interfaces.status = InterfaceExtractionStatus::Truncated;
        self.interfaces.public_surface_status = InterfaceSurfaceStatus::Truncated;
        false
    }

    fn export(
        &mut self,
        name: &str,
        kind: InterfaceDeclarationKind,
        namespace: InterfaceExportNamespace,
    ) {
        if self.reserve_interface() {
            self.interfaces.exports.push(InterfaceExportFact {
                exported_name: name.into(),
                namespace,
                origin: InterfaceExportOrigin::Local,
                declaration_kind: kind,
            });
        }
    }

    fn declaration(
        &mut self,
        node: Node<'_>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), AnalysisError> {
        let mut cursor = node.walk();
        let is_static = node
            .named_children(&mut cursor)
            .any(|n| n.kind() == "storage_class_specifier" && text(n, source) == "static");
        if is_static {
            return self.declaration_shapes(node, None, source, cancel);
        }
        let is_extern = node
            .named_children(&mut cursor)
            .any(|n| n.kind() == "storage_class_specifier" && text(n, source) == "extern");
        let typedef = node.kind() == "type_definition";
        let mut alias = None;
        for declarator in node.children_by_field_name("declarator", &mut cursor) {
            let (name, function) = declarator_name(declarator, source);
            let Some(name) = name else {
                self.partial_interface();
                continue;
            };
            if typedef {
                self.export(
                    name,
                    InterfaceDeclarationKind::TypeAlias,
                    InterfaceExportNamespace::TypeOnly,
                );
                alias = alias.or(Some(name));
            } else if function {
                self.export(
                    name,
                    InterfaceDeclarationKind::Function,
                    InterfaceExportNamespace::Value,
                );
            } else if is_extern {
                self.export(
                    name,
                    InterfaceDeclarationKind::Variable,
                    InterfaceExportNamespace::Value,
                );
            }
        }
        self.declaration_shapes(node, alias, source, cancel)
    }

    fn declaration_shapes(
        &mut self,
        node: Node<'_>,
        alias: Option<&str>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), AnalysisError> {
        if let Some(ty) = node.child_by_field_name("type") {
            self.shape_tree(ty, alias, source, cancel)?;
        }
        Ok(())
    }

    // C member declarations do not introduce a tag scope. Walk their type definitions
    // iteratively, but retain prototype/block boundaries and conditional coverage gaps.
    fn shape_tree(
        &mut self,
        root: Node<'_>,
        alias: Option<&str>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), AnalysisError> {
        walk_nodes(root, cancel, |node| {
            match node.kind() {
                "parameter_list" | "compound_statement" => return Ok(false),
                "preproc_if" | "preproc_ifdef" => {
                    self.partial_interface();
                    return Ok(false);
                }
                _ => {}
            }
            let alias = if node == root { alias } else { None };
            self.shape(node, alias, source, cancel)?;
            Ok(true)
        })
    }

    fn shape(
        &mut self,
        node: Node<'_>,
        alias: Option<&str>,
        source: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), AnalysisError> {
        let Some((prefix, kind, shape_kind)) = shape_kind(node.kind()) else {
            return Ok(());
        };
        let Some(body) = node.child_by_field_name("body") else {
            return Ok(());
        };
        let tag = node
            .child_by_field_name("name")
            .map(|name| format!("{prefix} {}", text(name, source)));
        if let Some(tag) = &tag {
            self.export(tag, kind, InterfaceExportNamespace::TypeOnly);
        }
        let Some(name) = tag.as_deref().or(alias) else {
            return Ok(());
        };
        let mut members = 0;
        let mut tokens = Vec::new();
        walk_nodes(body, cancel, |child| {
            if child.kind().starts_with("preproc_") {
                self.partial_interface();
            }
            if child.parent() == Some(body) {
                if child.kind() == "enumerator" {
                    members += 1;
                }
                if child.kind() == "field_declaration" {
                    let mut cursor = child.walk();
                    members += child
                        .children_by_field_name("declarator", &mut cursor)
                        .count()
                        .max(1);
                }
            }
            if child.kind() == "comment" {
                return Ok(false);
            }
            if child.child_count() == 0 {
                let bytes = text(child, source).as_bytes();
                tokens.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
                tokens.extend_from_slice(bytes);
            }
            Ok(true)
        })?;
        if self.reserve_interface() {
            self.interfaces.shapes.push(InterfaceShapeFact {
                exported_name: name.into(),
                kind: shape_kind,
                member_count: members,
                fingerprint: hex::encode(hash_domain("c-interface-shape/v1", &[&tokens])),
            });
        }
        Ok(())
    }
}

// Keep event filtering in one adapter so every C fact pass shares cancellation and
// traversal semantics while its visitor only handles entered nodes.
fn walk_nodes<'tree>(
    root: Node<'tree>,
    cancel: &CancelToken,
    mut visitor: impl FnMut(Node<'tree>) -> Result<bool, AnalysisError>,
) -> Result<(), AnalysisError> {
    tree_walk::walk(root, cancel, |event| match event {
        WalkEvent::Enter(node) => visitor(node),
        WalkEvent::Leave(_) => Ok(true),
    })
}

fn shape_kind(kind: &str) -> Option<(&'static str, InterfaceDeclarationKind, InterfaceShapeKind)> {
    match kind {
        "struct_specifier" => Some((
            "struct",
            InterfaceDeclarationKind::Struct,
            InterfaceShapeKind::Struct,
        )),
        "union_specifier" => Some((
            "union",
            InterfaceDeclarationKind::Struct,
            InterfaceShapeKind::Union,
        )),
        "enum_specifier" => Some((
            "enum",
            InterfaceDeclarationKind::Enum,
            InterfaceShapeKind::Enum,
        )),
        _ => None,
    }
}

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}

// The innermost operator on the declarator spine determines whether this is a function
// or a function-pointer object. Parameter declarations are never traversed.
fn declarator_name<'a>(mut node: Node<'_>, source: &'a [u8]) -> (Option<&'a str>, bool) {
    let mut function = false;
    loop {
        match node.kind() {
            "identifier" | "type_identifier" | "field_identifier" => {
                return (Some(text(node, source)), function);
            }
            "function_declarator" => function = true,
            "pointer_declarator" | "array_declarator" => function = false,
            _ => {}
        }
        let next = node.child_by_field_name("declarator").or_else(|| {
            let mut cursor = node.walk();
            node.named_children(&mut cursor).find(|n| {
                n.kind().ends_with("_declarator")
                    || matches!(n.kind(), "identifier" | "type_identifier")
            })
        });
        let Some(next) = next else {
            return (None, false);
        };
        node = next;
    }
}

// Recognize only a conventional whole-file #ifndef / #define guard with no alternative.
fn include_guard(node: Node<'_>, root: Node<'_>, source: &[u8]) -> bool {
    if node.kind() != "preproc_ifdef"
        || node.parent() != Some(root)
        || node.child_by_field_name("alternative").is_some()
        || !text(node, source).starts_with("#ifndef")
    {
        return false;
    }
    let mut cursor = root.walk();
    if root
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .count()
        != 1
    {
        return false;
    }
    let Some(name) = node.child_by_field_name("name") else {
        return false;
    };
    let mut cursor = node.walk();
    let definition = node
        .named_children(&mut cursor)
        .find(|n| *n != name && n.kind() != "comment");
    definition.is_some_and(|definition| {
        definition.kind() == "preproc_def"
            && definition
                .child_by_field_name("name")
                .is_some_and(|defined| text(defined, source) == text(name, source))
    })
}
