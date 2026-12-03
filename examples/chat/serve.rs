//! `chat serve`: the chat's remote side, run by the person on the remote machine in a terminal of their own. It serves
//! the chat's protocol on its endpoint, a Unix socket in the app's folder, where corridor's bridge reaches it: it
//! prints the messages that come, answers each, and sends what the person types to every listening client.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use corridor::RemoteError;
use corridor::remote::{Ctx, EventSink, Handle};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::broadcast;

use crate::link::{Call, ChatLink, Listen};

pub fn run(local: bool) -> ExitCode {
    let home = if local {
        crate::link::local_home()
    } else {
        std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
    };
    let served = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .and_then(|runtime| runtime.block_on(serve(&crate::link::socket(&home))));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat serve: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(socket: &Path) -> io::Result<()> {
    let folder = socket
        .parent()
        .ok_or_else(|| io::Error::other("the socket has no folder"))?;
    fs::create_dir_all(folder)?;
    // Only this user may reach the socket: its folder is theirs alone.
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    // A socket left by an earlier run that ended without cleaning up.
    let _ = fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    println!(
        "serving on {}; type to send, Ctrl-D to stop",
        socket.display()
    );

    let (typed, _) = broadcast::channel(64);
    let chat = Chat {
        typed: typed.clone(),
    };
    let serving = tokio::spawn(corridor::remote::serve::<ChatLink, _>(listener, chat));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if typed.send(line).is_err() {
            println!("(no one is listening)");
        }
    }
    serving.abort();
    fs::remove_file(socket)
}

/// The handler: each client's calls and subscriptions, on its own connection.
struct Chat {
    /// What the person types, for every listening client.
    typed: broadcast::Sender<String>,
}

impl Handle<ChatLink> for Chat {
    fn call(&self, call: Call, _ctx: &Ctx) -> impl Future<Output = Result<(), RemoteError>> {
        let Call::Send(text) = call;
        println!("them: {text}");
        std::future::ready(Ok(()))
    }

    async fn subscribe(
        &self,
        _listen: Listen,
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
