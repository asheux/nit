import Std

/-!
Order-preserving compression for one integer group in guard_check::Model::domain.
The xs list has one value per integer variable in the group. Duplicates are allowed.
Each literal supplies itself and offsets up to the number of variables on either
side. With no literal, representatives are consecutive starting at zero.
-/
namespace GuardDomain

def representative (cs : List Int) (n : Nat) (x : Int) : Prop :=
  (cs = [] ∧ 0 ≤ x ∧ x < n) ∨ ∃ c ∈ cs, c - (n : Int) ≤ x ∧ x ≤ c + (n : Int)

private def rank (xs : List Int) (x : Int) : Nat :=
  (xs.filter (· < x)).length

private theorem rank_le (xs : List Int) (x : Int) : rank xs x ≤ xs.length :=
  List.length_filter_le _ _

private theorem rank_mono (xs : List Int) {x y : Int} (h : x ≤ y) :
    rank xs x ≤ rank xs y := by
  induction xs with
  | nil => simp [rank]
  | cons a xs ih =>
    unfold rank at *
    by_cases hl : a < x
    · have hr : a < y := by omega
      simp [List.filter, hl, hr, ih]
    · by_cases hr : a < y <;> simp [List.filter, hl, hr] <;> omega

private theorem rank_gap (xs : List Int) {x y a : Int} (mem : a ∈ xs)
    (lo : x ≤ a) (hi : a < y) : rank xs x < rank xs y := by
  induction xs with
  | nil => simp at mem
  | cons b xs ih =>
    rcases List.mem_cons.mp mem with rfl | tail
    · have h := rank_mono xs (x := x) (y := y) (by omega)
      unfold rank at *
      simp [List.filter, hi, show ¬ a < x by omega]
      omega
    · specialize ih tail
      unfold rank at *
      by_cases hl : b < x
      · have hr : b < y := by omega
        simp [List.filter, hl, hr, ih]
      · by_cases hr : b < y <;> simp [List.filter, hl, hr] <;> omega

private theorem rank_lt (xs : List Int) {x : Int} (mem : x ∈ xs) :
    rank xs x < xs.length := by
  have h := rank_gap xs mem (x := x) (y := x+1) (by omega) (by omega)
  exact Nat.lt_of_lt_of_le h (rank_le xs _)

private def floorAt (cs : List Int) (x : Int) := (cs.filter (· ≤ x)).max?

private theorem floorSome {cs : List Int} {x c : Int} (h : floorAt cs x = some c) :
    c ∈ cs ∧ c ≤ x ∧ ∀ d ∈ cs, d ≤ x → d ≤ c := by
  obtain ⟨mem, top⟩ := List.max?_eq_some_iff.mp h
  simp only [List.mem_filter, decide_eq_true_eq] at mem top
  exact ⟨mem.1, mem.2, fun d hd le => top d ⟨hd, le⟩⟩

private theorem floorNone {cs : List Int} {x : Int} (h : floorAt cs x = none) :
    ∀ c ∈ cs, x < c := by
  have empty := List.filter_eq_nil_iff.mp (List.max?_eq_none_iff.mp h)
  simpa using empty

-- Left of all constants, count up from min(cs) - n. Else count the
-- occupied positions above the preceding constant, clipping to x so that
-- duplicate names cannot push a representative into the next interval.
private def compress (xs cs : List Int) (x : Int) : Int :=
  match floorAt cs x with
  | none => cs.min?.getD xs.length - (xs.length : Int) + rank xs x
  | some c => min x (c + (rank xs (x+1) : Int) - rank xs (c+1))

private theorem above (xs : List Int) {cs : List Int} {x c : Int}
    (h : floorAt cs x = some c) :
    c ≤ compress xs cs x ∧ compress xs cs x ≤ x ∧ compress xs cs x ≤ c + (xs.length : Int) := by
  have le := (floorSome h).2.1
  have hm := rank_mono xs (x := c+1) (y := x+1) (by omega)
  have hb := rank_le xs (x+1)
  simp only [compress, h]
  omega

private theorem fixed (xs : List Int) {cs : List Int} {c : Int}
    (mem : c ∈ cs) : compress xs cs c = c := by
  cases h : floorAt cs c with
  | none => have := floorNone h c mem; omega
  | some d =>
    have := (floorSome h).2.2 c mem (by omega)
    have := above xs h
    omega

private theorem inDomain {xs cs : List Int} {x : Int} (mem : x ∈ xs) :
    representative cs xs.length (compress xs cs x) := by
  cases h : floorAt cs x with
  | some c =>
    have bound := above xs h
    exact Or.inr ⟨c, (floorSome h).1, by omega, by omega⟩
  | none =>
    have small := rank_lt xs mem
    cases low : cs.min? with
    | none =>
      refine Or.inl ⟨List.min?_eq_none_iff.mp low, ?_⟩
      simp only [compress, h, low, Option.getD]; omega
    | some c =>
      refine Or.inr ⟨c, (List.min?_eq_some_iff.mp low).1, ?_⟩
      simp only [compress, h, low, Option.getD]; omega

private theorem strict {xs cs : List Int} {x y : Int} (hx : x ∈ xs ++ cs)
    (hy : y ∈ xs ++ cs) (lt : x < y) : compress xs cs x < compress xs cs y := by
  cases fx : floorAt cs x with
  | none =>
    have mx : x ∈ xs := (List.mem_append.mp hx).resolve_right fun hc => by
      have := floorNone fx x hc
      omega
    cases fy : floorAt cs y with
    | none =>
      have := rank_gap xs mx (x := x) (by omega) lt
      simp only [compress, fx, fy]; omega
    | some d =>
      have md := (floorSome fy).1
      have hd := (above xs fy).1
      have hr := rank_lt xs mx
      cases low : cs.min? with
      | none => simp [List.min?_eq_none_iff.mp low] at md
      | some c =>
        have := (List.min?_eq_some_iff.mp low).2 d md
        rw [compress, fx]
        simp only [low, Option.getD]
        omega
  | some c =>
    obtain ⟨mc, cx, top⟩ := floorSome fx
    cases fy : floorAt cs y with
    | none => have := floorNone fy c mc; omega
    | some d =>
      have cd := (floorSome fy).2.2 c mc (by omega)
      by_cases eq : c = d
      · subst d
        have my : y ∈ xs := (List.mem_append.mp hy).resolve_right fun hc => by
          have := (floorSome fy).2.2 y hc (by omega)
          omega
        have := rank_gap xs my (x := x+1) (y := y+1) (by omega) (by omega)
        simp only [compress, fx, fy]; omega
      · have xd : x < d := by
          apply Classical.byContradiction
          intro bad
          have := top d (floorSome fy).1 (by omega)
          omega
        have left := (above xs fx).2.1
        have right := (above xs fy).1
        omega

/-- Each integer assignment can be replaced by a finite one while keeping
    literals fixed and preserving strict order in both directions. This also
    preserves ties and all Boolean combinations of those comparisons. -/
theorem representatives (xs cs : List Int) :
    ∃ f : Int → Int, (∀ x ∈ xs, representative cs xs.length (f x)) ∧
      (∀ c ∈ cs, f c = c) ∧
      (∀ x ∈ xs ++ cs, ∀ y ∈ xs ++ cs, f x < f y ↔ x < y) := by
  refine ⟨compress xs cs, fun _ mem => inDomain mem, fun _ mem => fixed xs mem, ?_⟩
  intro x hx y hy
  refine ⟨?_, strict hx hy⟩
  intro h
  by_cases eq : x = y
  · subst y; omega
  apply Classical.byContradiction
  intro bad
  have := strict hy hx (by omega)
  omega

end GuardDomain
