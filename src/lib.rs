//! corridor: a Rust library for an app to reach its remote side over SSH.
//!
//! **This is a placeholder release (0.0.0)** that holds the crate's name. The library is designed in
//! [`docs/design.md`](https://github.com/solo-swe/corridor/blob/main/docs/design.md) and arrives in 0.1.0: one SSH
//! connection per machine carrying many streams (calls, subscriptions, bytes), a host program the library installs
//! and versions on the remote, plain SSH and Tailscale routes, and reconnecting.

mod client;
pub mod host;
mod names;
mod protocol;
mod remote_error;
#[cfg(all(test, unix))]
mod testing;
mod transport;
mod wire;

pub use client::{
    Builder, ByteStream, Client, Error, HostInfo, HostProgram, State, Subscription, Target, Update,
};
pub use protocol::Protocol;
pub use remote_error::RemoteError;
