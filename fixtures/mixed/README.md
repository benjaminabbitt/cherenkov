The Go fixture and the Rust fixture in one directory: `go.mod` and `Cargo.toml`
at the root. Its `expected-plan.txt` and `expected-verdicts.txt` are the two
fixtures' own, concatenated: a mutant's verdict does not depend on what else
the run holds, so each language's hand-labelled verdicts stand as they are.
