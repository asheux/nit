//! Can an independent compound guard take both outcomes? Each plain name or
//! dotted field path denotes one stable value. Distinct paths are independent,
//! with no aliasing, getters or side effects. Bare predicates denote booleans,
//! comparison operands denote mathematical integers. Order between two names
//! uses integer order. Equality requires an integer literal on one side. A Python
//! chain `lo <= x < hi` denotes the conjunction of its two comparisons. Rust
//! `(lo..hi).contains(&x)` and `(lo..=hi).contains(&x)` assume standard integer
//! range membership. Literal bounds must be decimal i32 values. Each if/else-if
//! condition or Rust match-arm guard stands alone, independent of earlier arms and patterns.
//! This does not model source types, macro expansion or program reachability.
//! C/C++ guards skip known constant names and require a visible input declaration
//! for all-caps names or after an include, since headers are outside this input.

use std::{
    path::Path,
    time::{Duration, Instant},
};
use tree_sitter::{Node, ParseOptions, Parser};

use crate::source::SourceLanguage;

mod c_names;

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

/// Conditions visited but outside the supported model. Keep only a bounded
/// sample of one-based lines, never source text or speculative witnesses.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UnmodeledConditions {
    pub count: usize,
    pub lines: Vec<usize>,
}

pub const MAX_UNMODELED_LOCATIONS: usize = 32;
const MAX_BYTES: usize = 512 * 1024;
const MAX_GUARD_NODES: usize = 128;
const MAX_VARIABLES: usize = 6;
const MAX_TUPLES: usize = 1024;
const BUDGET: Duration = Duration::from_millis(200);
type Values = [i64; MAX_VARIABLES];

/// Return up to `limit` fully checked guards in source order. Ignore unknown
/// languages, malformed files and guards outside the supported fragment.
/// This best-effort helper also returns an empty list on timeout. Use
/// [`analyze_detailed`] when absence of results is evidence of coverage.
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
    analyze_detailed(text, path, limit).map_err(|e| match e {
        AnalysisError::Syntax { .. } => "syntax error",
        AnalysisError::Other(reason) => reason,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisError {
    /// First parser recovery site, in one-based lines and character columns.
    Syntax {
        line: usize,
        column: usize,
    },
    Other(&'static str),
}

impl From<&'static str> for AnalysisError {
    fn from(reason: &'static str) -> Self {
        Self::Other(reason)
    }
}

fn parser_error(mut node: Node<'_>, text: &str, expired: &impl Fn() -> bool) -> AnalysisError {
    // Follow the first erroneous subtree. Never retain text or accept guards
    // from the surrounding partial tree, even if most of the file parsed.
    let mut cursor = node.walk();
    while !node.is_error() && !node.is_missing() {
        if expired() {
            return AnalysisError::Other("analysis timeout");
        }
        let child = node.children(&mut cursor).find(Node::has_error);
        if expired() {
            return AnalysisError::Other("analysis timeout");
        }
        let Some(child) = child else {
            break;
        };
        node = child;
    }
    let line = node.start_position().row + 1;
    let prefix = text.get(..node.start_byte()).unwrap_or_default();
    let column = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    AnalysisError::Syntax { line, column }
}

/// Like [`analyze`], retaining parser locations for coverage diagnostics.
pub fn analyze_detailed(
    text: &str,
    path: &Path,
    limit: usize,
) -> Result<Vec<GuardCheck>, AnalysisError> {
    analyze_with_budget(text, path, limit, BUDGET)
}

fn analyze_with_budget(
    text: &str,
    path: &Path,
    limit: usize,
    budget: Duration,
) -> Result<Vec<GuardCheck>, AnalysisError> {
    scan_with_budget(text, path, limit, budget).map(|(guards, _)| guards)
}

/// Report unsupported candidates encountered before the modeled guard limit.
/// No counts are inferred for an unvisited suffix or a failed parse.
pub fn analyze_for_scan(
    text: &str,
    path: &Path,
    limit: usize,
) -> Result<(Vec<GuardCheck>, UnmodeledConditions), AnalysisError> {
    scan_with_budget(text, path, limit, BUDGET)
}

fn scan_with_budget(
    text: &str,
    path: &Path,
    limit: usize,
    budget: Duration,
) -> Result<(Vec<GuardCheck>, UnmodeledConditions), AnalysisError> {
    if text.len() > MAX_BYTES {
        return Err("file too large".into());
    }
    let lang = SourceLanguage::detect(path)?;
    let mut parser = Parser::new();
    parser
        .set_language(&lang.ts_language())
        .map_err(|_| "parser unavailable")?;
    // Set up the fixed grammar before charging time to the input. A cold
    // grammar page-in can exceed the entire budget on a busy CI runner.
    let start = Instant::now();
    let expired = || start.elapsed() >= budget;
    let mut cancel = |_: &tree_sitter::ParseState| expired();
    let options = ParseOptions::new().progress_callback(&mut cancel);
    let tree = parser
        .parse_with_options(
            &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
        .ok_or("analysis timeout")?;
    // Tree-sitter polls cooperatively. A small parse may never poll, and
    // the last guard or diagnostic can finish after the last traversal poll.
    // Check once at the publication boundary, including syntax-only results.
    let result = collect_guards(tree.root_node(), text, lang, limit, &expired);
    if expired() {
        Err("analysis timeout".into())
    } else {
        result
    }
}

fn collect_guards(
    root: Node<'_>,
    text: &str,
    lang: SourceLanguage,
    limit: usize,
    expired: &impl Fn() -> bool,
) -> Result<(Vec<GuardCheck>, UnmodeledConditions), AnalysisError> {
    use SourceLanguage::*;
    if root.has_error() {
        return Err(parser_error(root, text, expired));
    }
    let mut results = Vec::new();
    let mut unmodeled = UnmodeledConditions::default();
    if limit == 0
        || !matches!(
            lang,
            Rust | C
                | Cpp
                | Go
                | Java
                | JavaScript
                | TypeScript
                | Tsx
                | Python
                | Php
                | Ruby
                | Kotlin
                | Swift
                | Lua
                | Zig
                | CSharp
        )
        || !text.contains("if")
    {
        return Ok((results, unmodeled));
    }

    // Iterative traversal even for arbitrarily deep surrounding syntax.
    let mut cursor = root.walk();
    let mut names = matches!(lang, C | Cpp).then(c_names::Names::default);
    while !expired() {
        let node = cursor.node();
        if let Some(names) = &mut names {
            names.observe(node, text);
        }
        if matches!(
            node.kind(),
            "if_expression"
                | "if_statement"
                | "elif_clause"
                | "match_pattern"
                | "if"
                | "elsif"
                | "if_modifier"
                | "else_if_clause"
                | "elseif_statement"
        ) {
            // Bare keyword tokens and unguarded Rust patterns have no
            // condition field. Count only an actual candidate expression.
            if let Some(condition) = node.child_by_field_name("condition") {
                if let Some(result) = check_guard(node, condition, text, lang, names.as_ref()) {
                    results.push(result);
                    if results.len() == limit {
                        return Ok((results, unmodeled));
                    }
                } else {
                    unmodeled.count += 1;
                    if unmodeled.lines.len() < MAX_UNMODELED_LOCATIONS {
                        let site = if node.kind() == "match_pattern" {
                            condition
                        } else {
                            node
                        };
                        unmodeled.lines.push(site.start_position().row + 1);
                    }
                }
            }
        }
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return Ok((results, unmodeled));
                }
            }
        }
    }
    Err("analysis timeout".into())
}

fn is_c_comment(node: Node<'_>, lang: SourceLanguage) -> bool {
    matches!(lang, SourceLanguage::C | SourceLanguage::Cpp)
        && node.is_extra()
        && node.kind() == "comment"
}

// Keep every token except C/C++ comment extras, including anonymous operators
// and delimiters. Accept only an exact match, never a prefix of a longer guard.
fn exact_children<const N: usize>(node: Node<'_>, lang: SourceLanguage) -> Option<[Node<'_>; N]> {
    let mut cursor = node.walk();
    let mut tokens = node
        .children(&mut cursor)
        .filter(|n| !is_c_comment(*n, lang));
    let mut children = [node; N];
    for child in &mut children {
        *child = tokens.next()?;
    }
    tokens.next().is_none().then_some(children)
}

fn check_guard(
    node: Node<'_>,
    condition: Node<'_>,
    text: &str,
    lang: SourceLanguage,
    names: Option<&c_names::Names<'_>>,
) -> Option<GuardCheck> {
    // Bound recursive depth and evaluation work before skipping comments.
    let mut remaining = MAX_GUARD_NODES.checked_sub(condition.descendant_count())?;
    let mut before = condition.prev_sibling()?;
    while is_c_comment(before, lang) {
        remaining = remaining.checked_sub(1)?;
        before = before.prev_sibling()?;
    }
    // Some grammars put the delimiters outside the condition field.
    // Require the entire condition, not the first item of a condition list.
    let keyword = match lang {
        SourceLanguage::CSharp | SourceLanguage::Kotlin | SourceLanguage::Zig => {
            if before.kind() != "(" || condition.next_sibling()?.kind() != ")" {
                return None;
            }
            // Zig captures signal optional/error-union handling, not a Boolean test.
            if lang == SourceLanguage::Zig
                && node.children(&mut node.walk()).any(|child| {
                    child.kind() == "payload"
                        || (child.kind() == "else_clause"
                            && child
                                .children(&mut child.walk())
                                .any(|n| n.kind() == "payload"))
                })
            {
                return None;
            }
            before.prev_sibling()?
        }
        SourceLanguage::Swift if condition.next_sibling()?.kind() != "{" => return None,
        _ => before,
    };
    // Skip initializers and modifiers such as C++ 'if constexpr'.
    if !matches!(keyword.kind(), "if" | "elif" | "elsif" | "elseif") {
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
    if let Some(names) = names {
        if !model.variables.iter().all(|v| names.is_input(v.name)) {
            return None;
        }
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
    lang: SourceLanguage,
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
        let name = path_name(node, text, self.lang)?;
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
        let node = unwrapped(node, self.lang)?;
        if self.lang == SourceLanguage::Swift && swift_infix(node) {
            let mut parts = Vec::new();
            swift_parts(node, &mut parts)?;
            return self.swift_guard(&parts, text);
        }
        // Kotlin's grammar represents the literal keywords as identifiers.
        if self.lang == SourceLanguage::Kotlin && node.kind() == "identifier" {
            match text.get(node.byte_range())? {
                "true" => return Some(Guard::Bool(true)),
                "false" => return Some(Guard::Bool(false)),
                _ => {}
            }
        }
        match node.kind() {
            "call_expression" if self.lang == SourceLanguage::Swift => {
                return Some(Guard::Not(Box::new(
                    self.parse(swift_negated(node)?, text)?,
                )));
            }
            "call_expression" if self.lang == SourceLanguage::Rust => {
                return self.rust_range(node, text)
            }
            "unary_expression"
            | "not_operator"
            | "unary"
            | "unary_op_expression"
            | "prefix_expression"
            | "prefix_unary_expression" => {
                let [op, inner] = exact_children(node, self.lang)?;
                if !matches!(text.get(op.byte_range())?, "!" | "not") {
                    return None;
                }
                return Some(Guard::Not(Box::new(self.parse(inner, text)?)));
            }
            "true" | "false" | "boolean_literal" | "boolean" => {
                return match text.get(node.byte_range())? {
                    "true" | "True" => Some(Guard::Bool(true)),
                    "false" | "False" => Some(Guard::Bool(false)),
                    _ => None,
                };
            }
            "binary_expression" | "boolean_operator" | "comparison_operator" | "binary" => {}
            _ => return Some(Guard::Flag(self.bind(node, text, true)?)),
        }
        if self.lang == SourceLanguage::Python
            && node.kind() == "comparison_operator"
            && node.child_count() == 5
        {
            let middle = unwrapped(node.child(2)?, self.lang)?;
            if middle.kind() != "identifier"
                || decimal(unwrapped(node.child(0)?, self.lang)?, text).is_none()
                || decimal(unwrapped(node.child(4)?, self.lang)?, text).is_none()
            {
                return None;
            }
            let a = self.comparison(node.child(0)?, node.child(1)?.kind(), middle, text)?;
            let b = self.comparison(middle, node.child(3)?.kind(), node.child(4)?, text)?;
            return Some(Guard::And(Box::new(a), Box::new(b)));
        }
        let [left, operator, right] = exact_children(node, self.lang)?;
        let op = operator.kind();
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

    // Swift defers operator precedence to the compiler. Split logical OR
    // before AND, then require at most one comparison per remaining term.
    fn swift_guard(&mut self, parts: &[Node<'_>], text: &'a str) -> Option<Guard> {
        if let [atom] = parts {
            return self.parse(*atom, text);
        }
        for op in ["||", "&&"] {
            if let Some(i) = parts.iter().position(|node| node.kind() == op) {
                let left = Box::new(self.swift_guard(&parts[..i], text)?);
                let right = Box::new(self.swift_guard(&parts[i + 1..], text)?);
                return Some(if op == "||" {
                    Guard::Or(left, right)
                } else {
                    Guard::And(left, right)
                });
            }
        }
        match parts {
            [left, op, right] => self.comparison(*left, text.get(op.byte_range())?, *right, text),
            [minus, number, op, right]
                if minus.kind() == "-" && number.kind() == "integer_literal" =>
            {
                let value = signed_decimal(text.get(minus.start_byte()..number.end_byte())?)?;
                let name = self.bind(unwrapped(*right, self.lang)?, text, false)?;
                self.compare_values(
                    Operand::Literal(value),
                    text.get(op.byte_range())?,
                    Operand::Name(name),
                )
            }
            _ => None,
        }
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
        let range = unwrapped(method.child_by_field_name("value")?, self.lang)?;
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
            || decimal(unwrapped(range.child(0)?, self.lang)?, text).is_none()
            || decimal(unwrapped(range.child(2)?, self.lang)?, text).is_none()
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
        let mut operand = |node| {
            let node = unwrapped(node, self.lang)?;
            Some(match decimal(node, text) {
                Some(value) => Operand::Literal(value),
                None => Operand::Name(self.bind(node, text, false)?),
            })
        };
        let a = operand(left)?;
        let b = operand(right)?;
        self.compare_values(a, op, b)
    }

    fn compare_values(&mut self, a: Operand, op: &str, b: Operand) -> Option<Guard> {
        // Kotlin and Swift use === for identity. Ruby's === is case matching.
        if matches!(op, "===" | "!==")
            && !matches!(
                self.lang,
                SourceLanguage::JavaScript
                    | SourceLanguage::TypeScript
                    | SourceLanguage::Tsx
                    | SourceLanguage::Php
            )
        {
            return None;
        }
        let test: fn(i64, i64) -> bool = match op {
            "<" => |x, y| x < y,
            "<=" => |x, y| x <= y,
            ">" => |x, y| x > y,
            ">=" => |x, y| x >= y,
            "==" | "===" => |x, y| x == y,
            "!=" | "!==" => |x, y| x != y,
            "~=" if self.lang == SourceLanguage::Lua => |x, y| x != y,
            _ => return None,
        };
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

// Swift represents !(condition) as a call. Accept only a literal bang
// followed by a single, unlabeled expression in parentheses.
fn swift_negated(call: Node<'_>) -> Option<Node<'_>> {
    let suffix = call.child(1)?;
    let args = suffix.child(0)?;
    let arg = args.child(1)?;
    if call.child_count() == 2
        && call.child(0)?.kind() == "bang"
        && call.child(0)?.end_byte() == suffix.start_byte()
        && suffix.kind() == "call_suffix"
        && suffix.child_count() == 1
        && args.kind() == "value_arguments"
        && args.child_count() == 3
        && args.child(0)?.kind() == "("
        && args.child(2)?.kind() == ")"
        && arg.kind() == "value_argument"
        && arg.child_count() == 1
    {
        arg.child(0)
    } else {
        None
    }
}

// The Swift grammar can parse a > 0 && a < 2 as a > (0 && (a < 2)).
// Keep explicit parentheses intact when flattening the infix sequence.
fn swift_infix(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "conjunction_expression"
            | "disjunction_expression"
            | "comparison_expression"
            | "equality_expression"
            | "infix_expression"
    ) || (node.kind() == "prefix_expression"
        && node
            .child(1)
            .is_some_and(|child| child.kind() == "infix_expression"))
}

fn swift_parts<'t>(node: Node<'t>, parts: &mut Vec<Node<'t>>) -> Option<()> {
    if !swift_infix(node) {
        parts.push(node);
    } else if node.kind() == "prefix_expression" {
        // The grammar groups -9 <= x as -(9 <= x). Retain the minus
        // token and accept it only on a contiguous decimal literal.
        if node.child_count() != 2
            || node.child(0)?.kind() != "-"
            || node.child(1)?.child(0)?.kind() != "integer_literal"
        {
            return None;
        }
        parts.push(node.child(0)?);
        swift_parts(node.child(1)?, parts)?;
    } else if node.child_count() == 3 {
        swift_parts(node.child(0)?, parts)?;
        parts.push(node.child(1)?);
        swift_parts(node.child(2)?, parts)?;
    } else {
        return None;
    }
    Some(())
}

// Exact dotted spelling keeps repeated occurrences canonical. Reject index
// operations, calls, optional chaining, dereferences, tuple fields and escapes.
fn path_name<'a>(mut node: Node<'_>, text: &'a str, lang: SourceLanguage) -> Option<&'a str> {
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
    if lang == SourceLanguage::Php {
        // Bare PHP names are constants. Only a literal $name is a variable.
        return (node.kind() == "variable_name"
            && node.child_count() == 2
            && node.child(0)?.kind() == "$"
            && node.child(1)?.kind() == "name")
            .then_some(name);
    }
    if lang == SourceLanguage::Kotlin
        && matches!(name.split('.').next()?, "null" | "true" | "false")
    {
        return None;
    }
    if lang == SourceLanguage::Swift {
        while node.kind() == "navigation_expression" && node.child_count() == 2 {
            let suffix = node.child(1)?;
            if suffix.kind() != "navigation_suffix"
                || suffix.child_count() != 2
                || suffix.child(0)?.kind() != "."
                || suffix.child(1)?.kind() != "simple_identifier"
            {
                return None;
            }
            node = node.child(0)?;
        }
        return (node.kind() == "simple_identifier").then_some(name);
    }
    while matches!(
        node.kind(),
        "field_expression"
            | "member_access_expression"
            | "navigation_expression"
            | "dot_index_expression"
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

fn unwrapped(mut node: Node<'_>, lang: SourceLanguage) -> Option<Node<'_>> {
    while matches!(
        node.kind(),
        "parenthesized_expression"
            | "condition_clause"
            | "parenthesized_statements"
            | "tuple_expression"
    ) {
        let [open, inner, close] = exact_children(node, lang)?;
        if open.kind() != "(" || close.kind() != ")" {
            return None;
        }
        node = inner;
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
            | "unary"
            | "prefix_expression"
            | "prefix_unary_expression"
            | "unary_op_expression"
    ) {
        return None;
    }
    signed_decimal(text.get(node.byte_range())?)
}

fn signed_decimal(raw: &str) -> Option<i64> {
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

    #[test]
    fn expired_parses_cannot_publish_empty_success() {
        for (source, path, limit) in [
            ("void f() { if (true) {} }", "sample.cpp", 0),
            ("int x;", "sample.cpp", 1),
            ("{}", "sample.json", 1),
            ("theorem sample : True := by\n  trivial\n", "sample.lean", 1),
        ] {
            assert_eq!(
                analyze_with_budget(source, Path::new(path), limit, Duration::ZERO),
                Err(AnalysisError::Other("analysis timeout")),
                "{path}, limit {limit}",
            );
            assert_eq!(
                analyze_with_budget(source, Path::new(path), limit, Duration::MAX),
                Ok(vec![]),
            );
        }
    }

    #[test]
    fn lean_proofs_parse_without_guard_claims_and_reject_incomplete_declarations() {
        // Exercise the full grammar corpus independently of the CLI's wall-clock limit.
        let proofs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nit-verify/proofs");
        for name in [
            "Inspect",
            "Claims",
            "GuardDomain",
            "Recovery",
            "Progress",
            "Visible",
        ] {
            let path = proofs.join(format!("{name}.lean"));
            let mut source = std::fs::read_to_string(&path).unwrap();
            assert_eq!(
                scan_with_budget(&source, &path, 1, Duration::MAX),
                Ok((vec![], UnmodeledConditions::default())),
                "{name}"
            );
            source.push_str("\ntheorem partialProof : True := by\n");
            let broken = scan_with_budget(&source, &path, 1, Duration::MAX);
            assert!(
                matches!(broken, Err(AnalysisError::Syntax { .. })),
                "{name}: {broken:?}"
            );
        }
    }

    // Assert grammar semantics without depending on worker scheduling.
    // An unexpected parse failure must not look like an unsupported guard.
    fn fixture(source: &str, path: &Path, limit: usize) -> Vec<GuardCheck> {
        analyze_with_budget(source, path, limit, Duration::MAX)
            .unwrap_or_else(|err| panic!("{path:?}: {err:?} in {source}"))
    }

    fn rust(guard: &str) -> Vec<GuardCheck> {
        fixture(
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
        let guards = fixture(source, path, 1);
        assert_eq!(guards[0].variable, "raw");
        assert_eq!(
            analyze("fn f() { g(&raw const ); }", path, 1),
            Err("syntax error")
        );
    }

    #[test]
    fn rust_ranges_use_the_correct_endpoint_and_match_guard_location() {
        let source = "fn f(arg: Option<i32>) { match arg {\n    Some(x) if (1..=1).contains(&x) => {}, _ => {} } }";
        let found = fixture(source, Path::new("f.rs"), 1);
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
        let python = |expr| fixture(&format!("if {expr}:\n    pass\n"), path, 1);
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
    fn scan_counts_only_candidates_with_conditions_and_stops_at_the_limit() {
        let text = r#"fn classify(x:i32) {
    // if x is a comment
    match x {
        0 => (),
        _ if predicate(x) => (),
        _ => ()
    }
    if x > 0 && x < 4 {}
    if x == 0 {}
}"#;
        for (limit, expected) in [(0, vec![]), (1, vec![5]), (2, vec![5, 9])] {
            let (guards, skipped) =
                scan_with_budget(text, Path::new("f.rs"), limit, Duration::MAX).unwrap();
            assert_eq!(guards.len(), limit.min(1));
            assert_eq!(skipped.count, expected.len());
            assert_eq!(skipped.lines, expected);
        }
        let (_, skipped) = scan_with_budget(
            "if ready(): pass\nelif other(): pass\n",
            Path::new("f.py"),
            5,
            Duration::MAX,
        )
        .unwrap();
        assert_eq!(skipped.lines, [1, 2]);
        let text = "if [ -f file ]; then echo welcome; fi";
        let (_, skipped) = scan_with_budget(text, Path::new("f.sh"), 5, Duration::MAX).unwrap();
        assert_eq!(skipped.count, 0);
    }

    #[test]
    fn c_and_cpp_skip_unknown_header_bindings_without_losing_other_guards() {
        // game.h contains `enum { H, R, D, SITES, NONE = -1 };`. It is
        // outside the single-file input and cannot supply a model variable.
        let code = r#"#include "game.h"
static const char *validate(const Game *game, Order order, unsigned offline) {
    if (order.site < 0 || order.site >= SITES) return "bad site";
    if (order.battery < 0 || order.battery >= SITES) return "bad battery";
    if (siteCount <= order.site || order.site < 0) return "bad site";
    if (enabled && order.site < 0) return "disabled";
    if (order.site < 0 || order.site >= 3) return "bad site";
    return NULL;
}"#;
        for path in [Path::new("game.c"), Path::new("game.cpp")] {
            let found = fixture(code, path, 1);
            assert_eq!(found.len(), 1, "{path:?}");
            assert_eq!(found[0].line, 7);
            assert_eq!(found[0].variable, "order.site");
            assert_eq!(
                found[0].assignments.as_ref().unwrap().0.as_deref(),
                Some("order.site = -1")
            );
        }
    }

    #[test]
    fn c_and_cpp_do_not_assign_macros_enumerators_or_constants() {
        let code = r#"#define maxSites 3
enum { firstSite, lastSite };
static const int count = 3;
void f(int x) {
    if (x >= 0 && x < maxSites) {}
    if (x >= firstSite && x < lastSite) {}
    if (x >= 0 && x < count) {}
    if (x >= 0 && x < LIMIT) {}
    if (x >= 0 && x < 3) {}
}"#;
        for path in [Path::new("f.c"), Path::new("f.cpp")] {
            let found = fixture(code, path, 8);
            assert_eq!(found.len(), 1, "{path:?}: {found:?}");
            assert_eq!(found[0].line, 9);
        }
    }

    #[test]
    fn c_and_cpp_declared_inputs_are_scoped_and_case_independent() {
        let code = r#"#include "config.h"
void f(int x, int WIDTH) {
    if (x >= 0 && x < WIDTH) {}
    {
        int limit = read_limit();
        if (x >= 0 && x < limit) {}
    }
    if (x >= 0 && x < limit) {}
}
void g(int y) { if (y >= 0 && y < WIDTH) {} }"#;
        for path in [Path::new("f.c"), Path::new("f.cpp")] {
            let found = fixture(code, path, 8);
            assert_eq!(found.len(), 2, "{path:?}: {found:?}");
            assert_eq!((found[0].line, found[1].line), (3, 6));
        }
    }

    #[test]
    fn c_and_cpp_restore_shadowed_parameters_and_constants() {
        let code = r#"#include "config.h"
static const int limit = 3;
void f(int limit) {
    {
        const int limit = 2;
        if (limit > 0 && limit < 1) {}
        { int limit = read_value(); if (limit > 0 && limit < 1) {} }
        if (limit > 0 && limit < 1) {}
    }
    { int limit = read_value(); }
    { enum { limit = 3 }; if (limit > 0 && limit < 1) {} }
    if (limit > 0 && limit < 1) {}
}
void g(void) { if (limit > 0 && limit < 1) {} }
void h(void) { const int x = 3; enum { y }; }
void i(int x, int y) { if (x > 0 && x < 1) {} if (y > 0 && y < 1) {} }"#;
        for path in [Path::new("f.c"), Path::new("f.cpp")] {
            let found = fixture(code, path, 10);
            let lines: Vec<_> = found.iter().map(|g| g.line).collect();
            assert_eq!(lines, [7, 12, 16, 16], "{path:?}: {found:?}");
            assert!(found.iter().all(|g| g.when_true.is_none()));
        }
    }

    #[test]
    fn c_and_cpp_only_macros_block_member_tokens() {
        let code = r#"#include "game.h"
void f(Order order) {
    const int site = 2;
    enum { battery };
    if (order.site < 0 || order.site >= 3) {}
    if (order.battery < 0 || order.battery >= 3) {}
    if (site < 0 || site >= 3) {}
    if (battery < 0 || battery >= 3) {}
    #define site other
    if (order.site < 0 || order.site >= 3) {}
}
void g(Order order) { if (order.site < 0 || order.site >= 3) {} }"#;
        for path in [Path::new("f.c"), Path::new("f.cpp")] {
            let found = fixture(code, path, 10);
            let lines: Vec<_> = found.iter().map(|g| g.line).collect();
            assert_eq!(lines, [5, 6], "{path:?}: {found:?}");
        }
    }

    #[test]
    fn c_and_cpp_comments_preserve_the_guard_and_keyword_location() {
        for path in [Path::new("render.c"), Path::new("render.cpp")] {
            let guards = |condition: &str| {
                let source = format!("void render(int columns) {{\n    if {condition} {{}}\n}}");
                fixture(&source, path, 1)
            };
            let expected = guards("(columns < 60 && columns >= 60)");
            assert_eq!(expected[0].when_true, None);
            assert_eq!((expected[0].line, expected[0].column), (2, 5));
            for condition in [
                "(columns < 60 /* narrow */ && columns >= 60)",
                "(columns < 60 && // wide\n columns >= 60)",
                "/* size */ (/* start */ columns < 60 && columns >= 60 /* end */)",
                "((/* width */ columns) < 60 && columns /* width */ >= /* limit */ 60)",
                "(! /* narrow */ (columns >= 60) && columns >= 60)",
            ] {
                assert_eq!(guards(condition), expected, "{path:?}: {condition}");
            }
        }
    }

    #[test]
    fn c_and_cpp_comments_cannot_hide_unsupported_syntax_or_bypass_limits() {
        for path in [Path::new("f.c"), Path::new("f.cpp")] {
            let guards = |condition: &str| {
                let source = format!("void f(int x) {{ if {condition} {{}} }}");
                analyze_with_budget(&source, path, 1, Duration::MAX)
            };
            for condition in [
                "(x < 0 && /* check */ x >= 0 || ready())",
                "(x < 0 && x >= 0 /* comma */, ready())",
                "(x < 0 && x + /* offset */ 1 >= 0)",
                "(x < 0 && x >= 0 /* ok */ && x == x)",
            ] {
                assert_eq!(guards(condition), Ok(vec![]), "{path:?}: {condition}");
            }
            assert!(matches!(
                guards("(x < 0 && /* missing */ )"),
                Err(AnalysisError::Syntax { .. })
            ));
            let comments = "/**/".repeat(MAX_GUARD_NODES);
            assert_eq!(guards(&format!("({comments}x < 0 && x >= 0)")), Ok(vec![]));
            assert_eq!(guards(&format!("{comments}(x < 0 && x >= 0)")), Ok(vec![]));
        }
        for code in [
            "void f() { if constexpr /* compile time */ (x > 0 && x < 1) {} }",
            "void f() { if (int x = f(); /* init */ x > 0 && x < 1) {} }",
        ] {
            assert!(fixture(code, Path::new("f.cpp"), 1).is_empty());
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
            let found = fixture(code, Path::new(&format!("f.{ext}")), 1);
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
        let found = fixture(js, Path::new("f.js"), 2);
        assert_eq!(found.len(), 2);
        assert!(found[0].when_true.is_some());
        assert_eq!(found[0].when_false, None);
        assert!(found[1].when_true.is_some_and(|x| x != 2));
        assert_eq!(found[1].when_false, Some(2));
        let py = "if x < 0 or x >= 0:\n    pass\nelif x == 0 and x != 0:\n    pass\n";
        let found = fixture(py, Path::new("f.py"), 2);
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
            let found = fixture(source, Path::new(&format!("f.{ext}")), 1);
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
        assert!(fixture("if (a?.b || c) {}", Path::new("f.js"), 1).is_empty());
        assert!(fixture("void f() { if (a->b || c) {} }", Path::new("f.c"), 1).is_empty());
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

#[cfg(test)]
mod languages;
