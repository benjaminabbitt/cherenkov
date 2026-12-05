default: check

# Format, lint and test the workspace. Needs protoc on PATH and access to
# github.com.
check: fmt-check lint lint-arch test-hooks test

# Run one gate quietly: `command` with all its output to <GATE_LOG_DIR>/<step>.log
# (default target/logs), timed. A pass prints one line, `ok   <step> (<scope>)
# <secs>`; a failure prints one line to stderr, `FAIL <step>: <reason> (full
# log: <log>)`, the reason the log's first error or failing test (else the
# exit code). Exits with the command's own code. Every gate of `check` and
# `check-purge` runs through it (scripts/test-run.sh), so a push prints a line
# a gate, not the tests' names.
[positional-arguments]
[no-exit-message]
_run step scope +command:
    #!/usr/bin/env bash
    set -uo pipefail
    step=$1 scope=$2
    shift 2
    logs=${GATE_LOG_DIR:-target/logs}
    mkdir -p "$logs"
    log="$logs/$step.log"
    start=$(date +%s%N)
    "$@" > "$log" 2>&1
    rc=$?
    ms=$((($(date +%s%N) - start) / 1000000))
    if [ "$rc" -eq 0 ]; then
        printf 'ok   %s (%s) %d.%ds\n' "$step" "$scope" $((ms / 1000)) $((ms % 1000 / 100))
        exit 0
    fi
    reason=$(grep -m1 -E '^error|^test .* FAILED$|panicked at' "$log" || true)
    printf 'FAIL %s: %s (full log: %s)\n' "$step" "${reason:-exit $rc}" "$log" >&2
    exit "$rc"

# The pre-push gate's own test: push-check fed synthetic pushes, its check a
# stub (scripts/test-push-check.sh). It guards main, so it runs in every check.
[no-exit-message]
test-hooks:
    @just --justfile '{{justfile()}}' _run test-hooks scripts scripts/test-push-check.sh
    @just --justfile '{{justfile()}}' _run test-run scripts scripts/test-run.sh

# The purge flavour (`--features purge`, the build that can delete: `store
# prune`); `check` is the default one, append-only. CI runs both. The arch and
# format gates do not depend on the flavour and are not repeated.
check-purge: lint-purge test-purge

# Where `just install` puts the program: cargo's own root (~/.cargo/bin, on
# PATH) unless CHERENKOV_INSTALL_ROOT names another.
install_root := env("CHERENKOV_INSTALL_ROOT", home_directory() / ".cargo")

# Install both builds from this checkout: `cherenkov` (the default,
# append-only) and `cherenkov-purge` (the build that can delete: `store prune`).
install: install-default install-purge

install-default:
    cargo install --locked --path crates/root/bin/cherenkov --root '{{install_root}}' --target-dir target/install
    @echo "ok   install ({{install_root}}/bin/cherenkov)"

# cargo names a binary after its target, so the purge build goes to a scratch
# root and is copied in under its released name.
install-purge:
    #!/usr/bin/env bash
    set -euo pipefail
    stage="$(mktemp -d)"
    trap 'rm -rf "$stage"' EXIT
    cargo install --locked --path crates/root/bin/cherenkov --features purge --root "$stage" --target-dir target/install-purge
    install -D -m 0755 "$stage/bin/cherenkov" '{{install_root}}/bin/cherenkov-purge'
    echo "ok   install ({{install_root}}/bin/cherenkov-purge)"

fmt:
    cargo fmt --all

[no-exit-message]
fmt-check:
    @just --justfile '{{justfile()}}' _run fmt-check workspace cargo fmt --all -- --check

[no-exit-message]
lint:
    @just --justfile '{{justfile()}}' _run lint workspace cargo clippy --workspace --all-targets -- -D warnings

[no-exit-message]
lint-purge:
    @just --justfile '{{justfile()}}' _run lint-purge workspace cargo clippy --workspace --all-targets --features purge -- -D warnings

# arch-lint at rust-support's pinned commit (the one Cargo.toml pins for
# cli-support), installed once into the cache.
arch_lint_rev := "a23f001a25048d01e67f033770ccbfb6971b45fd"
arch_lint_root := env_var_or_default("XDG_CACHE_HOME", env_var("HOME") / ".cache") / "cherenkov-arch-lint" / arch_lint_rev
arch_lint := arch_lint_root / "bin/arch-lint"

# The workspace's dependency edges against arch-rules.toml: a crate's
# directory, crates/<ring>/<role>/<crate>, is its role.
[no-exit-message]
lint-arch:
    @just --justfile '{{justfile()}}' _run lint-arch workspace just --justfile '{{justfile()}}' _lint-arch

_lint-arch:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! grep -q 'rust-support", rev = "{{arch_lint_rev}}"' Cargo.toml; then
        echo "arch_lint_rev in the justfile is not the rust-support rev Cargo.toml pins" >&2
        exit 1
    fi
    [ -x '{{arch_lint}}' ] || cargo install --quiet --git https://github.com/benjaminabbitt/rust-support \
        --rev {{arch_lint_rev}} arch-lint --locked --root '{{arch_lint_root}}'
    '{{arch_lint}}' --manifest-path Cargo.toml --rules arch-rules.toml

[no-exit-message]
test:
    @just --justfile '{{justfile()}}' _run test workspace cargo test --workspace

# The tests of the named crates only (`just test-pkg cherenkov-exec-dap`),
# for the gates under a change that does not reach the whole workspace.
[no-exit-message]
test-pkg +crates:
    @just --justfile '{{justfile()}}' _run test-pkg "{{crates}}" just --justfile '{{justfile()}}' _test-pkg {{crates}}

_test-pkg +crates:
    #!/usr/bin/env bash
    set -euo pipefail
    args=()
    for crate in {{crates}}; do args+=(-p "$crate"); done
    cargo test "${args[@]}"

# One crate's tests with the test harness's own arguments (a name filter,
# `-- --ignored`): `just test-crate cherenkov-exec-dap live_baseline -- --ignored`.
[no-exit-message]
test-crate crate *args:
    @just --justfile '{{justfile()}}' _run test-crate {{crate}} cargo test -p {{crate}} {{args}}

[no-exit-message]
test-purge:
    @just --justfile '{{justfile()}}' _run test-purge workspace cargo test --workspace --features purge

# The program that deletes: `cherenkov` built with the purge feature (the
# release names it cherenkov-purge). Prints its path.
build-purge:
    cargo build --release -p cherenkov --features purge

# Tests against real debuggers and toolchains (dlv, go). Slow. Skips the
# fixture regenerator, which only `just regen-replay-fixtures` runs.
test-slow:
    cargo test --workspace -- --ignored --skip regenerate_the_fixtures_of_the_current_rules_version

# The tier P gate (runs in `just test`): every arithmetic patch against the
# mutant rustc compiles from the same source, natively, over edge values and
# seeded random inputs (every value of an 8-bit type), and the committed
# isa/tierp-shapes.toml against what the gate finds.
[no-exit-message]
tierp-gate:
    @just --justfile '{{justfile()}}' _run tierp-gate cherenkov-exec-dap cargo test -p cherenkov-exec-dap --test tierp_gate

# Regenerate isa/tierp-shapes.toml with the toolchain in use and fail on any
# difference from the committed one (CI: a toolchain bump; commit the result).
tierp-harvest:
    TIERP_HARVEST=write cargo test -p cherenkov-exec-dap --test tierp_gate
    git diff --exit-code -- isa/tierp-shapes.toml

# The same corpus run twice must decide every mutant the same way: run it
# on a loaded machine to mean something. Outside `just check`.
test-determinism:
    cargo test -p cherenkov --test run -- --ignored test_run_twice_decides

# Record the replay fixtures of cherenkov-run-domain's current rules version
# (its major.minor), after a change to what the aggregates' state holds or how
# their events fold bumped it. Writes crates/core/domain/cherenkov-run-domain/
# tests/fixtures/<major.minor>/ and refuses a version whose directory exists:
# a recorded version is added to, never rewritten.
regen-replay-fixtures:
    cargo test -p cherenkov-run-domain --test replay -- --ignored regenerate_the_fixtures_of_the_current_rules_version

# List planned mutants for a directory, e.g. `just plan fixtures/go`.
plan dir *args:
    cargo run -q -p cherenkov -- plan {{dir}} {{args}}

mutants file:
    git worktree add --detach ../.mutants-worktree HEAD
    cargo mutants -d ../.mutants-worktree --in-place --timeout 120 -f {{file}} -- --lib
    git worktree remove ../.mutants-worktree --force

# Cherenkov's own mutation run on the purge build (the one that can delete),
# over BASE..HEAD and only the purge-gated sources (scripts/purge-files.sh).
# Its own recipe by the owner's ruling: not a step of `check`, the close-out or
# CI. Debug `cargo run`, as `plan`: the run's time is the mutants' builds, not
# the runner. Takes no lock of its own: serialising mutation runs is the caller's.
mutants-purge base:
    #!/usr/bin/env bash
    set -euo pipefail
    files=$(scripts/purge-files.sh)
    diff=$(mktemp "${TMPDIR:-/tmp}/purge.XXXXXX.diff")
    trap 'rm -f "$diff"' EXIT
    git diff {{base}}..HEAD -- $files > "$diff"
    if [ ! -s "$diff" ]; then
        echo "mutants-purge: no change to the purge-gated sources in {{base}}..HEAD; nothing to mutate."
        exit 0
    fi
    cargo run -q -p cherenkov -- run . --in-diff "$diff" \
        --cargo-arg --features --cargo-arg purge --ephemeral --format json

# Pinned gitleaks image for the secrets scans. Bumps are deliberate commits.
GITLEAKS_IMAGE := "ghcr.io/gitleaks/gitleaks:v8.28.0@sha256:cdbb7c955abce02001a9f6c9f602fb195b7fadc1e812065883f695d1eeaba854"

# The first container runtime whose daemon answers (docker's may be down
# where podman works).
_container-runtime:
    #!/usr/bin/env bash
    for r in docker podman; do
        if command -v "$r" >/dev/null 2>&1 && "$r" info >/dev/null 2>&1; then
            echo "$r"; exit 0
        fi
    done
    echo "no working container runtime (docker or podman, `info` must succeed)" >&2
    exit 1

# Refuse the commit if any staged file contains a secret (gitleaks). Scans the
# staged (index) content of added/copied/modified/renamed files, exported to a
# temp tree; honours a repo-local `.gitleaks.toml` and `.gitleaksignore`.
scan-secrets:
    #!/usr/bin/env bash
    set -euo pipefail
    repo_root="$(git rev-parse --show-toplevel)"
    runtime="$(just --justfile '{{justfile()}}' _container-runtime)"
    stage="$(mktemp -d)"
    trap 'rm -rf "${stage}"' EXIT
    git diff --cached --name-only -z --diff-filter=ACMR \
        | git checkout-index --prefix="${stage}/src/" -z --stdin
    [ -d "${stage}/src" ] || exit 0
    args=(dir . --no-banner --redact --verbose)
    if [ -f "${repo_root}/.gitleaks.toml" ]; then
        cp "${repo_root}/.gitleaks.toml" "${stage}/gitleaks.toml"
        args+=(--config /scan/gitleaks.toml)
    fi
    if [ -f "${repo_root}/.gitleaksignore" ]; then
        cp "${repo_root}/.gitleaksignore" "${stage}/gitleaksignore"
        args+=(--gitleaks-ignore-path /scan/gitleaksignore)
    fi
    if ! "${runtime}" run --rm --network none -v "${stage}:/scan:ro" -w /scan/src \
        "{{GITLEAKS_IMAGE}}" "${args[@]}"; then
        {
            echo
            echo "REJECTED: gitleaks found a secret in the staged changes (above)."
            echo "Remove it from the change and rotate it if it was ever real."
            echo "A confirmed false positive goes in .gitleaksignore (its"
            echo "fingerprint) or a .gitleaks.toml allowlist, never --no-verify."
        } >&2
        exit 1
    fi

# Scan the whole git history for secrets (CI, and on demand). Findings are
# redacted. Honours `.gitleaks.toml` and `.gitleaksignore`.
scan-secrets-all:
    #!/usr/bin/env bash
    set -euo pipefail
    repo_root="$(git rev-parse --show-toplevel)"
    runtime="$(just --justfile '{{justfile()}}' _container-runtime)"
    # gitleaks reads the repository's .git; a worktree's .git is a file
    # pointing outside the mount, so scan the common git dir's checkout.
    common="$(cd "$(git rev-parse --git-common-dir)" && pwd)"
    args=(git /repo --no-banner --redact --verbose)
    if [ -f "${repo_root}/.gitleaks.toml" ]; then
        args+=(--config /repo/.gitleaks.toml)
    fi
    if [ -f "${repo_root}/.gitleaksignore" ]; then
        args+=(--gitleaks-ignore-path /repo/.gitleaksignore)
    fi
    stage="$(mktemp -d)"
    trap 'rm -rf "${stage}"' EXIT
    cp -r "${common}" "${stage}/.git"
    git -C "${stage}" config --unset core.worktree 2>/dev/null || true
    git -C "${stage}" config core.bare false
    [ -f "${repo_root}/.gitleaks.toml" ] && cp "${repo_root}/.gitleaks.toml" "${stage}/"
    [ -f "${repo_root}/.gitleaksignore" ] && cp "${repo_root}/.gitleaksignore" "${stage}/"
    if ! "${runtime}" run --rm --network none -v "${stage}:/repo:ro" -w /repo \
        "{{GITLEAKS_IMAGE}}" "${args[@]}"; then
        echo "REJECTED: gitleaks found a secret in the history (above); see scan-secrets for the remedy." >&2
        exit 1
    fi
    echo "scan-secrets-all: no leaks found"

# The command push-check runs as the check; a test overrides it with a stub
# (`just --set push_check_cmd ... push-check`, scripts/test-push-check.sh).
push_check_cmd := "just --justfile '" + justfile() + "' check"

# lefthook's pre-push step: `check` on the working tree. Red tests are allowed
# off the default branch (warned: a TDD red commit) and refused on it. git's
# pushed refs arrive on stdin; a push to refs/heads/main (the default branch,
# named here, not looked up) is judged strictly, and a push that only deletes
# refs runs no check.
# Simpler than angzarr's push-check: it tests the working tree, not each pushed
# commit's own tree. Check a push to main by hand:
#     echo "refs/heads/B $(git rev-parse HEAD) refs/heads/main 0" | just push-check
push-check:
    #!/usr/bin/env bash
    set -uo pipefail
    to_default=0
    updates=0
    while read -r _local_ref local_sha remote_ref _remote_sha; do
        [ "${local_sha//0/}" = "" ] && continue  # a deletion
        updates=1
        [ "${remote_ref}" = "refs/heads/main" ] && to_default=1
    done
    if [ "${updates}" = 0 ]; then
        echo "push-check: only deletions, no check to run" >&2
        exit 0
    fi
    if {{push_check_cmd}}; then
        exit 0
    fi
    if [ "${to_default}" = 1 ]; then
        echo "FAIL push-check: red tests (or format/lint) cannot be pushed to main." >&2
        exit 1
    fi
    echo "RED  push-check: check failed; allowed off main, but this branch cannot reach main until it passes" >&2

import 'devcontainer.just'

mod? dev '.dev'

# Compare `cherenkov plan --operators cargo-mutants` with `cargo mutants --list` on the
# corpus (scripts/cm-corpus.txt); fails on a difference scripts/cm-differences.txt does not explain.
cm-differential *args:
    cargo build -q -p cherenkov
    python3 -I scripts/cm-differential.py {{args}}

# Regenerate the operator tables of the docs (blocks between `<!-- generated: cherenkov ARGS -->`
# markers) from `cherenkov operators`; a test fails when a committed block differs from the dump.
docs:
    cargo build -q -p cherenkov
    python3 -I scripts/gen-operator-docs.py docs/mutation-operators.md docs/operator-sets.md docs/rust-operator-evaluation.md

# The release build without publishing (see RELEASING.md): both flavours, static
# linux x86-64, into dist/. Needs goreleaser, zig, cargo-zigbuild and protoc.
release-snapshot:
    goreleaser release --snapshot --clean --skip=publish --parallelism 1
