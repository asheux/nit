/-!
Public observations of a deterministic transition system. Both starts
receive exactly the same finite list of events. The initial observation
is visible, even when the list is empty. A class assignment may give
different labels to some states that have equal public observations.
-/

namespace Visible

variable {S E O C : Type}

/-- Local checks on a proposed assignment of states to classes. -/
structure Certificate (step : S → E → S) (output : S → O) (label : S → C) : Prop where
  agree : ∀ a b, label a = label b → output a = output b
  preserve : ∀ a b, label a = label b → ∀ e, label (step a e) = label (step b e)

/-- The initial observation followed by one observation per event. -/
def trace (step : S → E → S) (output : S → O) (s : S) : List E → List O
  | [] => [output s]
  | e :: rest => output s :: trace step output (step s e) rest

variable {step : S → E → S} {output : S → O} {label : S → C} {a b : S}

/-- Starts in the same certified class give equal final observations
    and equal complete public traces for every common event sequence. -/
theorem sound (cert : Certificate step output label) (same : label a = label b)
    (events : List E) :
    output (events.foldl step a) = output (events.foldl step b) ∧
    trace step output a events = trace step output b events := by
  induction events generalizing a b with
  | nil =>
    have initial := cert.agree a b same
    exact ⟨initial, congrArg (fun value => [value]) initial⟩
  | cons e es ih =>
    have rest := ih (cert.preserve a b same e)
    have observations := congr (congrArg List.cons (cert.agree a b same)) rest.2
    exact ⟨rest.1, observations⟩

/-- A distinguishing prefix rules out any valid class assignment
    that puts these starts together. -/
theorem distinguish (events : List E)
    (different : output (events.foldl step a) ≠ output (events.foldl step b))
    (cert : Certificate step output label) : label a ≠ label b :=
  fun same => different (sound cert same events).1

/-- The Rust validator compares each state with just its representative.
    Agreement of representatives then gives the two pairwise conditions
    needed above without iterating over every pair of states. -/
theorem byRepresentative (rep : S → S)
    (agree : ∀ s, output s = output (rep s))
    (preserve : ∀ s e, rep (step s e) = rep (step (rep s) e))
    (same : rep a = rep b) (events : List E) :
    output (events.foldl step a) = output (events.foldl step b) ∧
    trace step output a events = trace step output b events := by
  have cert : Certificate step output rep := by
    constructor
    · intro x y together
      exact (agree x).trans ((congrArg output together).trans (agree y).symm)
    · intro x y together e
      exact (preserve x e).trans
        ((congrArg (fun s => rep (step s e)) together).trans (preserve y e).symm)
  exact sound cert same events

end Visible
