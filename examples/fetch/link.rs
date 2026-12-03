//! What the client and the fetcher's remote side say to each other, and where the remote side listens.

use std::path::{Path, PathBuf};

use corridor::Endpoint;
use serde::{Deserialize, Serialize};

/// The fetcher's protocol.
pub struct FetchLink;

impl corridor::Protocol for FetchLink {
    const NAME: &'static str = "fetch";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::unix("~/.local/share/fetch/fetch.sock");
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

/// The Unix socket `fetch serve` listens on under `home`: the endpoint's path.
pub fn socket(home: &Path) -> PathBuf {
    home.join(".local/share/fetch/fetch.sock")
}

/// The remote's home with `--local`: on this machine, under the temporary folder.
pub fn local_home() -> PathBuf {
    std::env::temp_dir().join("corridor-fetch-example")
}
