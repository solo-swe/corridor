//! The fetcher's remote side: it serves the fetcher's protocol on its endpoint, a Unix socket in the app's folder,
//! where corridor's bridge reaches it. It lists folders and streams files under the user's home, and refuses any
//! path that leads out of it.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use corridor::RemoteError;
use corridor::remote::{ByteSink, Ctx, Handle};
use tokio::io::AsyncReadExt;

use crate::link::{Call, Entry, FetchLink};

/// How much of a file is read, and written to the client, at a time.
const PIECE: usize = 64 * 1024;

/// Serves the files of `home` on its endpoint until stopped.
pub async fn serve(home: PathBuf) -> io::Result<()> {
    let socket = crate::link::socket(&home);
    let folder = socket
        .parent()
        .ok_or_else(|| io::Error::other("the socket has no folder"))?;
    fs::create_dir_all(folder)?;
    // Only this user may reach the socket: its folder is theirs alone.
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    // A socket left by an earlier run that ended without cleaning up.
    let _ = fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    corridor::remote::serve::<FetchLink, _>(listener, Files { home }).await
}

/// The handler: each client's calls and downloads, on its own connection.
struct Files {
    home: PathBuf,
}

impl Files {
    /// The app's own rule for paths: relative, without `..`, and still under the home once links are followed.
    async fn resolve(&self, path: &str) -> Result<PathBuf, RemoteError> {
        let refused = || {
            RemoteError::new(
                "refused",
                format!("{path:?} leads out of your home; give a path under it, without .."),
            )
        };
        let relative = Path::new(path);
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(refused());
        }
        let home = tokio::fs::canonicalize(&self.home)
            .await
            .map_err(|_| RemoteError::new("no_home", "the home folder isn't there"))?;
        let full = tokio::fs::canonicalize(home.join(relative))
            .await
            .map_err(|_| RemoteError::new("not_found", format!("{path:?} isn't there")))?;
        if full.starts_with(&home) {
            Ok(full)
        } else {
            Err(refused())
        }
    }
}

fn io_error(error: &std::io::Error) -> RemoteError {
    RemoteError::new("io", error.to_string())
}

impl Handle<FetchLink> for Files {
    async fn call(&self, call: Call, _ctx: &Ctx) -> Result<Vec<Entry>, RemoteError> {
        let Call::List(path) = call else {
            return Err(RemoteError::new("not_a_call", "Get is a bytes stream"));
        };
        let folder = self.resolve(&path).await?;
        let mut entries = Vec::new();
        let mut listing = tokio::fs::read_dir(&folder)
            .await
            .map_err(|error| io_error(&error))?;
        while let Some(entry) = listing
            .next_entry()
            .await
            .map_err(|error| io_error(&error))?
        {
            let Ok(metadata) = entry.metadata().await else {
                continue;
            };
            entries.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                size: metadata.len(),
                is_folder: metadata.is_dir(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn bytes(&self, call: Call, mut out: ByteSink, _ctx: &Ctx) -> Result<(), RemoteError> {
        let Call::Get(path) = call else {
            return Err(RemoteError::new("not_bytes", "List is a call"));
        };
        let mut file = tokio::fs::File::open(self.resolve(&path).await?)
            .await
            .map_err(|error| io_error(&error))?;
        let mut piece = vec![0; PIECE];
        loop {
            let n = file
                .read(&mut piece)
                .await
                .map_err(|error| io_error(&error))?;
            if n == 0 {
                return Ok(());
            }
            // Waits while the client hasn't read enough: a slow disk on its side holds this loop back.
            out.write(&piece[..n])
                .await
                .map_err(|error| RemoteError::new("send", error.to_string()))?;
        }
    }
}
