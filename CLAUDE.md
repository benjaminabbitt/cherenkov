# Building

The run layer's messages (commands, facts, events, refusals, snapshots and
the documents a run prints) are defined in `proto/cherenkov/` and generated
at build time by angzarr-build into `OUT_DIR`, never committed:

- `cherenkov-run-wire`'s build script runs `angzarr_build::wire` (the prost
  types) and `angzarr_build::json` (proto3 JSON as `serde` impls, written
  from the `io.angzarr.codegen.v1` options in the protos: snake_case keys,
  kebab-case enum names, explicit nulls, flattened fields and the `event`
  discriminator of `cherenkov.output.v1`'s `Document`);
- `cherenkov-run-domain`'s build script runs `angzarr_build::markup_domain_with`
  (the domain types: the layer of each package at `cherenkov_run_domain::run`
  and `::mutant`, the event enums the streams are read as, the refusals'
  `Refusal` statuses, the `RunId` newtype of a run's UUID).

No message is a hand-written `#[derive(prost::Message)]` or `DomainMessage`
impl; a new message, or a change to one, is a change to the `.proto` files.
The documents of `docs/output-events.md` are the messages of
`cherenkov.output.v1`: change a document there, not in code.

The plan of a mutant (`plan.proto`) and what an executor observed have
domain types too; the planner's own types in `cherenkov-mutation` convert to
and from them in `cherenkov-run-domain`'s `plan::encode` and `plan::decode`,
`observation::encode` and `observation::decode`. An executor returns
`cherenkov_mutation::execution::Observed` (the outcome and the tests the
program reported, and `output_tail`: the last 16 KiB of a program's output,
which a failed baseline carries into `program.failed` for diagnosis only. No
part of the run layer reads a test program's output for a verdict, and nothing
decides from the tail),
and `observation::killed_by` makes the failed tests the `KilledBy` of a fact. The generated JSON covers the output package only
(the generated readers of the plan's messages pass the complexity gate's
line limit).

Building needs `protoc` on `PATH`, or named by `$PROTOC`: angzarr-build runs
it and bundles no compiler. It also needs access to github.com for the git
dependencies (angzarr's protos come from angzarr-proto, never a vendored
copy).

A message's field numbers, names, types and package are its wire form:
the `encodings.txt` beside `cherenkov-run-wire`'s and `cherenkov-run-domain`'s
tests holds every message's and refusal's bytes, and those tests fail on any
change to them.

The angzarr pins are one full commit, `9ca641e` of github.com/angzarr-io/angzarr
(core, embedded, router, build and platform are crates of that one workspace).
angzarr's spec (angzarr-project's `proto/` and `features/`) reaches it as the
`angzarr-project` cargo package, at the rev angzarr pins: the lock holds it,
and no repository in the chain carries a submodule.
The generic substrate is rust-support's (github.com/benjaminabbitt/rust-support),
every crate of it at one full commit, `a23f001`, the one angzarr pins:
`coded-diagnostic` (imported as `coded_diagnostic`), `presentation`,
`cli-support`, `file-lock`, `file-system` and `os`. The lock holds one core and
one `coded-diagnostic` (and `tidemark`, `tidemark-prost`, which angzarr's wire
versioning brings). `Recovery` is angzarr-ports'
(`cherenkov_run_ports::Recovery` re-exports it). A change to what an aggregate's state holds or how its events
fold bumps `cherenkov-run-domain`'s minor version: it is the rules version
under which snapshots are kept. Its replay fixtures
(`cherenkov-run-domain/tests/fixtures/<major.minor>/`: both aggregates' stored
logs and the states they fold to) pin the folds and snapshots across versions:
a bump leaves `test_the_current_rules_version_has_its_fixtures` red until `just
regen-replay-fixtures` records the new directory, which it never overwrites; the
older directories stay and keep replaying.

# Build configuration

`cherenkov.toml` at the project root (committed, never under `.cherenkov/`) says
how the project is built: `[build]` `features`, `all_features`,
`no_default_features`, `args` and `env`, and `[build.package.<name>] features`
(`--features <name>/<feature>`); the shape and its meaning are in the README
("Building the project"). `cherenkov/src/project_config.rs` reads it through
rust-support's `tidemark` registry (`tidemark`, `tidemark-files`,
`tidemark-toml`, at the rust-support commit above): the version is the root key
`version`, `Project` is the current version's type, and the next version is a
new type, a `TryFrom` and one `.forward` in `project_config::registry` (a new
version of the format is a version of the file, never a silent change of
version 1). A key no version knows is refused (`deny_unknown_fields`, a coded
`bad-project-config`), as is a version newer than the build's. Precedence, strongest
first: `--cargo-arg`, `cherenkov.toml` (a key it sets replaces mutants.toml's
counterpart), `.cargo/mutants.toml` (still read; filters and test scope stay
there). `[build] env` reaches the cargo calls that build and check
(`exec_dap::toolchain::CargoBuild`), not the test programs' own environment.

# The baseline is bound by progress

A test program's first, unmutated run is never given a wall constant: a
program's size is not a hang. `MutantExecutor::baseline` takes `Patience`
(`cherenkov-mutation`'s `execution`): hung when no test completes within
`per_test` (`baseline_test_timeout` of `.cargo/mutants.toml`, default 120 s).
Under GDB the libtest result lines are read as GDB forwards them
(`GdbSession::run_by_progress`, `Allowance::observe`); under Delve the Go
program runs `-test.v=test2json` and its output goes through a `go tool
test2json` child (`DelveSession::run_by_progress`, `test2json.rs`), ended and
reaped with the run; a session that cannot
see tests complete is given `Patience::whole_run` (`per_test` for each listed
test, one when none). Mutant budgets are unchanged, derived from the
baseline's wall (`Budget::for_mutant`).

# Layout

Crates are in `crates/<ring>/<role>/<crate>`, and the directory is the role
`arch-rules.toml` judges (`just lint-arch`, part of `just check`, which
installs `arch-lint` at the rust-support commit `Cargo.toml` pins):
`core/{wire,domain,ports,application}`, `adapters/{driven,driving}`,
`root/{lib,bin}` and the test-only `test/fidelity`. A new role gets its rule
before it gets code. The domain crate is `cherenkov-mutation`; the port
traits (executor, source, syntax) are in `cherenkov-run-ports`, and the
planning use case that drives them in `cherenkov-run-application`. The
program is `cherenkov` (`root/bin`: commands and composition);
`cherenkov-cli` holds what a run prints as and the errors a command fails
with. An edge the rules refuse is fixed, never added to the `[[exception]]`s
of `arch-rules.toml` without the owner's ruling (the six there are marked
`TODO(owner ruling)`; `docs/runlayer-plan.md`, 5.8).

# The store

`cherenkov run` keeps its run in a SQLite store (`.cherenkov/store/runs.sqlite`
under the project, or `--store FILE`; `--ephemeral` keeps nothing).
The store's directory (the default one, or the one `--store FILE` names)
gets a `.gitignore` naming the store's own files, anchored to that directory
(`/runs.sqlite`, `-wal`, `-shm`, `.lock`, `.holder` and angzarr's migration
backups `.pre-*`; never `*`, owner ruling 2026-11-29): `cherenkov-run-store`'s
`ignore_store` appends the entries a `.gitignore` there lacks after a
`# cherenkov store` marker, never changes or reorders its other lines, is
idempotent, and replaces a first line of `*` (what earlier versions wrote) by
the names. `--ephemeral` writes nothing. One
process holds a store at a time: `cherenkov-run-store`'s `lock` takes
rust-support's `file-lock` (`flock` on `<store>.lock`, never waited for) with the
holder's record beside it (`<store>.holder`), and a second run, or a `store
prune`, is refused at once (`store-locked`, exit 48) naming the holder. The
OS releases a lock with its process, so none outlives its holder; `cherenkov
store unlock` refuses while the holder is alive and otherwise clears the
record a killed holder left. Every run is kept by default; `cherenkov store
prune --keep N [--dry-run]` keeps the last N finished runs and every
unfinished one, and a mutant's stream (shared by every run that plans it)
goes only when no run that stays plans it.

Deleting is a compile-time cargo feature, `purge`, off by default (owner
ruling 2026-11-26): the default build is append-only and has no `store prune`
subcommand, no `Purging` port and no angzarr Purge API (reading a tombstone
stays in every build). `cherenkov --features purge` (released as
`cherenkov-purge`; `just install` puts both builds in `~/.cargo/bin`) has prune; the feature is forwarded crate by crate to
angzarr's `purge` (`angzarr-embedded`, `angzarr-store-sqlite`). The tests of
prune are `cfg(feature = "purge")`. `just check` is the default flavour and
`just check-purge` the other; CI runs both. `just mutants-purge BASE` is the
purge flavour's own mutation run over BASE..HEAD (never part of `check` or CI).

# Concurrency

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
jobserver. Without one, the machine's (below). The protocol is the `jobserver` crate's, behind
`cherenkov-jobserver` (a helper thread asks it for a token when a worker waits
for one). The workspace's one `unsafe` is there: `inherited()` calls the
crate's `Client::from_env_ext`, which is `unsafe` because it takes ownership
of the inherited descriptors; its `// SAFETY:` comment says why that holds
(joined once, at the start of a run, before the process opens a file of its
own). `unsafe_code` is `deny` in the workspace lints, that function carries
the only `allow`, and `tests/unsafe_sites.rs` of that crate counts it.

A run under no jobserver joins the machine's: a per-user GNU make fifo
jobserver that every `cherenkov run` on the machine shares, so runs started
from different sessions together run no more workers than the machine has
cores (`std::thread::available_parallelism` when the first of them made it);
a run under a jobserver (above) uses that one and never this. It is at
`$XDG_RUNTIME_DIR/cherenkov/jobserver/` (cleared by the system at the user's
last logout), else `<temp dir>/cherenkov-<uid>/jobserver/`; made `0700`, and
refused if it is not the user's own. `fifo` is the jobserver
(`--jobserver-auth=fifo:PATH`, which the run puts in `MAKEFLAGS`, or in
`CARGO_MAKEFLAGS` when that is set, so the cargo builds and test programs it
starts, and make or ninja under them, join the same budget); `create.lock`
is taken to join, so runs starting together make one fifo and size it once;
`holders/<pid>-<ns>` is the ledger. A fifo's bytes last only while a process
holds it open, so the first run to join with no other alive tops the fifo up
to the cores. A run is under no other client's job, so it has no implicit
token: every worker runs on one. The `workers share the machine's jobserver`
notice says so. Repair: each run keeps a holder file locked (`flock`, which
the OS releases when the process ends, however it ends) whose TOML record
(`version = 1`, `pid`, `held`; tidemark-versioned, fixed width, overwritten
in place by one write) says how many tokens it holds. A run joining finds
the files it can lock, which are dead runs', and, when another run is alive,
writes their tokens back to the fifo (when none is, the fifo is topped up to
the cores and their files are dropped). It is approximate where a record and
the fifo cannot change together: a token is recorded after it is read and
dropped from the record before it is written back, so a run killed in the
instant between the two has one token (at most one: a run takes them one at
a time) that is lost until the next run that finds no other alive rebuilds
the fifo; a token is never returned twice. Tokens that make, cargo or ninja
took from the fifo themselves are theirs, not repaired, and nothing repairs
until a run joins (a run already waiting is not woken by another's death).
To reset it, end every run and delete the directory. The `jobserver` crate joins a
fifo only through the environment, and a process cannot change its own
safely (`set_var` is `unsafe`), so a run that inherited none makes the
directory and fifo and replaces itself with itself (`CommandExt::exec`: same
argv, working directory and environment) with the fifo in `MAKEFLAGS` (or
`CARGO_MAKEFLAGS` when set) and `CHERENKOV_SHARED_JOBSERVER=<dir>`; the new
process joins it at its start through the same `from_env_ext` as any
inherited jobserver (the workspace's one `unsafe` operation), and as the
shared one's member when the marker is valid: it must equal this user's
directory, which must be the user's own and `0700`, its `fifo` must be a fifo
the user owns, and the variable the crate read must name exactly that fifo; a
stray marker is ignored. A re-executed run that does not end in a join is not
re-executed again (`CHERENKOV_SHARED_JOBSERVER_EXEC`) and says so. If the
directory cannot be made or the exec fails, the run goes on with no shared
budget and says so (`the machine's shared jobserver cannot be used`). The
re-execution starts the program twice, before anything is printed or opened.

Debugger sessions are bounded by the same budget in every phase. Preparation
prepares `--jobs` programs at once, each on its own thread, and closes a
program's session the moment its baseline and recording are done, so no more
than `--jobs` sessions are open while preparing, however many programs a
workspace has. A worker keeps at most `SESSIONS_PER_WORKER` (2) sessions open
while it runs mutants, least recently used closed first, so a run holds at most
`--jobs` times 2. Closing a session also frees the line table and layouts the
executor read of the binary (hundreds of megabytes for a large test binary,
read again if the program is used again). `machine_jobs` sizes a worker as
`SESSIONS_PER_WORKER` times four times the largest test binary: the debugger
(measured up to about 2.5 times the binary) and that line table (about 1.5).
The token of a jobserver is held for the baseline and the recording as for a
mutant (`Throttled`).

The store file is stamped with the wire version that wrote its rows (angzarr's
migration 0009): opening an older store backs it up beside it
(`runs.sqlite.pre-<level>-<time>`), migrates it and maps its pages on read; a
store of the oldest wire shape holding pending outbox entries or dead letters
is refused, untouched (`angzarr-ports-store-wire-legacy-transient`), as is one
a newer build wrote. `cherenkov-wiring/tests/fixtures/pre-wire-stamp/` holds
stores the build before the stamp made; `tests/migrated.rs` opens them.

The bus is served with a stop: the run layer fires it from the bus's reports
when the run has ended (`layer::Progress`), and a dry run drains to the heads
(`Serving::drain`).

# Hooks and CI

Secrets are scanned with gitleaks in a pinned container (`just scan-secrets`
on the staged files, `just scan-secrets-all` on the history; a false positive
goes in `.gitleaksignore` or `.gitleaks.toml`, never `--no-verify`). Hooks are
lefthook's (`lefthook.yml`): run `lefthook install` once per clone. Pre-commit
is fast checks only (secrets, fmt, clippy); pre-push runs `just check`, red
tests allowed off main with a warning, and a push to main refused when red. Each gate of `check` runs through `_run` (one `ok`/`FAIL` line, the whole output in `target/logs/<gate>.log`; `scripts/test-run.sh`): read the log, not a re-run. CI (`.github/workflows/ci.yml`)
installs tools and calls just recipes only; actions are pinned to SHAs.

# Co-developing the angzarr backends

The angzarr git dependencies are pinned by full commit in `Cargo.toml`. To
build against the backends' working trees instead, run `cargo local-pins`
(optionally naming repositories or crates; `--pick LABEL` chooses when there
are several checkouts, `--dry-run` shows what it would write, `cargo
local-pins scan` lists the checkouts it finds). It writes the gitignored
`.cargo/local-pins.toml` `[patch]`, one path per crate, adds an optional
include of it to `.cargo/config.toml`, and checks that cargo uses each patch.
Nothing refreshes it: rerun it after the pins or the checkouts move. `cargo
local-pins clear` removes the patch and restores `Cargo.lock`, which cargo
rewrites while the patch is on: never commit it that way.

The pin workflow is the shared dev module (rust-support's `tools/dev/install.sh
<this checkout>`, once per clone; `mod? dev '.dev'` in the justfile, `/.dev`
gitignored). `just dev::doctor` says what was found. After a backend commit,
`just dev::repin` sets the pins to its HEAD (`cargo update -p` for those only),
`just dev::land` prints the push order across repositories (`--go` pushes, each
repository's own hooks run), `just dev::pins-check` (pre-commit) and `just
dev::pins-reachable` (pre-push) refuse a path-based commit and a pin that is
not on its remote. `pins.toml` holds what is specific to this repository.
Nothing path-based is ever committed.

# Complexity lints

`cognitive_complexity`, `too_many_lines` and `excessive_nesting` (threshold 6, `clippy.toml`) are `warn` in `[workspace.lints.clippy]` and so fail `just lint` (`-D warnings`), hence `just check`, the hooks and CI. A warning is fixed by refactoring into named helpers, never by `#[allow]`, `#[expect]` or a raised threshold.
