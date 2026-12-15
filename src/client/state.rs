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
    /// The bridge runs on the remote (its preamble came: the login and the start went through) and is reaching the
    /// app's remote side, the endpoint, for its answer. The bridge waits 15 s for it, then says so
    /// ([`LinkLoss::NoAnswer`]); [`go_offline`](super::Client::go_offline) stops the wait sooner.
    WaitingForRemoteSide,
    /// Connected to the bridge on the machine described.
    Connected(HostInfo),
    /// The link was lost, or the last attempt failed; the next attempt starts at `at`, unless
    /// [`retry`](super::Client::retry) starts it sooner.
    Reconnecting {
        /// The attempt that comes next, from 1.
        attempt: u32,
        /// When it starts.
        at: Instant,
        /// Why the link was lost or the last attempt failed: the network, the bridge or the app's remote side. Its
        /// `Display` is the words to show.
        why: LinkLoss,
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

/// Why the link was lost, or an attempt failed, before corridor tries again (the design's §7.1): what an app tells
/// apart to say which side to look at. `Display` gives the words to show.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkLoss {
    /// The connection to the machine couldn't be made, or was lost: the transport's words ("the server didn't answer
    /// in time"), or `ssh`'s last line.
    Network(String),
    /// The bridge sent nothing, not even an answer to a ping, within the keep-alive deadline: the network may be
    /// gone without the transport noticing, or the bridge stuck.
    BridgeSilent,
    /// The bridge ended other than by its endpoint closing: crashed, killed, or exited before its HELLO. `code` is
    /// its exit code (`None`: killed by a signal, or not known); `why` the words to show, its last line on standard
    /// error when it wrote one.
    BridgeEnded {
        /// The bridge's exit code, when known and it wasn't killed by a signal.
        code: Option<i32>,
        /// What it or its start command said, or how it exited.
        why: String,
    },
    /// The bridge broke the wire's rules after its HELLO: what it did.
    BridgeMisbehaved(String),
    /// The app's remote side closed the connection after the HELLO: its server stopped or restarted, and the bridge
    /// ended with it.
    RemoteSideClosed,
    /// The bridge couldn't reach the app's remote side (`Error::EndpointUnavailable`): nothing answers at the
    /// endpoint, or it closed before its HELLO. The words name the endpoint.
    EndpointUnavailable(String),
    /// The endpoint took the bridge's connection and sent no HELLO in time (15 s): an app's remote side that is stuck
    /// or busy, or something that isn't corridor and waits for what it expects. The words say what came, if anything.
    NoAnswer(String),
}

impl std::fmt::Display for LinkLoss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(why)
            | Self::BridgeEnded { why, .. }
            | Self::BridgeMisbehaved(why)
            | Self::EndpointUnavailable(why)
            | Self::NoAnswer(why) => f.write_str(why),
            Self::BridgeSilent => f.write_str("the bridge stopped answering"),
            Self::RemoteSideClosed => f.write_str("the app's remote side closed the connection"),
        }
    }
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
