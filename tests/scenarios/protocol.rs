//! The suite's protocol and its handler: the bridge the scenarios talk to.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corridor::bridge::{ByteSink, Ctx, EventSink, Handle};
use corridor::{Protocol, RemoteError};
use serde::{Deserialize, Serialize};

/// A message's largest payload on the wire.
pub const MAX_MSG: usize = 4 * 1024 * 1024;

/// A bytes stream's flow-control window.
pub const WINDOW: usize = 1024 * 1024;

pub struct Notes;

impl Protocol for Notes {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const RELEASE: &'static str = "1.4.0";
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app at a later protocol version.
pub struct NotesV2;

impl Protocol for NotesV2 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 2;
    const RELEASE: &'static str = "1.4.0";
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// Another app, whose bridge is found where `notes` is installed under its name.
pub struct Jots;

impl Protocol for Jots {
    const NAME: &'static str = "jots";
    const VERSION: u32 = 1;
    const RELEASE: &'static str = "1.4.0";
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Call {
    Echo(String),
    Fail,
    /// A reply of this many `x`.
    Big(usize),
    /// Answers after this many milliseconds.
    Sleep(u64),
    Hang,
    /// Ends the bridge's process, as a crash would.
    Exit,
    /// The bridge's process ID.
    Pid,
    /// How many bytes the bytes streams have written so far.
    Written,
    Bytes(usize),
    /// A bytes stream of this many bytes, one 32 KiB piece repeated: costs the bridge nothing to make, for the
    /// benchmarks.
    Fill(usize),
}

/// The piece a [`Call::Fill`] stream repeats.
static FILL: [u8; 32 * 1024] = [7; 32 * 1024];

#[derive(Debug, Serialize, Deserialize)]
pub enum Watch {
    Count(u32),
    Forever,
}

/// The bytes of a bytes stream of `len`: `n % 251` at each offset `n`.
pub fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|n| u8::try_from(n % 251).expect("below 251"))
        .collect()
}

#[derive(Default)]
pub struct Handler {
    written: Arc<AtomicUsize>,
}

fn send_error(error: corridor::bridge::SendError) -> RemoteError {
    RemoteError::new("send", error.to_string())
}

impl Handle<Notes> for Handler {
    async fn call(&self, call: Call, _ctx: &Ctx) -> Result<String, RemoteError> {
        match call {
            Call::Echo(text) => Ok(text),
            Call::Fail => Err(RemoteError::new("nope", "it failed").retryable()),
            Call::Big(len) => Ok("x".repeat(len)),
            Call::Sleep(ms) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok("slept".into())
            }
            Call::Hang => std::future::pending().await,
            Call::Exit => std::process::exit(9),
            Call::Pid => Ok(std::process::id().to_string()),
            Call::Written => Ok(self.written.load(Ordering::SeqCst).to_string()),
            Call::Bytes(_) | Call::Fill(_) => Err(RemoteError::new("not_a_call", "ask for bytes")),
        }
    }

    async fn subscribe(
        &self,
        watch: Watch,
        events: EventSink<u32>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        match watch {
            Watch::Count(n) => {
                for event in 0..n {
                    events.send(event).await.map_err(send_error)?;
                }
                Ok(())
            }
            Watch::Forever => {
                events.send(0).await.map_err(send_error)?;
                std::future::pending().await
            }
        }
    }

    async fn bytes(&self, call: Call, mut out: ByteSink, _ctx: &Ctx) -> Result<(), RemoteError> {
        match call {
            Call::Bytes(len) => {
                for chunk in pattern(len).chunks(64 * 1024) {
                    out.write(chunk).await.map_err(send_error)?;
                    self.written.fetch_add(chunk.len(), Ordering::SeqCst);
                }
                Ok(())
            }
            Call::Fill(len) => {
                let mut left = len;
                while left > 0 {
                    let n = left.min(FILL.len());
                    out.write(&FILL[..n]).await.map_err(send_error)?;
                    left -= n;
                }
                Ok(())
            }
            _ => Err(RemoteError::new("not_bytes", "ask for Bytes or Fill")),
        }
    }
}
