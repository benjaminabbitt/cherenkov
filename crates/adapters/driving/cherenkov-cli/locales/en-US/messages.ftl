# Messages for the CLI's errors. Each id is an error's code, which begins
# with the crate's name; the variables are its args.

cherenkov-cli-unknown-operator-set = no operator set "{ $name }"; known sets: { $known }
cherenkov-cli-bad-operator-set = { $path }: not an operator set: { $cause }
cherenkov-cli-bad-project-config = { $path }: not a cherenkov.toml this build reads: { $cause }
cherenkov-cli-no-project = { $dir }: no go.mod or Cargo.toml; only Go and Rust are executable so far
cherenkov-cli-tool-missing = { $tool } not found on PATH or in $HOME/go/bin; pass --{ $tool }
cherenkov-cli-unreadable = { $path }: { $detail }
cherenkov-cli-syntax = the parsers did not load: { $cause }
cherenkov-cli-planning = the sources could not be planned: { $path }: { $detail }
cherenkov-cli-toolchain = { $cause }
cherenkov-cli-run = the run could not run: { $cause }
cherenkov-cli-store-locked = { $path } is in use by { $holder }: wait for it to finish, name another store with --store FILE, or keep nothing with --ephemeral
cherenkov-cli-store-held = { $path } is held by { $holder }, which is still running: stop it first (a lock is released when its process ends, so only a running process holds one)
cherenkov-cli-no-store = { $path }: no store there

# What a command says on its way without failing (`notice.rs`). A count
# beside a list is the message's selector for saying the list or not.

cherenkov-cli-notice-operators = operators: { $label }
cherenkov-cli-notice-planned = { $lang }: { $mutants } mutants; concepts mapped { $mapped }/{ $total }{ $unmapped_count ->
        [0] {""}
       *[other] {"; unmapped: "}{ $unmapped }
    }{ $unrepresentable_count ->
        [0] {""}
       *[other] {"; unrepresentable: "}{ $unrepresentable }
    }{ $no_action ->
        [0] {""}
       *[other] {"; skipped (no action for context): "}{ $no_action }
    }{ $regions_count ->
        [0] {""}
       *[other] {"; skipped regions: "}{ $regions }
    }{ $disabled ->
        [0] {""}
       *[other] {"; disabled: "}{ $disabled }
    }{ $deduplicated ->
        [0] {""}
       *[other] {"; deduplicated: "}{ $deduplicated }
    }
cherenkov-cli-notice-file-problem = problem: { $path }: { $cause }
cherenkov-cli-notice-provenance = provenance: { $each }; in more than one set: { $shared }
cherenkov-cli-notice-phase-started = phase { $phase } started
cherenkov-cli-notice-phase = phase { $phase }: { $whole }.{ $tenth } s
cherenkov-cli-notice-phases = phase preparation and recording: { $preparation_whole }.{ $preparation_tenth } s; phase mutants: { $mutants_whole }.{ $mutants_tenth } s
cherenkov-cli-notice-viability-off = viability check off (--no-viability-check): mutants rustc would reject stay unsupported
cherenkov-cli-notice-viability = viability check: { $rejected } of { $checked } function-body replacements rejected by rustc (unviable when the debugger cannot run them), { $compiles } cargo check runs, { $whole }.{ $tenth } s
cherenkov-cli-notice-viability-progress = viability check: cargo check run { $compile } (batch { $batch } of { $batches })
cherenkov-cli-notice-compiling = compiling: { $done } crates done, last { $last }
cherenkov-cli-notice-viability-skipped = viability check skipped ({ $cause }): mutants rustc would reject stay unsupported; --no-viability-check turns it off
cherenkov-cli-notice-carried-on = carried on run { $run }
cherenkov-cli-notice-workers = { $cpus } workers (cores; available memory unknown)
cherenkov-cli-notice-workers-sized = { $jobs } workers ({ $cpus } cores; { $available_mib } MiB available, about { $per_worker_mib } MiB per worker)
cherenkov-cli-notice-jobserver = workers share a make jobserver: each runs on a token of it (the process's own, then the jobserver's), so --jobs and the cores bound how many there are, not how many run at once
cherenkov-cli-notice-shared-jobserver = workers share the machine's jobserver ({ $path }, { $size } tokens): each runs on a token of it, so every run on this machine together runs no more than that many workers at once
cherenkov-cli-notice-shared-jobserver-unusable = the machine's shared jobserver cannot be used ({ $cause }); the workers are not budgeted by it
cherenkov-cli-notice-jobserver-unusable = the make jobserver in the environment cannot be used ({ $cause }); the workers are not budgeted by it
cherenkov-cli-notice-in-diff = --in-diff: { $skipped } not-called mutants of the changed tests' expansion not listed (counted above; not-called mutants on the diff's own lines are listed); changed-test mutants are judged by the changed tests alone, so a survivor means those tests do not catch it
cherenkov-cli-notice-in-diff-candidates = --in-diff: { $candidates } changed-test candidates not listed: the mutants of the functions the changed tests might reach. A run records the changed tests and plans only those they call (not listed here, a plan cannot record)
cherenkov-cli-notice-skipped-tests = tests left out of judging (--skip-test): { $tests }
cherenkov-cli-notice-checkout-written = the run wrote to the checkout (left as they are): { $files }
