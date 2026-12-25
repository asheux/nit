//! Can an independent compound guard take both outcomes? Each plain name or
//! dotted field path denotes one stable value. Distinct paths are independent,
//! with no aliasing, getters or side effects. Bare predicates denote booleans,
//! comparison operands denote mathematical integers. Order between two names
//! uses integer order. Equality requires an integer literal on one side. A Python
//! chain `lo <= x < hi` denotes the conjunction of its two comparisons. Rust
//! `(lo..hi).contains(&x)` and `(lo..=hi).contains(&x)` assume standard integer
//! range membership. Literal bounds must be decimal i32 values. Each `if`, `elif` or
//! Rust match-arm guard stands alone, independent of earlier arms and patterns.
//! This does not model source types, macro expansion or program reachability.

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
    /// A compound model gives complete assignments for (true, false).
    /// Otherwise `when_true` and `when_false` give the single integer values.
    pub assignments: Option<(Option<String>, Option<String>)>,
}

const MAX_BYTES: usize = 512 * 1024;
const MAX_GUARD_NODES: usize = 128;
const MAX_VARIABLES: usize = 6;
const MAX_TUPLES: usize = 1024;
const BUDGET: Duration = Duration::from_millis(200);
type Values = [i64; MAX_VARIABLES];

/// Return up to `limit` fully checked guards in source order. Ignore unknown
/// languages, malformed files and guards outside the supported fragment.
#[must_use]
pub fn check(text: &str, path: &Path, limit: usize) -> Vec<GuardCheck> {
    if limit == 0 || text.len() > MAX_BYTES || !text.contains("if") {
        return Vec::new();
    }
    analyze(text, path, limit).unwrap_or_default()
}

/// Parse once, even when only syntax coverage is requested (`limit == 0`).
/// An empty success means the parser accepted the file but no guards were
/// reported. A timeout discards any partial results.
pub fn analyze(text: &str, path: &Path, limit: usize) -> Result<Vec<GuardCheck>, &'static str> {
    use SeedLanguage::*;
    if text.len() > MAX_BYTES {
        return Err("file too large");
    }
    let lang = detect_by_path(path)
        .and_then(|info| SeedLanguage::from_label(info.label))
        .ok_or("unsupported language")?;
    let start = Instant::now();
    let mut parser = Parser::new();
    parser
        .set_language(&lang.ts_language())
        .map_err(|_| "parser unavailable")?;
    let mut cancel = |_: &tree_sitter::ParseState| start.elapsed() >= BUDGET;
    let options = ParseOptions::new().progress_callback(&mut cancel);
    let tree = parser
        .parse_with_options(
            &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
        .ok_or("analysis timeout")?;
    if tree.root_node().has_error() {
        return Err("syntax error");
    }
    let mut results = Vec::new();
    if limit == 0
        || !matches!(
            lang,
            Rust | C | Cpp | Go | Java | JavaScript | TypeScript | Tsx | Python
        )
        || !text.contains("if")
    {
        return Ok(results);
    }

    // Iterative traversal even for arbitrarily deep surrounding syntax.
    let mut cursor = tree.walk();
    while start.elapsed() < BUDGET {
        let node = cursor.node();
        if matches!(
            node.kind(),
            "if_expression" | "if_statement" | "elif_clause" | "match_pattern"
        ) {
            if let Some(result) = check_guard(node, text, lang) {
                results.push(result);
                if results.len() == limit {
                    return Ok(results);
                }
            }
        }
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return Ok(results);
                }
            }
        }
    }
    Err("analysis timeout")
}

fn check_guard(node: Node<'_>, text: &str, lang: SeedLanguage) -> Option<GuardCheck> {
    let condition = node.child_by_field_name("condition")?;
    let keyword = condition.prev_sibling()?;
    // Skip initializers and modifiers such as C++ 'if constexpr'. The node
    // cap bounds recursive depth and the work per evaluation.
    if !matches!(keyword.kind(), "if" | "elif") || condition.descendant_count() > MAX_GUARD_NODES {
        return None;
    }
    let mut model = Model {
        lang,
        variables: Vec::new(),
    };
    let guard = model.parse(condition, text)?;
    if !guard.is_compound() || model.variables.is_empty() {
        return None;
    }
    let [no, yes] = model.witnesses(&guard)?;
    let point = keyword.start_position();
    let mut result = GuardCheck {
        line: point.row + 1,
        column: text
            .get(keyword.start_byte() - point.column..keyword.start_byte())?
            .chars()
            .count()
            + 1,
        variable: model
            .variables
            .iter()
            .map(|v| v.name)
            .collect::<Vec<_>>()
            .join(", "),
        when_true: None,
        when_false: None,
        assignments: None,
    };
    let first = &model.variables[0];
    if model.variables.len() == 1 && !first.boolean && !first.name.contains('.') {
        result.when_true = yes.map(|values| values[0]);
        result.when_false = no.map(|values| values[0]);
    } else {
        result.assignments = Some((
            yes.map(|v| model.describe(v)),
            no.map(|v| model.describe(v)),
        ));
    }
    Some(result)
}

enum Operand {
    Literal(i64),
    Name(usize),
}

impl Operand {
    fn value(&self, values: &Values) -> i64 {
        match self {
            Self::Literal(n) => *n,
            Self::Name(i) => values[*i],
        }
    }
}

enum Guard {
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Bool(bool),
    Flag(usize),
    Compare(Operand, Operand, fn(i64, i64) -> bool),
}

impl Guard {
    fn is_compound(&self) -> bool {
        match self {
            Self::And(..) | Self::Or(..) => true,
            Self::Not(inner) => inner.is_compound(),
            _ => false,
        }
    }

    fn eval(&self, values: &Values) -> bool {
        match self {
            Self::And(a, b) => a.eval(values) && b.eval(values),
            Self::Or(a, b) => a.eval(values) || b.eval(values),
            Self::Not(a) => !a.eval(values),
            Self::Bool(value) => *value,
            Self::Flag(i) => values[*i] != 0,
            Self::Compare(a, b, test) => test(a.value(values), b.value(values)),
        }
    }
}

struct Variable<'a> {
    name: &'a str,
    boolean: bool,
    // Names compared with one another must share representatives.
    group: usize,
    constants: Vec<i64>,
}

struct Model<'a> {
    lang: SeedLanguage,
    variables: Vec<Variable<'a>>,
}

impl<'a> Model<'a> {
    fn describe(&self, values: Values) -> String {
        self.variables
            .iter()
            .zip(values)
            .map(|(var, x)| {
                let value = if var.boolean {
                    (x != 0).to_string()
                } else {
                    x.to_string()
                };
                format!("{} = {value}", var.name)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    // In each open interval between successive literals (including both tails),
    // n integer names can occupy at most n distinct positions. Keep the first
    // or last n integers there, or the whole gap if shorter. Mapping used values
    // to these positions in order preserves every comparison, including ties.
    // i32 literals leave room for all offsets in i64.
    fn domain(&self, var: &Variable<'_>) -> Vec<i64> {
        if var.boolean {
            return vec![0, 1];
        }
        let group = self
            .variables
            .iter()
            .filter(|other| other.group == var.group);
        let n = group.clone().count() as i64;
        let mut domain = Vec::new();
        for &c in group.flat_map(|v| &v.constants) {
            domain.push(c);
            for offset in 1..=n {
                domain.extend([c - offset, c + offset]);
            }
        }
        if domain.is_empty() {
            return (0..n).collect();
        }
        // Keep the original literal-first witness order for single integers.
        // Favor small, nonnegative examples for compound assignments.
        if self.variables.len() > 1 {
            domain.sort_unstable_by_key(|n| (n.abs(), *n < 0));
            domain.dedup();
        }
        domain
    }

    fn witnesses(&self, guard: &Guard) -> Option<[Option<Values>; 2]> {
        let mut domains = Vec::new();
        let mut count = 1;
        for variable in &self.variables {
            let domain = self.domain(variable);
            count *= domain.len();
            if count > MAX_TUPLES {
                return None; // Never infer impossibility from a partial search.
            }
            domains.push(domain);
        }
        let mut witnesses = [None, None];
        for mut index in 0..count {
            let mut values = [0; MAX_VARIABLES];
            for (slot, domain) in values.iter_mut().zip(&domains) {
                *slot = domain[index % domain.len()];
                index /= domain.len();
            }
            witnesses[guard.eval(&values) as usize].get_or_insert(values);
            if witnesses.iter().all(Option::is_some) {
                break;
            }
        }
        Some(witnesses)
    }

    fn bind(&mut self, node: Node<'_>, text: &'a str, boolean: bool) -> Option<usize> {
        let name = path_name(node, text)?;
        for (i, other) in self.variables.iter().enumerate() {
            if name == other.name {
                return (boolean == other.boolean).then_some(i);
            }
            // A scalar cannot also be the object owning another field.
            if name
                .strip_prefix(other.name)
                .is_some_and(|s| s.starts_with('.'))
                || other
                    .name
                    .strip_prefix(name)
                    .is_some_and(|s| s.starts_with('.'))
            {
                return None;
            }
        }
        let i = self.variables.len();
        if i >= MAX_VARIABLES {
            return None;
        }
        self.variables.push(Variable {
            name,
            boolean,
            group: i,
            constants: Vec::new(),
        });
        Some(i)
    }

    fn parse(&mut self, node: Node<'_>, text: &'a str) -> Option<Guard> {
        let node = unwrapped(node)?;
        match node.kind() {
            "call_expression" if self.lang == SeedLanguage::Rust => {
                return self.rust_range(node, text)
            }
            "unary_expression" | "not_operator"
                if node.child_count() == 2 && matches!(node.child(0)?.kind(), "!" | "not") =>
            {
                return Some(Guard::Not(Box::new(self.parse(node.child(1)?, text)?)));
            }
            "true" | "false" | "boolean_literal" => {
                return match text.get(node.byte_range())? {
                    "true" | "True" => Some(Guard::Bool(true)),
                    "false" | "False" => Some(Guard::Bool(false)),
                    _ => None,
                };
            }
            "binary_expression" | "boolean_operator" | "comparison_operator" => {}
            _ => return Some(Guard::Flag(self.bind(node, text, true)?)),
        }
        if self.lang == SeedLanguage::Python
            && node.kind() == "comparison_operator"
            && node.child_count() == 5
        {
            let middle = unwrapped(node.child(2)?)?;
            if middle.kind() != "identifier"
                || decimal(unwrapped(node.child(0)?)?, text).is_none()
                || decimal(unwrapped(node.child(4)?)?, text).is_none()
            {
                return None;
            }
            let a = self.comparison(node.child(0)?, node.child(1)?.kind(), middle, text)?;
            let b = self.comparison(middle, node.child(3)?.kind(), node.child(4)?, text)?;
            return Some(Guard::And(Box::new(a), Box::new(b)));
        }
        // Never interpret a prefix of a longer or unsupported expression.
        if node.child_count() != 3 {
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

        self.comparison(left, op, right, text)
    }

    fn rust_range(&mut self, call: Node<'_>, text: &'a str) -> Option<Guard> {
        if call.kind() != "call_expression" || call.child_count() != 2 {
            return None;
        }
        let method = call.child_by_field_name("function")?;
        let args = call.child_by_field_name("arguments")?;
        if method.kind() != "field_expression"
            || method.child_count() != 3
            || text.get(method.child_by_field_name("field")?.byte_range())? != "contains"
            || args.child_count() != 3
        {
            return None;
        }
        let range = unwrapped(method.child_by_field_name("value")?)?;
        let arg = args.child(1)?;
        if range.kind() != "range_expression"
            || range.child_count() != 3
            || arg.kind() != "reference_expression"
            || arg.child_count() != 2
        {
            return None;
        }
        let upper_op = match range.child(1)?.kind() {
            ".." => "<",
            "..=" => "<=",
            _ => return None,
        };
        let id = arg.child_by_field_name("value")?;
        if id.kind() != "identifier"
            || decimal(unwrapped(range.child(0)?)?, text).is_none()
            || decimal(unwrapped(range.child(2)?)?, text).is_none()
        {
            return None;
        }
        let lower = self.comparison(id, ">=", range.child(0)?, text)?;
        let upper = self.comparison(id, upper_op, range.child(2)?, text)?;
        Some(Guard::And(Box::new(lower), Box::new(upper)))
    }

    fn comparison(
        &mut self,
        left: Node<'_>,
        op: &str,
        right: Node<'_>,
        text: &'a str,
    ) -> Option<Guard> {
        let test: fn(i64, i64) -> bool = match op {
            "<" => |x, y| x < y,
            "<=" => |x, y| x <= y,
            ">" => |x, y| x > y,
            ">=" => |x, y| x >= y,
            "==" | "===" => |x, y| x == y,
            "!=" | "!==" => |x, y| x != y,
            _ => return None,
        };
        let mut operand = |node| {
            let node = unwrapped(node)?;
            Some(match decimal(node, text) {
                Some(value) => Operand::Literal(value),
                None => Operand::Name(self.bind(node, text, false)?),
            })
        };
        let a = operand(left)?;
        let b = operand(right)?;
        match (&a, &b) {
            (Operand::Name(i), Operand::Literal(c)) | (Operand::Literal(c), Operand::Name(i)) => {
                self.variables[*i].constants.push(*c);
            }
            (Operand::Name(i), Operand::Name(j)) if matches!(op, "<" | "<=" | ">" | ">=") => {
                let old = self.variables[*j].group;
                let new = self.variables[*i].group;
                for v in &mut self.variables {
                    if v.group == old {
                        v.group = new;
                    }
                }
            }
            _ => return None,
        }
        Some(Guard::Compare(a, b, test))
    }
}

// Exact dotted spelling keeps repeated occurrences canonical. Reject index
// operations, calls, optional chaining, dereferences, tuple fields and escapes.
fn path_name<'a>(mut node: Node<'_>, text: &'a str) -> Option<&'a str> {
    let name = text.get(node.byte_range())?;
    if name.len() > 128
        || !name.split('.').all(|part| {
            !part.is_empty()
                && !part.as_bytes()[0].is_ascii_digit()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
        })
    {
        return None;
    }
    while matches!(
        node.kind(),
        "field_expression"
            | "field_access"
            | "member_expression"
            | "attribute"
            | "selector_expression"
    ) {
        if node.child_count() != 3
            || node.child(1)?.kind() != "."
            || !matches!(
                node.child(2)?.kind(),
                "identifier" | "field_identifier" | "property_identifier"
            )
        {
            return None;
        }
        node = node.child(0)?;
    }
    (node.kind() == "identifier" || (name.contains('.') && matches!(node.kind(), "self" | "this")))
        .then_some(name)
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
    fn analysis_separates_syntax_coverage_from_guard_results() {
        let path = Path::new("f.rs");
        let source = "fn f(x: i32) { if x < 1 || x > 1 {} }";
        assert_eq!(analyze(source, path, 1).unwrap()[0].when_false, Some(1));
        assert_eq!(analyze(source, path, 0), Ok(vec![]));
        assert_eq!(analyze("fn f() {}", path, 1), Ok(vec![]));
        assert_eq!(analyze("fn f(", path, 0), Err("syntax error"));
        assert_eq!(
            analyze("let = ;", Path::new("f.js"), 1),
            Err("syntax error")
        );
        assert_eq!(analyze("x = 1\n", Path::new("f.rb"), 1), Ok(vec![]));
        assert_eq!(analyze("{}", Path::new("f.json"), 1), Ok(vec![]));
        assert_eq!(analyze("{", Path::new("f.json"), 1), Err("syntax error"));
        assert_eq!(
            analyze(source, Path::new("f.txt"), 1),
            Err("unsupported language")
        );
        let mut large = format!("//{}", " ".repeat(512 * 1024 - 2));
        assert_eq!(analyze(&large, path, 1), Ok(vec![]));
        large.push(' ');
        assert_eq!(analyze(&large, path, 1), Err("file too large"));
    }

    #[test]
    fn rust_distinguishes_a_borrow_of_raw_from_raw_pointers() {
        let path = Path::new("f.rs");
        let source = "fn f(mut raw: i32) {
            let _ = &raw const raw;
            let _ = &raw mut raw;
            if (0..2).contains(&raw) {}
        }";
        let guards = analyze(source, path, 1).unwrap();
        assert_eq!(guards[0].variable, "raw");
        assert_eq!(
            analyze("fn f() { g(&raw const ); }", path, 1),
            Err("syntax error")
        );
    }

    #[test]
    fn rust_ranges_use_the_correct_endpoint_and_match_guard_location() {
        let source = "fn f(arg: Option<i32>) { match arg {\n    Some(x) if (1..=1).contains(&x) => {}, _ => {} } }";
        let found = analyze(source, Path::new("f.rs"), 1).unwrap();
        assert_eq!((found[0].line, found[0].column), (2, 13));
        assert_eq!(found[0].when_true, Some(1));
        assert_eq!(rust("(1..1).contains(&x)")[0].when_true, None);
        assert_eq!(rust("!(-1..0).contains(&x)")[0].when_false, Some(-1));
        assert_eq!(rust("!(4..=3).contains(&x)")[0].when_false, None);
        assert_eq!(rust("(0..10).contains(&x) && x >= 10")[0].when_true, None);
        assert_eq!(
            rust("(0..=10).contains(&x) && x >= 10")[0].when_true,
            Some(10)
        );
        let mixed = &rust("(0..10).contains(&x) && y > 5")[0];
        assert_eq!(
            mixed.assignments.as_ref().unwrap().0.as_deref(),
            Some("x = 0, y = 6")
        );
        for expr in [
            "other.contains(&x)",
            "(0..10).other(&x)",
            "(0..10).contains(&mut x)",
            "(0..10).contains(&f())",
            "(..10).contains(&x)",
            "(0..end).contains(&x)",
            "(0..10).contains(&x, &y)",
            "(0..10).contains(x)",
            "(0..10).contains(&x) && f()",
            "(0..10).contains(&a.x)",
        ] {
            assert!(rust(expr).is_empty(), "{expr}");
        }
    }

    #[test]
    fn python_two_sided_literal_bounds_are_one_guard() {
        let path = Path::new("f.py");
        let python = |expr| analyze(&format!("if {expr}:\n    pass\n"), path, 1).unwrap();
        assert_eq!(python("0 <= x < 1")[0].when_true, Some(0));
        assert_eq!(python("1 >= x > 0")[0].when_true, Some(1));
        assert_eq!(python("-1 < x < 0")[0].when_true, None);
        assert_eq!(python("0 < x < 2 and x == 3")[0].when_true, None);
        let mixed = &python("0 < x < 2 and y == 3")[0];
        assert_eq!(
            mixed.assignments.as_ref().unwrap().0.as_deref(),
            Some("x = 1, y = 3")
        );
        for expr in ["x < 0 < x", "0 < f() < 1", "0 < x < y", "0 is x < 1"] {
            assert!(python(expr).is_empty(), "{expr}");
        }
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
    fn compound_assignments_are_complete_and_share_repeated_names() {
        let flag = &rust("!enabled && selected")[0];
        assert_eq!(flag.variable, "enabled, selected");
        assert_eq!((flag.when_true, flag.when_false), (None, None));
        assert_eq!(
            flag.assignments,
            Some((
                Some("enabled = false, selected = true".into()),
                Some("enabled = false, selected = false".into())
            ))
        );
        let contradiction = &rust("(enabled && !enabled) || false")[0];
        assert_eq!(
            contradiction.assignments,
            Some((None, Some("enabled = false".into())))
        );
        let tautology = &rust("!selected || (true && selected)")[0];
        assert_eq!(
            tautology.assignments,
            Some((Some("selected = false".into()), None))
        );
        let mixed = &rust("self.enabled && self.width > 0 && self.width < 2")[0];
        assert_eq!(
            mixed.assignments.as_ref().unwrap().0.as_deref(),
            Some("self.enabled = true, self.width = 1")
        );
        let field = &rust("range.end_byte == 0 || line_count == 0")[0];
        assert_eq!(
            field.assignments,
            Some((
                Some("range.end_byte = 0, line_count = 0".into()),
                Some("range.end_byte = 1, line_count = 1".into())
            ))
        );
        let impossible = &rust("a.x > 1 && a.x <= 1")[0];
        assert_eq!(impossible.assignments.as_ref().unwrap().0, None);
        assert_eq!(rust("!(x > 0 && x < 1)")[0].when_false, None);
        assert!(rust("x == 1 || x == 2")[0].assignments.is_none());
    }

    #[test]
    fn joint_integer_domains_preserve_strict_order_and_ties() {
        // Sampling just the immediate neighbors of 0 would omit the two
        // larger integers needed in the unbounded upper interval.
        let narrow = &rust("0 < x && x < y && y < z")[0];
        assert_eq!(
            narrow.assignments.as_ref().unwrap().0.as_deref(),
            Some("x = 1, y = 2, z = 3")
        );
        let empty = &rust("0 < x && x < y && y < z && z < 3")[0];
        assert_eq!(empty.assignments.as_ref().unwrap().0, None);
        let tie = &rust("x <= y && y <= x")[0];
        assert_eq!(
            tie.assignments.as_ref().unwrap().0.as_deref(),
            Some("x = 0, y = 0")
        );
        let total = &rust("x < y || y <= x")[0];
        assert_eq!(total.assignments.as_ref().unwrap().1, None);
        let cyclic = &rust("x < y && z <= x && y < z")[0];
        assert_eq!(cyclic.assignments.as_ref().unwrap().0, None);
        let bounds = &rust("nx < 0 || ny < 0 || nx >= width || ny >= height")[0];
        let (yes, no) = bounds.assignments.as_ref().unwrap();
        assert!(yes.is_some() && no.is_some());
    }

    #[test]
    fn field_paths_and_booleans_across_grammars() {
        for (ext, source) in [
            ("py", "if not a.b and x > 0:\n    pass"),
            ("js", "if (!a.b && x > 0) {}"),
            ("ts", "if (!a.b && x > 0) {}"),
            ("java", "class F { void f() { if (!a.b && x > 0) {} } }"),
            ("c", "void f() { if (!a.b && x > 0) {} }"),
            ("cpp", "void f() { if (!a.b && x > 0) {} }"),
            ("go", "package p\nfunc f() { if !a.b && x > 0 {} }\n"),
            ("rs", "fn f() { if !a.b && x > 0 {} }"),
        ] {
            let found = check(source, Path::new(&format!("f.{ext}")), 1);
            assert_eq!(found.len(), 1, "{ext}");
            assert_eq!(
                found[0].assignments.as_ref().unwrap().0.as_deref(),
                Some("a.b = false, x = 1"),
                "{ext}"
            );
        }
    }

    #[test]
    fn reject_ambiguous_or_over_budget_conditions_before_reporting() {
        for expr in [
            "x && x > 0",
            "x > 0 && !x",
            "a && a.b",
            "a.b.c && a.b",
            "a < b && b",
            "a == b || b == a",
            "a && f().x",
            "a && b[0]",
            "a.0 && b",
            "a.b() && c",
            "a && *b",
            "true && false",
            "!enabled",
            "a && b && c && d && e && f && g",
            // 5 linked names require 3125 tuples even without constants.
            "a < b && b < c && c < d && d < e",
        ] {
            assert!(rust(expr).is_empty(), "{expr}");
        }
        assert!(check("if (a?.b || c) {}", Path::new("f.js"), 1).is_empty());
        assert!(check("void f() { if (a->b || c) {} }", Path::new("f.c"), 1).is_empty());
    }

    #[test]
    fn never_checks_a_subexpression_of_an_unsupported_guard() {
        for expr in [
            "x > 0",
            "x > 0 && x < 1 || ready()",
            "x > 0 && x < 1 && f(x)",
            "x > 0 && x < 1 && x == x",
            "x > 0 && x + 1 < 3",
            "x < 1 && x > 0u32",
            "x > 0 && x < 2147483648",
            "x < 0 && x > -2147483649",
            "x > 0 && x < 010",
            "x > 0 && x < 0xff",
            "x > 0 && x < 1.5",
            "(x > 0) & (x < 1)",
        ] {
            assert!(rust(expr).is_empty(), "{expr}");
        }
        for (path, code) in [
            ("f.rs", "fn f() { if x > 0 && x < 2 {}"),
            (
                "f.rs",
                "// if x > 0 && x < 2 {}\nconst S: &str = \"if x > 0 && x < 2 {}\";",
            ),
            ("f.py", "if 0 < x < 2 < 3 and x == 3:\n    pass"),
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
