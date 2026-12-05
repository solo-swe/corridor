//! The chat, its remote side a shared library: shared by the client (`main.rs`) and the library
//! (`../chat-library`).

use crate::link;

/// Where the library is in the remote's home, as the endpoint names it.
pub const LIBRARY: &str = ".local/lib/libchat.so";

/// The chat, its remote side the library `~/.local/lib/libchat.so`, which corridor's bridge loads.
pub struct ChatLib;

impl corridor::Protocol for ChatLib {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint = corridor::Endpoint::library("~/.local/lib/libchat.so");
    type Call = link::Call;
    type Reply = ();
    type Subscribe = link::ListenRequest;
    type Event = String;
}
