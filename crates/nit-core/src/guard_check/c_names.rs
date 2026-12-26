//! C and C++ use the same expression syntax for named constants and inputs.
//! Filter during the existing source-order walk. Don't load headers or run
//! preprocessing, since a guard is checked against just one source snapshot.

use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, Copy)]
enum Binding {
    Input,
    Constant,
}

#[derive(Default)]
pub(super) struct Names<'a> {
    included: bool,
    macros: HashSet<&'a str>,
    bindings: HashMap<&'a str, Binding>,
    // Each declaration saves the binding it shadows. Undo in reverse order
    // on scope exit, keeping lookups independent of nesting depth.
    undo: Vec<(&'a str, Option<Binding>)>,
    // Byte end and undo position for ancestors that introduce a scope.
    ancestors: Vec<(usize, Option<usize>)>,
}

impl<'a> Names<'a> {
    fn bind(&mut self, name: &'a str, binding: Binding) {
        self.undo.push((name, self.bindings.insert(name, binding)));
    }

    pub(super) fn observe(&mut self, node: Node<'_>, text: &'a str) {
        // Node::parent() searches from the root. Use the existing traversal
        // so a file with many declarations doesn't require repeated scans.
        while self
            .ancestors
            .last()
            .is_some_and(|(end, _)| *end <= node.start_byte())
        {
            if let Some((_, Some(start))) = self.ancestors.pop() {
                for (name, previous) in self.undo.drain(start..).rev() {
                    if let Some(binding) = previous {
                        self.bindings.insert(name, binding);
                    } else {
                        self.bindings.remove(name);
                    }
                }
            }
        }
        let scoped_parent = self
            .ancestors
            .last()
            .is_some_and(|(_, scope)| scope.is_some());
        if node.child_count() > 0 {
            let scope = matches!(
                node.kind(),
                "compound_statement"
                    | "translation_unit"
                    | "function_definition"
                    | "for_statement"
                    | "for_range_loop"
                    | "if_statement"
                    | "switch_statement"
                    | "while_statement"
                    | "declaration_list"
                    | "lambda_expression"
            ) || (node.kind() == "enum_specifier"
                && node
                    .child(1)
                    .is_some_and(|n| matches!(n.kind(), "class" | "struct")));
            self.ancestors
                .push((node.end_byte(), scope.then_some(self.undo.len())));
        }
        match node.kind() {
            "preproc_include" => self.included = true,
            "preproc_def" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.macros.insert(&text[name.byte_range()]);
                }
            }
            "enumerator" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.bind(&text[name.byte_range()], Binding::Constant);
                }
            }
            "function_definition" => {
                let Some(params) = parameters(node) else {
                    return;
                };
                for param in params.named_children(&mut params.walk()) {
                    if let Some(id) = param.child_by_field_name("declarator") {
                        if id.kind() == "identifier" {
                            self.bind(&text[id.byte_range()], Binding::Input);
                        }
                    }
                }
            }
            "declaration" => {
                let constant = node.named_children(&mut node.walk()).any(|child| {
                    child.kind() == "type_qualifier"
                        && matches!(&text[child.byte_range()], "const" | "constexpr")
                });
                for mut id in node.children_by_field_name("declarator", &mut node.walk()) {
                    if id.kind() == "init_declarator" {
                        let Some(inner) = id.child_by_field_name("declarator") else {
                            continue;
                        };
                        id = inner;
                    }
                    if id.kind() != "identifier" {
                        continue;
                    }
                    let name = &text[id.byte_range()];
                    if constant {
                        self.bind(name, Binding::Constant);
                    } else if scoped_parent {
                        self.bind(name, Binding::Input);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn is_input(&self, path: &str) -> bool {
        // A macro can replace any token. Lexical bindings apply only to
        // the root: an unrelated local named site cannot hide order.site.
        if path.split('.').any(|part| self.macros.contains(part)) {
            return false;
        }
        let root = path.split('.').next().unwrap();
        match self.bindings.get(root) {
            Some(Binding::Input) => true,
            Some(Binding::Constant) => false,
            None => !self.included && root.bytes().any(|b| b.is_ascii_lowercase()),
        }
    }
}

fn parameters(function: Node<'_>) -> Option<Node<'_>> {
    let mut decl = function.child_by_field_name("declarator")?;
    while decl.kind() == "pointer_declarator" {
        decl = decl.child_by_field_name("declarator")?;
    }
    decl.child_by_field_name("parameters")
}
