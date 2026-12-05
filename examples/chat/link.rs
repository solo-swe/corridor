//! What the client and the chat's remote side say to each other: the same for every endpoint kind. Each example's
//! protocol type adds only where its remote side is (its `ENDPOINT`).

use serde::{Deserialize, Serialize};

/// A chat protocol: any protocol with these messages, whatever its endpoint.
pub trait Chat:
    corridor::Protocol<Call = Call, Reply = (), Subscribe = ListenRequest, Event = String>
{
}

impl<P> Chat for P where
    P: corridor::Protocol<Call = Call, Reply = (), Subscribe = ListenRequest, Event = String>
{
}

/// The chat's name and version, the same for every endpoint kind.
pub const NAME: &str = "chat";
pub const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub enum Call {
    /// A message for the other side; its reply is the other side's ACK.
    Send(String),
}

/// Asks for the other side's messages, each an event.
#[derive(Debug, Serialize, Deserialize)]
pub struct ListenRequest;
