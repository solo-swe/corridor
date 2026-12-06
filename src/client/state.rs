//! The connection's states (the design's §7.1), which the app watches.

use tokio::time::Instant;

use super::Error;
use crate::wire::messages::Host;

/// Where the connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Starting the bridge, and waiting for its HELLO.
    Connecting,
    /// Installing the bridge, from the source of builds being tried; an upload's progress is `sent` of `total` bytes.
    Installing {
        /// Where the build being installed comes from. A source that fails gives way to the next, which shows as a
        /// new `Installing`.
        from: BuildSource,
        /// The attempt at fetching the build from that source, from 1 to [`State::INSTALL_ATTEMPTS`]: a download
        /// that fails is tried again; a build the client carries is always on its first.
        attempt: u32,
        /// Bytes uploaded so far: 0 for a build the remote downloads, which the client can't follow.
        sent: u64,
        /// The build's size: 0 for a build the remote downloads, whose size the client doesn't know.
        total: u64,
    },
    /// Waiting for the user to approve the login at `url` (a Tailscale SSH host's check mode, over either SSH
    /// transport). It never times out on corridor's side, and the server holds the login as long as it likes.
    AwaitingApproval {
        /// The `https:` URL to open for the user.
        url: String,
    },
    /// Connected to the bridge on the machine described.
    Connected(HostInfo),
    /// The link was lost, or the last attempt failed; the next attempt starts at `at`, unless
    /// [`retry`](super::Client::retry) starts it sooner.
    Reconnecting {
        /// The attempt that comes next, from 1.
        attempt: u32,
        /// When it starts.
        at: Instant,
        /// Why the link was lost or the last attempt failed, in words to show: what the transport said ("the server
        /// didn't answer in time", `ssh`'s last line), or what corridor found ("the bridge stopped answering").
        why: String,
    },
    /// Not connected, because the app said so; [`retry`](super::Client::retry) connects again.
    Offline,
    /// Stopped by something only the user can fix. corridor never retries on its own: the app calls
    /// [`retry`](super::Client::retry) once the user has acted.
    Failed(Error),
}

impl State {
    /// How many times a download of the bridge is tried before its source gives way to the next.
    pub const INSTALL_ATTEMPTS: u32 = 3;
}

/// Where the bridge being installed comes from (the design's §6.1), tried in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildSource {
    /// A build the client carries, uploaded over the connection.
    Embedded,
    /// Downloaded by the remote itself from corridor's release, with `curl` or `wget`.
    DownloadedByRemote,
    /// Downloaded by the client from corridor's release, with the system's `curl`, or taken from its cache, then
    /// uploaded.
    DownloadedByClient,
}

/// The machine the bridge runs on, from its HELLO. Data from the remote, to show.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostInfo {
    /// The version of corridor the bridge was built from.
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
    /// The remote side's [`VERSION`](crate::Protocol::VERSION), within the range this app works with: for an app
    /// that adapts what it asks to an older remote side.
    pub app_version: u32,
}

impl HostInfo {
    pub(crate) fn new(host: Host, app_version: u32) -> Self {
        Self {
            release: host.version.into(),
            os: host.os,
            cpu: host.cpu,
            hostname: host.hostname,
            user: host.user,
            home: host.home,
            app_version,
        }
    }
}
