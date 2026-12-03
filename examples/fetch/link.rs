//! What the client and the bridge say to each other.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The fetcher's protocol.
pub struct FetchLink;

impl corridor::Protocol for FetchLink {
    const NAME: &'static str = "fetch";
    const VERSION: u32 = 1;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    type Call = Call;
    type Reply = Vec<Entry>;
    type Subscribe = ();
    type Event = ();
}

/// Paths are relative to the remote user's home.
#[derive(Debug, Serialize, Deserialize)]
pub enum Call {
    /// A folder's entries: a call.
    List(String),
    /// A file's bytes: a bytes stream.
    Get(String),
}

/// One entry of a folder.
#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub is_folder: bool,
}

/// The remote's home with `--local`: on this machine, under the temporary folder.
pub fn local_home() -> PathBuf {
    std::env::temp_dir().join("corridor-fetch-example")
}
