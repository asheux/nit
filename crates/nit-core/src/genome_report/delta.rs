//! Syntax changes worth checking against boundary cases and tests. A change
//! here is evidence of an edit, not evidence that either version is correct.

use crate::source::{parse_complete, SourceLanguage};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Comparison,
    Logical,
    Arithmetic,
    Bitwise,
    CallTarget,
    Literal,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comparison => "comparison",
            Self::Logical => "logical",
            Self::Arithmetic => "arithmetic",
            Self::Bitwise => "bitwise",
            Self::CallTarget => "call_target",
            Self::Literal => "literal",
        }
    }
}

/// One substitution. Lines are one-based. Function bounds refer to the new
/// file. Only allowlisted operator spellings can appear in the output.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReviewChange {
    pub kind: ChangeKind,
    pub before_line: u32,
    pub after_line: u32,
    pub function_start_line: u32,
    pub function_end_line: u32,
    pub before_operator: Option<String>,
    pub after_operator: Option<String>,
}

/// Recognize conventional generated/minified names and generator notices
/// near the top of a file. Empty text checks the filename alone.
pub fn is_generated(text: &str, path: &Path) -> bool {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    [
        ".min.",
        ".generated.",
        ".gen.",
        ".pb.",
        "_generated.",
        "_pb2.",
        "_pb2_grpc.",
        "_pb.",
    ]
    .iter()
    .any(|marker| name.contains(marker))
        || name.ends_with(".d.ts")
        || text.lines().take(5).any(|line| {
            let line = line.trim_start();
            ["//", "#", "/*", "*"].iter().any(|p| line.starts_with(p))
                && (line.contains("@generated") || line.contains("DO NOT EDIT"))
        })
}

/// Find operator, call target and literal substitutions in uniquely matched functions.
/// All other body tokens must align, ignoring whitespace and comments. This
/// deliberately abstains on larger rewrites, insertions and ambiguous names.
/// An empty list therefore does not imply equivalent behavior.
pub fn analyze_delta(
    before: &str,
    after: &str,
    path: &Path,
) -> Result<Vec<ReviewChange>, &'static str> {
    if before.len().max(after.len()) > 1024 * 1024 {
        return Err("file exceeds 1 MiB");
    }
    if is_generated(before, path) || is_generated(after, path) {
        return Err("generated or minified file");
    }

    let old = functions(before, path)?;
    let new = functions(after, path)?;
    let mut changes = Vec::new();
    for (key, function) in new {
        if let (Some(Some(previous)), Some(current)) = (old.get(&key), function) {
            compare(previous, &current, &mut changes);
        }
    }
    changes.sort_by_key(|change| change.after_line);
    Ok(changes)
}

struct Token<'a> {
    text: &'a str,
    line: u32,
    kind: Option<ChangeKind>,
}

struct Function<'a> {
    start: u32,
    end: u32,
    tokens: Vec<Token<'a>>,
}

// Duplicates (including overloads) are permanently marked ambiguous.
type Key<'a> = Vec<(&'static str, &'a str)>;
type Index<'a> = BTreeMap<Key<'a>, Option<Function<'a>>>;

fn functions<'a>(source: &'a str, path: &Path) -> Result<Index<'a>, &'static str> {
    let tree = parse_complete(source, path)?;
    let root = tree.root_node();
    let mut index = BTreeMap::new();
    collect(root, None, source, &mut Vec::new(), &mut index, 0)?;
    Ok(index)
}

// A computed Ruby receiver may designate a different object on every call.
// Score its methods, but only compare bodies under a simple receiver name.
fn ruby_receiver<'t>(node: Node<'t>, field: &str) -> Option<Node<'t>> {
    node.child_by_field_name(field).filter(|receiver| {
        matches!(
            receiver.kind(),
            "self"
                | "identifier"
                | "constant"
                | "instance_variable"
                | "class_variable"
                | "global_variable"
        )
    })
}

fn collect<'a>(
    node: Node<'_>,
    parent: Option<Node<'_>>,
    source: &'a str,
    scope: &mut Key<'a>,
    index: &mut Index<'a>,
    depth: usize,
) -> Result<(), &'static str> {
    if depth > 128 {
        return Err("syntax nesting exceeds review limit");
    }
    let kind = node.kind();
    let saved = scope.len();
    if is_function(kind)
        // Other grammars use `module` for unrelated nodes, including file roots.
        || (kind == "module" && *node.language() == SourceLanguage::Ruby.ts_language())
        || matches!(
            kind,
            "impl_item"
                | "trait_item"
                | "mod_item"
                | "class_definition"
                | "class_declaration"
                | "namespace_definition"
                | "class_specifier"
                | "struct_specifier"
                | "class"
                | "singleton_class"
                | "object"
        )
    {
        let name = match kind {
            "impl_item" => node.child_by_field_name("type"),
            "singleton_class" => ruby_receiver(node, "value"),
            // Match JS object-literal methods only when we know which
            // variable owns the object. Anonymous objects are ambiguous.
            "object" | "arrow_function" => parent
                .filter(|p| p.kind() == "variable_declarator")
                .and_then(|p| p.child_by_field_name("name")),
            _ => node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("declarator")),
        };
        let Some(name) = name else { return Ok(()) };
        if kind == "singleton_method" {
            // `def self.run` and `class << self; def run` share an owner.
            let Some(receiver) = ruby_receiver(node, "object") else {
                return Ok(());
            };
            scope.push(("singleton_class", &source[receiver.byte_range()]));
            scope.push(("method", &source[name.byte_range()]));
        } else {
            scope.push((kind, &source[name.byte_range()]));
        }
        for field in ["trait", "receiver"] {
            if let Some(value) = node.child_by_field_name(field) {
                scope.push((field, &source[value.byte_range()]));
            }
        }
        // A very long scope name shared by thousands of methods would
        // otherwise make repeated map key comparisons quadratic.
        if scope.iter().map(|(_, name)| name.len()).sum::<usize>() > 1024 {
            return Err("function identity exceeds review limit");
        }
        if is_function(kind) {
            if let Some(body) = node.child_by_field_name("body") {
                let function = Function {
                    start: node.start_position().row as u32 + 1,
                    end: node.end_position().row as u32 + 1,
                    tokens: tokens(body, source),
                };
                index
                    .entry(scope.clone())
                    .and_modify(|f| *f = None)
                    .or_insert(Some(function));
            } else if matches!(kind, "method" | "singleton_method") {
                // An empty Ruby definition can still redefine another method.
                index.insert(scope.clone(), None);
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect(child, Some(node), source, scope, index, depth + 1)?;
    }
    scope.truncate(saved);
    Ok(())
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "function_definition"
            | "method_definition"
            | "function_declaration"
            | "method_declaration"
            | "method"
            | "singleton_method"
            | "arrow_function"
    )
}

// Only follow the called function or the final member of a qualified call.
// Receivers, standalone field accesses and arguments are not call targets.
fn callee(node: Node<'_>, called: bool) -> Option<Node<'_>> {
    let field = match node.kind() {
        "call" | "call_expression" => "function",
        "method_invocation" => "name",
        "field_expression" | "selector_expression" if called => "field",
        "member_expression" if called => "property",
        "attribute" if called => "attribute",
        "scoped_identifier" | "qualified_identifier" if called => "name",
        "generic_function" if called => "function",
        _ => return None,
    };
    node.child_by_field_name(field)
}

fn is_literal(node: Node<'_>) -> bool {
    let kind = node.kind();
    matches!(
        kind,
        "integer_literal"
            | "float_literal"
            | "boolean_literal"
            | "char_literal"
            | "string_literal"
            | "raw_string_literal"
            | "integer"
            | "float"
            | "number"
            | "true"
            | "false"
            | "null"
            | "none"
            | "nil"
            | "int_literal"
            | "interpreted_string_literal"
            | "number_literal"
            | "decimal_integer_literal"
            | "character_literal"
    ) || (kind == "string" && {
        let mut cursor = node.walk();
        let interpolated = node
            .named_children(&mut cursor)
            .any(|child| child.kind() == "interpolation");
        !interpolated
    })
}

fn operator_kind(parent: &str, text: &str) -> Option<ChangeKind> {
    if matches!(
        parent,
        "binary_expression"
            | "binary_operator"
            | "comparison_operator"
            | "boolean_operator"
            | "binary"
            | "assignment_expression"
            | "augmented_assignment"
            | "compound_assignment_expr"
            | "augmented_assignment_expression"
    ) {
        match text {
            "==" | "!=" | "===" | "!==" | "<" | "<=" | ">" | ">=" | "is" | "in" => {
                Some(ChangeKind::Comparison)
            }
            "&" | "|" | "^" | "<<" | ">>" | ">>>" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=" => {
                Some(ChangeKind::Bitwise)
            }
            "&&" | "||" | "and" | "or" | "??" => Some(ChangeKind::Logical),
            "+" | "-" | "*" | "/" | "%" | "**" | "//" | "+=" | "-=" | "*=" | "/=" | "%=" => {
                Some(ChangeKind::Arithmetic)
            }
            _ => None,
        }
    } else {
        None
    }
}

fn tokens<'a>(body: Node<'_>, source: &'a str) -> Vec<Token<'a>> {
    let mut result = Vec::new();
    let mut stack = vec![(body, "", false)];
    while let Some((node, parent, called)) = stack.pop() {
        let kind = node.kind();
        if node.is_extra() || kind.ends_with("comment") {
            continue;
        }
        // Keep nested function text opaque. Each body is scanned separately.
        let literal = is_literal(node);
        if !literal
            && node.child_count() != 0
            && !is_function(kind)
            && !matches!(kind, "macro_invocation" | "attribute_item" | "decorator")
        {
            let mut cursor = node.walk();
            let start = stack.len();
            let target = callee(node, called);
            stack.extend(
                node.children(&mut cursor)
                    .map(|child| (child, kind, Some(child) == target)),
            );
            stack[start..].reverse();
            continue;
        }
        let text = &source[node.byte_range()];
        let kind = if literal {
            Some(ChangeKind::Literal)
        } else if called
            && matches!(
                kind,
                "identifier" | "field_identifier" | "property_identifier"
            )
        {
            Some(ChangeKind::CallTarget)
        } else {
            operator_kind(parent, text)
        };
        result.push(Token {
            text,
            kind,
            line: node.start_position().row as u32 + 1,
        });
    }
    result
}

fn compare(old: &Function<'_>, new: &Function<'_>, changes: &mut Vec<ReviewChange>) {
    if old.tokens.len() != new.tokens.len() {
        return;
    }
    let checkpoint = changes.len();
    for (a, b) in old.tokens.iter().zip(&new.tokens) {
        if a.text == b.text {
            continue;
        }
        let Some(kind) = b.kind.filter(|_| a.kind == b.kind) else {
            changes.truncate(checkpoint);
            return;
        };
        let operator = !matches!(kind, ChangeKind::Literal | ChangeKind::CallTarget);
        changes.push(ReviewChange {
            kind,
            before_line: a.line,
            after_line: b.line,
            function_start_line: new.start,
            function_end_line: new.end,
            before_operator: operator.then(|| a.text.into()),
            after_operator: operator.then(|| b.text.into()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChangeKind::*;

    fn rust(old: &str, new: &str) -> Vec<ReviewChange> {
        analyze_delta(old, new, Path::new("review.rs")).unwrap()
    }

    #[test]
    fn substitutions_surface_without_structural_change() {
        let old = "fn allows(x:i32)->bool { x + 1 < 5 && true }";
        let new = "// sample\nfn allows(x:i32)->bool {\n x - 1 <= 6 || false\n}";
        let changes = rust(old, new);
        assert_eq!(
            changes.iter().map(|c| c.kind).collect::<Vec<_>>(),
            [Arithmetic, Comparison, Literal, Logical, Literal]
        );
        assert!(changes.iter().all(|c| {
            (
                c.before_line,
                c.after_line,
                c.function_start_line,
                c.function_end_line,
            ) == (1, 3, 2, 4)
        }));
        assert_eq!(changes[1].before_operator.as_deref(), Some("<"));
        assert_eq!(changes[1].after_operator.as_deref(), Some("<="));
        assert_eq!(rust(old, new), changes);
    }

    #[test]
    fn output_contains_no_literal_text() {
        let old = r#"fn key() -> &'static str { "private-a < 2" }"#;
        let new = r#"fn key() -> &'static str { "private-b > 3" }"#;
        let changes = rust(old, new);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, Literal);
        assert!(changes[0].before_operator.is_none() && changes[0].after_operator.is_none());
        assert!(!serde_json::to_string(&changes).unwrap().contains("private"));
    }

    #[test]
    fn matching_respects_scope_and_ignores_trivia_and_item_order() {
        let old = "impl A { fn f(){ check(x > 2); } }\nimpl B { fn f(){ check(x < 1); } }";
        let new = "impl B { fn f(){ check(x /* > */ < 1); } }\n\nimpl A { fn f(){check(x>2);}}";
        assert!(rust(old, new).is_empty());
        let changes = rust(old, &new.replace("x>2", "x>=2"));
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].before_line, changes[0].after_line), (1, 3));
    }

    #[test]
    fn no_guessing_on_unmatched_ambiguous_or_rewritten_functions() {
        let old = "fn f(){ check(x > 2); }";
        let new = "fn f(){ check(x < 2); }";
        assert!(rust(old, &new.replace("fn f", "fn g")).is_empty());
        assert!(rust(old, &new.repeat(2)).is_empty());
        assert!(rust(&old.repeat(2), new).is_empty());
        assert!(rust(old, &new.replace("2", "limit")).is_empty());
        assert!(rust(old, &new.replace("2", "limit + 1")).is_empty());
    }

    #[test]
    fn object_methods_must_have_the_same_named_owner() {
        let path = Path::new("app.js");
        let old = "const left = { run(x) { return x < 1; } };";
        let new = "const right = { run(x) { return x > 1; } };";
        assert!(analyze_delta(old, new, path).unwrap().is_empty());
        let changes = analyze_delta(old, &new.replace("right", "left"), path).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, Comparison);
        let old = "use({ run(x) { return x < 1; } })";
        assert!(analyze_delta(old, &old.replace('<', ">"), path)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn ruby_singleton_methods_require_a_matching_unambiguous_owner() {
        let path = Path::new("contract.rb");
        let old = "module A\n  def self.run(x); x < 3; end\nend\n";
        let new = "module A\n  class << self\n    def run(x); x <= 3; end\n  end\nend\n";
        let changes = analyze_delta(old, new, path).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, Comparison);
        assert_eq!(changes[0].function_start_line, 3);
        for unrelated in [
            new.replace("module A", "module B"),
            new.replace("<< self", "<< other"),
            old.replace("self.", "").replace('<', "<="),
            old.replace("self.", "other.").replace('<', "<="),
            new.repeat(2),
            format!("{new}{old}"),
            format!("{new}module A\n  def self.run; end\nend\n"),
        ] {
            assert!(
                analyze_delta(old, &unrelated, path).unwrap().is_empty(),
                "{unrelated}"
            );
        }
        let computed = "def (factory()).run(x); x < 3; end\n";
        assert!(analyze_delta(computed, &computed.replace('<', "<="), path)
            .unwrap()
            .is_empty());
        let long = old.replace("self.", &format!("{}.", "a".repeat(1024)));
        assert_eq!(
            analyze_delta(old, &long, path),
            Err("function identity exceeds review limit")
        );
    }

    #[test]
    fn generated_marker_requires_a_header_comment_or_a_known_name() {
        assert!(is_generated("", Path::new("client.pb.go")));
        assert!(is_generated(
            "// Code generated by tool. DO NOT EDIT.",
            Path::new("client.go")
        ));
        assert!(!is_generated(
            r#"const s = "@generated";"#,
            Path::new("client.js")
        ));
    }

    #[test]
    fn nested_functions_report_once() {
        let old = "fn outer() {\n fn inner() -> i32 { 3 }\n}";
        let changes = rust(old, &old.replace("{ 3 }", "{ 4 }"));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].function_start_line, 2);
    }

    #[test]
    fn recognizes_python_javascript_and_typescript_nodes() {
        for (path, old, new) in [
            (
                "a.py",
                "def f(x):\n    return x > 0 and True",
                "def f(x):\n    return x >= 1 or True",
            ),
            (
                "a.js",
                "function f(x) {return x > 0 && true}",
                "function f(x) {return x >= 1 || true}",
            ),
            (
                "a.ts",
                "const f = (x:number) => x > 0 && true;",
                "const f = (x:number) => x >= 1 || true;",
            ),
        ] {
            let changes = analyze_delta(old, new, Path::new(path)).unwrap();
            assert_eq!(
                changes.iter().map(|c| c.kind).collect::<Vec<_>>(),
                [Comparison, Literal, Logical],
                "{path}"
            );
        }
    }

    #[test]
    fn bitwise_operators_and_shifts() {
        let changes = rust(
            "fn pack(x:u32) -> u32 { (x << 1) ^ 7 }",
            "fn pack(x:u32) -> u32 { (x >> 1) & 7 }",
        );
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().all(|c| c.kind == Bitwise));
        assert_eq!(changes[0].after_operator.as_deref(), Some(">>"));
        let changes = analyze_delta(
            "class A { void f(int x) { x ^= 1; } }",
            "class A { void f(int x) { x &= 1; } }",
            Path::new("A.java"),
        )
        .unwrap();
        assert_eq!(changes[0].kind, Bitwise);
    }

    #[test]
    fn direct_and_method_calls_redact_names_and_exclude_other_identifiers() {
        let old = "fn f(x:u32){ private_a(x); x.wrapping_add(1); }";
        let new = "fn f(x:u32){ private_b(x); x.wrapping_sub(1); }";
        let changes = rust(old, new);
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().all(|c| c.kind == CallTarget));
        let json = serde_json::to_string(&changes).unwrap();
        assert!(!json.contains("private") && !json.contains("wrapping"));
        assert!(rust(old, &new.replace("(x)", "(y)")).is_empty());
        assert!(rust(old, &new.replace("x.", "y.")).is_empty());
        assert!(rust("fn f(){ g(x.a); }", "fn f(){ g(x.b); }").is_empty());
    }

    #[test]
    fn substitutions_can_be_equivalent_and_other_behavior_changes_can_be_missed() {
        assert_eq!(
            rust("fn f(){ g(10); }", "fn f(){ g(0xa); }")[0].kind,
            Literal
        );
        assert!(rust("fn f(){ g(a, b); }", "fn f(){ g(b, a); }").is_empty());
        assert!(analyze_delta(
            "def f(): return f'{a}'",
            "def f(): return f'{b}'",
            Path::new("f.py")
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn excessive_depth_and_oversized_scope_keys_are_bounded() {
        let file = Path::new("sample.rs");
        let nested = format!("fn f(){{ {}1{}; }}", "(".repeat(150), ")".repeat(150));
        assert_eq!(
            analyze_delta("", &nested, file),
            Err("syntax nesting exceeds review limit")
        );
        let long = format!("fn {}(){{}}", "x".repeat(1025));
        assert_eq!(
            analyze_delta("", &long, file),
            Err("function identity exceeds review limit")
        );
    }

    #[test]
    fn exclusions_and_parse_failures_are_explicit() {
        let file = Path::new("sample.rs");
        assert_eq!(analyze_delta("", "fn {", file), Err("syntax error"));
        assert_eq!(analyze_delta("fn {", "", file), Err("syntax error"));
        assert_eq!(
            analyze_delta("", "", Path::new("a.unknown")),
            Err("unsupported language")
        );
        assert_eq!(
            analyze_delta("", "// @generated", file),
            Err("generated or minified file")
        );
        assert_eq!(
            analyze_delta("", "", Path::new("a.min.js")),
            Err("generated or minified file")
        );
        assert_eq!(
            analyze_delta(&" ".repeat(1024 * 1024 + 1), "", file),
            Err("file exceeds 1 MiB")
        );
    }
}
