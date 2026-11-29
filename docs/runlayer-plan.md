# Plan: the run layer on angzarr-embedded

## Goal
Runs become event-sourced, and the events are the state. A run aggregate
plans a run's mutants; each mutant is an aggregate of its own, which
decides its verdict from the facts its runner reports; policies carry the
plans out to the mutants once the run's programs are prepared, and the
decisions back to the run; runners, projectors on the bus, run the mutants
and record what they observe; read models say what to print. How that
avoids contention on sequence numbers is `runlayer-concurrency.md`. That
gives streaming output (`output-events.md`), a dry run (the plan without
the runners), resume after a crash, incremental runs, and a committed
verdict file that diffs as one line per changed verdict.

## Where it stands
After 5.8 the crates are in rings and `arch-lint` holds them (two ruled exceptions remain); after 5.7 the run is kept in SQLite and resumed; after 5.6 the output and the verdict file are projectors on the bus and after 5.5 the root hosts the core (below); after 5.4 the aggregates decide (the Mutant its own verdict, from the facts
of its programs' runs), the streams can be executed (a runner needs the
streams alone), and the run is served by angzarr's bus: the runners, both
policies and the live-runs read model, built in one place
(`cherenkov-run-application/src/host.rs`). The system around them still
works its own way:

- **The store is SQLite** (5.7, below): a run survives the process, and a
  killed run is carried on by the next `cherenkov run` of the same plan.
- **The executor port returns typed observations** (`Observed`: the
  outcome and the tests the program reported, each passed, ignored or
  failed with where and why). Each adapter reads its own program's output
  (libtest under GDB, Go's plain output under Delve) and the run layer
  parses nothing; a killed mutant names its failing tests for Rust and Go
  alike, and a Go failure has a place and a message but no values.
- **The bus no longer scans every stream on each commit**: the edge follows
  the store's change feed (`Following::Changes`), so a commit costs the feed
  only the streams it touched (angzarr-bus's
  `a_commit_costs_the_feed_nothing_for_the_streams_it_did_not_touch`). A
  whole run is still more than linear, for a cause not yet found
  (`cherenkov-wiring`'s `measure` test, release, instant mutants, a loaded
  machine): 1,000, 2,000 and 4,000 mutants took 0.54 s, 1.0 s and 3.2 s in
  memory and 6.2 s, 8.3 s and 31.6 s on SQLite.
- **Layering** (5.8): ctxloom's rings, `crates/<ring>/<role>/<crate>`, held
  by `arch-lint` in `just check`; the port traits are in `cherenkov-run-ports`
  and the planning use case in `cherenkov-run-application`. Six edges are
  ruled exceptions (the CLI's two edges to the domains, until `cherenkov-run-reads`, 5.8).
- **Every reason is a `Diagnostic`** (5.9): the errors of the run layer and
  of the adapters, and why a mutant was not run or not reached (a refusal
  at tier P or tier B, an unviable value, the debugger's failure), are
  coded, with a catalog each, and the output says them through the
  catalog. The output's `reason_code` is a table in `cherenkov-cli`
  (`code.rs`) over the codes in a reason's tree.

## Done
1. **Spike**: events, aggregate, a projector over the workers, follow, dry
   run, the store in memory.
2. **The CLI on the run layer**: `run` and `plan`, `--format json|text`,
   ctxloom's error shape.
3. **The bus**, in angzarr-embedded: n instances per subscription, one event
   each, `CommitNotify` wake-up with polling as the fallback; `CommitNotify`
   for store-jsonl. (Its positions were a low-water mark plus the handled
   set above it; the owner removed that: a stream has one event in flight
   and one mark, and work that should run side by side is a stream of its
   own, as a mutant is.)
4. **Domains on the bus**: the `mutant` domain, fan out inline, the
   mutation-test projector with one instance per worker, fan in as a
   one-instance subscription, tallies and finish, the split into crates,
   snapshots after every write (a 2,000-mutant run in memory from 10.8 s to
   3.0 s; most of the rest was the in-memory store copying a stream's
   history, which angzarr core has since fixed).

Since then the messages became `.proto` files built by angzarr-build's
`wire`, with component, command, fact, event and refusal status options,
and `encodings.txt` pins their bytes. 5.3 and 5.4 (below) made the streams
executable and put the run on the bus.

## Decided
- **Rulings after 5.7** (built, see 5.7): the store keeps every run,
  `cherenkov store prune --keep N` (the purge build only) keeps the last N finished runs; the
  verdict file stays opt-in (`--verdicts FILE`); an exclusive lock on the
  store file makes a second `cherenkov run` refuse with a diagnostic naming
  the holder, and `cherenkov store unlock` clears what a killed holder left.
- **Arch rules follow the code** (5.8): the core owns its ports. A driven
  adapter may see `core/domain`, a driving adapter `core/wire`; the CLI's
  edges to `cherenkov-run-domain` and `cherenkov-mutation` are ruled debt
  until `cherenkov-run-reads` carries the projection. Cost: the rules
  diverge from ctxloom's table, an adapter can reach past the ports into the
  domain (e.g. the planner), and `arch-lint` still refuses adapter-to-adapter
  edges. Revisit when `cherenkov-run-reads` is built, or if an adapter starts
  calling domain behaviour rather than using its types.
- Cherenkov is Apache-2.0 OR BSD-3-Clause; Rust 1.96; `protoc` at
  build time.
- **Everything is proto**: `.proto` sources, generated Rust, generated
  serde, the JSON form declared by annotations in the proto. Conversion
  from the awkward prost types (`Option` on every message field, angzarr's
  `UUID` message) to clean domain types happens in one place,
  `markup_domain`, never by hand. What `markup_domain` cannot express is an
  angzarr-build gap to close.
- **The store** is angzarr's SQLite store, `angzarr-store-sqlite` (below).
  The owner dropped store-jsonl and DuckDB as stores; JSONL import and
  export come later.
- **Pins**: angzarr core moves now to the in-memory store fix.
- **Layout**: ctxloom's rings, held by arch-lint.
- **Policies only move work across domains**, and both are served on the
  bus with one instance, none inline in the kernel, so the whole flow runs
  the same in process and distributed:
  - **fan out** (run -> mutant) triggers on `RunReady`, which the run
    records with its last `ProgramPrepared`, so a mutant appears on its
    stream only once its programs exist;
  - **fan in** (mutant -> run) keeps one writer on the run's stream.
    Inline, it would run inside every runner fact's write and give the
    run's stream n writers; a fact that loses past the race cap is parked
    and the run never finishes.
- **Runners are projectors on the bus**: a projector subscription with n
  instances (the worker count), served `MutantPlanned`. Each runs the
  mutant's test programs and records one fact per program run through the
  kernel (`Kernel::handle`, a fact with an external id derived from the
  cause), as ctxloom records its runners' outcomes (`App::serve` and
  `App::handle` with derived external ids). A projector with a side effect
  may record facts this way; the defect in phase 4 was deciding verdicts
  outside the aggregate, and the Mutant aggregate still decides. Each
  `Kernel::handle` result carries the events the aggregate wrote, so when
  `MutantDecided` comes back the runner runs no further programs: the early
  stop needs no widening of the trait. The runner is not a policy: policies
  move work across domains.
- **No work list.** The bus already gives n instances, per-stream credit,
  stored positions (a mark plus the handled set) and re-serving after a
  crash, so resuming owed mutants follows from delivery positions plus the
  aggregates' dedup by derived id. There is no work-list read model and no
  pool in the application. ctxloom's launcher is not a model for this: it
  is a held `CatchUp` stepped once per CLI call, launching serially in a
  `for` loop, with no wake, no concurrency limit and no resume (it sweeps
  orphans by lock probes).
- **One bus interface for in process and distributed**: a transport-neutral
  subscription trait in angzarr core, which angzarr-embedded's `Bus` and the
  distributed coordinator each implement (below).
- **Resume is automatic** when the project has an unfinished run with the
  same plan (the settings but the worker count, and every mutant with its
  plan); otherwise the old run is recorded abandoned and a new one starts.
- **The Run keeps a count, not the set of undecided ids** (owner's
  ruling). `Run.planned` is the number of mutants planned; a run is done
  when the verdict tallies sum to it. The set made the run's snapshot, which
  the kernel loads, offers and writes with every decision, as large as the
  undecided mutants, so a whole run was O(n squared) (profiled: nearly all
  samples in snapshot restore, encode and decode). The Run therefore no
  longer guards a decision for a mutant it did not plan, nor one already
  decided. Accepted cost: those cases rest on structure: the fan-in
  (`FanIn::decided`) targets `event.run`, the run named in the mutant's own
  decision; a redelivered decision is a duplicate by its derived fact id; a
  mutant is decided once per run (the Mutant aggregate). Revisit if a
  decision can ever reach a run from outside that path. `RunSnapshot`
  field 2 (`undecided`) is reserved and `planned` is field 9; the domain
  crate's rules version is 0.5.0. A snapshot whose tallies sum past its
  `planned` is refused on restore.
- **Locations**: the store in `.cherenkov/store/runs.sqlite`, git-ignored by
  the names of its files in a `.gitignore` of its own directory; the verdict file
  `.cherenkov/verdicts.jsonl`, committed.

## What we build on
- **angzarr-embedded**: the kernel and markup; the bus (to implement
  angzarr core's subscription trait, 5.4); the host's `App` (resumes what a
  crash left owed at `start`, keeps dead letters); the runner's `Wait` and
  `Jitter`; `testing` (`Harness`, `Samples`, `FaultyStore`,
  `assert_replay_fixtures`).
- **angzarr-build** and angzarr-codegen: `wire`, `markup_domain`,
  `register`; once extended (5.1), serde from the proto's JSON annotations
  in place of pbjson.
- **angzarr-store-sqlite** (5.7): the durable store, on the ports'
  events, snapshots, positions, outbox, change feed and commit signal;
  angzarr-platform's `os::spawn_tree` and `kill_tree`, `file-system` and
  `file-lock`.
- **angzarr core**: angzarr-ports (store ports, the in-memory store,
  `FaultyStore`, the contract suite), angzarr-proto, angzarr-diagnostic,
  angzarr-presentation.
- **ctxloom as the worked example** (`/home/babbitt/workspace/ctxloom/ctxloom/main`):
  `core_link` (`App` over one store at the composition root, which owns
  the clock and ids); the `Edge` port and its `embedded-edge` adapter;
  `Feeds`; the runs domain from `markup_domain` with one refusal message
  per rejection; `arch-rules.toml`. ctxloom registers components by hand
  and generates no descriptors, so neither is a gap against it. Its
  runners' outcomes, recorded through `App::serve` and `App::handle` with
  derived external ids, are the model for Cherenkov's runners; its
  launcher is not a model for owed work (decided above).
- **Pins**: revisions merged to main that build on one angzarr core, never
  an unmerged branch. Since the angzarr repositories were merged (core,
  router, embedded, build and platform are crates of one workspace,
  github.com/angzarr-io/angzarr), every angzarr crate is pinned to the same
  commit, `71b453a`, and rust-support (the former rust-support) to `d543b4e`,
  which is on it. The earlier pins (core `3535a54a`, embedded `bce1ff2`,
  build `2e072571`) are gone from that repository.
- **rust-support**, shared with ctxloom and taskloom and bumped in its order
  (rust-support, then taskloom and ctxloom, each green): `cli-support`,
  `run-within`, `process-env`, `duration-text`, `arch-lint`.

## Architecture
In ctxloom's layout, `crates/<ring>/<role>/<crate>`:

| Role | Crate | Holds |
|---|---|---|
| core/wire | `cherenkov-run-wire` | the prost types and generated serde of `cherenkov.run.v1`, `cherenkov.mutant.v1` and `cherenkov.output.v1` |
| core/domain | `cherenkov-mutation` | the mutation domain: concepts, operators, operator sets, the planner, verdicts and ids; `classify` and `combine`; the mutant plan's domain types, generated |
| core/domain | `cherenkov-run-domain` | the run and mutant aggregates and the fan-out and fan-in policies, from `markup_domain`: the run judges its programs' preparation and records `RunReady` and finishes; the mutant decides its verdict |
| core/read-model | `cherenkov-run-reads` | live runs (resume, completion, and each run's programs' preparation, which the runner reads), the verdict projection |
| core/ports | `cherenkov-run-ports` | the edge to the core (handle, report, read, wait for a commit); the executor port, the source port and the syntax port, moved out of `cherenkov-mutation` (5.8); the executor's `Observed` (outcome and typed test reports); `Diagnostic` errors (5.9) |
| core/application | `cherenkov-run-application` | plan a project's files (`session`, moved from `cherenkov-mutation` because it drives the ports), plan a run, prepare its programs, the runner projector (a mutant's program runs, each recorded as a fact through the kernel, stopping at `MutantDecided`), resume or abandon |
| adapters/driven | `cherenkov-exec-dap`, `cherenkov-syntax`, `cherenkov-fs`, `cherenkov-run-store` | executors, each parsing its own runner's output; parsing; sources; the store with Cherenkov's codec |
| adapters/driving | `cherenkov-cli` | what a run prints as (JSON Lines or text, the output projector) and the errors a command fails with |
| root/lib | `cherenkov-wiring` | `App` over the store, the registry, clock, ids, runtime, the bus and its subscriptions |
| root/bin | `cherenkov` | `main`, the commands and the composition |

`cherenkov-dap-types` is a driven adapter (a support crate); the test-only
`cherenkov-fidelity` is `test/fidelity`, in no ring (`arch-rules.toml`).

**Naming.** The names follow the angzarr and ctxloom conventions: lower-case
kebab-case, `cherenkov-<role>`, with the ring carried by the directory
(`crates/<ring>/<role>/<crate>`), which `arch-lint` holds; a crate's name
does not repeat its ring.
- `cherenkov-mutation` (renamed from the first name of the domain crate in 5.8), named for what it models,
  as ctxloom names a domain crate (`runs`, `sessions`, `trees`). Two crates
  named for "the domain" was the confusion: `cherenkov-mutation` is the
  mutation domain and `cherenkov-run-domain` the run aggregates. Its port
  traits (`SyntaxPort`, the source reader, `MutantExecutor`) move to
  `cherenkov-run-ports`, as the table says.
- The `run-` prefix names the run layer's crates (`run-wire`, `run-domain`,
  `run-reads`, `run-ports`, `run-application`, `run-store`); the ring is in
  the path. It stays.
- An execution adapter is `cherenkov-exec-<mechanism>`, named for the
  protocol it drives, not the language: `cherenkov-exec-dap` today (GDB,
  Delve and debugpy over DAP), `exec-jdwp`, `exec-cdp` and the like when
  the language evaluation's adapters are built
  (`language-contract-evaluation.md`). A language is data under
  `profiles/<lang>/`, not a crate.
- `cherenkov-dap-types` is the protocol's types, a driven-adapter support
  crate; `cherenkov-fidelity` is test-only and sits in no ring.

- **The spool** is the event store plus the bus's positions; the bus holds
  no events.
- **The bus** serves projector subscriptions (the runners with n
  instances; the output, verdict projection and live runs) and policy
  subscriptions (fan out and fan in, one instance each). Nothing runs
  inline in the kernel.
- **One writer per stream**: a mutant's is the fan-out policy, then its
  runner's facts (one runner per mutant at a time); a run's is its
  planning call and preparation facts, then the fan-in policy.
- **Errors** are `Diagnostic` everywhere. **Async**: tokio, created at the
  root; executors stay synchronous on the blocking pool.

## The store
angzarr's SQLite store (`angzarr-store-sqlite`, a leaf over angzarr-ports),
opened by `cherenkov-run-store` in `.cherenkov/store/runs.sqlite` (or the
file `--store` names; `--ephemeral` keeps a run in memory):

- **What it gives**: every port the run layer needs, in one WAL database:
  events with the expected-sequence check, snapshots (`SnapshotStore`:
  the newest only, each write replaces the one before), the bus's
  positions (`PositionStore` and `Processed`), the outbox a policy's outputs
  commit through, the change feed (`Changes`) the bus follows with its
  cursor kept in the store, and a commit signal that wakes the bus. A step's
  write is one `BEGIN IMMEDIATE` transaction; a commit survives the process
  being killed with SIGKILL (the WAL), so the next open finds every
  committed write and no half of one.
- **One process writes a store at a time** (the handle has one connection;
  a second process waits on the write lock for five seconds and then fails).
  Two `cherenkov run`s of one project at once are not supported: the second
  would resume the first's run.
- **The positions** of the runner and both policies are the store's, under
  their names: a serve starts each stream at its mark. The output, the
  verdict projection and the live runs are **ephemeral** (positions in
  memory): see 5.7 for what that means across a restart.
- **Snapshots**: the run and the mutant offer one after every write
  (`markup::Snapshots`), the kernel stores it at the head, and a load reads
  it and the events after it. A snapshot is used only under the same
  rules version (`cherenkov-run-domain`'s major and minor), so a change to
  what an aggregate holds or how its events fold bumps the minor version and
  the next load replays the stream.
- **Querying** is `sqlite3` on the file (a read, WAL, no lock on the
  writer); the events are protobuf blobs. A query tool with a decoder is
  not planned.
- **The committed artifact is the verdict projection**: one line per mutant,
  sorted by id, holding nothing that varies between identical runs. The
  store is never committed.

## The bus interface
The event-store-backed bus in process and the distributed bus
interoperate behind one API: a transport-neutral subscription trait in
angzarr core, beside angzarr-ports and the router, which angzarr-embedded's
`Bus` and the distributed coordinator each implement. It is compatible with
a reworked form of how embedded runs policies today (inline in
`Kernel::handle`).

Where it stands: angzarr-embedded's `Bus` is a concrete struct that serves
`ProjectorHandler`s only, and it drops the handler's response. Distributed
policy delivery (`PolicyService.React`, the coordinator's outbox, `Deliver`)
is specified in protos and design docs but not built; `Deliver` returns
unimplemented. No bus or subscriber trait exists in angzarr core.

The trait covers:
- **Handler kind**: a projector, a sink returning nothing but "handled"
  (which may record facts through the kernel as a side effect, as the
  runners do), or a policy, whose outputs are commands or facts. Cherenkov
  needs both: projector subscriptions (the runners with n instances, the
  output, verdict and live-runs projectors) and policy subscriptions (fan
  out and fan in, one instance each).
- **Output routing and command-id derivation**, in one place: the kernel in
  process, `Deliver` distributed.
- **An atomic commit** of the position and the outgoing messages: one store
  write in process, the `Outbox` distributed.
- **Ack and credit**: n instances, one event of a stream in flight.
- **Positions**: one mark for each stream.
- **Wake source**: `CommitNotify` or the `Watch` token in process, a remote
  stream distributed.
- **Scope**: all streams of some domains.
- **Purged streams**: a position on a stream that no longer exists.
- **Failure**: hold the event and retry, or dead-letter it and report
  through `OnPolicyBug`.

Building blocks already there: the router's `PolicyComponent` and
`ProjectorHandler`; angzarr-ports' `Processed`, `PositionStore`, `Outbox`,
`Watch`, `CommitNotify`, `ListStreams` and `DeadLetterStore`; the
coordinator's `Commands::deliver`.

## Phases
Each phase ends with `just check` and `just test-slow` green and the
fixtures' `expected-verdicts.txt` unchanged. Upstream items are the owner's
own, in the named repository, merged to main before Cherenkov pins them.

1–4. Done (above).

5. **Adoption**, in steps. 5.1 and the store's upstream half run alongside
   5.2 to 5.6.

**5.0 Pins.** Done. One angzarr core with the in-memory store fix: the
root `Cargo.toml`'s pins and `Cargo.lock`, one revision of each angzarr
source in the lock. The 2,000-mutant measurement (`CHERENKOV_MEASURE`):
a fact on the run's stream costs about 270 µs falling to 50 µs, a whole run
0.95 s (phase 4: 0.6 rising to 1.9 ms, 3.0 s); recorded in
`runlayer-concurrency.md`. angzarr-platform (now the `os` and `file-system` crates of the angzarr
workspace) is needed only with the store (5.7).

**5.1 angzarr-build: domain types and JSON** (upstream, a dependency
phase). Goal: the generator produces every type Cherenkov needs, and its
JSON. Upstream (angzarr-build, angzarr-codegen; the annotations' option
definitions in angzarr core):
- `markup_domain` maps a message of another package, angzarr's `UUID`, and
  the plan's shapes (oneofs, enums, repeated enums for flag sets);
- serde generated from the JSON annotations (field naming such as
  snake_case, enum value names such as `not-called`), replacing pbjson and
  closing its defects: no `null` for non-finite floats, unknown enum
  numbers kept, deterministic map order, nested `Any` expanded, timestamps
  in `Z`, `UUID` as text;
- a generated registration of a wire crate's types for the codec.

The domain and JSON generator is merged (angzarr-build `3abf75e`):
`markup_domain_with` for messages of other packages, `UUID` and id
newtypes, `Duration`, oneofs, nested types and `Default`; `angzarr_build::json`,
with the options 50107 to 50111 in `io.angzarr.codegen.v1`. A component's
state is its anchor and snapshots are the implementation's choice
(`markup::Snapshots`, angzarr-embedded `cc3c07d`), not an option.

Exit: a round-trip fuzz over every field kind and the cases above passes;
ctxloom and taskloom build unchanged on it. Unblocks: 5.2, the codec.

**5.2 Protos with options and enums.** Done. Goal: a typed vocabulary, its
domain types generated. What was done (`proto/cherenkov/`, the wire, domain,
application and CLI crates):
- enums `Verdict` (all of `output-events.md`'s, with the core's
  `unevaluable` and `evaluator-raised`), `Tier`, `Selection` and `RunStatus`,
  each with an unspecified zero (nothing was removed, so nothing is
  `reserved`), named in kebab-case by the JSON options; tallies are a
  repeated `VerdictCount`. The message that held a verdict is now `Outcome`
  (a message and an enum cannot share a name in a package). The core's
  `Verdict::name`, `Tier::name` and `Selection::name` and its
  `reason_code(verdict-name, ..)` went: the names come from the generated
  enums, and a reason's code from `unviable_code` and `unsupported_code` by
  the verdict it is decided under;
- one refusal message per rejection, each under its `refusal_status`:
  `AlreadyPlanned` (the run), `NoRun`, `NoMutant` and `PlannedForRun` (the
  mutant). `rejection!` went: `RunRejection` and `MutantRejection` are
  plain enums with a code and a catalog message, `refuse!` makes a handler's
  refusal, and `TryFrom<&TypedRefusal>` reads one back by its type, as
  ctxloom's `refusal.rs` does;
- `exit` left `RunFinished` (field 3 and the name are reserved): the CLI
  maps the status to the exit code (`Exit::OK`, `Exit::FAILED`) and still
  prints it;
- the documents of `output-events.md` are the messages of
  `cherenkov.output.v1`, a `Document` whose oneof is tagged `event`, and
  `angzarr_build::json` writes their JSON (snake_case, `reason` for the
  selection's reason, nulls, the flattened mutant, killers and executors).
  The application builds `Document`s from the events; the CLI's text and
  deficiency sinks read them typed. Output of the fixtures is the same,
  field for field, but for two things: a duration is a 32-bit
  millisecond count in the documents (the canonical JSON writes a 64-bit
  integer as text, and the generator has no option for a number), and a
  mutant's `description` is written before its `original` and `mutated`
  (JSON keys follow the field numbers);
- `markup_domain_with` in the domain crate's `build.rs`, a layer per
  package; `own_domain_type!`, the wire crate's `events.rs` and its trial
  decoding went (a stream is read as the layer's event enums). The run
  fields of the mutant's messages are a `RunId`. A mutant's id is a content
  hash and not a UUID, so there is no `MutantId` newtype to generate: that
  is 5.3's, when the id is derived into the plan;
- snapshots under `markup::Snapshots`: `Run` and `Mutant` snapshot as their
  domain `RunSnapshot` and `MutantSnapshot`, with the checks `restore` made
  (and one more: tallies in strictly ascending order of verdict). The
  domain crate is version 0.2, because its state changed;
- `PlanMutant` without a run or a mutant is refused; a mutant's root that
  cannot be derived is an error (`UnderivableRoot`), not the nil UUID.

`encodings.txt` was regenerated once, in the commit that changed the
protos. The measurement (`CHERENKOV_MEASURE=2000`, release) took about 2.1
seconds on a machine at a load of 35 where the commit before the pin took
about 1.5; most of the difference came with the angzarr-embedded pin. Upstream: none beyond 5.1. Unblocks: 5.3 and 5.4. Every wire
change lands before 5.7, while no store outlives the process.

**5.3 Events sufficient to execute a mutant.** Done. Goal: a runner needs
only the streams. What was done:
- `MutantPlan` (action, edit, targets, spans, positions, requirements,
  operands) is proto (`proto/cherenkov/mutant/v1/plan.proto`), its domain
  types generated in `cherenkov-run-domain`; `PlanRun`, `MutantsPlanned`,
  `PlanMutant` and `MutantPlanned` carry it in an `ExecutableMutant`, beside
  the mutant as a reader needs it. **Deviation:** the planner's own types in
  `cherenkov-mutation` are not replaced by the generated ones. The core stays
  free of the wire (its architecture test allows no dependency beyond
  `bitflags`, `serde` and `sha2`), and the generated structs derive neither
  `Copy` nor `Eq` nor `Hash`, which the planner uses (`Pos`, `Span`,
  `Target` and `Action` are keys and `Copy`). `plan::encode` and
  `plan::decode` are the one place the two meet; every plan of every
  fixture and operator set, and a varied program with a site for each kind
  of action and edit, round-trips through proto equal. The core's
  `&'static str` operator and mutation names come back from the catalogs, so
  a plan naming an operator the planner does not have is refused by its name.
  Tokens and captures are proto enums numbered in the planner's `ALL` order,
  held to its names by a test. A prost enum field named `from` shadows
  `From::from` in the generated conversions (prost gives it an accessor), so
  `ReplaceToken` has `original` and `replacement`.
- **The mutant's id** is a 16-hex content hash and not a UUID, so
  `id_type` cannot generate it. It stays a `string` in the protos: the
  planner that derives it (`MutantId::derive`, in the core) is its one
  validator, `mutant_root` derives the stream root from it, and an id that
  cannot be derived is `UnderivableRoot`. A newtype in the domain crate
  would validate nothing the root derivation does not.
- Preparation is facts on the run. A program's `PreparationReported` holds
  its raw baseline (`Observation`, the executor port's `RawOutcome` as
  proto, with `observation::encode` and `decode` beside the plan's), the
  failing tests of a baseline that did not pass, and, when it did, what
  recording found: the tests, the selection and which tests call each
  mutant. The run judges it: a baseline that did not pass records
  `ProgramFailed` and finishes the run, failed, with the reason it always
  had; one that did records `ProgramPrepared` with the time one mutant may
  run in the program (`Budget::for_mutant` of the baseline's wall time, the
  run's to say) and its driven-test map by mutant id.
- With its last `ProgramPrepared` the run records `RunReady`, which carries
  the mutants with their plans (the run holds the plans in its state, and
  so in its snapshot, until then; after it, its snapshot is as small as
  before). `PlanRun` says how many programs there are (none, for a dry
  run, which is never ready).
- Fan out triggers on `RunReady`, not on `MutantsPlanned`, so a mutant
  appears on its stream only once its programs exist.
- The runner takes no plans and no `Programs`: it reads the plan from the
  `MutantPlanned` it is handed and what the run prepared from the run's
  stream, once for each run it serves. A test runs a mutant from a store
  holding only its streams.
- The live-runs read model is 5.4's, below. Run **resume** (finding the
  unfinished run again and continuing it) is 5.7's.

`encodings.txt` was regenerated twice in 5.3, each time in the commit that
changed the protos: for the plan (new lines for the plan, each arm of its
choices, and the executable mutant; `PlanRun`, `MutantsPlanned`, `PlanMutant`
and `MutantPlanned` longer by the plans they carry), and for the
preparation (`PreparationReported` and `ProgramPrepared` with the new
fields and the old `baseline_ms` of the fact reserved, `RunReady`,
`Observation` in each kind, `RunStarted`, `PlanRun` and the run snapshot with
the program count, the prepared programs, the plans and readiness).
**JSON:** the generated JSON covers the output package only. The generated
readers of `Edit`, `Action` and `MutantPlan` pass the complexity gate's line
limit, which holds generated code too, and nothing prints a plan; the
store's codec (5.7) will want them, and needs the generator to split what it
writes.

**5.4 Verdicts in the Mutant aggregate; runners as projectors and both
sagas as bus policies.** Done. Goal: the runner executes and reports; the
domain decides; policies only move work across domains.

Upstream, first, was the bus interface: angzarr core's `angzarr-bus` (the
`Bus` trait, `Subscription`, `Hub`, the conformance suite) and
angzarr-embedded's `Bus` over the kernel, with `Subscription::ephemeral`.
Pins: angzarr core `3535a54a`, router `fd7c87b9`, embedded `bce1ff2`,
angzarr-build `2e072571`. What was done, on it:
- each program's run of a mutant is a fact on its stream
  (`ProgramRunReported`: the observation, the killers and the tests it ran
  with, or that no test calls it, or that the debugger failed), recorded as
  `ProgramRan`. The mutant folds them and decides once for each asking run
  (`judge`, with the core's `classify` and `combine`), at the first run
  that detects it or cannot apply it, or at the last program's, and
  records `MutantDecided`. Each `Kernel::handle` reply carries the events
  recorded (`Reported::events`), and the runner runs no further program
  once `MutantDecided` is among them: no widening of the bus trait.
  `VerdictReported`, `Decided` and the worker's verdict logic are gone;
  the verdict paths (killed, survived, timeout, not called, not reached,
  unsupported, unviable, debugger failed, early stop, a program told twice,
  facts out of order, an unreadable observation) are tests on angzarr's
  `Harness`. `PlanMutant` and `MutantPlanned` carry the run's program count.
- the runner (`runner.rs`) is a projector subscription with an instance
  for each worker, over the mutant domain. A stream has one event in flight
  at a time, so a mutant is on one instance, and the instances are the
  worker pool. It records each program's result with the fact's id derived
  from the event that planned the mutant and the program. A mutant handed
  again runs only the programs with no fact, and not at all when decided.
- fan out and fan in are `BusPolicy` subscriptions with one instance each
  (`policies.rs`), registered nowhere in the kernel; their outputs commit
  with their position through the store's outbox.
- `host.rs` is the one place the bus is built and the four subscriptions
  made (the `Wait`, the retry policy, the push and the poll), written to be
  read as the reference.
- the live-runs read model (`live.rs`) is one ephemeral projector over
  the runs' streams, rebuilt from the first event each serve: which runs
  are unfinished, what each owes, how each ended. It is what ends the
  serve: `layer::Progress` fires the serve's `Stop` from the bus's reports
  once the run has ended and every watched reader has handled its
  `RunFinished` (`LiveRuns::ended`), or once the bus has given up on a
  delivery (a run reported as `Stalled { owed }`). A dry run drains to the
  stream heads (`host::drain`). It is the piece ctxloom's `PendingModel`
  becomes.
- a test serves, stops half way (the first bus dropped with a mutant
  running) and serves a new `Bus`, runner and model on the same store
  (`restart.test.rs`): no mutant a runner finished is run again, the one the
  crash caught runs again, every mutant is decided once, and none is lost.

What went, and why. The `FanIn` projector, the `MutationTest` projector's
deciding, `sagas.rs` and the inline fan-out are replaced as above. The
`stalled` heuristic (idle twice over a poll with nothing handled) and
`Cell` flags between the follower and the serve went: the bus says when it
is idle, and the live-runs model says whether the run ended, so nothing is
timed. The first handler failure ending the run went: a failure the kernel
classes as retryable is held and retried by the bus after a delay
(`host::RETRY`), one it classes as a bug is dead-lettered and passed (the
run then ends `Stalled`, naming how many mutants it owes).

**Deviations and what is left.**
- The executor port returns typed observations (`Observed`), and the
  libtest parser the CLI handed the workers (`Explain`) is gone: each
  adapter's launcher reads its program's output into `TestReport`s
  (`Launcher::tests_of`), and the wire `KilledBy` is made from them in
  `cherenkov_run_domain::observation::killed_by`. Delve's session keeps
  the program's stdout, which it used to discard after the banner, so a
  Go run is explained too. `NOT_CALLED` and `ERROR` were gone already
  (5.2).
- Both policies and the runner are registered in `host::serve`, not
  generated: `register` waits for the codegen to cover policies.
- cli-support (rust-support `d543b4e`) is on the same angzarr commit as the
  rest, so the CLI uses `angzarr-diagnostic` and `angzarr-presentation`
  directly and a cause of the run layer is held as `Report::of(cause)`; the
  `cli-diagnostic` and `cli-presentation` aliases and the bridge between
  two cores are gone, and the lock holds one angzarr.
- **Speed.** The bus scans its subscription's streams on each commit
  (`StoreFeed::scan`: list the domain's streams, read each head) and picks
  the next delivery by walking them, so a run of n mutants costs O(n)
  for each commit, O(n squared) in all. Measured below; the change is
  angzarr-bus's and is the owner's to decide.

Measured (`CHERENKOV_MEASURE=2000`, release, instant mutants on 8
workers): the fan in, one fact on the run's stream, costs the same as
before, 430 us falling to 73 us over the run; a whole run took 1.11 s before
(load 2.4) and 9.6 s after (load 2.6), 0.58 s at 500 mutants, 2.5 s at
1,000 and 9.6 s at 2,000 (a doubling costs four times). The cost is in
the bus's scans, not the aggregates.

**Change feed (2026-11-20).** The bus follows the store with
`Following::Changes(core.store())` (angzarr `71b453a`); `RunStore` requires
`Changes`, and `FullScan` is no longer used (no natural place for an explicit
fallback: every `RunStore` has a feed). Measured with `CHERENKOV_MEASURE`,
release, instant mutants on 8 workers, in-memory store, whole run:

| mutants | `FullScan` (load 6.5) | `Changes` (load 2.6 to 3.8) |
| --- | --- | --- |
| 500 | 106 ms | 109 ms |
| 1,000 | 282 ms | 278 ms |
| 2,000 | 817 ms | 797 ms |

Against the 9.6 s of 2,000 mutants above (the old per-commit scan) both are
a large step; the change feed over the newer `FullScan` is within noise
here, because the in-memory store lists streams cheaply. The fan in costs
363 us per fact over the first 500 facts of 2,000 and 59 us over the last 500.

> **Still slow (owner: "that still feels slow").** The harness above does
> not show the run on the bus slower than before it: 0.80 s at 2,000 instant
> mutants against 1.11 s recorded before the bus (load 2.4; another day and
> commit, so only roughly comparable). Whatever feels slow is not in this
> harness. 2,000 instant mutants still cost about 400 us each end to end,
> and the dominant cost is not separated: no profiler is installed here
> (`perf`, `samply` absent), so none of the following is measured to be the
> cause. Open items:
> - the fan in's per-fact cost is highest while the run's snapshot holds the
>   plans and falls as mutants decide (363 to 59 us); stream load versus
>   snapshot decoding versus kernel is not separated.
> - the kernel and snapshotting per input (each fact loads, folds and may
>   snapshot).
> - a real store (SQLite, the journal) is not measured at all; every figure
>   is the in-memory store.
> - a real run (build, test processes) was not compared before and after the
>   bus; only instant mutants were.
> - angzarr-bus: a feed that yields to the runtime stalled the 64-mutant
>   run with 8 workers; fixed upstream (`71b453a`), and the test store's
>   feed yields again (`yielding.test.rs`).

Exit: `workers.rs` names no verdict; `FanIn`, `NOT_CALLED` and `ERROR` are
gone; no policy runs inline; a runner stops at `MutantDecided`; a `Harness`
test per verdict path; a killed Go fixture mutant names its killer
(`test_run_reports_what_killed_a_go_mutant`). Unblocks: 5.6, phase 6.

**5.5 App and core_link.** Done. Goal: the root hosts the core; the
application sees ports. What was done:
- `cherenkov-run-ports` (core/ports): `Edge` (handle a book, read a stream,
  arm a wait for the next commit; `command` and `report` are provided
  methods) and `Serving` (serve a set of bus subscriptions until told to
  stop), with errors as angzarr's `Report`. The executor port moved here in
  5.8.
- `cherenkov-embedded-edge` (driven adapter, as ctxloom's `embedded-edge`):
  `EmbeddedEdge<S>` is `angzarr_embedded_host::App` over one store
  (`App::builder(..).on_retryable(..).wait_with(..).start()`, so the owed
  policy work is resumed at start) and implements both ports; the bus is
  built in `serve` on `app.kernel()` and `app.store()` (no change to `App`
  was needed). It knows no domain (the registry is the caller's) and no
  clock (the caller's sample stamps each call and the bus's records).
  `POLL`, `RETRY`, `TokioWait` and the `RunStore` bound moved here from the
  application.
- `cherenkov-wiring` (root/lib): the clock and ids (`sample`, `new_run`),
  the registry (`cherenkov_run_domain::register`), the current-thread
  runtime, and `run`, which the CLI calls. `layer::run` is async over a
  core and takes the run's id.
- `RunCore`, `Undelivered` (a bus-served policy runs no chain in a call, so
  a call has no dead letters of its own; the bus reports its own as served
  failures) and `core.rs` went; the stream covers are `covers.rs`. Every
  application test runs on `testing::new_core` (`Samples` for the calls,
  a counter for run ids).
- **Not done: `FaultyStore` in place of `Yielding`.** `Yielding` yields to
  the runtime inside every store call, which is what lets the
  one-writer-per-stream test interleave instances on one thread; `FaultyStore`
  has hooks at a call but cannot yield, and does not push commits. It stays
  (now with `ListStreams`) and is 5.10's.
- The adapter is a crate of its own, not in the wiring, because the
  application's tests need the same `App` the root uses and the wiring
  depends on the application.

Exit met: the application depends on neither `uuid` nor tokio's runtime
builder (tests excepted) and reads no clock; its tests run on `Samples`.
Measured (`CHERENKOV_MEASURE`, release, instant mutants on 8 workers, at a
load of 23): 500 mutants 158 ms, 1,000 414 ms, 2,000 1.03 s (the figures
above were taken at a load of 2.6 to 3.8, so not comparable).
Unblocks: 5.6, 5.7.

**5.6 Projectors for the output and the verdict projection; live runs.**
Done. Goal: output and run state are read models. What was done:
- **The run records each decision whole.** `DecisionReported` and
  `DecisionRecorded` carry the mutant's `MutantDecided` (field 3, optional:
  the mutant as planned, its outcome with killers, the run and the programs),
  copied by the fan-in. The run's stream alone then holds every mutant's
  verdict and killers, in the order the run recorded them: the output needs
  no re-read of the mutant's stream, and `run.finished` cannot be printed
  before the last `mutant.decided`, which two subscriptions over two domains
  could not promise. Wire change; `encodings.txt` gained the two lines of the
  populated messages (the old two are unchanged). The run's state and folds
  are unchanged, so `cherenkov-run-domain` stays 0.4.
- **Live runs** also fold the programs' preparation (`LiveRuns::programs`,
  known once the run is ready); the runner reads it from there and falls back
  to the run's stream (a runner is handed a mutant by a different
  subscription than the one that folds the run, so the model may not have
  seen the run ready yet).
- **The output is a projector** the caller hands in (`host::Readers`): in
  the CLI, `output::printing`, an ephemeral projector over the run domain
  that renders each page it is handed (`render.rs`, moved to the CLI with its
  tests) to a `Sink`. `Printer`, `Follow`, `render.rs`, `Sink`, `JsonLines`
  and `serde_json` left the application. The bus is served from the start (the
  first worker prepares the programs while the others are the runner's; a
  `Pool` makes a runner instance wait for a worker until the first is given
  back), so documents appear as they happen; a dry run serves the output and
  the live runs alone.
- **Completion** is `RunFinished` seen by the live runs model. The bus is
  asked whether to go on when idle: it goes on until the run ends, stops when
  the bus has given up on a delivery (a dead letter, reported as that
  failure), and `Stalled` remains only for a bus that ended with neither. The
  earlier rule (stop when nothing was served since the last ask) was a race:
  the bus can be idle just before a commit, and a held retry is idle too.
- **A failing handler is served again.** `Edge` errors carry their recovery
  (`EdgeError`); one worth making again is `RunLayerError::Unavailable`, which
  the runner answers as a retryable bug, so the bus holds it and serves it
  after `RETRY`'s delay; any other is a bug the bus dead-letters. Tests: a run
  whose first read of a mutant's stream fails for now completes; one that
  fails for good ends reporting that failure.
- **The verdict projection**: `cherenkov.output.v1.VerdictLine` (id, verdict,
  file, line, column, function, operator, original, mutated, killing tests'
  names sorted; its JSON is generated like the documents'), and
  `VerdictProjection`, an ephemeral projector that, when a run finishes
  complete, hands a `VerdictFile` its lines sorted by id (a run that failed
  writes nothing, so the last good file stays). The CLI writes JSON lines
  to the path of `cherenkov run --verdicts FILE`, whole beside the file and
  renamed over it. Two runs of the same fixture write identical files
  (a test through the wiring).
- **Owner's to decide**: whether `run` writes `.cherenkov/verdicts.jsonl` by
  default. It is opt-in now (`--verdicts`), because a default would put a file
  in every project a test or a trial runs on, the fixtures included.

Upstream: none. Exit: the output tests (the `jq` round trip, text
order-independent, the documents' order) pass unchanged; one read of the run's
stream (none, once the model knows the run) and none of the mutant's per
decision; a run whose handler fails once completes; two runs of a fixture
write identical verdict files. Unblocks: 5.7.

**5.7 The durable store and resume.** Done, on SQLite. Goal: a run survives
the process. The owner dropped store-jsonl and DuckDB as stores in favour of
angzarr's `angzarr-store-sqlite` (pinned at the same commit, `71b453a`, which
has it; no bump was needed). What was done:
- `cherenkov-run-store` opens it (`open(path)`, `in_project(root)` for
  `.cherenkov/store/runs.sqlite` with a `.gitignore` naming its files beside it,
  `memory()` for the in-memory store). `cherenkov run` keeps the run there by
  default; `--store FILE` names another, `--ephemeral` keeps nothing.
  `cherenkov-wiring` has `start`, `start_on` and `start_in_file`, which open
  the store on the runtime the run is served on.
- **Resume** (`resume.rs`, `layer::start`): a run that begins lists the run
  streams (`Listing` in the ports: `streams` with heads, and `window`),
  reads each one's last event and, if it is not `RunFinished`, its first two
  (the start and the plan). The newest unfinished run planned as this one is
  carried on: the same settings but the worker count, and the same mutants
  with their plans, in order. Every other unfinished run is told it is
  abandoned. A dry run and a run of no mutants touch no other run. The
  carried-on run re-prepares its test programs (the workers' executors need
  it; the facts are duplicates by their ids, and a baseline that now fails
  finishes the run, failed) and the bus serves from the stored positions: the
  runner is handed again the mutants it had not finished, the policies their
  unhandled triggers, and what is recorded twice is a duplicate by its
  derived id.
- **Abandoned**: the fact `Abandoned` (wire: `Abandoned`, `RunAbandoned`,
  `RUN_STATUS_ABANDONED`) records `RunAbandoned` and finishes the run with
  that status while it is live, and nothing otherwise. The state and the
  folds did not change (the new event folds to nothing), so
  `cherenkov-run-domain` stays 0.4. `encodings.txt` gained the lines of the
  new messages. A runner handed a mutant planned for a run that has ended
  (a crash left it) runs nothing: it reads the run's end from the live runs
  model, else from the run's stream.
- **On the operator sets of main**: a run is the same plan when its
  `operators` (one set for each language) are equal, so a run planned with
  another set, or for another language, is not carried on.
- **Ephemeral subscriptions: reprint, not resume.** The output, the verdict
  projection and the live runs keep their positions in memory, so a serve
  hands them every run's stream from its first event. They are scoped to the
  run being served (`Readers::of`), so a store holding earlier runs prints
  and writes only this one's. A carried-on run therefore **reprints** itself
  from `run.started`, then goes on. Resuming them from a stored mark was
  rejected: the output's contract is that a run's documents are a whole
  stream, from `run.started` to `run.finished` (a consumer pipes it through
  `jq`), and the verdict file is written whole at the finish from every
  decision of the run, which a tail alone does not hold. The cost is a read of
  the run's events and of the earlier runs' streams (handed and dropped) at
  each start. In text mode a notice on stderr says the run was carried on.
- **Snapshots**: unchanged (the run and the mutant offer one after every
  write; the store keeps the newest); a test reads them back from the file
  at the head of each stream.
- **Killed with SIGKILL**: a test runs a run in a child process, kills it
  in its fourth mutant, and carries on in the parent: the run is resumed,
  the three decided mutants ran once, the fourth twice, none is lost, and
  the verdict lines equal an uninterrupted run's
  (`cherenkov-wiring/tests/killed.rs`). A slow test does the same with
  the CLI and GDB on the Rust fixture. A killed run leaves its scratch
  directory (`cherenkov-support-<pid>`, hundreds of MB), so a run begins by
  removing those of processes no longer running.
- **Measured** (`CHERENKOV_MEASURE=500,1000,2000`, release, instant mutants
  on 8 workers; the machine at a load of 30 to 45, so the figures are an
  upper bound and noisy): in memory 171 ms, 387 ms, 1.75 s; on SQLite 1.9 s,
  3.4 s, 16.8 s; the same project run again on that file after three earlier
  runs of it (readers handed them all): 2.2 s, 19 s (17 s on a repeat),
  39 s. The store costs about 4 to 8 ms a mutant under that load, in commits
  (each step is a transaction); and the earlier runs' streams are read at each
  start. See the open question on retention.
- **Ruled (owner), built**: retention keeps every run; `cherenkov store
  prune --keep N [--dry-run]` (only in the cherenkov-purge build) removes the
  older finished runs and keeps the last N. The verdict file stays opt-in (`--verdicts FILE`, unchanged from
  5.6). Concurrent runs take an exclusive lock on the store file; a second
  `cherenkov run` refuses with a diagnostic naming the holder, and `cherenkov
  store unlock` clears what a holder left. What was built:
  - **The lock** (`cherenkov-run-store`'s `lock`): angzarr's `file-lock`
    (`flock(2)` on `<store>.lock`, taken without waiting), through the
    file-system seam and host `os` crates of the same angzarr rev. It is an
    OS advisory lock, so it is released when its process ends however it
    ends: **a lock cannot outlive its holder**. What can is the holder's
    record, `<store>.holder` (pid, start time, command line), which the lock
    crate has no room for; the next holder overwrites it and the holder
    removes it on drop. `store unlock` therefore refuses while any process
    holds the lock (and names it), and otherwise removes the record a killed
    holder left (it does not remove the lock file). `--store FILE` and
    `--ephemeral` take another lock or none, so a second run on another
    store goes at once. The refusal is `cherenkov-cli-store-locked`
    (`store-held` for unlock, `no-store` for a prune of no store), exit 48
    (declined, as every request the state forbids), a coded document on
    stderr under JSON. A run takes the lock before any work (before the
    toolchain is touched), a prune before it opens the store.
  - **Prune**, only in the cherenkov-purge build (`cherenkov-run-application`'s `prune`, on a new `Purging`
    port served by the edge over angzarr's `Purge`, which the SQLite store
    implements): the newest N finished runs stay (a run's id is a UUIDv7,
    ordered by when it was made), every unfinished run stays and is not
    counted, and a run's stream goes with it. A mutant's stream is shared by
    every run that plans the mutant, so it goes only when a removed run
    planned it and no run that stays does, finished or not. Each purge is
    guarded by the head read; a lost race (`Conflict`, retryable) reads the
    store again and decides again, five times, then reports it unavailable.
    A prune says what it removed (or would, with `--dry-run`) and what
    stays. It does not shrink the file (SQLite keeps the freed pages).
Upstream: none. Exit met: a fixture run killed partway and run again with
the same plan resumes on its own, runs no decided mutant again, and writes
the same verdict file as an uninterrupted run; run again with a changed plan,
it records the old run abandoned. Unblocks: phase 6.

**5.8 Layout, names and arch-lint.** Done. Goal:
the rings above, held, under the names in "Naming". What was done, in
order:
- The domain crate renamed `cherenkov-mutation`, in one commit with nothing
  else (the directory, the package, every import and path, the docs; no error
  code carried the crate's name).
- Crates moved to `crates/<ring>/<role>/<crate>`: `core/{wire,domain,ports,
  application}`, `adapters/{driven,driving}`, `root/{lib,bin}` and
  `test/fidelity`. `cherenkov-cli` is the driving side only (`error`,
  `output`, `render`); the program, with the commands and the composition, is
  `cherenkov` (`root/bin`, with the CLI's tests and fixtures). The CLI's own
  catalog test no longer includes the store's messages (an adapter the CLI
  may not see); the program's own test (`catalog.test.rs`) builds the whole
  catalog.
- The port traits moved to `cherenkov-run-ports` (`executor`, `source`,
  `syntax`); the planning use case, which drives them (`session`), moved to
  `cherenkov-run-application`, as the domain may not see the ports.
  `cherenkov-run-domain`'s plan test plans the fixtures itself instead of
  through it.
- `arch-rules.toml` (ctxloom's rules, with `cherenkov-dap-types` as a support
  crate and `test/fidelity` allowed anything) and `just lint-arch`, in `just
  check`; `arch-lint` at the rust-support commit Cargo.toml pins.
- Exit: `arch-lint` passes with two ruled exceptions in `arch-rules.toml`
  (below); two dev-dependency edges are
  warnings. The old name remains nowhere in the tree, the docs or the error
  catalogs (grep); the fixtures' verdict files and both `encodings.txt` are
  byte-identical to before.

Ruled (owner): the core owns its ports (hexagonal), so the rules follow
the code. A driven adapter may also see `core/domain` (it implements traits
written in the domain's vocabulary); a driving adapter may also see
`core/wire` (the output documents of `cherenkov.output.v1` are wire messages
by design). That retires four exceptions (`exec-dap`, `fs`, `syntax` to
`cherenkov-mutation`; `cli` to `cherenkov-run-wire`). The two that remain,
`cherenkov-cli` to `cherenkov-run-domain` and to `cherenkov-mutation` (the
output projector prints run events; a deficiency), are ruled debt, accepted
until `cherenkov-run-reads` carries the projection. Accepted cost: the rules
diverge from ctxloom's table; an adapter can reach past the ports into the
domain (e.g. the planner); `arch-lint` still refuses adapter-to-adapter
edges. Revisit when `cherenkov-run-reads` is built, or if an adapter starts
calling domain behaviour rather than using its types. The warnings are
dev-dependency edges of tests (`exec-dap` and `fs` to `syntax`, two: the
`embedded-edge` to `run-domain` one went with the widened rule). Upstream: none. Unblocks: phase 8.

**5.9 Diagnostic everywhere.** Done. Changes: `ExecError`, `SyntaxError`,
`TokenTableError`, `ProfileError`, `DapError`, `RpcError`, `IsaError`, the
patcher's and layouts' refusals and the run layer's string reasons became
`Diagnostic`s with catalogs and catalog tests; notices go through
cli-support and honour `--format json`. Exit: no `reason: String` in a
run-layer error; no `eprintln!` in the CLI but the failure reporter's.

Where it stands: both exits are met. The last step made an outcome's reason
coded: `RawOutcome::{NotReached, Unsupported, Unviable}` hold a `Report`
(`why`), and so do the `Observation` messages and the `Outcome` of
`cherenkov.mutant.v1` (an `io.angzarr.v1.Diagnostic why`, the old text kept
beside it for streams written before). The executor's reasons are
`cherenkov-exec-dap`'s `Reason`, `Unbuildable`, `Unconstructed` and
`Unpatchable`; a refusal wraps its causes (a tier B refusal holds why tier P
had no patch). `cherenkov-mutation`'s `deficiency.rs`, which recovered the
documented `reason_code` by matching English, is gone: the table in
`cherenkov-cli`'s `code.rs` gives a mutant the first documented code, in its
order, that any diagnostic in the reason's tree has. What stays text: the
debugger's own words (`detail`, `Reason::Inlined` and its kin, classified in
one place, `reason::evaluator_said`); the old text a stream recorded
(`Failure::Recorded`, and the wire's `string reason` fields, read when
`why` is unset); and `detail` args, the tools' and the operating system's
text. A reason recorded as text reads back with the `reason_code`
`other` (`does-not-compile` for an unviable mutant), since the code
cannot be recovered from English any more.

**5.10 angzarr test support.** Changes: the remaining tests onto `Harness`,
`Samples` and `FaultyStore`; replay fixtures pinning snapshots and folds
across rules versions; crash and re-serve tests on the durable store. Exit:
no test builds its own kernel, clock or ids.
Accepted exception (ruled 2026-11-25): `cherenkov-wiring`'s `killed` test
(a real SIGKILL and a second process resuming the run) keeps
`Sampling::production`, since a deterministic sampling restarts its command
ids in each process. It moves onto `Samples` once angzarr's `Samples` takes
a starting command id, when that crate is next changed (step 7 changes
angzarr's `FaultyStore`).

6. **Incremental runs.** The outcome facts already carry what a verdict
   depends on (the plan, each program run, the tests selected); add the
   test binary's hash to the preparation facts, as a `program` domain keyed
   by it if reuse needs one. Reuse is the Mutant aggregate's decision:
   planned for a run whose inputs match an earlier decision's, it decides
   at once, and the runners run only the rest (handed a mutant already
   decided, a runner records nothing). Exit: a rerun with no changes runs no
   mutants and writes a byte-identical verdict file; one changed function
   reruns only what depends on it.
7. **`--fast`**: recorded on `PlanRun` (always false today, `layer.rs:271`);
   the runner stops at the first failing test, the outcome fact marks the
   kill list partial, and the output's `complete` comes from it (always
   true today, `render.rs:124`).
8. **Extract and share**: the `core_link` analogue and stream following,
   written to ctxloom's shape in 5.5 and 5.6 so extraction is a move, go to
   `rust-support` or angzarr-embedded's host, with Cherenkov's cargo and
   libtest tooling; then all three applications use the shared versions.
9. **In-flight trace facts.** An executor's observation already comes back
   as a fact on the mutant's stream, matched by the mutant id; what a session
   did on the way is thrown away once the outcome is known. Record it: at
   each natural boundary (a breakpoint hit, a test starting or finishing, a
   timeout, the program's exit) the runner appends one batched trace fact to
   the mutant's stream, tagged with the mutant id and the debugger's sequence
   numbers, so a decision can be read beside what led to it. The control loop
   (apply, continue, read a value) stays synchronous inside the executor: each
   step depends on the last answer from the debugger, and a bus hop per step
   would lengthen the part of a run that is already latency-bound on ptrace
   and DAP round trips (the bus costs about 65 µs a fact; a round trip costs
   milliseconds, so the hop is cheap but the control decision does not belong
   on it). `output` and `stopped` events are summarized per boundary, never
   one fact each. Messages first: the trace facts are defined in
   `plan.proto`/`observation.proto` (proto, never hand-written prost) and
   reviewed before any code. Projectors then build views from them: a
   per-mutant trace in the output and a timing breakdown. The DAP client's
   event queue is indexed by event name regardless (perf finding: the scan was
   most of Cherenkov's own CPU in a real run); this item does not replace
   that. Exit: a run's stream holds, for each mutant, its trace facts in
   order; the verdict file and `expected-verdicts.txt` are unchanged; a trace
   adds under 1% to a real run's wall time (measured, not assumed).

## Upstream work, by repository
- **angzarr core**: the JSON annotations' definitions (5.1); the
  transport-neutral subscription trait and its conformance suite (5.4);
  optionally, `EventPage` with a typed or JSON payload. Later, not needed by
  Cherenkov: the distributed coordinator's implementation of the trait,
  for both handler kinds (`PolicyService.React`, the outbox, `Deliver`).
- **angzarr-build, angzarr-codegen** (crates of angzarr now): the
  `markup_domain` gaps, generated serde, codec registration (5.1), built on
  `feat/domain-serde` and awaiting merge.
- **angzarr-embedded**: its `Bus` implementing the subscription trait, with
  both projector and policy subscriptions (5.4); optionally, `App` hosting
  the bus (5.5).
- **angzarr** (`angzarr-store-sqlite`): none needed; JSONL import and export
  come later (the owner's).
- **rust-support**: the extraction (8).

## Open questions
1. **Early stop: the aggregate or the runner?** Recommendation: the
   aggregate; a fact per program run costs microseconds against seconds of
   tests, and the stop rule is part of the verdict.
2. **Where the driven-test map lives.** Recommendation: on the run's
   preparation facts, measured at 2,000 mutants; a `program` domain only
   when phase 6 keys reuse by binary hash.
3. **Plans on both the run's and each mutant's stream.** The fan-out policy
   needs them on the run; reuse needs them on the mutant. Recommendation:
   keep both; "nothing stored twice" holds for the spool, not for events.
4. **What the verdict file holds.** Recommendation: the latest finished
   run's mutants, each with id, verdict, file, line, column, function,
   operator, original and mutated text, and killing tests' names sorted; no
   times, run ids or tiers.
5. **Output documents: proto or CLI structs?** Decided (5.2): proto, in a
   package of their own (`cherenkov.output.v1`), with snake_case
   annotations, so one generator writes all of Cherenkov's JSON.
6. **DuckDB.** Dropped as a store (the owner); queries are `sqlite3` on the
   store's file.
7. **A damaged store file.** The open refuses it
   (`angzarr-store-sqlite-damaged-file`) and leaves it as it was; an
   integrity check command is not planned.
8. **Generated `register` and `descriptors`.** Recommendation: `register`
   once it covers policies (hand registration drifts from the protos);
   `descriptors` when a tool reads them.

## Order with other work
- 5.0 first; 5.1 upstream at once, with 5.2's design (enums, refusal
  messages) beside it.
- The bus interface (angzarr core's trait, then angzarr-embedded's `Bus`)
  landed before 5.4, which moved both policies and the runners onto it;
  fan out was inline, on `RunReady`, between 5.3 and 5.4.
- The language and debugger port extraction can run alongside: the run
  layer depends only on the executor port, reshaped in 5.4, moved to `cherenkov-run-ports` in 5.8.

## Risks
- **The upstream critical path**: 5.1 gates 5.2 to 5.4; the bus interface
  gates 5.4; the store gates 5.7; ctxloom and taskloom must stay green on
  all three.
- **Wire churn after 5.7** needs upcasters or new package versions; the
  enums and facts are cheapest to get right in 5.2 to 5.4.
- **A durable store grows**: every run is kept unless `cherenkov store prune` (cherenkov-purge build only) is run, and
  each start reads the earlier runs' streams (5.7's measurement).
- **Generated serde** keeps pbjson's traps unless 5.1 closes them.
- **Speed**: more facts per mutant, the fan-out and fan-in hops and durable
  syncs all add latency to a path that must stay an order of magnitude
  faster than cargo-mutants. Group commit, and the measurement after each
  phase.
- **Stable ids**: resume and reuse are only as sound as the mutant ids and
  the plan match.
- **Incremental reuse** is only as sound as its key: start by hashing the
  whole test binary.
- **Pins drift** from ctxloom's and taskloom's; bump together, in
  rust-support's order.
- **Build requirements**: `protoc` and git dependencies; no crates.io
  publication until angzarr publishes.
