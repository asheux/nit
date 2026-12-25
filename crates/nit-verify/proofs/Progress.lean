/-!
First arrival for a deterministic transition system with a nonempty event set.
A partial rank describes the proposed worst case before the first visit.
There are no restrictions on events after arrival, or fairness assumptions.
This checks the mathematical certificate, independently of how it was found.
-/

namespace Progress

variable {S E : Type}

/-- The state after exactly n events of an infinite stream. -/
def run (step : S → E → S) (s : S) (stream : Nat → E) : Nat → S
  | 0 => s
  | n + 1 => run step (step s (stream 0)) (fun i => stream (i + 1)) n

/-- Every event from a positive rank decreases it, and one decreases it
    by exactly one. A state with no rank is outside this certificate. -/
structure Certificate (step : S → E → S) (goal : S) (rank : S → Option Nat) : Prop where
  atGoal : rank goal = some 0
  zero : ∀ s, rank s = some 0 → s = goal
  decrease : ∀ s n, rank s = some (n + 1) → ∀ e, ∃ k ≤ n, rank (step s e) = some k
  tightEdge : ∀ s n, rank s = some (n + 1) → ∃ e, rank (step s e) = some n

variable {step : S → E → S} {goal : S} {rank : S → Option Nat}

private theorem upper (cert : Certificate step goal rank) (s : S) (n : Nat)
    (h : ∃ k ≤ n, rank s = some k) (stream : Nat → E) :
    ∃ i ≤ n, run step s stream i = goal := by
  induction n generalizing s stream with
  | zero =>
    obtain ⟨k, le, hk⟩ := h
    rw [Nat.eq_zero_of_le_zero le] at hk
    exact ⟨0, Nat.le_refl 0, cert.zero s hk⟩
  | succ n ih =>
    obtain ⟨k, le, hk⟩ := h
    cases k with
    | zero => exact ⟨0, Nat.zero_le _, cert.zero s hk⟩
    | succ k =>
      obtain ⟨j, bound, next⟩ := cert.decrease s k hk (stream 0)
      obtain ⟨i, time, hit⟩ := ih (step s (stream 0))
        ⟨j, Nat.le_trans bound (Nat.le_of_succ_le_succ le), next⟩ (fun t => stream (t + 1))
      exact ⟨i + 1, Nat.succ_le_succ time, hit⟩

private def prepend (e : E) (tail : Nat → E) : Nat → E
  | 0 => e
  | n + 1 => tail n

private theorem attain [Nonempty E] (cert : Certificate step goal rank) (s : S) (n : Nat)
    (h : rank s = some n) :
    ∃ stream, run step s stream n = goal ∧ ∀ i < n, run step s stream i ≠ goal := by
  induction n generalizing s with
  | zero =>
    obtain ⟨e⟩ := ‹Nonempty E›
    exact ⟨fun _ => e, cert.zero s h, fun i hi => (Nat.not_lt_zero i hi).elim⟩
  | succ n ih =>
    obtain ⟨e, next⟩ := cert.tightEdge s n h
    obtain ⟨tail, hit, earlier⟩ := ih _ next
    refine ⟨prepend e tail, hit, ?_⟩
    intro i lt
    cases i with
    | zero =>
      change s ≠ goal
      intro eq
      rw [eq, cert.atGoal] at h
      nomatch Option.some.inj h
    | succ i => exact earlier i (Nat.lt_of_succ_lt_succ lt)

/-- A finite rank is the tight bound on first arrival. Every stream visits
    the goal by n, and some stream visits it at n and at no earlier time. -/
theorem tight [Nonempty E] (cert : Certificate step goal rank) (s : S) (n : Nat)
    (h : rank s = some n) :
    (∀ stream, ∃ i ≤ n, run step s stream i = goal) ∧
    (∃ stream, run step s stream n = goal ∧ ∀ i < n, run step s stream i ≠ goal) :=
  ⟨upper cert s n ⟨n, Nat.le_refl n, h⟩, attain cert s n h⟩

/-- Reuse the same event whenever the same state occurs. -/
private def follow (step : S → E → S) (pick : S → E) (s : S) : Nat → E
  | 0 => pick s
  | n + 1 => follow step pick (step s (pick s)) n

/-- An avoidance certificate needs only a set excluding the goal and one
    selected successor per member that stays in the set. For a simple
    prefix and cycle, take their states as the set and select the event
    following each state, including the closing edge of the cycle. -/
theorem stall (inside : S → Prop) (pick : S → E) (away : ¬ inside goal)
    (keep : ∀ s, inside s → inside (step s (pick s))) (s : S) (start : inside s) :
    ∃ stream, ∀ i, run step s stream i ≠ goal := by
  refine ⟨follow step pick s, ?_⟩
  intro i
  have stays : inside (run step s (follow step pick s) i) := by
    induction i generalizing s with
    | zero => exact start
    | succ i ih => exact ih _ (keep s start)
  intro hit
  rw [hit] at stays
  exact away stays

end Progress

/-!
Bounded recurrence in a total deterministic system.

A stream supplies one event per step. State zero is the initial state.
After a visit to the goal, the first event consumes one step of the return
budget, even when that event leaves the system at the goal. No assumption
of fairness, finiteness or eventual termination is needed.
-/

namespace Renewal

variable {S E : Type}

/-- State after the first n events. -/
def run (step : S → E → S) (s : S) (xs : Nat → E) : Nat → S
  | 0 => s
  | n + 1 => step (run step s xs n) (xs n)

/-- The initial state counts as a visit if it is the goal. -/
def HitsBy (step : S → E → S) (i g : S) (A : Nat) : Prop :=
  ∀ xs : Nat → E, ∃ k ≤ A, run step i xs k = g

/-- Every possible departure has a bounded return, counting the first
    event in R. A self-loop is a return in exactly one step. -/
def ReturnsBy (step : S → E → S) (g : S) (R : Nat) : Prop :=
  1 ≤ R ∧ ∀ e, HitsBy step (step g e) g (R - 1)

/-- Every interval of B + 1 consecutive states contains a visit. -/
def RecursBy (step : S → E → S) (i g : S) (B : Nat) : Prop :=
  ∀ (xs : Nat → E) (t : Nat), ∃ k ≤ B, run step i xs (t + k) = g

variable {step : S → E → S} {i g : S} {A R B : Nat}

-- Direct arithmetic proofs keep both results independent of propext.
private theorem window (a b : Nat) : a ≤ max a b ∧ b ≤ max a b := by
  rw [Nat.max_def]
  if h : a ≤ b then
    rw [ite_eq_left h]
    exact ⟨h, Nat.le_refl b⟩
  else
    rw [ite_eq_right h]
    exact ⟨Nat.le_refl a, Nat.le_of_not_ge h⟩

private theorem drop_prefix (n k : Nat) : n + k - n = k := by
  induction n with
  | zero => exact Nat.zero_add k
  | succ n ih => rw [Nat.succ_add, Nat.succ_sub_succ, ih]

/-- Once the state and all future events agree, the future run agrees. -/
private theorem suffix {xs ys : Nat → E} {s : S} {t : Nat}
    (state : run step i xs t = s) (events : ∀ n, xs (t + n) = ys n) (k : Nat) :
    run step i xs (t + k) = run step s ys k := by
  induction k with
  | zero => exact state
  | succ k ih =>
    rw [Nat.add_succ, run, ih, events, run]

/-- Advance the observation point by one step. A future visit gets one
    step closer. At a visit, use the return guarantee for the next event. -/
theorem recurs (first : HitsBy step i g A) (again : ReturnsBy step g R) :
    RecursBy step i g (max A (R - 1)) := by
  intro xs t
  induction t with
  | zero =>
    obtain ⟨k, bound, hit⟩ := first xs
    exact ⟨k, Nat.le_trans bound (window A (R - 1)).1, by rw [Nat.zero_add, hit]⟩
  | succ t ih =>
    obtain ⟨k, bound, hit⟩ := ih
    cases k with
    | succ k =>
      refine ⟨k, Nat.le_trans (Nat.le_succ k) bound, ?_⟩
      rw [Nat.succ_add, ← Nat.add_succ]
      exact hit
    | zero =>
      have next : run step i xs (t + 1) = step g (xs t) := by
        rw [Nat.add_zero] at hit
        rw [run, hit]
      let ys := fun n => xs (t + 1 + n)
      obtain ⟨j, small, visit⟩ := again.2 (xs t) ys
      exact ⟨j, Nat.le_trans small (window A (R - 1)).2,
        (suffix (ys := ys) next (fun _ => rfl) j).trans visit⟩

/-- Changing events from n onward preserves the state at time n. -/
private theorem prefix_agreement {xs ys : Nat → E} (n : Nat)
    (same : ∀ j < n, xs j = ys j) :
    run step i xs n = run step i ys n := by
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [run, same n (Nat.lt_succ_self n),
      ih (fun j hj => same j (Nat.lt_succ_of_lt hj)), run]

/-- Conversely, any chosen event and suffix can follow a reachable visit.
    Thus the same bound B applies from every one-step successor of g.
    The full return budget is B + 1, including that first event. -/
theorem characterization [Inhabited E] :
    RecursBy step i g B ↔ HitsBy step i g B ∧ ReturnsBy step g (B + 1) := by
  constructor
  · intro recurrent
    have first : HitsBy step i g B := by
      intro xs
      obtain ⟨k, bound, visit⟩ := recurrent xs 0
      rw [Nat.zero_add] at visit
      exact ⟨k, bound, visit⟩
    refine ⟨first, Nat.succ_le_succ (Nat.zero_le B), ?_⟩
    intro e ys
    let xs : Nat → E := fun _ => default
    obtain ⟨n, _, hit⟩ := first xs
    let zs := fun j => if j < n + 1 then (if j < n then xs j else e) else ys (j - (n + 1))
    have atGoal : run step i zs n = g := by
      refine (prefix_agreement (ys := xs) n ?_).trans hit
      intro j hj
      unfold zs
      rw [ite_eq_left (Nat.lt_succ_of_lt hj), ite_eq_left hj]
    have next : run step i zs (n + 1) = step g e := by
      rw [run, atGoal]
      unfold zs
      rw [ite_eq_left (Nat.lt_succ_self n), ite_eq_right (Nat.lt_irrefl n)]
    have future : ∀ j, zs (n + 1 + j) = ys j := by
      intro j
      unfold zs
      rw [ite_eq_right (Nat.not_lt_of_ge (Nat.le_add_right _ _)), drop_prefix]
    obtain ⟨k, bound, visit⟩ := recurrent zs (n + 1)
    exact ⟨k, bound, (suffix next future k).symm.trans visit⟩
  · rintro ⟨first, again⟩
    have result := recurs first again
    rw [Nat.succ_sub_one, Nat.max_def, ite_eq_left (Nat.le_refl B)] at result
    exact result

-- First-arrival induction consumes the head of a stream. The sliding
-- window proof above appends its last event. Both compute the same state.
private theorem shift (s : S) (xs : Nat → E) (n : Nat) :
    run step s xs (n + 1) = run step (step s (xs 0)) (fun t => xs (t + 1)) n := by
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [run, ih]
    rfl

private theorem agree (s : S) (xs : Nat → E) (n : Nat) :
    run step s xs n = Progress.run step s xs n := by
  induction n generalizing s xs with
  | zero => rfl
  | succ n ih => rw [shift, ih, Progress.run]

/-- From the validated rank of the start and the ranks immediately
    following the goal, obtain a visit in every window. The latter ranks
    exclude the departure step, so the return bound is extra + 1.
    The start need not have the maximum rank in the whole graph. -/
theorem ofRanks [Nonempty E] {rank : S → Option Nat}
    (cert : Progress.Certificate step g rank)
    (initial : rank i = some A) (extra : Nat)
    (departures : ∀ e, ∃ k ≤ extra, rank (step g e) = some k) :
    RecursBy step i g (max A extra) := by
  have reaches : ∀ s n, rank s = some n → HitsBy step s g n := by
    intro s n h xs
    obtain ⟨k, small, hit⟩ := (Progress.tight cert s n h).1 xs
    exact ⟨k, small, (agree s xs k).trans hit⟩
  have again : ReturnsBy step g (extra + 1) := by
    refine ⟨Nat.succ_le_succ (Nat.zero_le _), ?_⟩
    intro e xs
    obtain ⟨k, small, h⟩ := departures e
    obtain ⟨j, le, visit⟩ := reaches _ _ h xs
    exact ⟨j, Nat.le_trans le small, visit⟩
  exact recurs (reaches i A initial) again

end Renewal
