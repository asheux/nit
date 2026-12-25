//! Check whether a single guard can take both outcomes over the integers.
//! Assumes one stable integer and ordinary mathematical comparisons. This
//! models neither source types, macro expansion nor program reachability.

use std::{
    path::Path,
    time::{Duration, Instant},
};
use tree_sitter::{Node, ParseOptions, Parser};

use crate::{languages::detect_by_path, seed::encoders::SeedLanguage};

/// One independent guard. A missing witness means the outcome is impossible
/// in this model. Skipped guards never produce a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardCheck {
    /// One-based line and character column of the keyword.
    pub line: usize,
    pub column: usize,
    pub variable: String,
    pub when_true: Option<i64>,
    pub when_false: Option<i64>,
}

const MAX_BYTES: usize = 256 * 1024;
const MAX_GUARD_NODES: usize = 128;
const BUDGET: Duration = Duration::from_millis(40);

/// Return up to `limit` fully checked guards in source order. Ignore unknown
/// languages, malformed files and guards outside the supported fragment.
#[must_use]
pub fn check(text: &str, path: &Path, limit: usize) -> Vec<GuardCheck> {
    use SeedLanguage::*;
    let mut results = Vec::new();
    if limit == 0 || text.len() > MAX_BYTES || !text.contains("if") {
        return results;
    }
    let language = detect_by_path(path).and_then(|info| SeedLanguage::from_label(info.label));
    let Some(lang @ (Rust | C | Cpp | Go | Java | JavaScript | TypeScript | Tsx | Python)) =
        language
    else {
        return results;
    };
    let start = Instant::now();
    let mut parser = Parser::new();
    if parser.set_language(&lang.ts_language()).is_err() {
        return results;
    }
    let mut cancel = |_: &tree_sitter::ParseState| start.elapsed() >= BUDGET;
    let options = ParseOptions::new().progress_callback(&mut cancel);
    let Some(tree) = parser.parse_with_options(
        &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
        None,
        Some(options),
    ) else {
        return results;
    };
    if tree.root_node().has_error() {
        return results;
    }

    // Iterative traversal even for arbitrarily deep surrounding syntax.
    let mut cursor = tree.walk();
    while start.elapsed() < BUDGET {
        let node = cursor.node();
        if matches!(
            node.kind(),
            "if_expression" | "if_statement" | "elif_clause"
        ) {
            if let Some(result) = check_guard(node, text) {
                results.push(result);
                if results.len() == limit {
                    break;
                }
            }
        }
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return results;
                }
            }
        }
    }
    results
}

fn check_guard(node: Node<'_>, text: &str) -> Option<GuardCheck> {
    let condition = node.child_by_field_name("condition")?;
    // Skip initializers and modifiers such as C++ 'if constexpr'. The node
    // cap bounds both recursive depth and the quadratic witness search.
    if node.child(1)? != condition || condition.descendant_count() > MAX_GUARD_NODES {
        return None;
    }
    let mut model = Model::default();
    let guard = model.parse(condition, text)?;
    if model.constants.len() < 2 {
        return None;
    }
    let point = node.start_position();
    let mut result = GuardCheck {
        line: point.row + 1,
        column: text
            .get(node.start_byte() - point.column..node.start_byte())?
            .chars()
            .count()
            + 1,
        variable: model.variable?.to_owned(),
        when_true: None,
        when_false: None,
    };

    // Every comparison is constant on each open interval between successive
    // literals, including both unbounded tails. Each nonempty integer interval
    // contains a neighbor of a literal. i32 literals leave room in i64.
    for c in model.constants {
        for x in [c, c - 1, c + 1] {
            if guard.eval(x) {
                result.when_true.get_or_insert(x);
            } else {
                result.when_false.get_or_insert(x);
            }
            if result.when_true.is_some() && result.when_false.is_some() {
                return Some(result);
            }
        }
    }
    Some(result)
}

enum Guard {
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Compare(i64, fn(i64, i64) -> bool),
}

impl Guard {
    fn eval(&self, x: i64) -> bool {
        match self {
            Self::And(a, b) => a.eval(x) && b.eval(x),
            Self::Or(a, b) => a.eval(x) || b.eval(x),
            Self::Compare(c, test) => test(x, *c),
        }
    }
}

#[derive(Default)]
struct Model<'a> {
    variable: Option<&'a str>,
    constants: Vec<i64>,
}

impl<'a> Model<'a> {
    fn parse(&mut self, node: Node<'_>, text: &'a str) -> Option<Guard> {
        let node = unwrapped(node)?;
        // Require exactly two operands and one operator. In particular,
        // a chained Python comparison must never become a partial check.
        if !matches!(
            node.kind(),
            "binary_expression" | "boolean_operator" | "comparison_operator"
        ) || node.child_count() != 3
        {
            return None;
        }
        let left = node.child(0)?;
        let op = node.child(1)?.kind();
        let right = node.child(2)?;
        if matches!(op, "&&" | "and" | "||" | "or") {
            let a = Box::new(self.parse(left, text)?);
            let b = Box::new(self.parse(right, text)?);
            return Some(if matches!(op, "&&" | "and") {
                Guard::And(a, b)
            } else {
                Guard::Or(a, b)
            });
        }

        let left = unwrapped(left)?;
        let right = unwrapped(right)?;
        let reversed = right.kind() == "identifier";
        let (id, literal) = if reversed {
            (right, left)
        } else {
            (left, right)
        };
        if id.kind() != "identifier" {
            return None;
        }
        let name = text.get(id.byte_range())?;
        if name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
            || self.variable.is_some_and(|old| old != name)
        {
            return None;
        }
        let c = decimal(literal, text)?;
        let test: fn(i64, i64) -> bool = match (op, reversed) {
            ("<", false) | (">", true) => |x, c| x < c,
            ("<=", false) | (">=", true) => |x, c| x <= c,
            (">", false) | ("<", true) => |x, c| x > c,
            (">=", false) | ("<=", true) => |x, c| x >= c,
            ("==" | "===", _) => |x, c| x == c,
            ("!=" | "!==", _) => |x, c| x != c,
            _ => return None,
        };
        self.variable = Some(name);
        self.constants.push(c);
        Some(Guard::Compare(c, test))
    }
}

fn unwrapped(mut node: Node<'_>) -> Option<Node<'_>> {
    while matches!(node.kind(), "parenthesized_expression" | "condition_clause") {
        if node.child_count() != 3 || node.child(0)?.kind() != "(" || node.child(2)?.kind() != ")" {
            return None;
        }
        node = node.child(1)?;
    }
    Some(node)
}

fn decimal(node: Node<'_>, text: &str) -> Option<i64> {
    // C and C++ may include the minus in the numeric token. Other parsers
    // emit a unary expression. Accept only the entire signed decimal spelling.
    if !matches!(
        node.kind(),
        "number_literal"
            | "integer_literal"
            | "int_literal"
            | "decimal_integer_literal"
            | "integer"
            | "number"
            | "unary_expression"
            | "unary_operator"
    ) {
        return None;
    }
    let raw = text.get(node.byte_range())?;
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    if (digits.len() > 1 && digits.starts_with('0')) || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    raw.parse::<i32>().ok().map(i64::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust(guard: &str) -> Vec<GuardCheck> {
        check(
            &format!("fn f(x: i32) {{ if {guard} {{}} }}"),
            Path::new("f.rs"),
            1,
        )
    }

    #[test]
    fn all_supported_grammars_find_the_only_interior_integer() {
        for (ext, code) in [
            ("rs", "fn f(x: i32) { if -2 < x && x < 0 {} }"),
            ("py", "if -2 < x and x < 0:\n    pass\n"),
            ("go", "package p\nfunc f(x int) { if -2 < x && x < 0 {} }\n"),
            ("c", "void f(int x) { if (-2 < x && x < 0) {} }"),
            ("cpp", "void f(int x) { if (-2 < x && x < 0) {} }"),
            (
                "java",
                "class F { void f(int x) { if (-2 < x && x < 0) {} } }",
            ),
            ("js", "if (-2 < x && x < 0) {}"),
            ("ts", "function f(x: number) { if (-2 < x && x < 0) {} }"),
            ("tsx", "if (-2 < x && x < 0) {}"),
        ] {
            let found = check(code, Path::new(&format!("f.{ext}")), 1);
            assert_eq!(found.len(), 1, "{ext}");
            assert_eq!(found[0].variable, "x");
            assert_eq!(found[0].when_true, Some(-1), "{ext}");
            assert!(found[0].when_false.is_some_and(|x| x != -1));
        }
    }

    #[test]
    fn all_comparisons_in_both_operand_orders() {
        // Constrain x to each relative position so the only possible true
        // witness is known independently of the comparison implementation.
        for (op, outcomes) in [
            ("<", [true, false, false]),
            ("<=", [true, true, false]),
            (">", [false, false, true]),
            (">=", [false, true, true]),
            ("==", [false, true, false]),
            ("!=", [true, false, true]),
        ] {
            for (x, expected) in [-1_i64, 0, 1].into_iter().zip(outcomes) {
                let direct = rust(&format!("x {op} 0 && x == {x}"));
                let reversed = rust(&format!("0 {op} x && x == {}", -x));
                assert_eq!(direct[0].when_true, expected.then_some(x), "{x} {op} 0");
                assert_eq!(
                    reversed[0].when_true,
                    expected.then_some(-x),
                    "0 {op} {}",
                    -x
                );
            }
        }
    }

    #[test]
    fn distinguishes_empty_integer_gaps_from_equalities_and_tails() {
        let impossible = &rust("x > 0 && x < 1")[0];
        assert_eq!(impossible.when_true, None);
        assert!(impossible.when_false.is_some());
        let tautology = &rust("x <= 0 || 1 <= x")[0];
        assert_eq!(tautology.when_false, None);
        assert!(tautology.when_true.is_some());
        assert_eq!(rust("(x) >= (2) && 2 >= x")[0].when_true, Some(2));
        assert_eq!(
            rust("x > 2147483647 && x != 0")[0].when_true,
            Some(2147483648)
        );
        assert_eq!(
            rust("x < -2147483648 && x != 0")[0].when_true,
            Some(-2147483649)
        );
    }

    #[test]
    fn respects_grouping_precedence_and_strict_equality() {
        let js = "if (x !== 1 || x === 1 && x !== 2) {}\nif ((x !== 1 || x === 1) && x !== 2) {}";
        let found = check(js, Path::new("f.js"), 2);
        assert_eq!(found.len(), 2);
        assert!(found[0].when_true.is_some());
        assert_eq!(found[0].when_false, None);
        assert!(found[1].when_true.is_some_and(|x| x != 2));
        assert_eq!(found[1].when_false, Some(2));
        let py = "if x < 0 or x >= 0:\n    pass\nelif x == 0 and x != 0:\n    pass\n";
        let found = check(py, Path::new("f.py"), 2);
        assert_eq!(found[0].when_false, None);
        assert_eq!(found[1].when_true, None);
    }

    #[test]
    fn never_checks_a_subexpression_of_an_unsupported_guard() {
        for expr in [
            "x > 0",
            "x > 0 && y < 1",
            "x > 0 && x < 1 || ready()",
            "x > 0 && x < 1 && f(x)",
            "x > 0 && x < 1 && x == x",
            "x > 0 && x + 1 < 3",
            "x > 0 && o.x < 2",
            "x < 1 && x > 0u32",
            "x > 0 && x < 2147483648",
            "x < 0 && x > -2147483649",
            "x > 0 && x < 010",
            "x > 0 && x < 0xff",
            "x > 0 && x < 1.5",
            "(x > 0) & (x < 1)",
            "!(x > 0 && x < 1)",
        ] {
            assert!(rust(expr).is_empty(), "{expr}");
        }
        for (path, code) in [
            ("f.rs", "fn f() { if x > 0 && x < 2 {}"),
            (
                "f.rs",
                "// if x > 0 && x < 2 {}\nconst S: &str = \"if x > 0 && x < 2 {}\";",
            ),
            ("f.py", "if 0 < x < 2 and x == 3:\n    pass"),
            ("f.cpp", "void f() { if (int x = f(); x > 0 && x < 1) {} }"),
            ("f.js", "if (x++ > 0 && x < 3) {}"),
            (
                "f.go",
                "package p\nfunc f() { if x := g(); x > 0 && x < 2 {} }\n",
            ),
            ("f.txt", "if (x > 0 && x < 2) {}"),
        ] {
            assert!(check(code, Path::new(path), 1).is_empty(), "{code}");
        }
    }

    #[test]
    fn source_order_locations_and_work_limits() {
        let path = Path::new("f.js");
        let js = "// header\n/*é*/ if (a < 2 && a > 3) {\n  if (b < 1 || b > 0) {}\n}";
        let found = check(js, path, usize::MAX);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].line, found[0].column), (2, 7));
        assert_eq!((found[1].line, found[1].column), (3, 3));
        assert_eq!(check(js, path, 1), found[..1]);
        assert!(check(js, path, 0).is_empty());
        assert!(check(&format!("{js}{}", " ".repeat(MAX_BYTES)), path, 1).is_empty());
        assert!(rust(&format!("{}x < 1", "x > 0 && ".repeat(MAX_GUARD_NODES))).is_empty());
    }
}
