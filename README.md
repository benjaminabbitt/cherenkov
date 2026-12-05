# Cherenkov Mutation Testing: Make Weak Tests Glow, at the Speed of Light

Cherenkov is a mutation tester that applies mutants under a debugger instead
of recompiling them. It builds the project's test binaries once. For each
mutant it either patches machine code (tier P) or stops at a breakpoint and
changes state or control flow through GDB (tier B). The tests run in one
reused debugger session per test binary.

Cherenkov measures test quality: whether your tests detect faults in the
code they call. It does not measure coverage and runs no coverage tool.

Nothing in Cherenkov writes source files. Every mutant exists only in the
memory of a process under the debugger.

Design notes: [`docs/design.md`](docs/design.md).

## Time savings

Every dogfood run has a record with timings and the machine's load:
[`docs/dogfood/`](docs/dogfood/README.md) lists them. The table below is the
first run, 2026-11-17 ([record](docs/dogfood/2026-11-17-time-savings.md), which
marks what was not captured then). It was measured on x86-64 Linux, debug builds,
against cargo-mutants 26.2.0.

| Target | Mutants | cargo-mutants | Cherenkov | Verdicts |
|---|---|---|---|---|
| ctxloom `deps` package | 305 | 605 s (264 caught, 41 unviable, 0 missed) | 38 s (237 killed, 68 not yet runnable) | 0 disagreeing |
| ctxloom `address.rs` | 51 | 89.6 s | about 13 s | both 51/51 |
| fixture `rust-ops` | | 34.8 s | 8.0 s | same verdicts |

Cherenkov is roughly an order of magnitude faster than cargo-mutants: 16 times on
the `deps` package above, and 14 and 9 times on other repositories since. The
factor depends on the project, the machine's load and cargo-mutants' job count.
The 68 mutants it could not run then are being closed. The later records, from
2026-11-19 on three angzarr packages ([bus](docs/dogfood/2026-11-19-angzarr-bus.md),
[embedded](docs/dogfood/2026-11-19-angzarr-embedded.md),
[ports](docs/dogfood/2026-11-19-angzarr-ports.md)), were taken on a loaded machine
and compare mutant by mutant; they also list the disagreements.

Why it is faster:

- **No per-mutant rebuild.** cargo-mutants edits the source, then recompiles
  and relinks for every mutant. Cherenkov compiles once.
- **One debugger session per test binary.** The session is reused across
  mutants instead of starting a process and debugger each time.
- **Each mutant runs only the tests that call its code.** One recording run
  notes, at each planned function's entry, which test is on the stack (a
  GDB-side breakpoint that never stops the run). A mutant then runs only
  those tests. A function called by too many tests, or from a thread with no
  test on its stack, runs them all. Mutants no selected test calls are
  counted as `not-called` and skipped. This alone took the `deps`
  package from 109 s to 38 s.

## Dogfooding

Cherenkov is run on real projects and compared mutant by mutant with
cargo-mutants: that is a dogfood run. The records are in
[`docs/dogfood/`](docs/dogfood/README.md), one per run, from a template. Each
has the commits and command lines, the wall time of each phase for both tools
(build, planning, baseline, recording, mutants, total), the peak disk, the
load average of the machine, the verdict counts, the agreement table and the
disagreements with who is right.

## Disk space

cargo-mutants copies the source tree into a scratch directory and builds it
there. That is a full second `target/` per parallel job, on top of the
project's own build. Cherenkov uses the project's own test build. It makes no
copy and no extra `target/`.

Measured on the `rust-ops` fixture with `cargo mutants -j1 --leak-dirs`:

| | Size |
|---|---|
| Fixture source (without `target/`) | 16 KB |
| Project's own `target/` | 19 MB |
| cargo-mutants scratch copy (one job) | 19 MB extra |
| Cherenkov | 0 extra |

With `-j N`, cargo-mutants keeps N scratch builds. We have not measured
larger projects; the scratch build should scale with the size of their
`target/`.

## Mutation rule sets, across languages

Mutations form one language-neutral, named superset (for example
`ror/lt->le`, `aor/rem->div`, `struct-field/delete`). Operators are written
once against a small concept model. No operator code branches on language.

Languages are data, in `profiles/<lang>/`:

- `concepts.scm`: tree-sitter queries that map syntax to concepts
- `tokens.toml`: the language's operator tokens
- `profile.toml`: file extensions, excludes, default values, body syntax

Named operator sets select from the superset. Each set names its source and
what it does not cover yet:

```console
$ cherenkov sets   # abridged: long lines and the pending lists are cut
breadth (default for the other languages): the six prototype operators: one per action kind (design section...
  source: docs/design.md section 4.9
  operators (6):
    delete-statement: call
    aor (Mothra AOR): add->sub (Dextool AORS) sub->add (Dextool AORS) mul->div (Dextool AORS) div->mul (Dex...
    ror (Mothra ROR): lt->le (PIT CONDITIONALS_BOUNDARY) le->lt (PIT CONDITIONALS_BOUNDARY) gt->ge (PIT CON...
    negate-condition: negate-condition
    return-bool-flip: return-bool-flip
    body-default: body-default
cargo-mutants (default for rust): what cargo-mutants generates, for a mutant-by-mutant comparison
  source: cargo-mutants 26.2.0
  operators (11):
    ror (Mothra ROR): eq->ne (PIT NEGATE_CONDITIONALS) ne->eq (PIT NEGATE_CONDITIONALS) lt->eq lt->gt lt->l...
    lcr: and->or (Mothra LCR) or->and (Mothra LCR)
    aor (Mothra AOR): add->sub (Dextool AORS) add->mul sub->add (Dextool AORS) sub->div mul->add mul->div (...
    shift: shl->shr shr->shl
    bitwise: and->or and->xor or->and or->xor xor->or xor->and
    compound-assign: add->sub (Dextool AORS, Mothra AOR) add->mul (Mothra AOR) sub->add (Dextool AORS, Moth...
    unary (cargo-mutants UnaryOperator): delete-not (Dextool UOI) delete-neg
    match-arm (cargo-mutants MatchArm): delete
    match-guard (cargo-mutants MatchArmGuard): true false
    struct-field (cargo-mutants StructField): delete
    fn-value (cargo-mutants FnValue): fn-value
sufficient: non-redundant sufficient sets plus operators real faults need
  source: docs/operator-sets.md (Kaminski 2013, Just & Schweiggert 2014, Just et al. 2014, mutest-rs 2026)
  operators (8):
    ror (Mothra ROR): lt->le (PIT CONDITIONALS_BOUNDARY) lt->ne gt->ge (PIT CONDITIONALS_BOUNDARY) gt->ne l...
    lcr: and->eq or->ne
    aor (Mothra AOR): add->sub (Dextool AORS) sub->add (Dextool AORS) mul->div (Dextool AORS) div->mul (Dex...
    shift: shl->shr shr->shl
    bitwise: and->or or->and xor->and
    compound-assign: add->sub (Dextool AORS, Mothra AOR) sub->add (Dextool AORS, Mothra AOR) mul->div (Dext...
    delete-statement: call
    fn-value (cargo-mutants FnValue): fn-value
```

Each mutation records where it came from and which other tools have the same
or a similar rule, so results can be compared across tools and languages:

```console
$ cherenkov mutations
ror/lt->le
  derived from cargo-mutants
  derived from Kaminski, Ammann & Offutt 2013; Just & Schweiggert 2014
  derived from Cherenkov design
  same as PIT CONDITIONALS_BOUNDARY
  same as mutmut
  same as go-mutesting
  same as Stryker
  same as Gremlins
  same as Mull
ror/lt->eq
  derived from cargo-mutants
...
```

Background: [`docs/operator-sets.md`](docs/operator-sets.md),
[`docs/operator-research.md`](docs/operator-research.md),
[`docs/rust-operator-evaluation.md`](docs/rust-operator-evaluation.md).

Language status:

| Language | Debugger | Status |
|---|---|---|
| Rust | GDB (14 or later) | The mature path: `plan` and `run`, fidelity-checked |
| Go | Delve | `plan` and `run`; earlier prototype |
| Python | debugpy | Profile only, for `plan`; `run` decides its mutants `unsupported` (`no-executor`) |

## Quick start

Requirements: Linux on x86-64, `gdb` 14 or later, `cargo`, and `protoc` on
`PATH` (or named by `$PROTOC`) to build: the run layer's messages are
generated from `proto/` at build time. macOS, ARM64 and LLDB are planned.

```sh
cargo build --release -p cherenkov

# List the mutants that would run.
target/release/cherenkov plan path/to/project --operators cargo-mutants

# Run them.
target/release/cherenkov run path/to/project --operators cargo-mutants

# Only what one test calls (libtest name; repeatable).
target/release/cherenkov run path/to/project --test calc::test_total

# Leave tests out of judging, in the baseline and for every mutant (repeatable):
# for tests that fail only under the debugger, such as ones with wall-clock deadlines.
target/release/cherenkov run path/to/project --skip-test bus::slow_deadline
```

`--skip-test NAME` (or `skip_test = ["NAME"]` in `.cargo/mutants.toml`, added to the
command line's) names tests by the runner's own name, as `--test` does: Rust matches the
libtest name exactly (`--skip NAME --exact`), Go passes `-test.skip`. The run says
which tests were left out on stderr (`cherenkov: tests left out of judging (--skip-test): ...`),
so a verdict is read as judged without them.

A test program's first, unmutated run (the baseline every mutant's time limit is
derived from) is hung when no test of it completes within `baseline_test_timeout`
seconds of `.cargo/mutants.toml` (default 120: the longest one test may take under
the debugger), however many tests the program has. A program of 740 tests that
completes one every few seconds is not hung; one test that stops is, one
`baseline_test_timeout` after the last. It is cherenkov's own key, which
cargo-mutants ignores; raise it for a program whose slowest test needs longer.
A Go program is followed the same way: its baseline runs with `-test.v=test2json` under
Delve, the output goes through `go tool test2json` (of the `go` the run uses; a
toolchain without it is an error, `session-no-test2json`), and each test's terminal
event (`pass`, `fail`, `skip`) is a completion. A test that fails makes an exit 0 an
exit 1. A Rust program whose tests cannot be seen completing (it is not libtest's) is
given the key's seconds for each test it lists, and for one when it lists none.

A text run prints one `.` on stderr for each mutant it decides (any verdict), flushed
as it is decided so that a log being watched moves, and ends the line of dots before its
next stderr line (the summary). Each mutant's line on stdout is unchanged. A plan and
`--format json` print no dots.

`--operators` defaults to `cargo-mutants` for Rust and `breadth` for Go and Python. `--exclude GLOB` skips more files.

### Building the project: `cherenkov.toml`

Like cargo-mutants, a run enables no cargo feature beyond the defaults. How the
project is built is chosen in `cherenkov.toml` at the project root (committed;
not under `.cherenkov/`):

```toml
version = 1
[build]
features = ["a", "b"]       # --features a,b
all_features = false        # --all-features
no_default_features = false # --no-default-features
args = ["--locked"]         # added to every cargo call
env = { RUSTFLAGS = "-C debuginfo=2" }  # the environment of those calls
[build.package.core]
features = ["fast"]         # --features core/fast
```

The keys apply to every cargo call a run makes: the build of the test
programs, the check that finds the code under test, the source-facts check and
the viability check. `env` is the build environment only: the test programs
the builds produce run in the environment of the run. A name in `env` beats
the same name in the run's own environment, and for the viability check
`RUSTFLAGS` here is the base its `--cap-lints=warn` is added to.

The file is versioned (`version`, required; a version newer than the build
reads is refused, and older ones are migrated in memory through rust-support's
`tidemark` registry), and a key it does not know is an error naming the key. A
missing file is fine. It is read even with `--no-config`, which is about
`.cargo/mutants.toml`.

`.cargo/mutants.toml` is still read, with cargo-mutants' keys `features`,
`all_features`, `no_default_features` and `additional_cargo_args` (the same
flags). Where both say something, strongest first: `--cargo-arg` (always
passed, in addition), `cherenkov.toml` (each key it sets replaces the key it
stands for in mutants.toml, an empty list clearing it; a key it leaves out is
mutants.toml's), `.cargo/mutants.toml`. The filters and the test scope stay in
mutants.toml. A mutant in a file no test build compiles (its feature or cfg is
off, dev-dependency features counted) is decided `unsupported` with the reason
code `not-in-build`, never dropped silently.

### Which tests judge a mutant (Rust workspaces)

As in cargo-mutants (`docs/test-scope.md`): a mutant is judged by the tests
of its own package, unless `--test-workspace true` (whole workspace) or
`--test-package A,B` (those packages) says otherwise, on the command line or
as `test_workspace` / `test_package` in `.cargo/mutants.toml`. Only the test
programs of the packages that judge a planned mutant are built, prepared and
recorded, so `--in-diff` on a large workspace costs about what the diff
touches. Each phase's wall time is written to stderr (`cherenkov: phase
build: 0.3 s`, `viability check`, `preparation and recording`, `mutants`).

Each mutant says why it is in the run (`origin`: `diff-line`,
`changed-test` or `selection`) and `run.finished` says whether the viability
check ran (`viability`: `ran`, `skipped` with its reason's code,
`not-applicable` or `disabled`), so a gate sees a skipped check without
reading stderr.

Output is a stream of events, each written as it happens
(`docs/output-events.md`): JSON Lines when stdout is not a terminal, text
on one (`--format json|text` chooses). `plan` is the dry run: the run
planned, nothing run. Each mutant's verdict is written the moment it is
decided, in completion order, with what it changed and who killed it:

```text
f2ba84283a346cc0 src/lib.rs:4:5 total aor killed p
  `+` becomes `-`
  killed by test_total at tests/calc.rs:5:5: got -1, expected 5
  took 492 ms
```

```sh
cherenkov run . | jq 'select(.event == "mutant.decided" and .verdict == "survived")'
```

An error is `{"code", "args", "message"}` on stderr under JSON (a line
`cherenkov: message` under text), with exit code 32 when something broke
and 48 when the request cannot be done (no project, no debugger, no such
operator set, a store another run holds). Every success exits 0, or 16 under the global
`--detailed-exitcode` flag (failures and refusals keep 32 and 48, a usage
error is 48); no success says more than "ok", so 17 ("would change") is
never used.

A run is kept in a store (`.cherenkov/store/runs.sqlite`, or `--store FILE`;
`--ephemeral` keeps nothing; the store's directory gets a `.gitignore` naming
the store's files, by name, never `*`), one process at a time: a second `cherenkov run`
on a held store is refused at once, naming the holder. Every run is kept;
in the purge build (`cargo build --features purge`, released as
`cherenkov-purge`; the default build is append-only) `cherenkov store prune
--keep N [--dry-run]` keeps the last N finished runs, and `cherenkov store unlock` clears what a killed run left of its hold (it
refuses while the holder is alive).

Development recipes (`justfile`):

- `just check-purge`: clippy and the tests of the purge build (`just check` is
  the default one)
- `just check`: format check, clippy, and the fast tests
- `just tierp-gate`: the tier P arithmetic gate alone (compiles and runs
  natively every arithmetic patch against rustc's own mutant; about 40 s, in
  `just check` too)
- `just tierp-harvest`: rewrites `isa/tierp-shapes.toml` (the arithmetic
  shapes tier P may patch in Rust code) with the toolchain in use and fails
  if it differs from the committed one; run it after a rustc bump
- `just test-slow`: tests against real debuggers and toolchains (gdb, dlv, go)
- `just test-determinism`: runs the Rust fixture twice under gdb and fails if
  any mutant's verdict or tier differs between the runs (slow; not in
  `just check`)
- `just plan <dir>`: list planned mutants for a directory

### Languages in one run

`cherenkov run DIR` plans every language in DIR (after `-f` and `-e`) the way
`plan` does, and runs them as one run: one run id, one `run.started` naming
each language's operator sets, one `run.finished` and one verdict file. A
language the selection leaves no mutant of is not in the run, and needs no
tool (`-f 'crates/**/*.rs'` in a directory with `go.mod` and `Cargo.toml` runs
Rust alone). Go's mutants run under Delve in the package at the root, Rust's
under GDB in the workspace; each mutant runs only in the test programs of its
own language (a program that does not judge a mutant records it as not called,
on the run's stream, so a resumed run keeps the routing). Go's programs come
before Rust's in the run, in the order of the languages' names. A language
with mutants and nothing to run them (Python, or Go or Rust in a directory
with no root `go.mod` or `Cargo.toml`) has each mutant decided `unsupported`
with the reason code `no-executor`; none is dropped. `--test` and `--skip-test`
apply to every language, and a baseline that fails in any language fails the
run.

### Concurrency

Concurrency is the workers': a run has `--jobs` workers (default: as many as
the machine's cores and memory allow), and each runs its test program on one
libtest thread (`RUST_TEST_THREADS=1`, which a `harness = false` program reads
too; a value already in the run's environment is kept) and Go's tests
one at a time (`-test.parallel=1`; `GOMAXPROCS` is Go's own). Under a GNU make jobserver (`CARGO_MAKEFLAGS` or
`MAKEFLAGS` naming `--jobserver-auth=R,W` or `fifo:PATH`, as cargo and make pass it) a worker holds one token of it while it
runs a program (the process's own token for one worker, the jobserver's for
the rest), so any number of runs and a hook under one jobserver run no more
workers at once than it allows. A run says which applied: the `workers`
notice for the machine's size, and `workers share a make jobserver` for a
jobserver. Without one, a run joins the machine's: see CLAUDE.md, Concurrency (`$XDG_RUNTIME_DIR/cherenkov/jobserver/`, sized to the cores, repaired of the tokens of a killed run; delete the directory, with no run alive, to reset it). `--jobs` still bounds the workers a run has. `--jobs` parallelises Go's Delve sessions too (each worker has one of its own); a Go project whose tests are flaky when run in parallel (shared files or ports) is to fix that, or to run with `--jobs 1`. Without `--jobs`, a run with Rust programs is sized by the machine, and a run of Go alone is one worker. The protocol is the `jobserver` crate's, behind
`cherenkov-jobserver` (a helper thread asks it for a token when a worker waits
for one). The workspace's one `unsafe` is there: `inherited()` calls the
crate's `Client::from_env_ext`, which is `unsafe` because it takes ownership
of the inherited descriptors; its `// SAFETY:` comment says why that holds
(joined once, at the start of a run, before the process opens a file of its
own). `unsafe_code` is `deny` in the workspace lints, that function carries
the only `allow`, and `tests/unsafe_sites.rs` of that crate counts it.

## Fidelity

A debugger mutant is only useful if it behaves like the source mutant.
`crates/test/fidelity/cherenkov-fidelity` checks each mutant against compiling the mutated
source and running the same tests.

Current state on the `rust-ops` fixture with the `cargo-mutants` set: every
runnable mutant is faithful. Mutants that do not compile are unviable, as
cargo-mutants also finds. The rest are refusals on a written list
(`ACCEPTED_REFUSALS` in `crates/test/fidelity/cherenkov-fidelity/tests/faithful.rs`):

- `struct-field/delete`: deleting a field of a struct literal has no patch
  or effect.
- `aor/rem->div` in one closure: GDB cannot evaluate `*x / 2` through
  `&&i64`.

Any other refusal fails the test. So does a list entry that is no longer
refused, so the list stays current.

## Limits

- Struct field deletion is not supported.
- Some values of project-defined types cannot be built in the debugger, so
  some mutants are not yet runnable (68 of 305 on the ctxloom `deps` package).
- Linux on x86-64 only.
- Go is less mature than Rust. Python cannot run mutants yet.

## Development container

`.devcontainer/` defines a dev container with everything Cherenkov needs: Rust
1.96, `protoc`, GDB 16, Delve and Go, debugpy, `just`, `lefthook`, `gitleaks` and
cargo-mutants 26.2.0, all pinned. Open the folder in a dev container, or run `just
devcontainer-build` and `just devcontainer-shell`. The container is started with
`--cap-add=SYS_PTRACE` and `--security-opt=seccomp=unconfined` so that GDB and
Delve can trace processes. CI calls `just` recipes, not tool commands, so the
recipes you run in the container are the ones CI runs.

## Licence

Apache-2.0 OR BSD-3-Clause, at your option: see [LICENSE-APACHE](LICENSE-APACHE)
and [LICENSE-BSD](LICENSE-BSD).

One source file is derived from cargo-mutants (MIT): see
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
