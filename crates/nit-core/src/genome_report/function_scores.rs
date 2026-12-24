//! Per-function structural metrics from tree-sitter, ordered by the
//! nesting-weighted count of control-flow nodes.

use std::path::Path;

use crate::seed::encoders::{
    ast_features::{classify_role, seed_parse, RoleBand},
    SeedLanguage,
};

use super::FunctionScore;
#[cfg(any(test, feature = "genome-study"))]
use super::{GenomeRecommendation, RecommendationSeverity};

/// Analyze source without running the grid encoders or simulation. An empty
/// result means the selected grammar recognized no function-like nodes.
/// A successful parse does not imply that the source compiles.
pub fn analyze_function_scores(
    text: &str,
    file_path: &Path,
) -> Result<Vec<FunctionScore>, &'static str> {
    let Some((tree, _)) = seed_parse(text, Some(file_path)) else {
        let grammar = crate::languages::detect_by_path(file_path)
            .and_then(|lang| SeedLanguage::from_label(lang.label));
        return Err(match grammar {
            None => "unsupported language",
            Some(_) => "parser unavailable",
        });
    };
    if tree.root_node().has_error() {
        return Err("syntax error");
    }
    Ok(scores_from_tree(&tree))
}

/// Best-effort editor analysis, including partial syntax trees. Use
/// [`analyze_function_scores`] when callers must distinguish a parse error.
pub fn compute_function_scores(text: &str, file_path: &Path) -> Vec<FunctionScore> {
    seed_parse(text, Some(file_path))
        .map(|(tree, _)| scores_from_tree(&tree))
        .unwrap_or_default()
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
        let control = node.is_named() && classify_role(node.kind()) == RoleBand::ControlFlow;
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
            | "method_declaration"
    )
}

#[cfg(any(test, feature = "genome-study"))]
pub(super) fn surface_top_offender_recommendation(
    function_scores: &[FunctionScore],
    recommendations: &mut Vec<GenomeRecommendation>,
) {
    let Some(worst) = function_scores.first() else {
        return;
    };
    const COGNITIVE_WARN: u32 = 25;
    if worst.cognitive < COGNITIVE_WARN {
        return;
    }
    recommendations.push(GenomeRecommendation {
        metric: "cognitive_complexity".into(),
        severity: RecommendationSeverity::Warning,
        message: format!(
            "Function at lines {}-{} has a nesting-weighted score of {} ({} control-flow nodes, max depth {}). Check whether splitting it would clarify the logic.",
            worst.start_line,
            worst.end_line,
            worst.cognitive,
            worst.cyclomatic,
            worst.max_depth,
        ),
        // Use the `start-end` separator so the recommendations dedupe pass
        // (in `recommendations.rs::demote_findings_inside_critical_fns`)
        // can parse the range. A colon would have left this rec to slip
        // past the dedupe.
        location: Some(format!("{}-{}", worst.start_line, worst.end_line)),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let kind_str = node.kind();
            let role_band = classify_role(kind_str);
            if role_band == RoleBand::ControlFlow {
                cyclomatic += 1;
                cognitive += 1 + cf_depth as u32;
            }
            node_count += 1;
            if rel_depth > max_depth {
                max_depth = rel_depth;
            }
            let next_cf = if role_band == RoleBand::ControlFlow {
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
        let (tree, _) = seed_parse(text, Some(Path::new(path))).unwrap();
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
