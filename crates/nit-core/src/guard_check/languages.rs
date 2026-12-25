use super::*;

const EXTENSIONS: [&str; 7] = ["php", "rb", "kt", "swift", "lua", "zig", "cs"];

fn analyze_source(ext: &str, code: &str) -> Vec<GuardCheck> {
    let path = format!("sample.{ext}");
    // These tests assert syntax semantics, independent of OS scheduling.
    analyze_with_budget(code, Path::new(&path), 8, Duration::MAX)
        .unwrap_or_else(|err| panic!("{path}: {err:?} in {code}"))
}

#[test]
fn expired_budget_never_reports_a_partial_proof() {
    let source = "<?php if (false) {} elseif (!$ok && $x === 1) {}";
    assert_eq!(
        analyze_with_budget(source, Path::new("sample.php"), 8, Duration::ZERO),
        Err(AnalysisError::Other("analysis timeout"))
    );
    assert_eq!(analyze_source("php", source).len(), 1);
}

// Use the same mathematical inputs in each grammar. Unsupported cases
// must parse successfully too, so syntax errors cannot make them pass.
fn guards(ext: &str, expr: &str) -> Vec<GuardCheck> {
    let code = match ext {
        "php" => format!("<?php if ({}) {{}}", expr.replace('x', "$x")),
        "rb" => format!("def f(x)\n  if {expr}\n    return true\n  end\nend"),
        "kt" => format!("fun f(x: Int) {{ if ({expr}) {{}} }}"),
        "swift" => format!("func f(_ x: Int) {{ if {expr} {{}} }}"),
        "lua" => format!(
            "if {} then return true end",
            expr.replace("!=", "~=")
                .replace("&&", "and")
                .replace("||", "or")
        ),
        "zig" => format!(
            "fn f(x: i32) void {{ if ({}) {{}} }}",
            expr.replace("&&", "and").replace("||", "or")
        ),
        "cs" => format!("class C {{ void F(int x) {{ if ({expr}) {{}} }} }}"),
        _ => unreachable!(),
    };
    analyze_source(ext, &code)
}

#[test]
fn integer_witnesses_and_unreachable_outcomes() {
    for ext in EXTENSIONS {
        let cases = [
            ("-2 < x && x < 0", Some(-1), false),
            ("x >= 0 && x < 0", None, false),
            ("x <= 0 || x > 0", None, true),
            ("x == 1 || x != 1", None, true),
            ("x == 1 || x == 2 && x != 1", Some(1), false),
            ("(x == 1 || x == 2) && x != 1", Some(2), false),
        ];
        for (expr, witness, always) in cases {
            let found = guards(ext, expr);
            assert_eq!(found.len(), 1, "{ext}: {expr}");
            let guard = &found[0];
            assert_eq!(guard.variable, if ext == "php" { "$x" } else { "x" });
            assert_eq!(guard.when_false.is_none(), always, "{ext}: {expr}");
            if always {
                assert!(guard.when_true.is_some(), "{ext}: {expr}");
            } else {
                assert_eq!(guard.when_true, witness, "{ext}: {expr}");
            }
        }
    }
}

#[test]
fn unsupported_terms_never_leave_an_apparently_proven_prefix() {
    for ext in EXTENSIONS {
        for expr in [
            "x > 0 && x < 1 || ready()",
            "x > 0 && x < 1 && x + 1 < 3",
            "x > 0 && x < 1 && x == x",
            "x > 0 && x < 1 && x < 3.5",
            "x > 0 && x < 1 && x < 2147483648",
            "x > 0 && x < 1 || (x == 2 && ready())",
        ] {
            assert!(guards(ext, expr).is_empty(), "{ext}: {expr}");
        }
    }
}

#[test]
fn grammar_specific_conditions_are_not_partial_boolean_guards() {
    for (ext, code) in [
        ("swift", "if x > 0 && x < 1, ready() {}"),
        ("swift", "if let x = x, x > 0 && x < 1 {}"),
        ("swift", "if x > 0 && x < 1, let y = y {}"),
        ("swift", "if x > 0 && x < 1 || a?.b == 0 {}"),
        ("swift", "if x > 0 && x < 1 || y === 0 {}"),
        ("rb", "if (f(); x > 0 && x < 1) then true end"),
        ("rb", "if x > 0 && x < 1 || object.ready then true end"),
        ("rb", "if x === 0 && x != 0 then true end"),
        ("php", "<?php if ($x > 0 && $x < 1 xor $y) {}"),
        ("php", "<?php if ($$x > 0 && $$x < 1) {}"),
        ("php", "<?php if (LIMIT > 0 && LIMIT < 1) {}"),
        ("kt", "fun f() { if (x === 1 && x !== 1) {} }"),
        ("kt", "fun f() { if (x?.size == 1 && x.size < 1) {} }"),
        ("kt", "fun f() { if (x > 0 && x < 1 || x != null) {} }"),
        ("lua", "if x > 0 and x < 1 or t[1] then return end"),
        ("zig", "fn f() void { if (x > 0 and x < 1) |v| {} }"),
        (
            "zig",
            "fn f() void { if (x > 0 and x < 1) action() else |err| {} }",
        ),
        (
            "cs",
            "class C { void F() { if (x > 0 && x < 1 && y is int n) {} } }",
        ),
    ] {
        assert!(analyze_source(ext, code).is_empty(), "{ext}: {code}");
    }
}

#[test]
fn flags_paths_and_language_specific_keywords() {
    for (ext, code, expected) in [
        (
            "php",
            "<?php if (false) {} elseif (!$ok && $x === 1) {}",
            "$ok = false, $x = 1",
        ),
        (
            "rb",
            "if false\n  true\nelsif !ok && x > 0\n  true\nend",
            "ok = false, x = 1",
        ),
        (
            "kt",
            "fun f() { if (!enabled && a.x > 0) {} }",
            "enabled = false, a.x = 1",
        ),
        (
            "swift",
            "if !enabled && a.x > 0 {}",
            "enabled = false, a.x = 1",
        ),
        (
            "lua",
            "if false then return elseif not a.ok and x > 0 then return end",
            "a.ok = false, x = 1",
        ),
        (
            "zig",
            "fn f() void { if (a.ok and x > 0) {} }",
            "a.ok = true, x = 1",
        ),
        (
            "cs",
            "class C { void F() { if (!a.ok && x > 0) {} } }",
            "a.ok = false, x = 1",
        ),
    ] {
        let found = analyze_source(ext, code);
        assert_eq!(found.len(), 1, "{ext}: {code}");
        assert_eq!(
            found[0].assignments.as_ref().unwrap().0.as_deref(),
            Some(expected),
            "{ext}"
        );
    }
}

#[test]
fn keywords_and_precedence_are_language_specific() {
    let rb = analyze_source("rb", "ready if a && !a");
    assert_eq!((rb[0].line, rb[0].column), (1, 7));
    assert_eq!(rb[0].assignments.as_ref().unwrap().0, None);
    let kt = analyze_source("kt", "fun f() { if (ready && false || true) {} }");
    assert_eq!(kt[0].variable, "ready");
    assert_eq!(kt[0].assignments.as_ref().unwrap().1, None);
    let swift = analyze_source("swift", "if a && !a || true {}");
    assert_eq!(swift[0].assignments.as_ref().unwrap().1, None);
    let swift = analyze_source("swift", "if a && (!a || true) {}");
    assert!(swift[0].assignments.as_ref().unwrap().1.is_some());
}

#[test]
fn swift_prefixes_are_local_to_a_literal_or_a_parenthesized_guard() {
    for (expr, expected) in [
        ("-9 <= x && x < -8", Some(-9)),
        ("-9 <= x && x < -9", None),
        ("x < -8 && -9 <= x", Some(-9)),
        ("-9 <= x && -8 <= x && x < -7", Some(-8)),
        ("-2147483648 <= x && x < -2147483647", Some(-2147483648)),
        ("!(x > -6 && x < -4) && x == -5", None),
        ("x != 6 && !(x != 6)", None),
    ] {
        let found = guards("swift", expr);
        assert_eq!(found.len(), 1, "{expr}");
        assert_eq!(found[0].when_true, expected, "{expr}");
        assert!(found[0].when_false.is_some(), "{expr}");
    }
    // Logical OR still splits the full expression, even when the parser
    // nests it inside the minus prefix on the right of AND.
    let found = guards("swift", "x > 0 && -9 <= x || x <= 0");
    assert_eq!(found[0].when_false, None);
    for expr in [
        "!x != 0 && x == 2",
        "-x <= 1 && x > 1",
        "-9 + 1 <= x && x < -8",
        "-2147483649 <= x && x < -8",
        "-9 <= x && x < -8 || ready()",
        "!(x == 3, x == 4) && x == 3",
        "!(x == 3 || ready()) && x == 3",
        "!ready(x == 3) && x == 3",
    ] {
        assert!(guards("swift", expr).is_empty(), "{expr}");
    }
}
