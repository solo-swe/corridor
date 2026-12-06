//! Direct SSH (the design's §4.5): an SSH client in the app's process, for a client with no `ssh` to run, such as a
//! phone. Behind the `direct-ssh` feature.
//!
//! One `russh` session per client, opened on the first command and kept for the next (the install's commands go over
//! the start command's session), with an exec channel per command. A command's channel is handed over at once: the
//! session's connect and login run in a task, so a login held for the user's approval holds no one up. A login the
//! user has to act on (refused, an unknown or changed host key) ends the channel, and [`Transport::explain`] says
//! why.

mod eyeballs;
mod key;

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use russh::client::{self, AuthResult, Handle};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, MethodKind, MethodSet};
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use zeroize::Zeroizing;

pub use key::{SshKey, SshKeyError};

use super::ssh::open_ssh::{append_known_hosts, check_destination};
use super::{Channel, Transport, no_key_waiting};
use crate::client::{DirectTarget, Error};

/// How much a pipe between a command's channel and the client holds before the writer waits.
const PIPE: usize = 64 * 1024;

/// The direct transport's timings: the design's, which tests shorten.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DirectTiming {
    /// Silence after which a keep-alive goes out (`ServerAliveInterval`).
    pub(crate) keepalive: Duration,
    /// Keep-alives missed in a row that end the session (`ServerAliveCountMax`).
    pub(crate) keepalive_max: usize,
    /// How long reaching the server may take: the TCP connection and the key exchange, and later opening a
    /// channel. A login isn't held to it, since one may wait for the user's approval.
    pub(crate) connect: Duration,
}

impl Default for DirectTiming {
    fn default() -> Self {
        Self {
            keepalive: Duration::from_secs(15),
            keepalive_max: 3,
            connect: Duration::from_secs(15),
        }
    }
}

/// Runs commands on a machine through corridor's own SSH client.
pub(crate) struct DirectSsh {
    session: Arc<SessionState>,
}

/// What the transport and its commands' tasks share.
struct SessionState {
    login: Login,
    timing: DirectTiming,
    /// The session, once logged in; a new one when it has ended.
    handle: tokio::sync::Mutex<Option<Handle<SessionHandler>>>,
    /// The key of an unknown host, waiting for the user to confirm its fingerprint.
    unconfirmed: Mutex<Option<UnconfirmedKey>>,
    /// Why the last login failed, when the user has to act on it: for [`Transport::explain`].
    failure: Mutex<Option<Error>>,
}

/// What reaches and logs in to the machine. The key and the password are wiped when the last client that uses them
/// is dropped.
struct Login {
    host: String,
    port: u16,
    user: String,
    key: Option<Arc<SshKey>>,
    password: Option<Arc<Zeroizing<String>>>,
    known_hosts: PathBuf,
    /// A fingerprint the app pinned in advance.
    pinned: Option<String>,
}

/// A host key read in the key exchange, waiting for the user's confirmation of its fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnconfirmedKey {
    fingerprint: String,
    /// Its line for corridor's known-hosts file.
    line: String,
}

/// Why a login didn't give a session.
enum LoginFailure {
    /// The user has to act: an unknown or changed host key, or a refused login.
    User(Error),
    /// The network, or the server going away: to retry.
    Network(io::Error),
}

impl From<io::Error> for LoginFailure {
    fn from(error: io::Error) -> Self {
        Self::Network(error)
    }
}

impl From<russh::Error> for LoginFailure {
    fn from(error: russh::Error) -> Self {
        Self::Network(io::Error::other(error.to_string()))
    }
}

/// What the host key check decided, for the login to report.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HostKeyVerdict {
    Known,
    Unknown(UnconfirmedKey),
    Changed,
}

impl DirectSsh {
    /// The transport for `target`, its host and user checked as an `ssh` destination is.
    pub(crate) fn new(target: DirectTarget, timing: DirectTiming) -> Result<Self, String> {
        check_destination(&target.host)?;
        check_destination(&target.user)?;
        let known_hosts = target.folder.join("corridor").join("known_hosts");
        Ok(Self {
            session: Arc::new(SessionState {
                login: Login {
                    host: target.host,
                    port: target.port,
                    user: target.user,
                    key: target.key,
                    password: target.password,
                    known_hosts,
                    pinned: target.host_key,
                },
                timing,
                handle: tokio::sync::Mutex::new(None),
                unconfirmed: Mutex::new(None),
                failure: Mutex::new(None),
            }),
        })
    }
}

impl Transport for DirectSsh {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        let (input, input_end) = tokio::io::duplex(PIPE);
        let (output_end, output) = tokio::io::duplex(PIPE);
        let (errors_end, errors) = tokio::io::duplex(PIPE);
        let (exit_tx, exit_rx) = oneshot::channel();
        tokio::spawn(run(
            Arc::clone(&self.session),
            command.to_owned(),
            Pipes {
                input: input_end,
                output: output_end,
                errors: errors_end,
            },
            exit_tx,
        ));
        std::future::ready(Ok(Channel {
            input: Box::new(input),
            output: Box::new(output),
            errors: Box::new(errors),
            exit: Box::pin(async move {
                exit_rx
                    .await
                    .unwrap_or_else(|_| Err(io::Error::other("the command's task ended")))
            }),
        }))
    }

    fn explain(
        &self,
        _code: Option<i32>,
        _stderr: &[u8],
    ) -> impl Future<Output = Option<Error>> + Send {
        std::future::ready(lock(&self.session.failure).take())
    }

    async fn trust(&self, fingerprint: &str) -> io::Result<()> {
        let key = {
            let mut unconfirmed = lock(&self.session.unconfirmed);
            match unconfirmed.take() {
                Some(key) if key.fingerprint == fingerprint => key,
                other => {
                    *unconfirmed = other;
                    return Err(no_key_waiting());
                }
            }
        };
        if let Err(error) = append_known_hosts(&self.session.login.known_hosts, &key.line).await {
            *lock(&self.session.unconfirmed) = Some(key);
            return Err(error);
        }
        tracing::info!(fingerprint, "host key trusted");
        Ok(())
    }

    fn approval_url(&self, line: &str) -> Option<String> {
        https_url(line)
    }
}

/// The task's ends of a command's pipes.
struct Pipes {
    input: DuplexStream,
    output: DuplexStream,
    errors: DuplexStream,
}

/// Runs `command` over the session (logging in first when there is none) and reports its exit: its code, `None` for
/// a signal, or an error when it never ran or the session went away.
async fn run(
    session: Arc<SessionState>,
    command: String,
    mut pipes: Pipes,
    exit: oneshot::Sender<io::Result<Option<i32>>>,
) {
    let channel = match session.channel(&command, &mut pipes.errors).await {
        Ok(channel) => channel,
        Err(LoginFailure::User(error)) => {
            tracing::warn!(%error, "the login needs the user");
            *lock(&session.failure) = Some(error.clone());
            let _ = exit.send(Err(io::Error::other(error.to_string())));
            return;
        }
        Err(LoginFailure::Network(error)) => {
            tracing::warn!(%error, "reaching the machine failed");
            let _ = exit.send(Err(error));
            return;
        }
    };
    // The session lives on in the transport; this task holds only its channel, so a client that is dropped ends it.
    let host = session.login.host.clone();
    drop(session);
    let ended = pump(channel, pipes).await.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            format!("the connection to {host} was lost"),
        )
    });
    let _ = exit.send(ended);
}

impl SessionState {
    /// A channel running `command`, on the session or on a new one. Banners the server sends while logging in go to
    /// `errors`, as `ssh` prints them.
    async fn channel(
        &self,
        command: &str,
        errors: &mut DuplexStream,
    ) -> Result<russh::Channel<client::Msg>, LoginFailure> {
        let mut handle = self.handle.lock().await;
        if handle.as_ref().is_none_or(Handle::is_closed) {
            *handle = None;
            *handle = Some(self.log_in(errors).await?);
        }
        let session = handle.as_ref().expect("a session was just opened");
        let opened = timeout(self.timing.connect, async {
            let channel = session.channel_open_session().await?;
            channel.exec(true, command).await?;
            Ok::<_, russh::Error>(channel)
        })
        .await;
        match opened {
            Ok(Ok(channel)) => Ok(channel),
            Ok(Err(error)) => {
                *handle = None;
                Err(error.into())
            }
            Err(_) => {
                // A session that doesn't answer is given up, so the next try opens a new one.
                *handle = None;
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the server didn't open the channel",
                )
                .into())
            }
        }
    }

    /// Connects, checks the host key and logs in.
    async fn log_in(
        &self,
        errors: &mut DuplexStream,
    ) -> Result<Handle<SessionHandler>, LoginFailure> {
        let (banners_tx, mut banners) = mpsc::unbounded_channel();
        let login = self.connect_and_authenticate(banners_tx);
        tokio::pin!(login);
        let result = loop {
            tokio::select! {
                result = &mut login => break result,
                Some(banner) = banners.recv() => write_banner(errors, &banner).await,
            }
        };
        while let Ok(banner) = banners.try_recv() {
            write_banner(errors, &banner).await;
        }
        result
    }

    async fn connect_and_authenticate(
        &self,
        banners: mpsc::UnboundedSender<String>,
    ) -> Result<Handle<SessionHandler>, LoginFailure> {
        let login = &self.login;
        let verdict = Arc::new(Mutex::new(None));
        let handler = SessionHandler {
            host: login.host.clone(),
            port: login.port,
            known_hosts: login.known_hosts.clone(),
            pinned: login.pinned.clone(),
            verdict: Arc::clone(&verdict),
            banners,
        };
        let config = Arc::new(client::Config {
            keepalive_interval: Some(self.timing.keepalive),
            keepalive_max: self.timing.keepalive_max,
            inactivity_timeout: None,
            nodelay: true,
            ..Default::default()
        });
        let reached = timeout(self.timing.connect, async {
            let stream = eyeballs::connect(&login.host, login.port).await?;
            stream.set_nodelay(true)?;
            Ok::<_, io::Error>(client::connect_stream(config, stream, handler).await)
        })
        .await
        .map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "the server didn't answer in time")
        })??;
        let verdict = lock(&verdict).take();
        let mut handle = match (reached, verdict) {
            (_, Some(HostKeyVerdict::Changed)) => {
                return Err(LoginFailure::User(Error::HostKeyChanged));
            }
            (_, Some(HostKeyVerdict::Unknown(key))) => {
                let fingerprint = key.fingerprint.clone();
                *lock(&self.unconfirmed) = Some(key);
                return Err(LoginFailure::User(Error::HostKeyUnknown { fingerprint }));
            }
            (Ok(handle), Some(HostKeyVerdict::Known)) => handle,
            (Ok(_), None) => {
                return Err(
                    io::Error::other("the session came up without its host key checked").into(),
                );
            }
            (Err(error), _) => return Err(error.into()),
        };
        tracing::debug!(host = login.host, port = login.port, "host key checked");
        let method = self.authenticate(&mut handle).await?;
        tracing::debug!(method, "logged in");
        Ok(handle)
    }

    /// Logs in with `none`, then the key, then the password, each only when the server offers it; and says which one
    /// the server took.
    async fn authenticate(
        &self,
        handle: &mut Handle<SessionHandler>,
    ) -> Result<&'static str, LoginFailure> {
        let login = &self.login;
        let mut offered = match handle.authenticate_none(login.user.as_str()).await? {
            AuthResult::Success => return Ok("none"),
            AuthResult::Failure {
                remaining_methods, ..
            } => remaining_methods,
        };
        if handle.is_closed() {
            return Err(
                io::Error::other("the server closed the connection while logging in").into(),
            );
        }
        if let Some(key) = &login.key
            && offered.contains(&MethodKind::PublicKey)
        {
            let signer = PrivateKeyWithHashAlg::new(Arc::new(key.private_key().clone()), None);
            match handle
                .authenticate_publickey(login.user.as_str(), signer)
                .await?
            {
                AuthResult::Success => return Ok("publickey"),
                AuthResult::Failure {
                    remaining_methods, ..
                } => offered = remaining_methods,
            }
        }
        if let Some(password) = &login.password
            && offered.contains(&MethodKind::Password)
        {
            match handle
                .authenticate_password(login.user.as_str(), password.as_str())
                .await?
            {
                AuthResult::Success => return Ok("password"),
                AuthResult::Failure {
                    remaining_methods, ..
                } => offered = remaining_methods,
            }
        }
        if handle.is_closed() {
            return Err(
                io::Error::other("the server closed the connection while logging in").into(),
            );
        }
        Err(LoginFailure::User(Error::AuthFailed {
            reason: refusal(&offered),
        }))
    }
}

/// What a refused login tells the app: the methods the server takes, so it can say what to set up.
fn refusal(offered: &MethodSet) -> String {
    let names: Vec<&str> = offered.iter().map(<&str>::from).collect();
    if names.is_empty() {
        "the server offers no login method".to_owned()
    } else {
        format!("the server takes {}", names.join(", "))
    }
}

async fn write_banner(errors: &mut DuplexStream, banner: &str) {
    let mut text = banner.to_owned();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let _ = errors.write_all(text.as_bytes()).await;
}

/// Carries a command's pipes over its channel until the channel ends: stdin to the channel (then EOF), the channel's
/// data to stdout and its extended data to stderr. Returns the command's exit code (`None` for a signal or none
/// given), or `None` when the session was lost: the channel's messages stopped with no exit or close from the server.
/// A client that stops reading the output closes the channel, which ends the command.
async fn pump(channel: russh::Channel<client::Msg>, pipes: Pipes) -> Option<Option<i32>> {
    let Pipes {
        input,
        mut output,
        mut errors,
    } = pipes;
    let (mut reading, writing) = channel.split();
    let mut code = None;
    // Whether the channel ended by the server's word (an exit or a close) or by ours.
    let mut ended = false;
    {
        let feeding = async {
            let _ = writing.data(input).await;
            let _ = writing.eof().await;
        };
        let receiving = async {
            while let Some(message) = reading.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        if output.write_all(&data).await.is_err() {
                            ended = true;
                            break;
                        }
                    }
                    ChannelMsg::ExtendedData { data, ext: 1 } => {
                        let _ = errors.write_all(&data).await;
                    }
                    ChannelMsg::ExitStatus { exit_status } => {
                        code = i32::try_from(exit_status).ok();
                        ended = true;
                    }
                    ChannelMsg::ExitSignal { .. } => {
                        code = None;
                        ended = true;
                    }
                    ChannelMsg::Close => ended = true,
                    _ => {}
                }
            }
        };
        tokio::pin!(feeding, receiving);
        tokio::select! {
            () = &mut receiving => {}
            () = &mut feeding => receiving.await,
        }
    }
    let _ = writing.close().await;
    ended.then_some(code)
}

/// `russh`'s handler for a session: it checks the host key against corridor's known-hosts file, and hands the
/// server's banners over.
struct SessionHandler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    pinned: Option<String>,
    verdict: Arc<Mutex<Option<HostKeyVerdict>>>,
    banners: mpsc::UnboundedSender<String>,
}

impl client::Handler for SessionHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // A host certificate isn't pinned like a key; corridor takes none.
            *lock(&self.verdict) = Some(HostKeyVerdict::Changed);
            return Ok(false);
        };
        let verdict = host_key_verdict(
            &self.known_hosts,
            &self.host,
            self.port,
            key,
            self.pinned.as_deref(),
        )
        .await;
        let known = verdict == HostKeyVerdict::Known;
        *lock(&self.verdict) = Some(verdict);
        Ok(known)
    }

    fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let _ = self.banners.send(banner.to_owned());
        std::future::ready(Ok(()))
    }
}

/// Whether `key` is the host's, by corridor's known-hosts file: known; unknown, waiting for the user; or changed, a
/// hard stop. A key matching the fingerprint pinned in advance is written there and known; any other, with a pin,
/// is changed.
async fn host_key_verdict(
    known_hosts: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
    pinned: Option<&str>,
) -> HostKeyVerdict {
    let recorded = match russh::keys::known_hosts::known_host_keys_path(host, port, known_hosts) {
        Ok(recorded) => recorded,
        Err(error) => {
            tracing::warn!(%error, "corridor's known-hosts file can't be read");
            return HostKeyVerdict::Changed;
        }
    };
    if recorded
        .iter()
        .any(|(_, recorded)| recorded.key_data() == key.key_data())
    {
        return HostKeyVerdict::Known;
    }
    if !recorded.is_empty() {
        return HostKeyVerdict::Changed;
    }
    let unconfirmed = UnconfirmedKey {
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        line: known_hosts_line(host, port, key),
    };
    match pinned {
        None => HostKeyVerdict::Unknown(unconfirmed),
        Some(pinned) if pinned == unconfirmed.fingerprint => {
            match append_known_hosts(known_hosts, &unconfirmed.line).await {
                Ok(()) => {
                    tracing::info!(fingerprint = pinned, "pinned host key written");
                    HostKeyVerdict::Known
                }
                Err(error) => {
                    tracing::warn!(%error, "the pinned host key couldn't be written");
                    HostKeyVerdict::Changed
                }
            }
        }
        Some(_) => HostKeyVerdict::Changed,
    }
}

/// The key's line for a known-hosts file, as OpenSSH writes it: `host` on port 22, `[host]:port` on another.
fn known_hosts_line(host: &str, port: u16, key: &PublicKey) -> String {
    let key = PublicKey::new(key.key_data().clone(), "")
        .to_openssh()
        .expect("a host key read in the key exchange encodes");
    if port == 22 {
        format!("{host} {key}")
    } else {
        format!("[{host}]:{port} {key}")
    }
}

/// The first `https:` URL in `line`, up to the next space, quote or angle bracket, with any trailing sentence
/// punctuation dropped. Any other scheme is no URL to open.
fn https_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| {
            !c.is_whitespace() && !c.is_control() && !matches!(c, '"' | '\'' | '<' | '>')
        })
        .collect();
    let url = url.trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']);
    (url.len() > "https://".len()).then(|| url.to_owned())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
