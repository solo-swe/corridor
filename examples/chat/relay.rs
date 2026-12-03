//! The bridge: started by corridor on the remote as `chat corridor`, it relays each call and subscription to
//! `chat serve` over its Unix socket.
//!
//! The socket speaks lines: `SEND <text>` is answered with `ACK`, and `LISTEN` is answered with each message the
//! person types, one per line.

use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use corridor::RemoteError;
use corridor::bridge::{Ctx, EventSink, Handle};

use crate::link::{Call, ChatLink, Listen};

pub struct Relay {
    socket: PathBuf,
}

impl Relay {
    /// The relay to `chat serve` in this user's home.
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self {
            socket: crate::link::socket(&home),
        }
    }
}

/// Retryable: the person may start `chat serve` at any time.
fn nobody() -> RemoteError {
    RemoteError::new("nobody", "no one is on the other side").retryable()
}

fn connect(socket: &Path) -> Result<UnixStream, RemoteError> {
    UnixStream::connect(socket).map_err(|_| nobody())
}

impl Handle<ChatLink> for Relay {
    async fn call(&self, call: Call, _ctx: &Ctx) -> Result<(), RemoteError> {
        let Call::Send(text) = call;
        let socket = self.socket.clone();
        // A blocking socket, so off the runtime's thread.
        tokio::task::spawn_blocking(move || {
            let mut stream = connect(&socket)?;
            writeln!(stream, "SEND {}", text.replace('\n', " ")).map_err(|_| nobody())?;
            let mut answer = String::new();
            BufReader::new(stream)
                .read_line(&mut answer)
                .map_err(|_| nobody())?;
            if answer == "ACK\n" {
                Ok(())
            } else {
                Err(nobody())
            }
        })
        .await
        .map_err(|_| RemoteError::new("relay", "the relay stopped"))?
    }

    async fn subscribe(
        &self,
        _listen: Listen,
        events: EventSink<String>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        // Connecting to a local socket and writing one line don't wait on anyone, so they run here.
        let mut stream = connect(&self.socket)?;
        stream.write_all(b"LISTEN\n").map_err(|_| nobody())?;
        let closer = Closer(stream.try_clone().map_err(|_| nobody())?);
        let (lines_tx, mut lines) = tokio::sync::mpsc::channel(16);
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                if lines_tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
        while let Some(line) = lines.recv().await {
            events
                .send(line)
                .await
                .map_err(|error| RemoteError::new("send", error.to_string()))?;
        }
        drop(closer);
        Err(RemoteError::new("left", "the other side left").retryable())
    }
}

/// Shuts the socket down when the subscription ends, however it ends, so the thread reading it stops too.
struct Closer(UnixStream);

impl Drop for Closer {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}
