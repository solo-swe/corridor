//! The suite's protocol and its handler: the endpoint the scenarios talk to, through corridor's bridge.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corridor::remote::{ByteSink, Ctx, EventSink, Handle};
use corridor::{Endpoint, Protocol, RemoteError};
use serde::{Deserialize, Serialize};

/// Where the suite's endpoint listens, in the remote's home.
const ENDPOINT: Endpoint = Endpoint::unix("~/notes.sock");

/// A message's largest payload on the wire.
pub const MAX_MSG: usize = 4 * 1024 * 1024;

/// A bytes stream's flow-control window.
pub const WINDOW: usize = 1024 * 1024;

pub struct Notes;

impl Protocol for Notes {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app at a later protocol version, which works only with version 2 and up.
pub struct NotesV2;

impl Protocol for NotesV2 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 2;
    const ENDPOINT: Endpoint = ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app at version 2, which still works with version 1.
pub struct NotesV2From1;

impl Protocol for NotesV2From1 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 2;
    const COMPATIBLE: u32 = 1;
    const ENDPOINT: Endpoint = ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app, but expecting events of another type than its remote side sends: a client that breaks the protocol.
pub struct NotesTextEvents;

impl Protocol for NotesTextEvents {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = String;
}

/// The same app, its endpoint a library in the remote's home: what the scenarios' bridge loads there is decided by
/// the file's contents (`fixture::open_library`).
pub struct NotesLibrary;

impl Protocol for NotesLibrary {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::library("~/libnotes.so");
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The loopback TCP port of [`NotesTcp`]'s endpoint: below every system's range of ephemeral ports, so an outgoing
/// connection never holds it.
pub const TCP_PORT: u16 = 28_473;

/// The same app, its endpoint a loopback TCP port.
pub struct NotesTcp;

impl Protocol for NotesTcp {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::tcp(TCP_PORT);
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app, its endpoint a command in the remote's home, [`COMMAND_SCRIPT`].
pub struct NotesCommand;

impl Protocol for NotesCommand {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::command(&["~/notes-command", "--v1"]);
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// The same app, its endpoint a command nobody installed.
pub struct NotesNoCommand;

impl Protocol for NotesNoCommand {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::command(&["~/no-such-command"]);
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// [`NotesCommand`]'s command, a shell script: its first argument is `--v1`, its last the stream's kind, and the request
/// is on its standard input.
pub const COMMAND_SCRIPT: &str = r#"#!/bin/sh
kind="$2"
request=$(cat)
case "$kind:$request" in
'call:{"Echo":'*)
    printf '%s\n' "$request" | sed 's/^{"Echo":\(.*\)}$/\1/' ;;
'call:"Fail"')
    echo 'some noise' >&2
    echo '{"code":"nope","message":"it failed","retryable":true}' >&2
    exit 3 ;;
'call:{"Big":'*)
    echo 'plain words' >&2
    exit 2 ;;
'call:"Written"')
    echo 'not json' ;;
'call:"Hang"')
    sleep 60 &
    pid=$!
    trap 'kill $pid; echo terminated > "$HOME/terminated"; exit 143' TERM
    wait $pid ;;
'subscribe:{"Count":'*)
    n=$(printf '%s' "$request" | sed 's/[^0-9]//g')
    i=0
    while [ "$i" -lt "$n" ]; do echo "$i"; i=$((i + 1)); done ;;
'subscribe:"Forever"')
    echo 0
    echo 'not json' ;;
'bytes:{"Fill":'*)
    n=$(printf '%s' "$request" | sed 's/[^0-9]//g')
    head -c "$n" /dev/zero | tr '\0' '\7' ;;
*)
    echo "unknown request: $kind $request" >&2
    exit 1 ;;
esac
"#;

/// Another app, whose endpoint is where `notes` listens.
pub struct Jots;

impl Protocol for Jots {
    const NAME: &'static str = "jots";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// Another app, whose endpoint is the TCP port `notes` listens on.
pub struct JotsTcp;

impl Protocol for JotsTcp {
    const NAME: &'static str = "jots";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::tcp(TCP_PORT);
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// Another app, whose endpoint is the library `notes` loads.
pub struct JotsLibrary;

impl Protocol for JotsLibrary {
    const NAME: &'static str = "jots";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = NotesLibrary::ENDPOINT;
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
    /// How many bytes the bytes streams have written so far.
    Written,
    Bytes(usize),
    /// The client's version, as the remote side's handler sees it (`Ctx::client_version`), in `Debug` form.
    ClientVersion,
    /// A bytes stream of this many bytes, one 128 KiB piece (a whole `DATA` frame) repeated: costs the endpoint nothing
    /// to make, for the benchmarks.
    Fill(usize),
}

/// The piece a [`Call::Fill`] stream repeats.
static FILL: [u8; 128 * 1024] = [7; 128 * 1024];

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

fn send_error(error: corridor::remote::SendError) -> RemoteError {
    RemoteError::new("send", error.to_string())
}

impl<P> Handle<P> for Handler
where
    P: Protocol<Call = Call, Reply = String, Subscribe = Watch, Event = u32>,
{
    async fn call(&self, call: Call, ctx: &Ctx) -> Result<String, RemoteError> {
        match call {
            Call::Echo(text) => Ok(text),
            Call::ClientVersion => Ok(format!("{:?}", ctx.client_version())),
            Call::Fail => Err(RemoteError::new("nope", "it failed").retryable()),
            Call::Big(len) => Ok("x".repeat(len)),
            Call::Sleep(ms) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok("slept".into())
            }
            Call::Hang => std::future::pending().await,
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
