//! The connection's states (the design's §7.1), which the app watches.

use tokio::time::Instant;

use super::Error;
use crate::wire::messages::Host;

/// Where the connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Starting the host program, and waiting for its HELLO.
    Connecting,
    /// Uploading the host program: `sent` of `total` bytes.
    Installing {
        /// Bytes uploaded so far.
        sent: u64,
        /// The host program's size.
        total: u64,
    },
    /// Waiting for the user to approve the login at `url` (Tailscale's check mode). It never times out on corridor's
    /// side.
    AwaitingApproval {
        /// The `https:` URL to open for the user.
        url: String,
    },
    /// Connected to the host program on the machine described.
    Connected(HostInfo),
    /// The link was lost; the next attempt starts at `at`, unless [`retry`](super::Client::retry) starts it sooner.
    Reconnecting {
        /// The attempt that comes next, from 1.
        attempt: u32,
        /// When it starts.
        at: Instant,
    },
    /// Not connected, because the app said so; [`retry`](super::Client::retry) connects again.
    Offline,
    /// Stopped by something only the user can fix. corridor never retries on its own: the app calls
    /// [`retry`](super::Client::retry) once the user has acted.
    Failed(Error),
}

/// The machine the host program runs on, from its HELLO. Data from the remote, to show.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostInfo {
    /// The host program's release.
    pub release: String,
    /// Its operating system, as Rust names it (`linux`, `macos`).
    pub os: String,
    /// Its CPU, as Rust names it (`x86_64`, `aarch64`).
    pub cpu: String,
    /// The machine's host name.
    pub hostname: String,
    /// The user it runs as.
    pub user: String,
    /// That user's home folder.
    pub home: String,
}

impl From<Host> for HostInfo {
    fn from(host: Host) -> Self {
        Self {
            release: host.version.into(),
            os: host.os,
            cpu: host.cpu,
            hostname: host.hostname,
            user: host.user,
            home: host.home,
        }
    }
}
