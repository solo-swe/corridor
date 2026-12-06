//! A library endpoint (ADR 0002): the bridge loads the app's shared library and serves the client's streams itself,
//! calling the library through corridor's C ABI ([`crate::abi`]) for each one. The loading and the calls across the
//! ABI are the `corridor-bridge` program's, behind [`Library`] and [`LibraryStream`], so that this crate has no
//! `unsafe`; here they are safe calls with byte slices in and owned buffers out.

use std::io;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::JsonProtocol;
use crate::RemoteError;
use crate::abi;
use crate::remote::{ByteSink, Ctx, EventSink, Handle};
use crate::wire::frame::MAX_MSG;
use crate::wire::messages::EndError;

/// A stream's kind, as a library is asked to open it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// A call: one reply.
    Call,
    /// A subscription: events until either side ends it.
    Subscribe,
    /// A bytes stream: data under flow control.
    Bytes,
}

impl StreamKind {
    /// Its number in the C ABI.
    #[must_use]
    pub fn code(self) -> u32 {
        match self {
            Self::Call => abi::CALL,
            Self::Subscribe => abi::SUBSCRIBE,
            Self::Bytes => abi::BYTES,
        }
    }
}

/// What a library's stream gives next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A call's reply, JSON.
    Reply(Vec<u8>),
    /// A subscription's event, JSON.
    Event(Vec<u8>),
    /// A piece of a bytes stream's data.
    Data(Vec<u8>),
    /// The stream is done.
    End,
    /// The stream failed, with the error as JSON.
    Error(Vec<u8>),
    /// A number the ABI doesn't have.
    Unknown(i32),
}

impl Item {
    /// The item for what `corridor_next` returned: its number and its bytes.
    #[must_use]
    pub fn from_abi(code: i32, bytes: Vec<u8>) -> Self {
        match code {
            abi::END => Self::End,
            abi::REPLY => Self::Reply(bytes),
            abi::EVENT => Self::Event(bytes),
            abi::DATA => Self::Data(bytes),
            abi::ERROR => Self::Error(bytes),
            other => Self::Unknown(other),
        }
    }
}

/// A library endpoint, loaded.
pub trait Library: Send + Sync + 'static {
    /// The app it serves, as JSON: `{"name": …, "version": …}`.
    fn app(&self) -> Vec<u8>;

    /// Opens a stream of `kind` with `request`, JSON. Returns at once: the work happens behind the stream.
    ///
    /// # Errors
    ///
    /// When the library couldn't open one.
    fn open(&self, kind: StreamKind, request: &[u8]) -> io::Result<Box<dyn LibraryStream>>;
}

/// One stream of a library. Dropped, it is closed.
pub trait LibraryStream: Send + Sync {
    /// Blocks until the stream's next item. Not called again after [`Item::End`] or [`Item::Error`].
    fn next(&self) -> Item;

    /// Cancels the stream, from any thread, also while [`next`](Self::next) blocks, which then returns soon.
    fn cancel(&self);
}

/// Loads the library at a path. An error of the kind [`io::ErrorKind::InvalidData`] says the file is no library
/// corridor can use: carrying an [`OtherAbi`], one of another ABI version, and the client is told `other_corridor`;
/// otherwise, no corridor library at all, and the client is told `not_corridor`. Any other kind says it isn't there
/// (yet), and the client is told `endpoint_unavailable`.
pub type Opener = fn(&Path) -> io::Result<Box<dyn Library>>;

/// A library of another version of corridor's C ABI than the bridge's: the [`Opener`]'s error, inside an
/// [`io::Error`] of the kind [`io::ErrorKind::InvalidData`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "it is built for corridor's C ABI {library}; this bridge speaks {}",
    abi::VERSION
)]
pub struct OtherAbi {
    /// The library's ABI version.
    pub library: u32,
}

impl OtherAbi {
    /// The `OtherAbi` `error` carries, if any.
    pub(crate) fn of(error: &io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref::<Self>().copied()
    }
}

/// Serves a connection's streams with a library.
pub(crate) struct Endpoint(pub(crate) Arc<dyn Library>);

impl Endpoint {
    fn open(&self, kind: StreamKind, request: &Value) -> Result<ActiveStream, RemoteError> {
        let request = serde_json::to_vec(request).expect("a JSON value always serializes");
        self.0
            .open(kind, &request)
            .map(|stream| ActiveStream(Arc::from(stream)))
            .map_err(|error| {
                RemoteError::new("library_failed", format!("opening the stream: {error}"))
            })
    }
}

/// A stream opened, canceled when dropped (the client canceled it, or the connection is gone): the library's stream
/// is closed once its last `next` has returned too.
struct ActiveStream(Arc<dyn LibraryStream>);

impl ActiveStream {
    /// The next item, waited for on a thread of its own, since the library blocks.
    async fn next(&self) -> Item {
        let stream = self.0.clone();
        tokio::task::spawn_blocking(move || stream.next())
            .await
            .unwrap_or(Item::Unknown(-1))
    }
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Handle<JsonProtocol> for Endpoint {
    async fn call(&self, request: Value, _ctx: &Ctx) -> Result<Value, RemoteError> {
        let stream = self.open(StreamKind::Call, &request)?;
        match stream.next().await {
            Item::Reply(json) => parse(&json, "bad_reply", "reply"),
            other => Err(unexpected(other, "a reply")),
        }
    }

    async fn subscribe(
        &self,
        request: Value,
        events: EventSink<Value>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let stream = self.open(StreamKind::Subscribe, &request)?;
        loop {
            match stream.next().await {
                Item::Event(json) => {
                    let event = parse(&json, "bad_event", "event")?;
                    if events.send(event).await.is_err() {
                        return Ok(());
                    }
                }
                Item::End => return Ok(()),
                other => return Err(unexpected(other, "an event")),
            }
        }
    }

    async fn bytes(
        &self,
        request: Value,
        mut out: ByteSink,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let stream = self.open(StreamKind::Bytes, &request)?;
        loop {
            // Flow control: while the client has given no credit, this waits, and the library isn't asked for more.
            match stream.next().await {
                Item::Data(data) => {
                    if out.write(&data).await.is_err() {
                        return Ok(());
                    }
                }
                Item::End => return Ok(()),
                other => return Err(unexpected(other, "data")),
            }
        }
    }
}

/// A reply or an event, as JSON: `code` when it isn't.
fn parse(json: &[u8], code: &str, what: &str) -> Result<Value, RemoteError> {
    if json.len() > MAX_MSG {
        return Err(RemoteError::too_large());
    }
    serde_json::from_slice(json).map_err(|error| {
        RemoteError::new(code, format!("the library's {what} isn't JSON: {error}"))
    })
}

/// The error for an item where `expected` should be: the library's own error, or `library_failed`.
fn unexpected(item: Item, expected: &str) -> RemoteError {
    let failed = |message: String| RemoteError::new("library_failed", message);
    match item {
        Item::Error(json) => match serde_json::from_slice::<EndError>(&json) {
            Ok(error) => {
                let remote = RemoteError::new(error.code, error.message);
                if error.retryable {
                    remote.retryable()
                } else {
                    remote
                }
            }
            Err(error) => failed(format!("the library's error isn't one: {error}")),
        },
        Item::End => failed(format!("the stream ended where {expected} should be")),
        Item::Unknown(code) => failed(format!(
            "the library gave {code}, which the ABI doesn't have"
        )),
        Item::Reply(_) | Item::Event(_) | Item::Data(_) => failed(format!(
            "the library gave the wrong kind of item, not {expected}"
        )),
    }
}

#[cfg(test)]
mod tests;
