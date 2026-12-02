//! The protocol: the one type an app's client and host program share (the design's §3.1).

use serde::Serialize;
use serde::de::DeserializeOwned;

/// What an app exchanges with its remote side. An app implements it once, on a type in a crate that both its client
/// and its host program depend on, so both sides of one release agree.
///
/// ```
/// use serde::{Deserialize, Serialize};
///
/// pub struct NotesLink;
///
/// impl corridor::Protocol for NotesLink {
///     const NAME: &'static str = "notes";
///     const VERSION: u32 = 1;
///     const RELEASE: &'static str = "1.4.0";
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
    /// Names the host program, its file and its folder on the remote, and is checked in the HELLO. It must match
    /// `^[a-z0-9][a-z0-9.-]{0,63}$`.
    const NAME: &'static str;
    /// The app's own protocol version, checked in the HELLO: a client and a host program with different versions
    /// don't talk.
    const VERSION: u32;
    /// The app's release, which the host program's file name carries (`<NAME>-<RELEASE>`) and which the client
    /// starts. Usually `env!("CARGO_PKG_VERSION")` of the shared crate. It must match `^[a-z0-9][a-z0-9.-]{0,63}$`.
    const RELEASE: &'static str;

    /// A request with one answer; also the request of a bytes stream.
    type Call: Serialize + DeserializeOwned + Send + 'static;
    /// A call's answer.
    type Reply: Serialize + DeserializeOwned + Send + 'static;
    /// A request for a stream of events.
    type Subscribe: Serialize + DeserializeOwned + Send + 'static;
    /// One event of a subscription.
    type Event: Serialize + DeserializeOwned + Send + 'static;
}
