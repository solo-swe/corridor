//! The transport (the design's §4): one duplex byte stream to a command on the remote. The system's `ssh` is one
//! transport; [`local::Local`], with no SSH, is another.

#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the client half opens transports, from COR-5")
)]

pub(crate) mod local;

use std::future::Future;
use std::io;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite};

/// How a command on the remote exited: its code, or `None` when a signal ended it.
pub(crate) type Exit = Pin<Box<dyn Future<Output = io::Result<Option<i32>>> + Send>>;

/// A command running on the remote: its standard input, output and error, and its exit. Dropping it ends the
/// command.
pub(crate) struct Channel {
    pub(crate) input: Box<dyn AsyncWrite + Send + Unpin>,
    pub(crate) output: Box<dyn AsyncRead + Send + Unpin>,
    pub(crate) errors: Box<dyn AsyncRead + Send + Unpin>,
    pub(crate) exit: Exit,
}

/// Runs a command on the remote. The command is one of corridor's fixed command lines, which the remote's POSIX `sh`
/// runs, as `sshd` does.
pub(crate) trait Transport: Send + Sync {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send;
}
