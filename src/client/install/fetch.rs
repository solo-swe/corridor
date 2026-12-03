//! The third source of builds (the design's §6.1): the client fetches the release's build itself, with the system's
//! `curl`, checks it against the compiled-in sum, keeps it in a cache, and uploads it as an embedded build is. A cached
//! build is checked against the sum again each time it is used.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{MAX_OUTPUT, release_url, sha256};
use crate::names::Version;

/// The largest build the client fetches: the release's are about 2 MiB.
const MAX_BUILD: u64 = 64 * 1024 * 1024;

/// How the client fetches builds: with which `curl`, into which cache.
#[derive(Debug, Clone)]
pub(crate) struct ClientFetch {
    curl: PathBuf,
    /// `<cache folder>/corridor/bridges`, with a folder per version; `None` when there is no cache folder.
    cache: Option<PathBuf>,
}

impl ClientFetch {
    /// The system's `curl`, on `PATH`, and the user's cache folder.
    pub(crate) fn system() -> Self {
        Self {
            curl: PathBuf::from("curl"),
            cache: cache_folder(|name| std::env::var_os(name)),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(curl: impl Into<PathBuf>, cache: Option<PathBuf>) -> Self {
        Self {
            curl: curl.into(),
            cache,
        }
    }

    /// The release's build for `target`, whose SHA-256 is `sum`: the cached copy if it matches, else fetched, checked
    /// and cached. The reason it couldn't be had, otherwise.
    pub(super) async fn build(
        &self,
        version: &Version,
        target: &str,
        sum: &str,
    ) -> Result<Vec<u8>, String> {
        let cached = self
            .cache
            .as_ref()
            .map(|cache| cache.join(version.to_string()).join(target));
        if let Some(path) = &cached {
            match tokio::fs::read(path).await {
                Ok(build) if sha256(&build) == sum => {
                    tracing::debug!(path = %path.display(), "using the cached build");
                    return Ok(build);
                }
                Ok(_) => {
                    tracing::warn!(path = %path.display(), "a cached build doesn't match its sum; fetching it again");
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "a cached build can't be read");
                }
            }
        }
        let url = release_url(version, target);
        tracing::info!(%url, "fetching the bridge");
        let build = fetch(&self.curl, &url).await?;
        if sha256(&build) != sum {
            return Err(format!(
                "the build fetched from {url} doesn't match the sum compiled into the client"
            ));
        }
        if let Some(path) = &cached
            && let Err(error) = store(path, &build).await
        {
            tracing::warn!(path = %path.display(), %error, "the fetched build couldn't be cached");
        }
        Ok(build)
    }
}

/// Fetches `url` with `curl`, run as an argument list: HTTPS only, redirects too, at most [`MAX_BUILD`] bytes.
async fn fetch(curl: &Path, url: &str) -> Result<Vec<u8>, String> {
    let mut child = Command::new(curl)
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "20",
            "--max-filesize",
            &MAX_BUILD.to_string(),
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => "this machine has no curl".to_owned(),
            _ => format!("curl didn't start: {error}"),
        })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("curl's output wasn't piped".to_owned());
    };
    let mut build = Vec::new();
    let mut errors = Vec::new();
    let mut stdout = stdout.take(MAX_BUILD + 1);
    let mut stderr = stderr.take(MAX_OUTPUT);
    let (read, read_errors, status) = tokio::join!(
        stdout.read_to_end(&mut build),
        stderr.read_to_end(&mut errors),
        child.wait(),
    );
    let status = status.map_err(|error| format!("curl failed: {error}"))?;
    if !status.success() {
        let errors = String::from_utf8_lossy(&errors);
        let errors = errors.trim();
        let why = if errors.is_empty() {
            format!("curl exited with {status}")
        } else {
            errors.chars().take(500).collect()
        };
        return Err(format!("fetching {url} failed: {why}"));
    }
    read.and(read_errors)
        .map_err(|error| format!("reading curl's output failed: {error}"))?;
    if build.len() as u64 > MAX_BUILD {
        return Err(format!("the build at {url} is larger than 64 MiB"));
    }
    Ok(build)
}

/// Writes `build` at `path`, through a `.part` file and a rename.
async fn store(path: &Path, build: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await?;
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    tokio::fs::write(&part, build).await?;
    tokio::fs::rename(&part, path).await
}

/// `<cache folder>/corridor/bridges`, shared by every app on this machine: the cache folder is `$XDG_CACHE_HOME` or
/// `~/.cache` on Linux, `~/Library/Caches` on macOS and `%LOCALAPPDATA%` on Windows, from the environment `var`
/// reads. Only absolute paths count.
fn cache_folder(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let env = |name| {
        var(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Caches")
    } else {
        env("XDG_CACHE_HOME").or_else(|| Some(env("HOME")?.join(".cache")))?
    };
    Some(base.join("corridor").join("bridges"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(vars: &[(&str, &str)]) -> Option<PathBuf> {
        cache_folder(|name| {
            vars.iter()
                .find(|(var, _)| *var == name)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_cache_is_xdg_cache_home_or_dot_cache() {
        assert_eq!(
            folder(&[("XDG_CACHE_HOME", "/c"), ("HOME", "/h")]),
            Some(PathBuf::from("/c/corridor/bridges"))
        );
        assert_eq!(
            folder(&[("XDG_CACHE_HOME", "relative"), ("HOME", "/h")]),
            Some(PathBuf::from("/h/.cache/corridor/bridges")),
            "a relative XDG_CACHE_HOME doesn't count"
        );
        assert_eq!(folder(&[("HOME", "relative")]), None);
        assert_eq!(folder(&[]), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_cache_is_library_caches() {
        assert_eq!(
            folder(&[("XDG_CACHE_HOME", "/c"), ("HOME", "/Users/me")]),
            Some(PathBuf::from("/Users/me/Library/Caches/corridor/bridges"))
        );
        assert_eq!(folder(&[("HOME", "relative")]), None);
        assert_eq!(folder(&[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_cache_is_local_app_data() {
        assert_eq!(
            folder(&[("LOCALAPPDATA", r"C:\Users\me\AppData\Local")]),
            Some(PathBuf::from(r"C:\Users\me\AppData\Local\corridor\bridges"))
        );
        assert_eq!(folder(&[]), None);
    }
}
