//! A store file an earlier build made (before the wire stamp: its ledger
//! ends at migration 8, none of its rows is stamped) is opened by this
//! build: migrated after a backup, replayed, and resumed; and one that holds
//! pending outbox entries of the oldest wire version is refused, untouched.
//!
//! The earlier build already wrote the current shape; the `legacy-` fixtures
//! are those stores with one page of a mutant's stream rewritten in the
//! frozen shape of the wire package before it was renumbered, as a store of a
//! far earlier build holds it.
//!
//! The fixtures in `fixtures/pre-wire-stamp/` were written by the build
//! before the repin, by this crate's own tests: `finished.sqlite` is a
//! finished run of three mutants, `unfinished.sqlite` a run whose serve was
//! dropped after its 14th event write, `pending-outbox.sqlite` one dropped
//! after its 10th (a policy's step committed and not yet relayed).

use std::path::{Path, PathBuf};

mod common;

use angzarr_embedded::angzarr_ports::{EventRead, StoreError, StreamRef, WireVersion};
use angzarr_embedded::coded_diagnostic::Diagnostic;
use cherenkov_run_application::error::RunLayerError;
use cherenkov_run_application::layer::Workers;
use cherenkov_run_domain::RunStatus;
use cherenkov_run_ports::executor::{ExecError, MutantExecutor};
use cherenkov_run_store::SqliteStore;
use common::{Kept, exited, plans_of, readers, settings};
use test_dir::TestDir;

/// The events the finished fixture's streams hold.
const FINISHED_EVENTS: usize = 17;

/// The ledger of a store the earlier build made.
const OLD_LEDGER: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

struct Counted;

impl MutantExecutor for Counted {
    fn run(
        &mut self,
        plan: &cherenkov_mutation::plan::MutantPlan,
        _: cherenkov_mutation::execution::Budget,
    ) -> Result<cherenkov_mutation::execution::Observed, ExecError> {
        Ok(match plan.function.as_deref() {
            Some("a") => exited(101).into(),
            _ => exited(0).into(),
        })
    }

    fn baseline(
        &mut self,
        _: cherenkov_mutation::execution::Patience,
    ) -> Result<cherenkov_mutation::execution::Observed, ExecError> {
        Ok(exited(0).into())
    }
}

/// A copy of the fixture `name` as `runs.sqlite` in a directory of its own.
fn copy_of(name: &str) -> (TestDir, PathBuf) {
    let dir = TestDir::new("cherenkov-migrated");
    let path = dir.join("runs.sqlite");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pre-wire-stamp")
        .join(name);
    std::fs::copy(fixture, &path).unwrap();
    (dir, path)
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn versions(ledger: Option<Vec<angzarr_embedded::angzarr_ports::AppliedMigration>>) -> Vec<u64> {
    ledger
        .unwrap()
        .iter()
        .map(|applied| applied.version)
        .collect()
}

/// Every event the store holds, over every stream of the two domains.
async fn events_held(store: &SqliteStore) -> usize {
    let mut held = 0;
    for domain in [
        cherenkov_run_domain::RUN_DOMAIN,
        cherenkov_run_domain::MUTANT_DOMAIN,
    ] {
        for cover in store.covers(domain).await.unwrap() {
            let at = StreamRef::try_from(&cover).unwrap();
            held += store.read(at, 0, None).await.unwrap().pages.len();
        }
    }
    held
}

#[test]
fn test_a_store_an_earlier_build_made_is_migrated_after_a_backup_and_keeps_every_event() {
    let (dir, path) = copy_of("finished.sqlite");
    assert_eq!(
        versions(block_on(SqliteStore::ledger_at(&path)).unwrap()),
        OLD_LEDGER,
        "the fixture is a store the earlier build made"
    );
    let store = block_on(cherenkov_run_store::open(&path)).unwrap();
    assert_eq!(block_on(events_held(&store)), FINISHED_EVENTS);
    let stamp = block_on(store.wire_stamp()).unwrap();
    assert_eq!(
        (stamp.oldest, stamp.newest),
        (WireVersion::CURRENT, WireVersion::CURRENT),
        "the earlier build already wrote the current shape"
    );
    block_on(store.close()).unwrap();
    assert_eq!(
        versions(block_on(SqliteStore::ledger_at(&path)).unwrap()),
        (1..=9).collect::<Vec<u64>>()
    );
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("runs.sqlite.pre-8-"))
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "one backup, at the old level: {backups:?}"
    );
    assert_eq!(
        versions(block_on(SqliteStore::ledger_at(&dir.join(&backups[0]))).unwrap()),
        OLD_LEDGER,
        "the backup is the store as it was"
    );
}

#[test]
fn test_a_run_an_earlier_build_left_unfinished_is_resumed_to_its_end_after_the_migration() {
    let (_dir, path) = copy_of("unfinished.sqlite");
    let executor: Box<dyn MutantExecutor + Send> = Box::new(Counted);
    let started = cherenkov_wiring::start_in_file(
        &path,
        &plans_of(3),
        &settings(),
        Some(Workers::new(vec![vec![executor]], 1)),
        readers(&Kept::default()),
        cherenkov_wiring::testing::sampling(),
    )
    .unwrap();
    assert!(
        started.resumed,
        "the run in the old store is the one gone on with"
    );
    assert_eq!(started.status, Some(RunStatus::Complete));
}

#[test]
fn test_a_store_of_the_oldest_wire_version_with_pending_outbox_is_refused_and_left_as_it_was() {
    let (_dir, path) = copy_of("legacy-pending-outbox.sqlite");
    let refused = block_on(cherenkov_run_store::open(&path));
    assert!(
        matches!(
            refused,
            Err(StoreError::WireLegacyTransient {
                outbox: 1,
                dead_letters: 0
            })
        ),
        "{:?}",
        refused.map(|_| ())
    );
    assert_eq!(
        versions(block_on(SqliteStore::ledger_at(&path)).unwrap()),
        OLD_LEDGER,
        "nothing was migrated"
    );
}

#[test]
fn test_a_run_on_a_store_of_the_oldest_wire_version_with_pending_outbox_fails_as_a_store_error() {
    let (_dir, path) = copy_of("legacy-pending-outbox.sqlite");
    let failed = cherenkov_wiring::start_in_file(
        &path,
        &plans_of(3),
        &settings(),
        None,
        readers(&Kept::default()),
        cherenkov_wiring::testing::sampling(),
    )
    .unwrap_err();
    let RunLayerError::Store { cause } = failed else {
        panic!("not a store error: {failed:?}");
    };
    assert_eq!(cause.code(), "angzarr-ports-store-wire-legacy-transient");
}

#[test]
fn test_a_page_in_the_oldest_wire_shape_is_stamped_and_read_as_the_current_one() {
    let (_dir, legacy) = copy_of("legacy-finished.sqlite");
    let (_other, current) = copy_of("finished.sqlite");
    let legacy = block_on(cherenkov_run_store::open(&legacy)).unwrap();
    let current = block_on(cherenkov_run_store::open(&current)).unwrap();
    let stamp = block_on(legacy.wire_stamp()).unwrap();
    assert_eq!(
        (stamp.oldest, stamp.newest),
        (WireVersion::V0, WireVersion::CURRENT)
    );
    assert_eq!(block_on(events_held(&legacy)), FINISHED_EVENTS);
    let payloads = |store: &SqliteStore| {
        block_on(async {
            let mut payloads = Vec::new();
            for cover in store
                .covers(cherenkov_run_domain::MUTANT_DOMAIN)
                .await
                .unwrap()
            {
                let at = StreamRef::try_from(&cover).unwrap();
                for page in store.read(at, 0, None).await.unwrap().pages {
                    payloads.push((cover.root.clone(), page.sequence, page.body));
                }
            }
            payloads.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
            payloads
        })
    };
    assert_eq!(payloads(&legacy), payloads(&current));
}

#[test]
fn test_a_store_with_pending_outbox_of_the_current_wire_version_is_migrated_and_its_run_resumed() {
    let (_dir, path) = copy_of("pending-outbox.sqlite");
    let executor: Box<dyn MutantExecutor + Send> = Box::new(Counted);
    let started = cherenkov_wiring::start_in_file(
        &path,
        &plans_of(3),
        &settings(),
        Some(Workers::new(vec![vec![executor]], 1)),
        readers(&Kept::default()),
        cherenkov_wiring::testing::sampling(),
    )
    .unwrap();
    assert!(started.resumed);
    assert_eq!(started.status, Some(RunStatus::Complete));
}
