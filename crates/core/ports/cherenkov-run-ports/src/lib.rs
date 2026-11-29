//! What the run layer's application asks of the core it is hosted on, and
//! nothing of how the core is hosted: the root supplies a clock, ids, a
//! runtime and a store, and an adapter (`cherenkov-embedded-edge`) serves
//! these ports over angzarr-embedded's `App`.
//!
//! - **The edge** ([`Edge`]): handle a command or a fact on a stream, read
//!   a stream, wait for the next commit.
//! - **Serving** ([`Serving`]): serve a set of bus subscriptions until the
//!   caller says to stop.
//!
//! Errors are angzarr's diagnostics, captured as a [`Report`] with their
//! recovery ([`EdgeError`]).

pub mod executor;
pub mod source;
pub mod syntax;

use std::future::Future;

use angzarr_embedded::BusPolicy;
use angzarr_embedded::angzarr_bus::{Served, Stop, Subscription};
use angzarr_embedded::angzarr_ports::CommitWait;
use angzarr_embedded::angzarr_router::router::DynProjectorHandler;
use angzarr_embedded::markup::{DomainMessage, pack_message};
use angzarr_embedded::v1::{
    Command, CommandBook, CommandPage, Cover, EventPage, Fact, FactOrigin, command_page,
};

pub use angzarr_embedded::angzarr_ports::Recovery;
pub use angzarr_embedded::coded_diagnostic::Report;

/// Why the core did not take a call: what failed, captured, and who must
/// act on it. A call that failed with [`Recovery::Retry`] (a store down for
/// now, a write that lost a race) is worth making again; the others are not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeError {
    pub cause: Report,
    pub recovery: Recovery,
}

impl EdgeError {
    /// Whether making the call again may succeed.
    pub fn retryable(&self) -> bool {
        self.recovery == Recovery::Retry
    }
}

/// Whether a reported fact was recorded, or was a redelivery of one
/// already on the stream (the same external id).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Applied,
    Duplicate,
}

/// What a handled call came to: whether it recorded, and the events of the
/// stream it left, which a redelivery answers with the ones it had
/// recorded. A caller that records on behalf of a decision reads from them
/// whether it was made.
#[derive(Clone, Debug)]
pub struct Reported {
    pub delivery: Delivery,
    pub events: Vec<EventPage>,
}

/// The subscriptions the bus serves: projectors (boxed) and policies.
pub type Subscriptions = Vec<Subscription<Box<dyn DynProjectorHandler>, BusPolicy>>;

/// The book that sends `command` to `stream`.
pub fn command_book<C: DomainMessage>(stream: Cover, command: &C) -> CommandBook {
    CommandBook {
        cover: Some(stream),
        page: Some(CommandPage {
            body: Some(command_page::Body::Command(Command {
                payload: Some(pack_message(command)),
                handling: None,
            })),
            ..CommandPage::default()
        }),
    }
}

/// The book that reports `fact` to `stream` under `external_id`.
pub fn fact_book<F: DomainMessage>(stream: Cover, fact: &F, external_id: &str) -> CommandBook {
    CommandBook {
        cover: Some(stream),
        page: Some(CommandPage {
            body: Some(command_page::Body::Fact(Fact {
                payload: Some(pack_message(fact)),
                origin: Some(FactOrigin {
                    external_id: external_id.to_string(),
                    description: "cherenkov".to_string(),
                }),
            })),
            ..CommandPage::default()
        }),
    }
}

/// The edge to the core: how the application sends it commands and facts
/// and reads its streams.
pub trait Edge: Send + Sync {
    /// Handle one book (a command or a fact) on its stream. The core owns
    /// the clock and the ids the call is stamped with.
    fn handle(&self, book: CommandBook)
    -> impl Future<Output = Result<Reported, EdgeError>> + Send;

    /// `stream`'s events from sequence `from` on.
    fn events(
        &self,
        stream: &Cover,
        from: u64,
    ) -> impl Future<Output = Result<Vec<EventPage>, EdgeError>> + Send;

    /// A wait armed now, resolved by the first commit after this call: arm
    /// it before reading, so a commit between the read and the wait is not
    /// missed.
    fn next_commit(&self) -> CommitWait;

    /// Send `command` to `stream`.
    fn command<C: DomainMessage + Sync>(
        &self,
        stream: Cover,
        command: &C,
    ) -> impl Future<Output = Result<(), EdgeError>> + Send {
        let book = command_book(stream, command);
        async move { self.handle(book).await.map(drop) }
    }

    /// Report `fact` to `stream` under `external_id`: a second report under
    /// the same id is a duplicate, and records nothing. Answered with the
    /// events the report recorded, or, for a duplicate, the ones it had.
    fn report<F: DomainMessage + Sync>(
        &self,
        stream: Cover,
        fact: &F,
        external_id: &str,
    ) -> impl Future<Output = Result<Reported, EdgeError>> + Send {
        let book = fact_book(stream, fact, external_id);
        async move { self.handle(book).await }
    }
}

/// A stream the core holds and where its events end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub cover: Cover,
    /// The next sequence: how many events the stream holds.
    pub head: u64,
}

/// What the core can say of the streams it holds beyond one it is asked
/// for by name: which a domain has, and a stretch of one. A run that
/// begins asks it which runs an earlier process left, without reading their
/// whole history.
pub trait Listing: Edge {
    /// The streams of `domain`, each with its head.
    fn streams(&self, domain: &str) -> impl Future<Output = Result<Vec<Listed>, EdgeError>> + Send;

    /// `stream`'s events with `from <= sequence < to`.
    fn window(
        &self,
        stream: &Cover,
        from: u64,
        to: u64,
    ) -> impl Future<Output = Result<Vec<EventPage>, EdgeError>> + Send;
}

#[cfg(feature = "purge")]
/// What the core can do to a stream beyond writing to it: delete it. Only
/// pruning asks for it, and only the `purge` build has it.
pub trait Purging: Edge {
    /// Delete `stream` with its snapshot, if it still holds `expected`
    /// events (the head the caller read); answers how many events it
    /// removed. A stream written in between is refused with a retryable
    /// error and nothing is removed: the caller reads it again and decides
    /// again.
    fn purge(
        &self,
        stream: &Cover,
        expected: u64,
    ) -> impl Future<Output = Result<u64, EdgeError>> + Send;
}

/// What a serve reports as each delivery settles (angzarr's bus report),
/// called one at a time from whichever task settled it.
pub type Settled<'r> = angzarr_embedded::angzarr_bus::Report<'r>;

/// The core serving the bus: the root builds the bus over the core's store
/// with the clock, timer and retry it owns.
pub trait Serving: Edge {
    /// Serve `subscriptions` until `stop` fires, then drain: take no new
    /// delivery, settle what is in flight and record the positions. `report`
    /// is called as each delivery settles, and may fire the handle of `stop`.
    /// Dropping the future stops serving where it is, as a crash does: what
    /// the stored positions do not cover is handed again to whatever serves
    /// next.
    fn serve<'a>(
        &'a self,
        subscriptions: Subscriptions,
        stop: Stop,
        report: &'a mut (dyn FnMut(&Settled<'_>) + Send),
    ) -> impl Future<Output = Result<Served, EdgeError>> + 'a;

    /// Serve `subscriptions` until each has handled every event its streams
    /// held when this was called, from its stored position, and stop: what
    /// is there now, for a run that prints what was recorded. `report` is
    /// called as in [`Serving::serve`].
    fn drain<'a>(
        &'a self,
        subscriptions: Subscriptions,
        report: &'a mut (dyn FnMut(&Settled<'_>) + Send),
    ) -> impl Future<Output = Result<Served, EdgeError>> + 'a;
}

#[cfg(test)]
#[path = "lib.test.rs"]
mod tests;
