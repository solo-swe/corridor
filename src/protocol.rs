//! The protocol: the one type an app's client and remote side share (the design's §3.1).

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Endpoint;
use crate::names::AppName;
use crate::wire::messages::App;

/// What an app exchanges with its remote side, and where that side listens. An app implements it once, on a type in a
/// crate that both its client and its remote side depend on, so both agree.
///
/// ```
/// use serde::{Deserialize, Serialize};
///
/// pub struct NotesLink;
///
/// impl corridor::Protocol for NotesLink {
///     const NAME: &'static str = "notes";
///     const VERSION: u32 = 1;
///     const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/.local/share/notes/notes.sock");
///     type Call = Call;
///     type Reply = Reply;
///     type Subscribe = Watch;
///     type Event = Change;
/// }
///
/// #[derive(Serialize, Deserialize)]
/// pub enum Call { Notebooks }
/// #[derive(Serialize, Deserialize)]
/// pub enum Reply { Notebooks(Vec<String>) }
/// #[derive(Serialize, Deserialize)]
/// pub enum Watch { Notebook { notebook: String } }
/// #[derive(Serialize, Deserialize)]
/// pub enum Change { NoteChanged { id: String } }
/// ```
pub trait Protocol: Send + Sync + 'static {
    /// The app's name, checked in the HELLO, and naming corridor's known-hosts file for it. It must match
    /// `^[a-z0-9][a-z0-9.-]{0,63}$`.
    const NAME: &'static str;
    /// The app's own protocol version, checked in the HELLO against the other side's [`COMPATIBLE`](Self::COMPATIBLE).
    const VERSION: u32;
    /// The oldest version of the *other* side this one still works with, at most [`VERSION`](Self::VERSION); a
    /// protocol whose `COMPATIBLE` is above its `VERSION` is refused, as a bad `NAME` is. Left out, it is `VERSION`:
    /// exact versions only.
    ///
    /// A client (version *c*, compatible *c′*) and a remote side (*r*, *r′*) work together when *r* ≥ *c′* and
    /// *c* ≥ *r′*; otherwise the [`Fix`] names the one side to update.
    const COMPATIBLE: u32 = Self::VERSION;
    /// Where corridor's bridge reaches the app's remote side on the remote machine.
    const ENDPOINT: Endpoint;

    /// A request with one answer; also the request of a bytes stream.
    type Call: Serialize + DeserializeOwned + Send + 'static;
    /// A call's answer.
    type Reply: Serialize + DeserializeOwned + Send + 'static;
    /// A request for a stream of events.
    type Subscribe: Serialize + DeserializeOwned + Send + 'static;
    /// One event of a subscription.
    type Event: Serialize + DeserializeOwned + Send + 'static;
}

/// Which side the user updates when the two sides' versions don't work together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fix {
    /// Update this app: the client is too old for the remote side.
    UpdateClient,
    /// Update the app on the remote: the remote side is too old for this client.
    UpdateRemote,
}

impl std::fmt::Display for Fix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UpdateClient => "update this app",
            Self::UpdateRemote => "update the app on the remote",
        })
    }
}

/// The two versions a mismatch is between, to show the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Versions {
    /// The app's own protocol versions: its [`Protocol::VERSION`] on each side.
    App {
        /// The client's.
        client: u32,
        /// The remote side's.
        remote: u32,
    },
    /// corridor's: the two wire versions, or for a library endpoint the two ABI versions (the bridge's and the
    /// library's).
    Corridor {
        /// The client's side.
        client: u32,
        /// The remote side's.
        remote: u32,
    },
}

/// One side's versions: its own, and the oldest of the other side's it works with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the HELLO checks apply the rule next (COR-36, COR-37)"
    )
)]
pub(crate) struct Range {
    pub(crate) version: u32,
    pub(crate) compatible: u32,
}

/// The rule, the same on both sides (the design's §3.1): `client` and `remote` work together when each side's
/// version is at least the oldest the other works with. Otherwise the side that is too old is the one to update; both
/// can't be, since that would need `remote.version < client.compatible ≤ client.version < remote.compatible ≤
/// remote.version`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the HELLO checks apply the rule next (COR-36, COR-37)"
    )
)]
pub(crate) fn agree(client: Range, remote: Range) -> Result<(), Fix> {
    if remote.version < client.compatible {
        Err(Fix::UpdateRemote)
    } else if client.version < remote.compatible {
        Err(Fix::UpdateClient)
    } else {
        Ok(())
    }
}

/// `P`'s app as the HELLO names it, or why the protocol is refused: a `NAME` outside its pattern, or a `COMPATIBLE`
/// above its `VERSION`.
pub(crate) fn app<P: Protocol>() -> Result<App, String> {
    let name = AppName::new(P::NAME).map_err(|error| format!("the protocol's {error}"))?;
    if P::COMPATIBLE > P::VERSION {
        return Err(format!(
            "the protocol's COMPATIBLE ({}) is above its VERSION ({})",
            P::COMPATIBLE,
            P::VERSION
        ));
    }
    Ok(App {
        name,
        version: P::VERSION,
        compatible: P::COMPATIBLE,
    })
}

#[cfg(test)]
mod tests;
