//! corridor: a Rust library for an app to reach its remote side over SSH.
//!
//! **This is a placeholder release (0.0.0)** that holds the crate's name. The library is designed in
//! [`docs/design.md`](https://github.com/solo-swe/corridor/blob/main/docs/design.md) and arrives in 0.1.0: one SSH
//! connection per machine carrying many streams (calls, subscriptions, bytes), a bridge of corridor's own that it
//! installs and versions on the remote, plain SSH and Tailscale routes, and reconnecting.
//!
//! An app writes its [`Protocol`], with the [`Endpoint`] where its remote side listens; its remote side, with
//! [`remote::serve`]; and its client, with [`Client`]. The bridge between them is corridor's.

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

pub use client::{
    BuildSource, ByteStream, Client, Error, HostInfo, State, Subscription, Target, Update,
};
pub use endpoint::Endpoint;
pub use protocol::Protocol;
pub use remote_error::RemoteError;

/// Not part of corridor's API: the `corridor-bridge` program's `main`, and what corridor's own tests use to run the
/// bridge from their build. They may change in any release.
#[doc(hidden)]
pub mod __private {
    use std::process::ExitCode;

    /// The bridge's `main`.
    #[must_use]
    pub fn bridge_main() -> ExitCode {
        crate::bridge::main()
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
