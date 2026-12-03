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
    Bridge, Builder, ByteStream, Client, Error, HostInfo, State, Subscription, Target, Update,
};
pub use endpoint::Endpoint;
pub use protocol::Protocol;
pub use remote_error::RemoteError;

/// Not part of corridor's API: the `corridor-bridge` program's `main`, and the hooks corridor's own tests and examples
/// use to run the bridge from their build. They may change in any release.
#[doc(hidden)]
pub mod __private {
    use std::path::Path;
    use std::process::ExitCode;

    /// The bridge's `main`.
    #[must_use]
    pub fn bridge_main() -> ExitCode {
        crate::bridge::main()
    }

    /// Puts `program` where a client of this corridor version starts the bridge, in the home folder `home`.
    ///
    /// # Errors
    ///
    /// The file system's.
    pub fn put_bridge(home: &Path, program: &Path) -> std::io::Result<()> {
        crate::bridge::put(home, program)
    }

    /// corridor's version, which names the installed bridge.
    pub const BRIDGE_VERSION: &str = crate::bridge::VERSION;
}
