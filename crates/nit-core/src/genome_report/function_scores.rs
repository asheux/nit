//! Per-function structural metrics from tree-sitter, ordered by the
//! nesting-weighted count of control-flow nodes.

use std::path::Path;

use crate::source::{parse, parse_complete, SourceLanguage};

use super::FunctionScore;

/// Analyze one source file. An empty
/// result means the selected grammar recognized no function-like nodes.
/// A successful parse does not imply that the source compiles.
pub fn analyze_function_scores(
    text: &str,
    file_path: &Path,
) -> Result<Vec<FunctionScore>, &'static str> {
    let tree = parse_complete(text, file_path)?;
    Ok(scores_from_tree(&tree))
}

/// Best-effort editor analysis, including partial syntax trees. Use
/// [`analyze_function_scores`] when callers must distinguish a parse error.
pub fn compute_function_scores(text: &str, file_path: &Path) -> Vec<FunctionScore> {
    parse(text, file_path)
        .map(|tree| scores_from_tree(&tree))
        .unwrap_or_default()
}

// Preserve the source metric across grammars. Names such as
// `for_declaration` are declarations even if they contain a control keyword.
fn is_control_flow(node: tree_sitter::Node<'_>) -> bool {
    let kind = node.kind();
    // Ruby uses bare names for block forms. The caller visits named nodes
    // only, so the anonymous keyword inside each block cannot count twice.
    if matches!(
        kind,
        "if" | "elsif"
            | "unless"
            | "unless_modifier"
            | "while"
            | "until"
            | "until_modifier"
            | "for"
    ) && *node.language() == SourceLanguage::Ruby.ts_language()
    {
        return true;
    }
    if kind.contains("declaration") || kind.contains("definition") {
        return false;
    }
    matches!(
        kind,
        "return_expression" | "break_expression" | "continue_expression"
    ) || [
        "if_", "match_", "switch_", "while_", "for_", "loop_", "try_", "catch_",
    ]
    .iter()
    .any(|token| kind.contains(token))
}

// Each node contributes its totals once to its direct parent. Nested
// functions get independent scores and also count towards enclosing ones.
#[derive(Default)]
struct Totals {
    node_count: u32,
    max_depth: u8,
    cognitive: u32,
    cyclomatic: u32,
    control: bool,
    capped: u32,
}

impl Totals {
    fn absorb(&mut self, child: Self) {
        if self.node_count == 0 || child.node_count == 0 {
            return; // Anonymous tokens are excluded from all metrics.
        }
        self.node_count += child.node_count;
        self.max_depth = self.max_depth.max(child.max_depth.saturating_add(1));
        self.cognitive = self.cognitive.saturating_add(child.cognitive);
        self.cyclomatic += child.cyclomatic;
        self.capped += child.capped;
    }
}

fn scores_from_tree(tree: &tree_sitter::Tree) -> Vec<FunctionScore> {
    let mut out = Vec::new();
    let mut stack: Vec<Totals> = Vec::new();
    let mut controls: Vec<usize> = Vec::new();
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        let control = node.is_named() && is_control_flow(node);
        if control {
            // Control depth saturates at u8::MAX. Starting at the 256th
            // enclosing branch, this node no longer gains nesting weight.
            // Mark that ancestor once and propagate the count upward.
            if let Some(i) = controls.len().checked_sub(usize::from(u8::MAX) + 1) {
                stack[controls[i]].capped += 1;
            }
            controls.push(stack.len());
        }
        stack.push(Totals {
            node_count: u32::from(node.is_named()),
            cyclomatic: u32::from(control),
            control,
            ..Totals::default()
        });
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            let mut totals = stack.pop().expect("one frame per cursor node");
            if totals.control {
                controls.pop();
                // One for the branch itself and one extra for each nested
                // branch whose weight has not yet reached the depth cap.
                totals.cognitive = totals
                    .cognitive
                    .saturating_add(totals.cyclomatic - totals.capped);
            }
            let node = cursor.node();
            if node.is_named() && is_function_kind(node.kind()) {
                out.push(FunctionScore {
                    kind: node.kind().to_owned(),
                    start_line: node.start_position().row as u32 + 1,
                    end_line: node.end_position().row as u32 + 1,
                    node_count: totals.node_count,
                    max_depth: totals.max_depth,
                    cognitive: totals.cognitive,
                    cyclomatic: totals.cyclomatic,
                });
            }
            if let Some(parent) = stack.last_mut() {
                parent.absorb(totals);
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    // Reverse postorder preserves the original right-to-left preorder for ties.
    out.reverse();
    out.sort_by(|a, b| b.cognitive.cmp(&a.cognitive));
    out
}

fn is_function_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_item"
            | "function_definition"
            | "method_definition"
            | "function_declaration"
            | "arrow_function"
            | "closure_expression"
            | "lambda"
            | "method"
            | "singleton_method"
            | "method_declaration"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_block_keywords_count_once_and_retain_nesting() {
        let source = "class Yard\n  def self.grant(x)\n    if x > 0\n      while x > 1\n        x -= 1\n      end\n    end\n  end\n  def wait(x)\n    unless x == 0\n      x -= 1 until x == 0\n    end\n  end\nend\n";
        let scores = analyze_function_scores(source, Path::new("yard.rb")).unwrap();
        assert_eq!(scores.len(), 2);
        for score in scores {
            assert_eq!(score.cyclomatic, 2);
            assert_eq!(score.cognitive, 3);
        }
    }

    // Deliberately simple oracle: walk each function from scratch with
    // depths relative to that function, as the original scorer did.
    fn measure_function(root: tree_sitter::Node, kind: &str) -> FunctionScore {
        let mut node_count: u32 = 0;
        let mut max_depth: u8 = 0;
        let mut cognitive: u32 = 0;
        let mut cyclomatic: u32 = 0;
        let mut stack: Vec<(tree_sitter::Node, u8, u8)> = vec![(root, 0, 0)];
        while let Some((node, rel_depth, cf_depth)) = stack.pop() {
            if !node.is_named() {
                continue;
            }
            let control = is_control_flow(node);
            if control {
                cyclomatic += 1;
                cognitive += 1 + cf_depth as u32;
            }
            node_count += 1;
            if rel_depth > max_depth {
                max_depth = rel_depth;
            }
            let next_cf = if control {
                cf_depth.saturating_add(1)
            } else {
                cf_depth
            };
            let mut walker = node.walk();
            for child in node.children(&mut walker) {
                stack.push((child, rel_depth.saturating_add(1), next_cf));
            }
        }
        FunctionScore {
            kind: kind.to_string(),
            start_line: (root.start_position().row as u32).saturating_add(1),
            end_line: (root.end_position().row as u32).saturating_add(1),
            node_count,
            max_depth,
            cognitive,
            cyclomatic,
        }
    }

    fn assert_equivalent(text: &str, path: &str) {
        let tree = parse_complete(text, Path::new(path)).unwrap();
        assert!(!tree.root_node().has_error());
        let mut expected = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            if node.is_named() && is_function_kind(node.kind()) {
                expected.push(measure_function(node, node.kind()));
            }
            let mut cursor = node.walk();
            stack.extend(node.children(&mut cursor));
        }
        expected.sort_by(|a, b| b.cognitive.cmp(&a.cognitive));
        let actual = scores_from_tree(&tree);
        assert!(!expected.is_empty());
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }

    #[test]
    fn rollup_preserves_nested_scores_and_tie_order() {
        assert_equivalent(
            "fn a() {}\nfn outer(b: bool){ if b { let f = || { while b { break; } }; } }\nfn c() {}",
            "test.rs",
        );
        assert_equivalent(
            "function outer(x) { if (x) { const f = () => { if (x) return 2; }; } }",
            "test.js",
        );
        assert_equivalent(
            "def outer(x):\n    def inner(y):\n        if y: return 0\n    return inner(x)",
            "test.py",
        );
    }

    #[test]
    fn rollup_preserves_saturated_depth_across_function_boundaries() {
        let nested = format!(
            "fn outer() {{ {} fn inner() {{ {} return; {} }} {} }}",
            "if true {".repeat(260),
            "if true {".repeat(260),
            "}".repeat(260),
            "}".repeat(260)
        );
        assert_equivalent(&nested, "deep.rs");
    }
}
