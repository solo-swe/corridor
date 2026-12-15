//! corridor: a Rust library for an app to reach its remote side over SSH.
//!
//! One SSH connection per machine carrying many streams (calls, subscriptions, bytes), a bridge of corridor's own
//! that it installs and versions on the remote, the system's `ssh` or, with the `direct-ssh` feature, its own SSH
//! client (a Tailscale SSH host reached like any other, its approval included), and reconnecting. The design is in
//! [`docs/design.md`](https://github.com/solo-swe/corridor/blob/main/docs/design.md).
//!
//! An app writes its [`Protocol`], with the [`Endpoint`] where its remote side listens; its remote side, with
//! [`remote::serve`]; and its client, with [`Client`]. The bridge between them is corridor's.

mod abi;
mod bridge;
mod client;
mod endpoint;
mod names;
mod protocol;
pub mod remote;
mod remote_error;
#[cfg(test)]
mod testing;
mod transport;
mod wire;

#[cfg(feature = "direct-ssh")]
pub use client::DirectTarget;
pub use client::{
    BuildSource, ByteStream, Client, Error, HostInfo, LinkLoss, State, Subscription, Target, Update,
};
pub use endpoint::Endpoint;
pub use protocol::{Fix, Protocol, Versions};
pub use remote_error::RemoteError;
#[cfg(feature = "direct-ssh")]
pub use transport::direct::{SshKey, SshKeyError};

/// Not part of corridor's API: the `corridor-bridge` program's `main` and its library loader's interface, what
/// `remote::export!` expands to, and what corridor's own tests use to run the bridge from their build. They may change
/// in any release.
#[doc(hidden)]
pub mod __private {
    use std::path::PathBuf;
    use std::process::ExitCode;

    /// corridor's C ABI, between the bridge and a library endpoint.
    pub mod abi {
        pub use crate::abi::*;
    }
    pub use crate::bridge::library::{Item, Library, LibraryStream, Opener, OtherAbi, StreamKind};

    /// What `remote::export!` expands to.
    pub mod export {
        pub use crate::abi::VERSION as ABI_VERSION;
        pub use crate::remote::export::{Serve, Stream, exported, into_raw};
    }

    /// The bridge's `main`, which reaches no library endpoint.
    #[must_use]
    pub fn bridge_main() -> ExitCode {
        crate::bridge::main(None)
    }

    /// The bridge's `main`, which loads library endpoints with `opener`: the `corridor-bridge` program's.
    #[must_use]
    pub fn bridge_main_with(opener: Opener) -> ExitCode {
        crate::bridge::main(Some(opener))
    }

    /// This machine through a bridge that runs in this process, with no SSH and no program: its home is `home`, and
    /// it loads library endpoints with `opener`. For the bridge program's tests.
    #[must_use]
    pub fn in_memory_target(home: impl Into<PathBuf>, opener: Option<Opener>) -> crate::Target {
        crate::client::in_memory_target(home.into(), opener)
    }

    /// corridor's version, which names the installed bridge.
    pub const BRIDGE_VERSION: &str = crate::bridge::VERSION;

    /// Sets a Unix socket's buffers as the bridge and `remote::serve` set an endpoint socket's, for the benchmarks'
    /// baseline over the same route.
    #[cfg(unix)]
    pub fn widen_socket_buffers(socket: &impl std::os::fd::AsFd) {
        crate::endpoint::widen_buffers(socket);
    }
}
