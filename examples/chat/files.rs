//! The chat's messages as files in the remote's home, for the endpoints that keep no process running (a command, a
//! library): what the client sends is appended to the inbox, which the person on the remote reads; what the person
//! types is appended to the outbox, which a subscription follows. One message a line.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a follower looks for new lines.
const POLL: Duration = Duration::from_millis(100);

/// The client's messages, under `home`.
pub fn inbox(home: &Path) -> PathBuf {
    home.join(".local/share/chat/inbox")
}

/// The person's messages, under `home`.
pub fn outbox(home: &Path) -> PathBuf {
    home.join(".local/share/chat/outbox")
}

/// Appends `message` to `path`, as one line.
pub fn append(path: &Path, message: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let line = format!("{}\n", message.replace('\n', " "));
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

/// The lines added to a file from now on.
pub struct Follower {
    file: File,
    partial: String,
}

impl Follower {
    /// Follows `path` from its end, creating it if it isn't there.
    pub fn new(path: &Path) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)?;
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            partial: String::new(),
        })
    }

    /// The next line added, waiting for it.
    pub async fn next(&mut self) -> io::Result<String> {
        loop {
            if let Some(end) = self.partial.find('\n') {
                let line = self.partial[..end].to_owned();
                self.partial.drain(..=end);
                return Ok(line);
            }
            let mut more = String::new();
            if self.file.read_to_string(&mut more)? == 0 {
                tokio::time::sleep(POLL).await;
            }
            self.partial.push_str(&more);
        }
    }
}
