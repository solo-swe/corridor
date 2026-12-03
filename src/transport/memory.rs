//! `InMemory`: the remote is this machine and the bridge runs in this process, its relay on a task joined to the
//! client by an in-memory pipe. No SSH, no shell and no program: the bridge program's tests use it to reach a library
//! endpoint through the program's own loader.

use std::future::Future;
use std::io;
use std::path::PathBuf;

use super::{Channel, Transport};
use crate::bridge::library::Opener;
use crate::bridge::{process, relay};

/// The pipe's buffer, each way.
const PIPE: usize = 256 * 1024;

/// Runs the bridge's relay in this process for each connection, with `home` as its home folder.
#[derive(Debug, Clone)]
pub(crate) struct InMemory {
    home: PathBuf,
    opener: Option<Opener>,
}

impl InMemory {
    pub(crate) fn new(home: PathBuf, opener: Option<Opener>) -> Self {
        Self { home, opener }
    }
}

impl Transport for InMemory {
    /// Starts a relay, whatever the command: the start command is the only one a client opens to a bridge that is
    /// always there.
    fn open(&self, _command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        let (home, opener) = (self.home.clone(), self.opener);
        async move {
            let (client, bridge) = tokio::io::duplex(PIPE);
            let (from_client, to_client) = tokio::io::split(bridge);
            let relayed = tokio::spawn(relay::relay(
                from_client,
                to_client,
                process::host_info(),
                move |endpoint| process::connect(endpoint, Some(home), opener),
            ));
            let (output, input) = tokio::io::split(client);
            Ok(Channel {
                input: Box::new(input),
                output: Box::new(output),
                errors: Box::new(tokio::io::empty()),
                exit: Box::pin(async move {
                    let relayed = relayed.await.map_err(io::Error::other)?;
                    Ok(Some(i32::from(process::exit_code(relayed))))
                }),
            })
        }
    }
}
