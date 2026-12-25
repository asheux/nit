/-!
Single-writer safety for the claim store in nit-core/src/substrate/claims.rs.

Operations are serialized. Natural numbers stand for path and owner identities
with Rust's equality and for generations. A deadline is the *result* of Rust's
saturating addition. No assumption about TTL length or ID uniqueness is needed.
The property concerns admitted claims, not filesystem access by other means.
-/
namespace Claims

inductive Kind where
  | exclusiveWrite | sharedRead | appendOnly | soft

def blocks (heldKind requestedKind : Kind) (sameOwner overlaps expired : Bool) : Bool :=
  !sameOwner && overlaps && !expired &&
    match heldKind, requestedKind with
    | .soft, _ | _, .soft => false
    | .exclusiveWrite, _ | _, .exclusiveWrite => true
    | _, _ => false

inductive Target where
  | global
  | file (path : Nat)
  | region (path first last : Nat)

def overlaps : Target → Target → Bool
  | .global, _ | _, .global => true
  | .file a, .file b | .file a, .region b .. | .region a .., .file b => decide (a = b)
  | .region a s e, .region b t f => decide (a = b ∧ s ≤ f ∧ t ≤ e)

private theorem overlap_symm {a b : Target} (h : overlaps a b) : overlaps b a := by
  cases a <;> cases b <;> simp [overlaps] at h ⊢
  all_goals try exact h.symm
  exact ⟨h.1.symm, h.2.2, h.2.1⟩

structure Claim where
  owner : Nat
  kind : Kind
  target : Target
  deadline : Nat

def admits (now : Nat) (store : List Claim) (req : Claim) : Prop :=
  ∀ held ∈ store, blocks held.kind req.kind (decide (held.owner = req.owner))
    (overlaps held.target req.target) (decide (now ≥ held.deadline)) = false

-- Check the whole pre-state, even for an ID collision. Allow any subset
-- afterward to cover both refresh and replacement by ID. Advancing time
-- can leave expired claims in place or remove them.
inductive Reachable : Nat → List Claim → Prop where
  | empty : Reachable 0 []
  | grant {now store req kept} : Reachable now store → admits now store req →
      kept ⊆ store → Reachable now (req :: kept)
  | reject {now store req} : Reachable now store → ¬ admits now store req →
      Reachable now store
  | advance {now later store kept} : Reachable now store → now ≤ later →
      kept ⊆ store → Reachable later kept

def Claim.liveWriter (c : Claim) (now : Nat) : Prop :=
  c.kind = .exclusiveWrite ∧ now < c.deadline

private theorem writerOwner {now store req held}
    (ok : admits now store req) (mem : held ∈ store) (live : held.liveWriter now)
    (write : req.kind = .exclusiveWrite) (hit : overlaps held.target req.target) :
    held.owner = req.owner := by
  have check := ok held mem
  simpa [blocks, live.1, write, hit, Nat.not_le_of_gt live.2] using check

/-- No two live exclusive claims in any reachable store can overlap across owners. -/
theorem singleWriter {now store} (run : Reachable now store) :
    ∀ a ∈ store, ∀ b ∈ store, a.liveWriter now → b.liveWriter now →
      overlaps a.target b.target → a.owner = b.owner := by
  induction run with
  | empty => simp
  | reject _ _ ih => exact ih
  | advance _ le sub ih =>
    intro a ha' b hb' la lb hit
    exact ih a (sub ha') b (sub hb') ⟨la.1, Nat.lt_of_le_of_lt le la.2⟩
      ⟨lb.1, Nat.lt_of_le_of_lt le lb.2⟩ hit
  | grant _ ok sub ih =>
    intro a ha b hb la lb hit
    rcases List.mem_cons.mp ha with rfl | ha' <;> rcases List.mem_cons.mp hb with rfl | hb'
    · rfl
    · exact (writerOwner ok (sub hb') lb la.1 (overlap_symm hit)).symm
    · exact writerOwner ok (sub ha') la lb.1 hit
    · exact ih a (sub ha') b (sub hb') la lb hit

/-- Even an immediately expiring request cannot bypass a live file writer. -/
theorem liveFileBlocksRegion {now store path first last} {held req : Claim}
    (mem : held ∈ store) (live : held.liveWriter now) (file : held.target = .file path)
    (write : req.kind = .exclusiveWrite) (region : req.target = .region path first last)
    (other : held.owner ≠ req.owner) : ¬ admits now store req := by
  intro ok
  exact other (writerOwner ok mem live write (by simp [file, region, overlaps]))

#print axioms singleWriter
#print axioms liveFileBlocksRegion

-- Stable bit order for cross-checking the finite admission predicate in Rust.
#eval do
  let kinds : List Kind := [.exclusiveWrite, .sharedRead, .appendOnly, .soft]
  let mut bits := ""
  for held in kinds do
    for req in kinds do
      for same in [false, true] do
        for hit in [false, true] do
          for expired in [false, true] do
            bits := bits.push (if blocks held req same hit expired then '1' else '0')
  IO.println bits

end Claims
