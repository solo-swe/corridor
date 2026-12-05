//! The chat's remote side as a library endpoint: corridor's bridge loads `~/.local/lib/libchat.so` once per
//! connection and calls it for each stream. It keeps no process running; the messages wait in files in the remote's
//! home, which the person on the remote reads and writes with `chat-lib say`. See `examples/chat-lib/README.md`.

#[path = "../../chat/files.rs"]
mod files;
#[path = "../../chat/link.rs"]
#[allow(dead_code, reason = "shared with the chat examples' clients")]
mod link;
#[path = "../../chat-lib/protocol.rs"]
#[allow(dead_code, reason = "shared with the chat example's client")]
mod protocol;

use std::path::PathBuf;

use corridor::RemoteError;
use corridor::remote::{Ctx, EventSink, Handle};

use crate::link::{Call, ListenRequest};
use crate::protocol::ChatLib;

/// The handler, in the bridge's process: the SSH user's, with their home.
struct Talk {
    home: PathBuf,
}

impl Talk {
    fn new() -> Self {
        Self {
            home: std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from),
        }
    }
}

fn failed(error: &std::io::Error) -> RemoteError {
    RemoteError::new("chat_failed", error.to_string())
}

impl Handle<ChatLib> for Talk {
    #[allow(
        clippy::unused_async_trait_impl,
        reason = "written as an app writes a handler"
    )]
    async fn call(&self, call: Call, _ctx: &Ctx) -> Result<(), RemoteError> {
        let Call::Send(text) = call;
        files::append(&files::inbox(&self.home), &text).map_err(|error| failed(&error))
    }

    async fn subscribe(
        &self,
        _listen: ListenRequest,
        events: EventSink<String>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let mut outbox =
            files::Follower::new(&files::outbox(&self.home)).map_err(|error| failed(&error))?;
        loop {
            let message = outbox.next().await.map_err(|error| failed(&error))?;
            if events.send(message).await.is_err() {
                // The client is gone.
                return Ok(());
            }
        }
    }
}

corridor::remote::export!(ChatLib, Talk::new());
