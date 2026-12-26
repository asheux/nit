# Lean 4 syntax grammar

Nit's editor and saved-source verifier share this local version of
[tree-sitter-lean4 0.3.0](https://crates.io/crates/tree-sitter-lean4/0.3.0),
by Julian Berman, Willem Vanhulle and contributors (MIT).
The upstream repository is [wvhulle/tree-sitter-lean](https://github.com/wvhulle/tree-sitter-lean).
Compare against the published crate, whose VCS metadata records a dirty checkout.

The changes in `grammar.js` cover grouped match alternatives, nested constructor
patterns, bounded quantifiers, additional operators and tactics with indented
branches. The scanner closes nested layouts before a tuple separator or
constructor delimiter. It also marks the `by` or `do` introducing a proof
or loop body after a compound expression. The syntax tests exercise
individual constructs, and
`crates/nit/tests/workspace_verification.rs` checks the complete proof modules
and malformed examples. No Lean process, imports or elaboration are involved.
Lean supports extensible syntax, so parser recovery still means incomplete
coverage. Only an explicit trusted proof check can establish a theorem.

## Regeneration

Normal builds unpack the generated C source into Cargo's output directory.
They require a C compiler but no generator, Node.js or Lean.
To update the parser, install Tree-sitter CLI 0.26.13 and Node.js, then run
from this directory. Regeneration used about 20 GiB at its peak on macOS.

```sh
tree-sitter generate
gzip -n -9 -c src/parser.c > src/parser.c.gz
cargo test --locked -p tree-sitter-lean4
cargo test --locked -p nit --test workspace_verification lean_
cargo test --locked -p nit-syntax
```

Commit the grammar, regenerated compressed source and any changes to
`src/tree_sitter/{parser,alloc}.h` together. The C scanner is separate.
Check the Lean highlight query when changing named nodes or keywords.
