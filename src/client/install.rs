//! Installing the bridge (the design's §6.1 and §6.2): on the start command's exit 65, the client finds the
//! remote's platform with `uname -sm` and tries its sources of builds in order. A build the client carries or fetches
//! itself, whose SHA-256 matches the sum compiled into the client, is uploaded with fixed commands; a build the remote
//! downloads from corridor's release is fetched with fixed commands. Either way it lands in a `.part` file, which is
//! checked against that sum on the remote, run once with `--version`, then renamed into place. A source that fails
//! gives way to the next.

mod fetch;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

pub(crate) use fetch::ClientFetch;

use super::{BuildSource, Error, State, start};
use crate::names::Version;
use crate::transport::Transport;

/// The most of a command's output or errors kept.
const MAX_OUTPUT: u64 = 64 * 1024;

/// The size of each write of the upload, and so of each step of [`State::Installing`].
const CHUNK: usize = 64 * 1024;

/// The check command's exit codes, beyond its commands' own.
const BAD_SUM: i32 = 66;
const DOESNT_RUN: i32 = 67;
const NO_SHA256: i32 = 68;
/// The download command's exit codes.
const NO_FETCHER: i32 = 71;
const FETCH_FAILED: i32 = 72;

/// The SHA-256 sums of this corridor version's bridge builds, written by corridor's release.
const COMPILED_IN_SUMS: &str = include_str!("install/SHA256SUMS");

/// Where corridor's releases publish the bridge's builds: `<RELEASES>/v<version>/corridor-bridge-<target>`.
const RELEASES: &str = "https://github.com/solo-swe/corridor/releases/download";

/// The address of the release's build for `target`.
fn release_url(version: &Version, target: &str) -> String {
    format!("{RELEASES}/v{version}/corridor-bridge-{target}")
}

/// Where the client gets the bridge's builds, and the sums every build must match.
#[derive(Debug, Clone)]
pub(crate) struct Builds {
    /// Tried in order.
    sources: Vec<Source>,
    sums: Sums,
}

impl Builds {
    /// The client's own: the embedded builds, when the `embedded-bridges` feature is on, then the release's builds
    /// downloaded by the remote, then the same downloaded by the client and uploaded. The release's are checked
    /// against the compiled-in sums; the one built for this machine with this client, in a build from corridor's
    /// repository, against its own sum, taken when the client starts, since it was compiled into the client as the
    /// sums are. Only the release's are downloaded: a build from the repository has none, and never fetches anything.
    pub(crate) fn release() -> Self {
        #[cfg_attr(not(feature = "embedded-bridges"), allow(unused_mut))]
        let mut sums = Sums::parse(COMPILED_IN_SUMS).expect("the compiled-in sums parse");
        let sources = vec![
            #[cfg(feature = "embedded-bridges")]
            Source::new(
                "the embedded builds",
                corridor_bridges::BUILDS
                    .iter()
                    .chain(corridor_bridges::BUILT_HERE)
                    .map(|(target, build)| ((*target).to_owned(), Cow::Borrowed(*build))),
            ),
            Source::downloaded_by_remote(sums.0.keys().cloned()),
            Source::downloaded_by_client(sums.0.keys().cloned(), ClientFetch::system()),
        ];
        // Its own sum even when the release has one for the same platform: a build from the repository makes it, and
        // the release's build for this platform, built elsewhere, has other bytes. (corridor-bridges makes none when
        // it has the release's build for this platform, so a published client never comes here.)
        #[cfg(feature = "embedded-bridges")]
        for (target, build) in corridor_bridges::BUILT_HERE {
            sums.0.insert((*target).to_owned(), sha256(build));
        }
        Self { sources, sums }
    }

    #[cfg(test)]
    pub(crate) fn new(sources: Vec<Source>, sums: Sums) -> Self {
        Self { sources, sums }
    }
}

/// One source of builds, with at most one build per remote platform, by its Rust target's name
/// (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, or
/// `universal-apple-darwin` for both Macs).
#[derive(Clone)]
pub(crate) struct Source {
    /// What the source is called in a failure's reason.
    name: &'static str,
    kind: Kind,
}

#[derive(Clone)]
enum Kind {
    /// Builds the client carries, uploaded.
    #[cfg_attr(
        not(any(test, feature = "embedded-bridges")),
        allow(dead_code, reason = "only the embedded builds are carried")
    )]
    Carried(BTreeMap<String, Cow<'static, [u8]>>),
    /// The release's builds for these targets, which the remote downloads.
    DownloadedByRemote(BTreeSet<String>),
    /// The release's builds for these targets, which the client downloads, or takes from its cache, and uploads.
    DownloadedByClient(BTreeSet<String>, ClientFetch),
}

impl Source {
    #[cfg(any(test, feature = "embedded-bridges"))]
    pub(crate) fn new(
        name: &'static str,
        builds: impl IntoIterator<Item = (String, Cow<'static, [u8]>)>,
    ) -> Self {
        Self {
            name,
            kind: Kind::Carried(builds.into_iter().collect()),
        }
    }

    /// The release's builds for `targets`, downloaded by the remote from [`RELEASES`].
    pub(crate) fn downloaded_by_remote(targets: impl IntoIterator<Item = String>) -> Self {
        Self {
            name: "the download on the remote",
            kind: Kind::DownloadedByRemote(targets.into_iter().collect()),
        }
    }

    /// The release's builds for `targets`, downloaded by the client from [`RELEASES`] as `fetch` says, and uploaded.
    pub(crate) fn downloaded_by_client(
        targets: impl IntoIterator<Item = String>,
        fetch: ClientFetch,
    ) -> Self {
        Self {
            name: "the download on this machine",
            kind: Kind::DownloadedByClient(targets.into_iter().collect(), fetch),
        }
    }

    fn is_empty(&self) -> bool {
        match &self.kind {
            Kind::Carried(builds) => builds.is_empty(),
            Kind::DownloadedByRemote(targets) | Kind::DownloadedByClient(targets, _) => {
                targets.is_empty()
            }
        }
    }

    /// The first of `targets` this source has a build for.
    fn find<'a>(&self, targets: &[&'a str]) -> Option<&'a str> {
        targets.iter().copied().find(|target| match &self.kind {
            Kind::Carried(builds) => builds.contains_key(*target),
            Kind::DownloadedByRemote(released) | Kind::DownloadedByClient(released, _) => {
                released.contains(*target)
            }
        })
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, targets): (_, Vec<&String>) = match &self.kind {
            Kind::Carried(builds) => ("carried", builds.keys().collect()),
            Kind::DownloadedByRemote(targets) => {
                ("downloaded by the remote", targets.iter().collect())
            }
            Kind::DownloadedByClient(targets, _) => {
                ("downloaded by the client", targets.iter().collect())
            }
        };
        f.debug_struct("Source")
            .field("name", &self.name)
            .field("kind", &kind)
            .field("targets", &targets)
            .finish()
    }
}

/// SHA-256 sums by target, as lowercase hex.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sums(BTreeMap<String, String>);

impl Sums {
    /// Reads `sha256sum`'s format: per line, 64 hex digits, two spaces (or a space and `*`) and the target. Blank lines
    /// and lines starting with `#` are skipped.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut sums = BTreeMap::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parsed = line.split_once(' ').and_then(|(sum, target)| {
                let target = target.strip_prefix([' ', '*'])?;
                let fits = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
                (fits && !target.is_empty()).then(|| (target.to_owned(), sum.to_ascii_lowercase()))
            });
            let (target, sum) =
                parsed.ok_or_else(|| format!("line {} isn't a sum and a target", n + 1))?;
            if sums.insert(target, sum).is_some() {
                return Err(format!("line {} repeats a target", n + 1));
            }
        }
        Ok(Self(sums))
    }

    /// The sums of `builds`.
    #[cfg(all(test, unix))]
    pub(crate) fn of<'a>(builds: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Self {
        Self(
            builds
                .into_iter()
                .map(|(target, build)| (target.to_owned(), sha256(build)))
                .collect(),
        )
    }

    fn get(&self, target: &str) -> Option<&str> {
        self.0.get(target).map(String::as_str)
    }
}

/// How an install ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum InstallResult {
    Done,
    /// The connection to the remote broke, for the reason given: try again later.
    Lost(String),
    Failed(Error),
}

/// Installs a build for the remote's platform from the first of `builds`' sources that has one that works, reporting
/// each upload as [`State::Installing`].
pub(super) async fn install<T: Transport>(
    transport: &T,
    builds: &Builds,
    version: &Version,
    state: &watch::Sender<State>,
) -> InstallResult {
    match try_install(transport, builds, version, state).await {
        Ok(()) => InstallResult::Done,
        Err(Step::Lost(error)) => {
            tracing::warn!(%error, "the install was cut off");
            InstallResult::Lost(format!("the install was cut off: {error}"))
        }
        Err(Step::Failed(error)) => InstallResult::Failed(error),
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
    builds: &Builds,
    version: &Version,
    state: &watch::Sender<State>,
) -> Result<(), Step> {
    if builds.sources.iter().all(Source::is_empty) {
        return Err(failed(
            "corridor's bridge isn't installed on the remote, and this build of corridor carries no builds of it",
        ));
    }
    let uname = run(transport, "uname -sm", &[], |_| {}).await?;
    if uname.code != Some(0) {
        return Err(failed(format!("uname -sm failed: {}", uname.errors_text())));
    }
    // A login shell's rc files may print before the command does: its own output is the last line.
    let uname = String::from_utf8_lossy(&uname.output);
    let last = uname
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut words = last.split_whitespace();
    let (os, arch) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let targets = targets(os, arch);
    let mut reasons = Vec::new();
    for source in &builds.sources {
        let Some(target) = source.find(targets) else {
            continue;
        };
        let tried = match (builds.sums.get(target), &source.kind) {
            (None, _) => Err(failed(format!(
                "no sum for {target} is compiled into the client"
            ))),
            (Some(sum), Kind::Carried(carried)) => {
                let program = &carried[target];
                if sha256(program) == sum {
                    let from = (BuildSource::Embedded, 1);
                    upload(transport, from, target, program, sum, version, state).await
                } else {
                    Err(failed(format!(
                        "its build for {target} doesn't match the sum compiled into the client"
                    )))
                }
            }
            (Some(sum), Kind::DownloadedByRemote(_)) => {
                download(transport, target, sum, version, state).await
            }
            (Some(sum), Kind::DownloadedByClient(_, fetch)) => {
                let from = BuildSource::DownloadedByClient;
                let fetched = fetch.build(version, target, sum, |attempt| {
                    state.send_replace(State::Installing {
                        from,
                        attempt,
                        sent: 0,
                        total: 0,
                    });
                });
                match fetched.await {
                    Ok((program, attempt)) => {
                        let from = (from, attempt);
                        upload(transport, from, target, &program, sum, version, state).await
                    }
                    Err(reason) => Err(failed(reason)),
                }
            }
        };
        match tried {
            Ok(()) => return Ok(()),
            Err(Step::Failed(Error::InstallFailed { reason })) => {
                tracing::warn!(source = source.name, %reason, "installing from a source failed");
                reasons.push(format!("{}: {reason}", source.name));
            }
            Err(other) => return Err(other),
        }
    }
    if reasons.is_empty() {
        Err(Step::Failed(Error::UnsupportedPlatform {
            os: os.chars().take(64).collect(),
            arch: arch.chars().take(64).collect(),
        }))
    } else {
        Err(failed(reasons.join("; ")))
    }
}

/// Uploads `program`, the build for `target` whose SHA-256 is `sum`, got from `from` on attempt `attempt`, and checks
/// and renames it on the remote.
async fn upload<T: Transport>(
    transport: &T,
    (from, attempt): (BuildSource, u32),
    target: &str,
    program: &[u8],
    sum: &str,
    version: &Version,
    state: &watch::Sender<State>,
) -> Result<(), Step> {
    let total = program.len() as u64;
    tracing::info!(target, total, ?from, "uploading the bridge");
    let installing = |sent| State::Installing {
        from,
        attempt,
        sent,
        total,
    };
    state.send_replace(installing(0));
    let upload = run(transport, &upload_command(version), program, |sent| {
        state.send_replace(installing(sent));
    })
    .await?;
    if upload.code != Some(0) {
        return Err(failed(format!(
            "the upload failed: {}",
            upload.errors_text()
        )));
    }
    check(transport, "uploaded", sum, version).await
}

/// Has the remote download the release's build for `target`, whose SHA-256 is `sum`, and checks and renames it.
async fn download<T: Transport>(
    transport: &T,
    target: &str,
    sum: &str,
    version: &Version,
    state: &watch::Sender<State>,
) -> Result<(), Step> {
    let url = release_url(version, target);
    let mut attempt = 1;
    loop {
        tracing::info!(target, attempt, "the remote downloads the bridge");
        state.send_replace(State::Installing {
            from: BuildSource::DownloadedByRemote,
            attempt,
            sent: 0,
            total: 0,
        });
        let fetched = run(transport, &download_command(version, target), &[], |_| {}).await?;
        match fetched.code {
            Some(0) => return check(transport, "downloaded", sum, version).await,
            Some(NO_FETCHER) => return Err(failed("the remote has neither curl nor wget")),
            Some(FETCH_FAILED) if attempt < State::INSTALL_ATTEMPTS => {
                tracing::warn!(attempt, errors = %fetched.errors_text(), "the remote's download failed; trying again");
                tokio::time::sleep(retry_delay(attempt)).await;
                attempt += 1;
            }
            Some(FETCH_FAILED) => {
                return Err(failed(format!(
                    "fetching {url} failed {attempt} times, the last: {}",
                    fetched.errors_text()
                )));
            }
            _ => {
                return Err(failed(format!(
                    "the download failed: {}",
                    fetched.errors_text()
                )));
            }
        }
    }
}

/// How long to wait before the attempt after `attempt`: 1 s, then 2 s (shorter in tests).
fn retry_delay(attempt: u32) -> Duration {
    let unit = if cfg!(test) {
        Duration::from_millis(5)
    } else {
        Duration::from_secs(1)
    };
    unit * attempt
}

/// Checks the `.part` file that arrived (`how`: uploaded or downloaded) against `sum` and the version, and renames it.
async fn check<T: Transport>(
    transport: &T,
    how: &str,
    sum: &str,
    version: &Version,
) -> Result<(), Step> {
    let check = run(transport, &check_command(version, sum), &[], |_| {}).await?;
    match check.code {
        Some(0) => Ok(()),
        Some(BAD_SUM) => Err(failed(format!(
            "the {how} bridge's checksum didn't match the one compiled into the client"
        ))),
        Some(DOESNT_RUN) => Err(failed(format!(
            "the {how} bridge didn't run on the remote as version {version} (a build for another platform?)"
        ))),
        Some(NO_SHA256) => Err(failed("the remote has neither sha256sum nor shasum")),
        _ => Err(failed(format!(
            "checking the {how} bridge failed: {}",
            check.errors_text()
        ))),
    }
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

/// Receives the build on stdin into `bridge-<version>.part` in the install folder, made 0700 by the umask.
fn upload_command(version: &Version) -> String {
    format!(
        "umask 077; {}; mkdir -p \"$d\" && cat > \"$d/bridge-{version}.part\"",
        start::folder()
    )
}

/// Fetches the release's build for `target` into `bridge-<version>.part` in the install folder, made 0700 by the umask:
/// with `curl` (HTTPS only, redirects too), or else `wget`. Exits [`NO_FETCHER`] with neither, and [`FETCH_FAILED`],
/// leaving no `.part`, when the fetch fails. `target` is one of [`targets`]' names.
fn download_command(version: &Version, target: &str) -> String {
    debug_assert!(
        target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    );
    format!(
        "umask 077; {folder}; mkdir -p \"$d\" || exit 1; p=$d/bridge-{version}.part; rm -f \"$p\"; \
         if command -v curl >/dev/null 2>&1; then \
         curl -fsSL --proto =https --proto-redir =https --connect-timeout 20 -o \"$p\" {url} \
         || {{ rm -f \"$p\"; exit {FETCH_FAILED}; }}; \
         elif command -v wget >/dev/null 2>&1; then \
         wget -q -T 20 -O \"$p\" {url} || {{ rm -f \"$p\"; exit {FETCH_FAILED}; }}; \
         else exit {NO_FETCHER}; fi",
        folder = start::folder(),
        url = release_url(version, target),
    )
}

/// Checks the `.part` file's SHA-256 against `sum`, runs it once with `--version` expecting `version`, and renames
/// it into place. A `.part` that fails a check is deleted.
fn check_command(version: &Version, sum: &str) -> String {
    debug_assert!(sum.bytes().all(|b| b.is_ascii_hexdigit()));
    format!(
        "umask 077; {folder}; p=$d/bridge-{version}; \
         if command -v sha256sum >/dev/null 2>&1; then s=$(sha256sum \"$p.part\"); \
         elif command -v shasum >/dev/null 2>&1; then s=$(shasum -a 256 \"$p.part\"); \
         else rm -f \"$p.part\"; exit {NO_SHA256}; fi; \
         [ \"${{s%% *}}\" = {sum} ] || {{ rm -f \"$p.part\"; exit {BAD_SUM}; }}; \
         chmod 700 \"$p.part\" && [ \"$(\"$p.part\" --version 2>/dev/null)\" = {version} ] \
         || {{ rm -f \"$p.part\"; exit {DOESNT_RUN}; }}; \
         mv -f \"$p.part\" \"$p\"",
        folder = start::folder()
    )
}

/// The SHA-256 of `bytes`, as lowercase hex.
fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// A command's result: the start of its output and errors, and its exit code.
struct CommandResult {
    output: Vec<u8>,
    errors: Vec<u8>,
    code: Option<i32>,
}

impl CommandResult {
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
) -> Result<CommandResult, Step> {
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
    read.and(read_errors).map_err(Step::Lost)?;
    let code = channel.exit.await.map_err(Step::Lost)?;
    match written {
        // A command that ended before reading all its input (an upload whose folder can't be made, say) is judged
        // by its exit code, not by the broken pipe.
        Err(error)
            if error.kind() == io::ErrorKind::BrokenPipe
                && code.is_some_and(|code| code != 255) =>
        {
            tracing::debug!(%error, ?code, "the command ended before reading its input");
        }
        written => written.map_err(Step::Lost)?,
    }
    if code == Some(255) {
        return Err(Step::Lost(io::Error::other(
            String::from_utf8_lossy(&errors).trim().to_owned(),
        )));
    }
    Ok(CommandResult {
        output,
        errors,
        code,
    })
}

#[cfg(test)]
mod tests;
