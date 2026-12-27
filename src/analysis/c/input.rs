use std::ops::ControlFlow;

use tree_sitter::{ParseOptions, Parser, Point, Tree};

use crate::{
    analysis::{AnalysisError, dedup::FingerprintToken, line_index::LineIndex, tree_walk},
    cancel::CancelToken,
    limits::MAX_STRUCTURAL_DEPTH,
};

pub(super) fn parse(source: &[u8], cancel: &CancelToken) -> Result<Tree, AnalysisError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_c::LANGUAGE.into())
        .map_err(|error| AnalysisError::Parser(error.to_string()))?;
    let mut input = |offset: usize, _: Point| source.get(offset..).unwrap_or_default();
    let mut progress = |_: &tree_sitter::ParseState| {
        if cancel.is_cancelled() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let options = ParseOptions::new().progress_callback(&mut progress);
    let tree = parser.parse_with_options(&mut input, None, Some(options));
    tree_walk::check_cancel(cancel)?;
    tree.ok_or_else(|| AnalysisError::Parser("C parser returned no tree".into()))
}

// Preserve opaque preprocessing directives exactly. In particular, whitespace between a macro
// name and `(` distinguishes object-like from function-like definitions. Ordinary C tokens use
// parser boundaries, so numeric exponents, literal prefixes, and escaped comments stay intact.
pub(super) fn regions(
    root: tree_sitter::Node<'_>,
    source: &[u8],
    lines: &LineIndex,
    cancel: &CancelToken,
) -> Result<crate::model::RegionFingerprintFacts, AnalysisError> {
    let mut tokens = Vec::new();
    tree_walk::walk(root, cancel, |event| {
        let tree_walk::WalkEvent::Enter(node) = event else {
            return Ok(true);
        };
        if node.kind() == "comment" {
            return Ok(false);
        }
        let opaque = matches!(
            node.kind(),
            "string_literal"
                | "char_literal"
                | "number_literal"
                | "system_lib_string"
                | "preproc_def"
                | "preproc_function_def"
                | "preproc_call"
                | "preproc_include"
        );
        if !opaque && node.child_count() != 0 {
            return Ok(true);
        }
        if node.end_byte() == node.start_byte() {
            return Ok(false);
        }
        tokens.push(FingerprintToken {
            tag: if opaque { 2 } else { 1 },
            text: source
                .get(node.start_byte()..node.end_byte())
                .unwrap_or_default(),
            counted: true,
            line: lines.position(node.start_byte()).line,
            start_byte: lines.position(node.start_byte()).byte,
            end_byte: lines.position(node.end_byte()).byte,
        });
        Ok(false)
    })?;
    Ok(crate::analysis::dedup::region_fingerprints("c", tokens))
}

// Lexical preflight is independent of parser recursion. Comments and literal contents never
// consume structural budget; expression chains retain their budget across physical newlines.
pub(super) fn scan(source: &[u8], cancel: &CancelToken) -> Result<(), AnalysisError> {
    let mut structure = Structure::default();
    let mut index = 0;
    let mut directive = None;
    while index < source.len() {
        tree_walk::check_cancel(cancel)?;
        let start = index;
        let byte = source[index];
        if let Some(width) = line_splice(&source[index..]) {
            index += width;
            continue;
        }
        if byte.is_ascii_whitespace() {
            index += 1;
            if byte == b'\n' {
                directive = None;
            }
            continue;
        }
        if let Some(end) = comment_end(source, index) {
            index = end;
            continue;
        }
        index = consume_token(source, start, &mut structure, &mut directive)?;
    }
    Ok(())
}

fn consume_token(
    source: &[u8],
    start: usize,
    structure: &mut Structure,
    directive: &mut Option<Structure>,
) -> Result<usize, AnalysisError> {
    let byte = source[start];
    let mut index = start;
    if matches!(byte, b'\'' | b'"') {
        index = quoted_end(source, index, byte);
    } else if identifier_byte(byte) {
        index += 1;
        while source.get(index).is_some_and(|b| identifier_byte(*b)) {
            index += 1;
        }
    } else {
        index += operator_width(&source[index..]);
        if byte == b'#' && directive.is_none() {
            *directive = Some(Structure::default());
        }
        directive
            .as_mut()
            .unwrap_or(structure)
            .token(&source[start..index])?;
    }
    Ok(index)
}

fn line_splice(source: &[u8]) -> Option<usize> {
    if source.starts_with(b"\\\n") {
        Some(2)
    } else if source.starts_with(b"\\\r\n") {
        Some(3)
    } else {
        None
    }
}

fn line_comment_end(source: &[u8], mut index: usize) -> usize {
    while let Some(byte) = source.get(index) {
        if let Some(width) = line_splice(&source[index..]) {
            index += width;
        } else if *byte == b'\n' {
            break;
        } else {
            index += 1;
        }
    }
    index
}

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

fn comment_end(source: &[u8], index: usize) -> Option<usize> {
    if source[index..].starts_with(b"//") {
        Some(line_comment_end(source, index + 2))
    } else if source[index..].starts_with(b"/*") {
        Some(
            source[index + 2..]
                .windows(2)
                .position(|pair| pair == b"*/")
                .map_or(source.len(), |offset| index + offset + 4),
        )
    } else {
        None
    }
}

fn quoted_end(source: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while let Some(byte) = source.get(index) {
        index += 1;
        if *byte == quote {
            break;
        }
        if *byte == b'\\' {
            index = (index + 1).min(source.len());
        }
    }
    index
}

fn operator_width(source: &[u8]) -> usize {
    for operator in [
        b"<<=".as_slice(),
        b">>=",
        b"...",
        b"->",
        b"++",
        b"--",
        b"<<",
        b">>",
        b"<=",
        b">=",
        b"==",
        b"!=",
        b"&&",
        b"||",
        b"*=",
        b"/=",
        b"%=",
        b"+=",
        b"-=",
        b"&=",
        b"^=",
        b"|=",
        b"##",
    ] {
        if source.starts_with(operator) {
            return operator.len();
        }
    }
    1
}

#[derive(Default)]
struct Structure {
    depth: usize,
    chain: usize,
    braces: Vec<usize>,
    root_initializer: bool,
}

impl Structure {
    fn token(&mut self, token: &[u8]) -> Result<(), AnalysisError> {
        match token {
            b"(" | b"[" => {
                self.depth += 1;
                self.chain += 1;
            }
            b")" | b"]" => self.depth = self.depth.saturating_sub(1),
            b"{" => {
                self.depth += 1;
                self.braces.push(self.chain);
                self.chain = 0;
            }
            b"}" => self.close_brace(),
            b";" | b"," => self.boundary(token),
            _ => self.operator(token),
        }
        if self.depth > MAX_STRUCTURAL_DEPTH || self.chain > MAX_STRUCTURAL_DEPTH {
            return Err(AnalysisError::Unsupported(format!(
                "C source structural depth exceeds the {MAX_STRUCTURAL_DEPTH}-level safety limit"
            )));
        }
        Ok(())
    }

    fn close_brace(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        self.chain = self.braces.pop().unwrap_or(0);
        // Completed top-level functions/record declarations are independent statements. Keep
        // the enclosing budget for compound literals in an initializer expression.
        if self.depth == 0 && !self.root_initializer {
            self.chain = 0;
        }
    }

    fn boundary(&mut self, token: &[u8]) {
        self.chain = 0;
        if token == b";" && self.depth == 0 {
            self.root_initializer = false;
        }
    }

    fn operator(&mut self, token: &[u8]) {
        self.chain += 1;
        self.root_initializer |= token == b"=" && self.depth == 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[test]
    fn preflight_bounds_macros_and_chains_inside_guards() {
        for source in [
            format!("#define F {}1\n", "!".repeat(300)),
            format!(
                "#ifdef GUARD\nint f(void) {{ return {}1; }}\n#endif\n",
                "!\n".repeat(300)
            ),
            format!("#define F \\\n {}1\n", "!".repeat(300)),
        ] {
            assert!(matches!(
                scan(source.as_bytes(), &CancelToken::new()),
                Err(AnalysisError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn macro_spacing_is_not_normalized_into_a_different_definition() {
        let mut object = String::new();
        for index in 0..80 {
            writeln!(object, "#define F{index} (x)").unwrap();
        }
        let function = object.replace(" (x)", "(x)");
        let anchors = |source: &str| {
            let cancel = CancelToken::new();
            let tree = parse(source.as_bytes(), &cancel).unwrap();
            regions(
                tree.root_node(),
                source.as_bytes(),
                &LineIndex::new(source.as_bytes(), 0),
                &cancel,
            )
            .unwrap()
            .anchors
        };
        let first = anchors(&object);
        assert!(!first.is_empty());
        assert_ne!(first, anchors(&function));
    }
}
