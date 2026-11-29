# Which tests judge a mutant

Cherenkov's Rust runs choose their test programs the way cargo-mutants
chooses its tests, so a diff-scoped run costs about what the diff touches.

## cargo-mutants' rules

Re-derived from cargo-mutants 26.2.0 (MIT, Copyright (c) 2022-2025 Martin
Pool; checked against the 27.1 binary's `--help` and key names): the book's
"Workspace and package support" page, `Options::from_args` in `options.rs`
(the precedence below) and the lab's per-mutant package choice in `lab.rs`.
Described here, not copied.

| Setting | Tests that judge a mutant |
|---|---|
| nothing set (default) | the package the mutant is in |
| `--test-workspace true`, or `test_workspace = true` | every package of the workspace |
| `--test-workspace false` | the default (and stops the configuration's `test_workspace = true`) |
| `--test-package A,B` (repeatable, comma separated), or `test_package = [...]` | packages A and B, for every mutant |

Precedence, first that applies, the command line over the file:

1. `--test-workspace true`
2. `--test-package`
3. `test_workspace = true` (only if `--test-workspace` was not given at all)
4. `test_package`
5. the mutated package

`--test-workspace false` on the command line therefore overrides the file's
`test_workspace = true` but leaves the file's `test_package` in force. The
rules are `TestPackages::resolve` in `crates/root/bin/cherenkov/src/test_scope.rs`.

## Leaving tests out (`--skip-test`)

Not a cargo-mutants setting (it passes `--skip` through
`additional_cargo_test_args`, which Cherenkov does not read): `--skip-test
NAME` (repeatable) or `skip_test = [...]` in the configuration, the two
added together. Named tests are left out of judging, in the unmutated
baseline and for every mutant, in every test program. Rust passes `--skip
NAME --exact` to libtest; Go passes `-test.skip`. It is for tests that fail
only under the debugger. The run says which tests were left out
(`cherenkov-cli-notice-skipped-tests`, on stderr, under JSON too).

## Writes into the checkout

Cherenkov mutates in place and runs each test program with its package
directory as cwd, as cargo does, so a mutant of path-building code can make
a test write, or delete, relative to the real checkout. A run takes `git
status` of the project's directory (untracked files included; ignored ones
excluded) when it starts and when it ends, and names every path new or
changed in between (`cherenkov-cli-notice-checkout-written`, on stderr,
under JSON too). A path already dirty at the start is named only if its
status or content hash changed. Nothing is restored or removed. Outside a git
repository, or without git, it says nothing; `--ephemeral` still checks.

## What Cherenkov does with them

- It builds only the test programs of the packages that judge a planned
  mutant (`cargo test --no-run --package ...`), after `--in-diff` has
  narrowed the plan. Under `test_workspace` it builds the whole workspace's,
  as before. A planned mutant whose file is in no workspace package falls
  back to the whole workspace.
- Every mutant is routed only to the programs of its judging packages
  (`cherenkov_exec_dap::routing::OnlyJudged`): a program records only the
  mutants it judges, and says `not-called` for the others without running
  them. A program no mutant is routed to is never built, prepared or
  recorded.
- Within a judging program a mutant runs only the tests the recording saw
  call its function (this was already so; `driven` in the run layer).
- The viability check (`cargo check --all-targets` on the scratch copy)
  compiles only the packages the planned mutants are in.
- `--test-package` is no longer a `--package` argument for every cargo
  call: it names the judging packages, as in cargo-mutants.

## Changed tests (`--in-diff`)

Beyond cargo-mutants, which ignores a diff that only touches tests: a test
function (`#[test]`, in an inline `#[cfg(test)]` module, a `*.test.rs` file
or `tests/*.rs`) whose body overlaps a line the diff adds is a changed test.
For each package with a changed test:

- the mutants of the functions in the package and its workspace
  dependencies (by path) that a changed test calls are planned, in addition
  to the mutants of changed application code. Which they are, a recording
  says: the package's program is built for every function of those packages
  (the candidates), the changed tests alone are run once under the debugger
  against them (baseline, then recording, as a run's own preparation does),
  and only the candidates a changed test calls are planned. The others are
  not mutants of the run at all: not planned, not decided, not counted. A
  candidate the recording cannot tell (called by every test as far as it
  could see, or code that awaits) stays, as does every candidate of a
  program that cannot be recorded this way (its changed tests do not pass
  alone, or it lists no tests): the run's own preparation reports what is
  wrong with it;
- the package's test program is baselined and recorded with the changed
  tests alone, unless changed application code also has mutants judged by
  that program (then it records as before); a package whose changed tests
  reach no function (and has no changed code) has no program built;
- each of those added mutants runs only the changed tests that call its
  function. A mutant of changed application code keeps every test that
  calls it, as before.

The recording is the program's own, taken before the run is planned (the
run stores its plan before its programs are prepared, so the plan cannot
wait for the run's recording). The run then prepares its programs as ever,
over the narrowed set. A resume takes the same recording of the same tests
and so plans the same mutants; a resumed run whose recording differs (a
flaky or changed test) is not the run the store holds and starts afresh,
as any run whose plan differs does.

A changed test is matched to libtest names by its path in its file
(`tests::test_a`): a same-named test in another module of the package is
judged too.

What readers see of an `--in-diff` run:

- A function the changed tests do not call has no mutant in the run, so the
  run's size (`mutant.planned` lines, `run.finished`'s counts) is what the
  changed tests reach. A mutant of the expansion that the run's own recording
  nevertheless finds not called (the program differs between the two) is
  decided `not-called` as ever, but no `mutant.decided` line is printed for
  it, and the verdict file has no line for it; `run.finished`'s
  `counts["not-called"]` holds how many there were. A not-called mutant on the diff's own `+` lines
  is changed code no test reaches (cargo-mutants' MISSED): it is listed, and
  has its verdict-file line. A run without `--in-diff` lists every one as
  before. `plan --in-diff` cannot record: it lists the mutants on the diff's
  own lines only, and says on stderr how many candidates of the changed
  tests' expansion it leaves out (`notice-in-diff-candidates`; the
  candidates are the upper bound of what a run plans of them).
- Each mutant says why it is in the run, `origin`: `diff-line` (on a line the
  diff adds) or `changed-test` (planned by the expansion, judged by the
  changed tests alone); without `--in-diff` it is `selection`. It is on
  `mutant.planned`, `mutant.decided` and the verdict file's lines
  (`docs/output-events.md`).
- `survived` remains the verdict of a mutant only the changed tests judge,
  and means that the changed tests do not catch it, not that the package's
  tests do not. The text summary says so: "changed-test mutants are judged
  by the changed tests alone".

## Phase times

Said on stderr (under JSON as `cherenkov-cli-notice-phase` envelopes): `cherenkov: phase build: 1.0 s`, `phase source facts`, `phase viability check`, and,
when the run finishes, `phase preparation and recording` (up to the last
test program prepared) and `phase mutants` (the rest).

So that a long phase shows the run alive (a watcher that kills a run silent
for too long), each phase before the run is also announced when it starts
(`cherenkov-cli-notice-phase-started`: `cherenkov: phase build started`),
and the viability check says `cherenkov-cli-notice-viability-progress`
before each `cargo check` it runs: `viability check: cargo check run 2
(batch 1 of 3)`. While cargo compiles (the build phase, the source-facts
`cargo check` and each viability `cargo check`) it also says `cherenkov-cli-notice-compiling` as crates
finish: `compiling: 12 crates done, last serde`, the first crate at once and
then at most one a second, so one cold compile of many crates shows the run
alive. The runs of a batch are bisected when it fails, so their
number is not known in advance; the batches are. Both are stderr only; the
stdout events, their order and the exit codes are unchanged.
