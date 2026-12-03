//! Installing the host program (the design's §6.1 and §6.2): on the start command's exit 65, the client finds the
//! remote's platform with `uname -sm`, picks the app's build for it, and uploads it with fixed commands: to a `.part`
//! file, checked against its SHA-256 on the remote, run once with `--version`, then renamed into place.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::{Error, State, start};
use crate::names::{AppName, Version};
use crate::transport::Transport;

/// The most of a command's output or errors kept.
const MAX_OUTPUT: u64 = 64 * 1024;

/// The size of each write of the upload, and so of each step of [`State::Installing`].
const CHUNK: usize = 64 * 1024;

/// The check command's exit codes, beyond its commands' own.
const BAD_SUM: i32 = 66;
const DOESNT_RUN: i32 = 67;
const NO_SHA256: i32 = 68;

/// Where the host program comes from (the design's §6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostProgram(pub(super) Source);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Source {
    Bundled(PathBuf),
    Existing(String),
}

impl HostProgram {
    /// The app's builds, in its own bundle: one file per remote platform in `dir`, named for its Rust target:
    /// `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, or
    /// `universal-apple-darwin` for both Macs. A remote without its build is [`Error::UnsupportedPlatform`].
    pub fn bundled(dir: impl Into<PathBuf>) -> Self {
        Self(Source::Bundled(dir.into()))
    }

    /// A host program already on the remote (from a package manager, say), started as `<command> corridor`. Nothing
    /// is installed; its HELLO says whether it speaks the client's protocol. `command` is a path or a program on the
    /// remote's `PATH`: letters, digits, `_`, `.`, `/` and `-`, optionally after `~/`.
    pub fn existing(command: impl Into<String>) -> Self {
        Self(Source::Existing(command.into()))
    }
}

/// Whether `command` may go into the start command as it is.
pub(super) fn check_existing(command: &str) -> Result<(), Error> {
    let path = command.strip_prefix("~/").unwrap_or(command);
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
    if path.is_empty() || path.starts_with('-') || !path.chars().all(fits) {
        return Err(Error::InstallFailed {
            reason: format!("{command:?} can't be started as an existing host program"),
        });
    }
    Ok(())
}

/// How an install ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Installed {
    Done,
    /// The connection to the remote broke: try again later.
    Lost,
    Failed(Error),
}

/// Installs the build from `dir` for the remote's platform, reporting the upload as [`State::Installing`].
pub(super) async fn install<T: Transport>(
    transport: &T,
    dir: &Path,
    name: &AppName,
    release: &Version,
    state: &watch::Sender<State>,
) -> Installed {
    match try_install(transport, dir, name, release, state).await {
        Ok(()) => Installed::Done,
        Err(Step::Lost(error)) => {
            tracing::warn!(%error, "the install was cut off");
            Installed::Lost
        }
        Err(Step::Failed(error)) => Installed::Failed(error),
    }
}

/// Why a step stopped the install.
enum Step {
    Lost(io::Error),
    Failed(Error),
}

fn failed(reason: impl Into<String>) -> Step {
    Step::Failed(Error::InstallFailed {
        reason: reason.into(),
    })
}

async fn try_install<T: Transport>(
    transport: &T,
    dir: &Path,
    name: &AppName,
    release: &Version,
    state: &watch::Sender<State>,
) -> Result<(), Step> {
    let uname = run(transport, "uname -sm", &[], |_| {}).await?;
    if uname.code != Some(0) {
        return Err(failed(format!("uname -sm failed: {}", uname.errors_text())));
    }
    let uname = String::from_utf8_lossy(&uname.output);
    let build = find_build(dir, &uname)?;
    let program = tokio::fs::read(&build).await.map_err(|error| {
        failed(format!(
            "the build {} couldn't be read: {error}",
            build.display()
        ))
    })?;
    let sum = hex(&Sha256::digest(&program));
    let total = program.len() as u64;
    tracing::info!(build = %build.display(), total, "installing the host program");
    state.send_replace(State::Installing { sent: 0, total });
    let upload = run(
        transport,
        &upload_command(name, release),
        &program,
        |sent| {
            state.send_replace(State::Installing { sent, total });
        },
    )
    .await?;
    if upload.code != Some(0) {
        return Err(failed(format!(
            "the upload failed: {}",
            upload.errors_text()
        )));
    }
    let check = run(transport, &check_command(name, release, &sum), &[], |_| {}).await?;
    match check.code {
        Some(0) => Ok(()),
        Some(BAD_SUM) => Err(failed("the uploaded host program's checksum didn't match")),
        Some(DOESNT_RUN) => Err(failed(format!(
            "the uploaded host program didn't run on the remote as release {release} (a build for another platform?)"
        ))),
        Some(NO_SHA256) => Err(failed("the remote has neither sha256sum nor shasum")),
        _ => Err(failed(format!(
            "checking the upload failed: {}",
            check.errors_text()
        ))),
    }
}

/// The build in `dir` for the platform `uname -sm` printed.
fn find_build(dir: &Path, uname: &str) -> Result<PathBuf, Step> {
    let mut words = uname.split_whitespace();
    let (os, arch) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let unsupported = || {
        Step::Failed(Error::UnsupportedPlatform {
            os: os.chars().take(64).collect(),
            arch: arch.chars().take(64).collect(),
        })
    };
    targets(os, arch)
        .iter()
        .map(|target| dir.join(target))
        .find(|path| path.is_file())
        .ok_or_else(unsupported)
}

/// The Rust targets that run on a remote whose `uname -sm` is `os arch`, the preferred first.
fn targets(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("Linux", "x86_64" | "amd64") => &["x86_64-unknown-linux-musl"],
        ("Linux", "aarch64" | "arm64") => &["aarch64-unknown-linux-musl"],
        ("Darwin", "arm64" | "aarch64") => &["aarch64-apple-darwin", "universal-apple-darwin"],
        ("Darwin", "x86_64") => &["x86_64-apple-darwin", "universal-apple-darwin"],
        _ => &[],
    }
}

/// Receives the build on stdin into `<name>-<release>.part` in the install folder, made 0700 by the umask.
fn upload_command(name: &AppName, release: &Version) -> String {
    format!(
        "umask 077; {}; mkdir -p \"$d\" && cat > \"$d/{name}-{release}.part\"",
        start::folder(name)
    )
}

/// Checks the `.part` file's SHA-256 against `sum`, runs it once with `--version` expecting `release`, and renames
/// it into place. A `.part` that fails a check is deleted.
fn check_command(name: &AppName, release: &Version, sum: &str) -> String {
    debug_assert!(sum.bytes().all(|b| b.is_ascii_hexdigit()));
    format!(
        "umask 077; {folder}; p=$d/{name}-{release}; \
         if command -v sha256sum >/dev/null 2>&1; then s=$(sha256sum \"$p.part\"); \
         elif command -v shasum >/dev/null 2>&1; then s=$(shasum -a 256 \"$p.part\"); \
         else rm -f \"$p.part\"; exit {NO_SHA256}; fi; \
         [ \"${{s%% *}}\" = {sum} ] || {{ rm -f \"$p.part\"; exit {BAD_SUM}; }}; \
         chmod 700 \"$p.part\" && [ \"$(\"$p.part\" --version 2>/dev/null)\" = {release} ] \
         || {{ rm -f \"$p.part\"; exit {DOESNT_RUN}; }}; \
         mv -f \"$p.part\" \"$p\"",
        folder = start::folder(name)
    )
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

/// What a command did: the start of its output and errors, and its exit code.
struct Ran {
    output: Vec<u8>,
    errors: Vec<u8>,
    code: Option<i32>,
}

impl Ran {
    fn errors_text(&self) -> String {
        let text = String::from_utf8_lossy(&self.errors);
        let text = text.trim();
        if text.is_empty() {
            format!("exit {:?}", self.code)
        } else {
            text.chars().take(500).collect()
        }
    }
}

/// Runs `command` on the remote with `input` on its stdin, `sent` told after each chunk. A transport that fails, or
/// an `ssh` that fails itself (exit 255), is a lost connection.
async fn run<T: Transport>(
    transport: &T,
    command: &str,
    input: &[u8],
    mut sent: impl FnMut(u64),
) -> Result<Ran, Step> {
    let channel = transport.open(command).await.map_err(Step::Lost)?;
    let mut stdin = channel.input;
    let writing = async {
        let mut done = 0_u64;
        for chunk in input.chunks(CHUNK) {
            stdin.write_all(chunk).await?;
            done += chunk.len() as u64;
            sent(done);
        }
        stdin.shutdown().await?;
        drop(stdin);
        io::Result::Ok(())
    };
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut stdout = channel.output.take(MAX_OUTPUT);
    let mut stderr = channel.errors.take(MAX_OUTPUT);
    let reading = stdout.read_to_end(&mut output);
    let reading_errors = stderr.read_to_end(&mut errors);
    let (written, read, read_errors) = tokio::join!(writing, reading, reading_errors);
    written.and(read).and(read_errors).map_err(Step::Lost)?;
    let code = channel.exit.await.map_err(Step::Lost)?;
    if code == Some(255) {
        return Err(Step::Lost(io::Error::other(
            String::from_utf8_lossy(&errors).trim().to_owned(),
        )));
    }
    Ok(Ran {
        output,
        errors,
        code,
    })
}

#[cfg(test)]
mod tests;
