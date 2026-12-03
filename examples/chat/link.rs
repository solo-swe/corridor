//! What the client and the chat's remote side say to each other, and where the remote side listens.

use std::path::{Path, PathBuf};

use corridor::Endpoint;
use serde::{Deserialize, Serialize};

/// The chat's protocol.
pub struct ChatLink;

impl corridor::Protocol for ChatLink {
    const NAME: &'static str = "chat";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::unix("~/.local/share/chat/chat.sock");
    type Call = Call;
    /// The other side's ACK.
    type Reply = ();
    type Subscribe = Listen;
    /// A message the other side typed.
    type Event = String;
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Call {
    /// A message for the other side.
    Send(String),
}

/// Asks for the other side's messages.
#[derive(Debug, Serialize, Deserialize)]
pub struct Listen;

/// The Unix socket `chat serve` listens on under `home`: the endpoint's path.
pub fn socket(home: &Path) -> PathBuf {
    home.join(".local/share/chat/chat.sock")
}

/// The remote's home with `--local`: both sides on this machine, under the temporary folder.
pub fn local_home() -> PathBuf {
    std::env::temp_dir().join("corridor-chat-example")
}
