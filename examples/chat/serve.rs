//! `serve`: the chat's remote side, run by the person on the remote machine in a terminal of their own, for the
//! endpoints that keep a process running (a Unix socket, a TCP port). It serves the chat's protocol where corridor's
//! bridge reaches it: it prints the messages that come, answers each, and sends what the person types to every
//! listening client.

use std::io;
use std::process::ExitCode;

use corridor::RemoteError;
use corridor::remote::{Ctx, EventSink, Handle, Listener};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::broadcast;

use crate::link::{Call, Chat, ListenRequest};

/// Runs `serve` to its end, on a runtime of its own.
pub fn run(serve: impl Future<Output = io::Result<()>>) -> ExitCode {
    let served = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .and_then(|runtime| runtime.block_on(serve));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat serve: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Serves the protocol `P` on `listener`, `place` saying where, until the person ends their input.
pub async fn serve<P: Chat>(listener: impl Listener + 'static, place: &str) -> io::Result<()> {
    println!("serving on {place}; type to send, Ctrl-D to stop");
    let (typed, _) = broadcast::channel(64);
    let talk = Talk {
        typed: typed.clone(),
    };
    let serving = tokio::spawn(corridor::remote::serve::<P, _>(listener, talk));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if typed.send(line).is_err() {
            println!("(no one is listening)");
        }
    }
    serving.abort();
    Ok(())
}

/// The handler: each client's calls and subscriptions, on its own connection.
struct Talk {
    /// What the person types, for every listening client.
    typed: broadcast::Sender<String>,
}

impl<P: Chat> Handle<P> for Talk {
    fn call(&self, call: Call, _ctx: &Ctx) -> impl Future<Output = Result<(), RemoteError>> {
        let Call::Send(text) = call;
        println!("them: {text}");
        std::future::ready(Ok(()))
    }

    async fn subscribe(
        &self,
        _listen: ListenRequest,
        events: EventSink<String>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let mut typed = self.typed.subscribe();
        loop {
            match typed.recv().await {
                Ok(line) => events
                    .send(line)
                    .await
                    .map_err(|error| RemoteError::new("send", error.to_string()))?,
                // Lines typed faster than this client took them: it misses those.
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(RemoteError::new("left", "the other side left").retryable());
                }
            }
        }
    }
}
