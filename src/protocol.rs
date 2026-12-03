//! The protocol: the one type an app's client and remote side share (the design's §3.1).

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Endpoint;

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
    /// The app's own protocol version, checked in the HELLO: a client and a remote side with different versions
    /// don't talk.
    const VERSION: u32;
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
