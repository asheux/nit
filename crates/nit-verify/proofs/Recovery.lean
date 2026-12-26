/-!
A certificate for recoverability. Check a candidate rank function against
the original transitions. A finite rank gives a path to the goal, and states
without a rank form a closed set excluding the goal. This need not say
anything about progress if the environment chooses other events.
-/
namespace Recovery

variable {S E : Type}

def run (step : S → E → S) (s : S) (events : List E) : S :=
  events.foldl step s

structure Certificate (step : S → E → S) (goal : S) (rank : S → Option Nat) : Prop where
  atGoal : rank goal = some 0
  zero : ∀ s, rank s = some 0 → s = goal
  decrease : ∀ s n, rank s = some (n + 1) → ∃ e, rank (step s e) = some n
  closed : ∀ s, rank s = none → ∀ e, rank (step s e) = none

variable {step : S → E → S} {goal : S} {rank : S → Option Nat}

private theorem path (cert : Certificate step goal rank) (s : S) (n : Nat)
    (h : rank s = some n) : ∃ events, run step s events = goal ∧ events.length = n := by
  induction n generalizing s with
  | zero => exact ⟨[], cert.zero s h, rfl⟩
  | succ n ih =>
    obtain ⟨e, next⟩ := cert.decrease s n h
    obtain ⟨es, hit, len⟩ := ih _ next
    exact ⟨e :: es, hit, by simp [len]⟩

private theorem trap (cert : Certificate step goal rank) (s : S)
    (h : rank s = none) (events : List E) : rank (run step s events) = none := by
  induction events generalizing s with
  | nil => exact h
  | cons e es ih => exact ih _ (cert.closed s h e)

/-- For an arbitrary transition system, the states with finite ranks are
    exactly those from which at least one finite event sequence reaches goal. -/
theorem correct (cert : Certificate step goal rank) (s : S) :
    (∃ n, rank s = some n) ↔ ∃ events, run step s events = goal := by
  constructor
  · rintro ⟨n,h⟩
    obtain ⟨es,hit,_⟩ := path cert s n h
    exact ⟨es,hit⟩
  · rintro ⟨es,hit⟩
    cases h : rank s with
    | some n => exact ⟨n,rfl⟩
    | none =>
      have bad := trap cert s h es
      rw [hit, cert.atGoal] at bad
      contradiction

/-- A forward-closed set containing the initial state suffices to check
    both safety and the existence of a recovery path after any prefix. -/
theorem safeRecovery (cert : Certificate step goal rank) (initial : S)
    (inside bad : S → Prop) (start : inside initial)
    (closed : ∀ s, inside s → ∀ e, inside (step s e))
    (safe : ∀ s, inside s → ¬ bad s)
    (finite : ∀ s, inside s → ∃ n, rank s = some n) (events : List E) :
    ¬bad (run step initial events) ∧ ∃ es, run step (run step initial events) es = goal := by
  have hit : inside (run step initial events) := by
    induction events generalizing initial with
    | nil => exact start
    | cons e es ih => exact ih _ (closed initial start e)
  exact ⟨safe _ hit, (correct cert _).mp (finite _ hit)⟩

/-- A descending path supplies an upper bound. Requiring every edge to
    drop at most one rank makes it the shortest possible repair. -/
theorem bounded (cert : Certificate step goal rank)
    (edge : ∀ s e a b, rank s = some a → rank (step s e) = some b → a ≤ b + 1)
    (s : S) (limit : Nat) :
    (∃ n, rank s = some n ∧ n ≤ limit) ↔
      ∃ events, run step s events = goal ∧ events.length ≤ limit := by
  constructor
  · rintro ⟨n, finite, small⟩
    obtain ⟨es, hit, len⟩ := path cert s n finite
    exact ⟨es, hit, len.symm ▸ small⟩
  · rintro ⟨es, hit, small⟩
    suffices ∃ n, rank s = some n ∧ n ≤ es.length by
      obtain ⟨n, finite, bound⟩ := this
      exact ⟨n, finite, Nat.le_trans bound small⟩
    clear small
    induction es generalizing s with
    | nil =>
      have eq : s = goal := hit
      exact ⟨0, eq.symm ▸ cert.atGoal, Nat.le_refl 0⟩
    | cons e es ih =>
      obtain ⟨b, child, bound⟩ := ih (step s e) hit
      obtain ⟨a, finite⟩ := (correct cert s).mpr ⟨e :: es, hit⟩
      exact ⟨a, finite, Nat.le_trans (edge s e a b finite child) (Nat.succ_le_succ bound)⟩

end Recovery
