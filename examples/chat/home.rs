//! Where the remote's home is: the SSH user's own, or with `--local` a folder on this machine.

use std::path::PathBuf;

/// The remote's home with `--local`: `home` when given, else a folder under the temporary folder.
pub fn local(home: Option<PathBuf>) -> PathBuf {
    home.unwrap_or_else(|| std::env::temp_dir().join("corridor-chat-example"))
}

/// The home on the side that runs this: with `--local`, as [`local`] gives it; else `$HOME`.
pub fn here(local_home: bool, home: Option<PathBuf>) -> PathBuf {
    if local_home {
        local(home)
    } else {
        std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
    }
}
