//! Paired sensitivity study. Run with `cargo run --locked -p nit-core --features genome-study --example genome_study`.
//!
//! Each pair changes one checked-in Rust file. A separate rustc invocation
//! compiles the exact variants and checks expected outputs before scoring.
//! A failed probe witnesses a regression. Passing only establishes agreement
//! on those inputs. The hand-picked edits share baselines, so counts cannot
//! estimate production accuracy. A changed measurement says nothing about intent.
//!
//! Each 1 indicates a difference from the original. `counts` compares sorted
//! per-function metrics with locations removed. `seed` compares grid size,
//! density and components. `survival` compares generations, and `dynamics`
//! also includes peak population, cycle period and growth class. Any encoder
//! can trigger these columns. `tier` compares the final tier, and `delta`
//! records whether the syntax comparison produced at least one review item.
//! The simple `tokens` baseline compares all Rust leaves in order, including
//! names, operators and literal contents but skipping comments and layout.

use nit_core::genome_report::delta::analyze_delta;
use nit_core::{compute_genome_report, GenomeReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type Edit = (&'static str, &'static str, &'static str);

struct Fixture {
    path: &'static str,
    source: &'static str,
    probe: &'static str,
    rename: (&'static str, &'static str),
    equivalent: Edit,
    mutants: &'static [Edit],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        path: "text_utils.rs",
        source: include_str!("../../nit-tui/src/widgets/text_utils.rs"),
        probe: stringify!(
            truncate_text("abcd", 4) == "abcd"
                && truncate_text("abcdef", 4) == "a..."
                && truncate_text("abcdef", 3) == "abc"
                && truncate_with_ellipsis("abcde", 3) == "ab…"
        ),
        rename: ("width", "columns"),
        equivalent: ("threshold", "if width <= 3", "if width < 4"),
        mutants: &[
            ("boundary", "if len <= width", "if len < width"),
            ("offset", "width - 3", "width - 2"),
            ("arithmetic", "width - 3", "width + 3"),
            ("method", "saturating_sub", "saturating_add"),
        ],
    },
    Fixture {
        path: "hilbert.rs",
        source: include_str!("../../nit-tui/src/seed_render/hilbert.rs"),
        probe: stringify!(
            (0..4).map(|i| index_to_xy(1, i)).collect::<Vec<_>>()
                == [(0, 0), (0, 1), (1, 1), (1, 0)]
                && index_to_xy(2, 4) == (0, 2)
        ),
        rename: ("rotate_quadrant", "turn_quadrant"),
        // The sole caller masks ry to one bit.
        equivalent: ("bit-test", "if ry == 0", "if ry != 1"),
        mutants: &[
            ("boundary", "while s < n", "while s <= n"),
            ("divisor", "t / 2", "t / 3"),
            ("bitwise", "t ^ rx", "t | rx"),
            ("operand", "ny + s * ry", "ny + s * rx"),
        ],
    },
    Fixture {
        path: "lines.rs",
        source: include_str!("../../nit-syntax/src/highlight/lines.rs"),
        probe: stringify!(
            compute_line_starts("a\nbc") == [0, 2, 4]
                && find_line(&[0, 2, 4], 2) == 1
                && find_line(&[0, 2, 4], 3) == 1
        ),
        rename: ("target_byte", "position"),
        equivalent: ("operand-order", "i + 1)),", "1 + i)),"),
        mutants: &[
            (
                "boundary",
                "boundary <= target_byte",
                "boundary < target_byte",
            ),
            ("offset", "i + 1)),", "i + 0)),"),
            ("arithmetic", "i + 1)),", "i * 1)),"),
            ("sentinel", "last != text.len()", "last == text.len()"),
        ],
    },
    Fixture {
        path: "js_parser.rs",
        source: include_str!("../../nit/src/agents/gemini/js_parser.rs"),
        probe: stringify!(
            parse_gemini_models_from_source(
                "export const M = 'beta';\nexport const VALID_GEMINI_MODELS = new Set([M, 'a', M]);"
            ) == ["a", "beta"]
                && parse_gemini_models_from_source("").is_empty()
        ),
        rename: ("inner_content", "members"),
        equivalent: ("negation", "!element.is_empty()", "element.len() != 0"),
        mutants: &[
            ("separator", ".split(',')", ".split(';')"),
            ("negation", "!inner.is_empty()", "inner.is_empty()"),
            ("order", "resolved.sort();", "resolved.reverse();"),
            ("dedup", "resolved.dedup();", ""),
        ],
    },
];

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Group {
    Repeat,
    Surface,
    Equivalent,
    Mutant,
}

struct Case {
    group: Group,
    name: &'static str,
    source: String,
}

fn variants(f: &Fixture) -> Vec<Case> {
    use Group::*;
    let mut cases = vec![
        Case {
            group: Repeat,
            name: "repeat",
            source: f.source.to_owned(),
        },
        Case {
            group: Surface,
            name: "format",
            source: f.source.replace("    ", "  "),
        },
        Case {
            group: Surface,
            name: "comment",
            source: format!("{}\n// Further notes.\n", f.source),
        },
        Case {
            group: Surface,
            name: "rename",
            source: f.source.replace(f.rename.0, f.rename.1),
        },
    ];
    for (group, &(name, from, to)) in std::iter::once((Equivalent, &f.equivalent))
        .chain(f.mutants.iter().map(|edit| (Mutant, edit)))
    {
        assert_eq!(
            f.source.matches(from).count(),
            1,
            "{} {name}: stale edit",
            f.path
        );
        cases.push(Case {
            group,
            name,
            source: f.source.replace(from, to),
        });
    }
    for case in &cases[1..] {
        assert_ne!(case.source, f.source, "{} {}: no edit", f.path, case.name);
    }
    cases
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Only fixed repository inputs are compiled. Each module contains one exact
// source variant and its independent I/O check. A panic fails the entire run.
fn verify(pairs: &[(&Fixture, Vec<Case>)]) {
    let path = std::env::temp_dir().join(format!("nit-genome-study-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Scratch(path);
    let src = dir.0.join("probes.rs");
    let bin = dir
        .0
        .join(format!("probes{}", std::env::consts::EXE_SUFFIX));
    let mut modules = String::new();
    let mut checks = String::new();
    for (i, (fixture, cases)) in pairs.iter().enumerate() {
        for (j, case) in cases.iter().enumerate() {
            let id = format!("case_{i}_{j}");
            modules.push_str(&format!(
                "mod {id} {{\n{}\npub fn passes() -> bool {{ {} }}\n}}\n",
                case.source, fixture.probe
            ));
            checks.push_str(&format!(
                "assert_eq!({id}::passes(), {}, \"{} {}\");\n",
                case.group != Group::Mutant,
                fixture.path,
                case.name
            ));
        }
    }
    fs::write(
        &src,
        format!("#![allow(dead_code)]\n{modules}\nfn main() {{\n{checks}}}\n"),
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .arg("--edition=2021")
            .arg(src)
            .arg("-o")
            .arg(&bin)
            .status()
            .unwrap()
            .success(),
        "fixture compilation failed"
    );
    assert!(
        Command::new(bin).status().unwrap().success(),
        "unexpected behavioral result"
    );
}

fn report(source: &str, path: &Path) -> GenomeReport {
    let result = compute_genome_report(source, path);
    assert_eq!(
        result.encoder_scores.len(),
        4,
        "{}: incomplete measurement",
        path.display()
    );
    assert!(!result.function_scores.is_empty());
    result
}

fn counts(r: &GenomeReport) -> Vec<(u32, u8, u32, u32)> {
    let mut values: Vec<_> = r
        .function_scores
        .iter()
        .map(|f| (f.node_count, f.max_depth, f.cognitive, f.cyclomatic))
        .collect();
    values.sort_unstable();
    values
}

fn tokens(source: &str) -> Vec<&str> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    assert!(!tree.root_node().has_error());
    let mut leaves = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "line_comment" | "block_comment") {
            continue;
        }
        if node.child_count() == 0 {
            leaves.push(&source[node.byte_range()]);
        } else {
            for i in (0..node.child_count()).rev() {
                stack.push(node.child(i).unwrap());
            }
        }
    }
    leaves
}

const NAMES: [&str; 7] = [
    "counts", "seed", "survival", "dynamics", "tier", "delta", "tokens",
];

fn changes(
    a: &GenomeReport,
    b: &GenomeReport,
    delta: bool,
    tokens_changed: bool,
) -> [bool; NAMES.len()] {
    let mut seed = a.grid_size != b.grid_size;
    let mut survival = false;
    let mut dynamics = false;
    for (x, y) in a.encoder_scores.iter().zip(&b.encoder_scores) {
        assert_eq!(x.encoder, y.encoder);
        seed |= x.density != y.density || x.components != y.components;
        survival |= x.generations_survived != y.generations_survived;
        dynamics |= x.peak_population != y.peak_population
            || x.cycle_period != y.cycle_period
            || x.growth_class != y.growth_class;
    }
    [
        counts(a) != counts(b),
        seed,
        survival,
        dynamics || survival,
        a.tier != b.tier,
        delta,
        tokens_changed,
    ]
}

fn main() {
    let pairs: Vec<_> = FIXTURES.iter().map(|f| (f, variants(f))).collect();
    verify(&pairs);
    let mut rows = Vec::new();
    println!("file\tgroup\tedit\t{}", NAMES.join("\t"));
    for (fixture, cases) in pairs {
        let path = Path::new(fixture.path);
        let base = report(fixture.source, path);
        let original = tokens(fixture.source);
        for case in cases {
            let after = report(&case.source, path);
            let delta = !analyze_delta(fixture.source, &case.source, path)
                .unwrap()
                .is_empty();
            let changed = changes(&base, &after, delta, original != tokens(&case.source));
            if case.group == Group::Repeat {
                assert!(!changed.contains(&true), "non-reproducible measurement");
            }
            print!("{}\t{:?}\t{}", fixture.path, case.group, case.name);
            for hit in changed {
                print!("\t{}", u8::from(hit));
            }
            println!();
            rows.push((case.group, changed));
        }
    }
    println!("\ngroup\tpairs\t{}", NAMES.join("\t"));
    for group in [
        Group::Repeat,
        Group::Surface,
        Group::Equivalent,
        Group::Mutant,
    ] {
        let subset: Vec<_> = rows.iter().filter(|r| r.0 == group).collect();
        print!("{group:?}\t{}", subset.len());
        for i in 0..NAMES.len() {
            print!("\t{}", subset.iter().filter(|r| r.1[i]).count());
        }
        println!();
    }
}
