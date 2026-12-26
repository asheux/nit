//! Lean 4 syntax only. See README.md for the grammar's provenance and local changes.
use tree_sitter_language::LanguageFn;

extern "C" {
    fn tree_sitter_lean() -> *const ();
}

// SAFETY: build.rs compiles this grammar's generated Tree-sitter entry point.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_lean) };

#[cfg(test)]
mod tests {
    use super::LANGUAGE;

    #[test]
    fn unicode_operators_keep_their_query_names() {
        let language = tree_sitter::Language::from(LANGUAGE);
        for operator in ["⊢", "∈", "∉", "⊆", "≤", "≥"] {
            let id = language.id_for_node_kind(operator, false);
            assert_eq!(language.node_kind_for_id(id), Some(operator));
        }
    }

    #[test]
    fn parses_branches_and_patterns_as_structured_syntax() {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&LANGUAGE.into()).unwrap();
        for (source, node, count) in [
            (
                "theorem nested (n : Nat) : ∃ i ≤ n, i = n := by
  induction n with
  | zero => exact ⟨0, Nat.le_refl 0, rfl⟩
  | succ k ih =>
    obtain ⟨i, _, rfl⟩ := ih
    exact ⟨i+1, Nat.le_refl _, rfl⟩
",
                "tactic_branch",
                2,
            ),
            (
                "def unwrap (y : Option (Option Nat)) : Option Nat := do
  let some (.some x) := y | return 0
  return x
",
                "do_let",
                1,
            ),
            (
                "def either : Bool → Bool → Bool
  | true, _ | _, true => true
  | _, _ => false
",
                "match_arm",
                2,
            ),
            (
                "def onFlag (done : Bool) : IO Unit := do
  unless done == false do
    pure ()
",
                "do_unless",
                1,
            ),
            (
                "theorem complete : True := by
  suffices ∃ b : Bool, b = true by
    exact True.intro
  exact ⟨true, rfl⟩
",
                "tactic_suffices",
                1,
            ),
        ] {
            let tree = parser.parse(source, None).unwrap();
            let root = tree.root_node();
            let syntax = root.to_sexp();
            assert!(!root.has_error(), "{syntax}");
            assert_eq!(
                syntax.matches(&format!("({node} ")).count(),
                count,
                "{syntax}"
            );
        }
    }
}
