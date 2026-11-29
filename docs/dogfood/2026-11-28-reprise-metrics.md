# Dogfood record: 2026-11-28, reprise metrics modules

From the repository's `_template.md`. Raw artifacts are in
`data/2026-11-28-reprise-metrics/` (the per-module and unsupported tables, the
match results and the coordinator's note); the event streams and cargo-mutants's
`outcomes.json` that the sections cite by file name are not kept here.

**Load warning, first:** every run here was taken at a load average between 59
and about 300 on 20 cores. Most of that load came from other sessions. From
22:19 local time it was above 200, with 6 GB of memory available. **These
timings are not comparable with cherenkov's other records.** The timing
comparison needs a quiet machine. The verdicts do not depend on load (see Caveats).

## Run

| | |
|---|---|
| Date and time (UTC) | 2026-11-29 03:42 to 04:53 (2026-11-28 21:42 to 22:53 local) |
| Target repo and exact commit | reprise `21c8614` (release/0.8). The cherenkov runs used branch `feat/cherenkov` at `b6ca706` = `21c8614` plus justfile, `.gitignore` and `.cargo/mutants.toml`; no `src/` change |
| Target scope (packages, files, diff) | package `reprise` (root), `--lib` (550 unit tests: inline `#[cfg(test)]` modules and sibling `*.test.rs` files via `#[path]`), 11 files: `src/metrics/lang/{rust,python,go,c}.rs`, `src/metrics/{graph,cohesion,history,layers,report,cochange,layers_report}.rs` |
| Cherenkov commit and version | `cherenkov 0.1.0`, the installed `~/.cargo/bin/cherenkov`. The cherenkov repo was at `08d0ad6`; the commit the binary was built from is not recorded |
| Comparison tool and version | cargo-mutants 26.2.0 |
| Operator set | `cargo-mutants` (the Rust default) |
| Diff scope | whole target (file globs, no `--in-diff`) |
| Command lines | Cherenkov, run A (cohesion, cold): `cherenkov run . -f src/metrics/cohesion.rs --cargo-arg --lib --format json --verdicts … --deficiency-log … --ephemeral`. <br> Cherenkov, run ALL (11 files): `cherenkov run . -f <each of the 11> --format json --verdicts … --deficiency-log … --ephemeral`, with `.cargo/mutants.toml`: `additional_cargo_args = ["--lib"]`, `exclude_globs = ["benches/**","examples/**","tests/**","target/**"]`. <br> Cherenkov, run A' (cohesion, warm, through the new recipe): `just mutants src/metrics/cohesion.rs --jobs 4 --format json`, which runs `cherenkov run . -f src/metrics/cohesion.rs --verdicts .cherenkov/verdicts/src-metrics-cohesion.rs.jsonl --jobs 4 --format json`. <br> comparison tool, run B (cohesion), in a detached worktree of `21c8614` with a fresh `target/`: `cargo mutants -d . --in-place --timeout 120 -f src/metrics/cohesion.rs -o cm-out -- --lib`, plus `cargo mutants --list --json -f <each of the 11>` on the cherenkov branch for the mutant-set match. Every run was inside `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` |
| Jobs | Cherenkov workers: A 20, ALL 17 (chosen by cherenkov from memory: "12072 MiB available, about 706 MiB per worker"), A' 4 (the coordinator's limit) <br> comparison tool: one job (`--in-place` refuses `--jobs`: "the argument '--in-place' cannot be used with '--jobs <JOBS>'", `cm-cohesion.log` of the first attempt) |

Order of the interleave: A (cherenkov) → ALL (cherenkov) → B (cargo-mutants) → A' (cherenkov).

## Machine

| | |
|---|---|
| Cores, RAM, OS | 20 (i7-13700H), 31 GiB, Debian, Linux 6.12.113, gdb 16.3 |
| Load average at the time (1, 5, 15 minutes) | A: before 59.20 55.63 50.97, after 89.71 76.30 65.04 (`ck-cohesion-cold.uptime`) <br> ALL: before 74.99 73.81 64.46, after 159.66 171.33 195.48 (`ck-all.uptime`). The coordinator measured 250 to 310 during it (22:19 local) <br> B: before 156.10 169.08 193.59, after 209.82 200.40 194.06 (`cm-cohesion.uptime`) <br> A': before 200.72 198.92 193.71, after 196.80 191.80 191.40 (`ck-cohesion-recipe.uptime`) |
| Other work on the machine | other agent sessions: an angzarr cherenkov run and ctxloom builds (coordinator's report). Available memory was 6 GB at 22:19 local |

## Timings

Seconds. Cherenkov phases come from its stderr `phase` notices and `program.prepared` (`baseline_ms`, `prepared_ms`); total wall is zsh `time`. cargo-mutants phases come from `outcomes.json` (`cm-cohesion.outcomes.json`) with the template's `jq`.

| Phase | Cherenkov A (cohesion, 20 workers) | Cherenkov ALL (11 files, 17 workers) | Cherenkov A' (cohesion, recipe, 4 workers) | cargo-mutants B (cohesion) |
|---|---|---|---|---|
| Build | 49.9 (partly warm `target/`) | 0.4 (warm) | 0.3 (warm) | baseline build 167.4 (cold `target/`) |
| Planning / listing | source facts 1.6; viability check 179.3 | 1.1; 60.3 | 0.8; 11.2 | not separated |
| Baseline run | 61.0 (`baseline_ms`, 550 tests under gdb) | 50.3 | 47.7 | baseline test 28.5 |
| Recording run | prepared at 214.5 (`prepared_ms`, which includes the baseline) | 496.0 | 186.2 | not applicable |
| Mutants | 107.6 | 2299.5 | 89.7 | build 217.3 + test 237.3 (sums over 14 mutants) |
| Total wall | 698.0 by `time`; `took_ms` 322.1 | 2866.7 by `time`; `took_ms` 2795.6 | 292.1 by `time`; `took_ms` 275.9 | 650.5 (`end_time - start_time`, 04:37:11 to 04:48:02); 652.0 by `time` |

What can be said: on cohesion, cherenkov's warm run (A', 292 s) took 0.45 of cargo-mutants' wall (B, 650 s). But B paid a cold build of 167 s. Without that build, cargo-mutants is 483 s and the ratio is 0.60. A' ran at a 1-minute load of about 200 against B's 156 to 210, and with 4 workers against cargo-mutants' one job. **Cherenkov's cost here is fixed, not per mutant.** Recording the 550 unit tests under gdb takes 186 to 496 s whatever the mutant count, so for a 14-mutant file cherenkov is not an order of magnitude faster. For ALL's 422 mutants cargo-mutants was not run. At B's 32 s per mutant (build + test) that would come to about 3.8 hours: an estimate, not a measurement.

## Disk

| | Cherenkov | cargo-mutants |
|---|---|---|
| Peak extra disk of the run | `target/` 1.6G before A', 1.7G after (`du -sh`). The viability check builds a scratch copy under `target/cherenkov-viability/` | the throwaway worktree's `target/`: 5.7G after B (`du -sh`) |
| Peak max RSS | not recorded (no GNU time on this host) | not recorded |
| How measured | `du -sh` before and after; not sampled | `du -sh` after |

## Verdicts

Cherenkov ALL (`ck-all.events.jsonl`, `run.finished`):

| killed | survived | timeout | not-called | unviable | unsupported |
|---|---|---|---|---|---|
| 301 | 5 | 4 | 0 | 28 | 84 |

Reason codes of the unsupported mutants (`run.finished.deficiencies`, by operator in `ck-all.unsupported.txt`): no-patch-rule 37 (aor 14, struct-field 12, lcr 10, ror 1); evaluator-cannot-apply 29 (aor 19, compound-assign 8, ror 2); no-breakpoint-site 13 (match-arm 8, aor 3, match-guard 2); function-not-found 5 (compound-assign 4, aor 1).

Per module (cherenkov ALL; `ck-all.permodule.txt`), beside the cargo-mutants numbers recorded in reprise's DECISIONS D55 (2026-07-22) and D62 (2026-07-25). Those were measured on older code, so their mutant counts differ:

| Module | ck mutants | ck killed+timeout | ck survived | ck unviable | ck unsupported | ck kill rate (judged) | D55/D62 cargo-mutants (mutants, caught, missed, kill rate) |
|---|---|---|---|---|---|---|---|
| lang/rust.rs | 49 | 36 | 0 | 1 | 12 | 100% | 49, 45, 0, 100% |
| lang/python.rs | 44 | 34 | 0 | 3 | 7 | 100% | 44, 41, 0, 100% |
| lang/go.rs | 71 | 47 | 0 | 1 | 23 | 100% | 45, 42, 0, 100% |
| lang/c.rs | 62 | 51 | 0 | 0 | 11 | 100% | 45, 44, 0, 100% |
| graph.rs | 60 | 41+1 | 2 | 6 | 10 | 95.5% | 60, 51 (+1 timeout), 2, 94.4% |
| cohesion.rs | 14 | 11 | 0 | 1 | 2 | 100% | 14, 12, 1, 92.3% |
| history.rs | 14 | 11 | 0 | 3 | 0 | 100% | (D62) 11 caught, 0 missed, 100% |
| layers.rs | 26 | 20 | 0 | 3 | 3 | 100% | (D62) 23, 0, 100% |
| report.rs | 21 | 13 | 0 | 5 | 3 | 100% | (D62) 16, 0, 100% |
| cochange.rs | 45 | 28+3 | 2 | 1 | 11 | 93.9% | (D62) 39, 2, 95% |
| layers_report.rs | 16 | 9 | 1 | 4 | 2 | 90.0% | (D62) 11, 1, 92% |
| **all** | **422** | **305** | **5** | **28** | **84** | **98.4%** | |

cargo-mutants B on cohesion.rs at the same commit: 12 caught, 1 missed, 0 timeout, 1 unviable (`cm-cohesion.{caught,missed,unviable}.txt`). That is the same as D55's numbers for this file.

Kill rate over the mutants both tools could run (cohesion.rs, the only file with both tools at one commit): 11 mutants, both 11/11 = 100%. The other three are unviable on both sides (1), or unsupported on cherenkov's (2).

## Agreement, mutant by mutant

Matching: on (file, function, original operator, replacement), in source order. Cherenkov reports a binary operator at its left operand's column, cargo-mutants at the operator's column, so the two (line, column) values differ. The plan of ALL and `cargo mutants --list` at the same commit match **422 of 422, none left on either side** (`match-list.txt`). The same holds per file: both tools plan the same counts.

cohesion.rs, cherenkov ALL against cargo-mutants B (`match-cohesion.txt`):

| | Count |
|---|---|
| Agree detected | 11 |
| Agree missed | 0 |
| Agree unviable | 1 |
| Disagree: cargo-mutants detected, Cherenkov missed | 0 |
| Disagree: cargo-mutants missed, Cherenkov detected | 0 |
| Cherenkov could not run (unsupported), by cargo-mutants's verdict | 2: one caught (`82:21 + -> -`, no-breakpoint-site), one missed (`82:21 + -> *`, no-patch-rule) |
| Matched on one side only | 0 |

The other ten files have no cargo-mutants run at this commit. Against D55/D62's written survivor lists, cherenkov's five survivors are exactly the five that DECISIONS records as accepted equivalents or gaps: `graph.rs:275` `<`→`>` and `graph.rs:286` `<`→`<=` in `tarjan_scc`; `cochange.rs:211` `hops > 64`→`>=` and →`==` in `canonicalize`; and `layers_report.rs:168` `count_cross_language` → `1`. Cherenkov added none. Its four timeouts are `cochange.rs:211` `||`→`&&`, `cochange.rs:215` `hops += 1`→`-=` and →`*=`, and `graph.rs:260` `+=`→`*=`. All four are induced infinite loops (D55 records the graph one as a cargo-mutants timeout too; D62 records the `||`→`&&` one as "caught by that test hanging").

## Disagreements

None among the mutants both tools ran.

One loss of information to note. cohesion.rs's D55 survivor `82:21 (i + 1)..n → (i * 1)..n` is equivalent: it adds only the self-pair, which union-find ignores. cherenkov cannot run it (`no-patch-rule`), so its cohesion.rs reads 100% where cargo-mutants reads 92.3%. The same site's `+`→`-`, which cargo-mutants catches, is `no-breakpoint-site`. Neither is wrong, but cherenkov's kill rate is over fewer mutants: 310 of 422 judged (73%), against cargo-mutants' 422 minus its unviable.

## Caveats

- Load: 59 to about 300 on 20 cores, rising through the session; see the warning at the top. A, ALL and A' ran at different loads and different worker counts, so their walls are not comparable with each other either.
- Determinism: the 14 cohesion.rs verdict lines of ALL (17 workers) and of A' (4 workers, a separate run) are byte-identical. The A run (20 workers) gave the same counts.
- 84 mutants (20%) are unsupported, mostly aor/lcr/compound-assign/struct-field. Their cargo-mutants verdicts at this commit are unknown outside cohesion.rs, so a cargo-mutants-caught or -missed mutant among them is invisible to this comparison.
- cherenkov's Python/Go discovery walked `benches/`, `examples/` and `target/` (a jemalloc build script `.py` inside `target/cherenkov-viability/`, the run's own scratch copy). An unscoped run would plan 40 Go and 230 to 350 Python `breadth` mutants there. `-f` filters them out of a scoped run; reprise's `.cargo/mutants.toml` excludes them for any run. The discovery does not skip `target/` or git-ignored files, and that is worth raising with cherenkov's owner.
- `#[cfg_attr(test, mutants::skip)]` is honoured by cherenkov's planner, but without the `mutants` crate it does not compile under `cargo test` (E0433). `#[cfg_attr(mutants, mutants::skip)]` with `check-cfg = ['cfg(mutants)']` compiles and is honoured. Checked on a scratch crate; reprise itself has no skip attribute.
