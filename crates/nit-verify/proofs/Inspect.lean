import Lean

open Lean

-- Run only in the private staging directory after compiling the trusted source.
-- Read kernel declarations without executing imported initializers or loading
-- custom pretty printers. The caller checks the reported axiom names.
def main (args : List String) : IO Unit := do
  let [arg] := args | throw (IO.userError "expected a theorem name")
  let name := arg.toName
  let cwd ← IO.currentDir
  searchPathRef.modify (· ++ [cwd])
  let env ← importModules #[{ module := `Spec }] {} (loadExts := false)
  let some idx := env.getModuleIdx? `Spec | throw (IO.userError "missing Spec")
  unless env.getModuleIdxFor? name == some idx do
    throw (IO.userError "theorem must be declared in Spec")
  let some (.thmInfo thm) := env.find? name | throw (IO.userError "expected a theorem")
  let ctx : Core.Context := { fileName := "Spec.lean", fileMap := default }
  let (axioms, _) ← (collectAxioms name : CoreM _).toIO ctx { env }
  let (statement, _, _) ← (Meta.ppExpr thm.type).toIO ctx { env }
  IO.println (Json.mkObj [
    ("theorem", toJson thm.name.toString),
    ("axioms", toJson (axioms.map Name.toString)),
    ("statement", toJson statement.pretty)
  ]).compress
