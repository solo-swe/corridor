//! An SSH server in the test process for the direct transport (the design's §4.5 and §10): `russh`'s server half on
//! a loopback port, so the direct transport's tests need no network beyond loopback and no system `sshd`.
//!
//! It runs each exec request through `sh -c` in a home of its own, with no environment but `HOME` and `PATH`, as the
//! `Local` transport does. Its [`Settings`] are the switches for the cases §10 lists: the host key, the login methods
//! it offers and the key and password it takes, an auth banner, text on stderr before each command, a login or a
//! command held until [`DirectServer::release`], and [`DirectServer::silence`] for a server that stops answering. A
//! change to the settings applies to the next connection, on the same port. Its [`Log`] says what clients asked for:
//! each login attempt, each command, and each request it refuses (a pty, forwarding, an agent, a shell).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use russh::keys::ssh_key::rand_core::UnwrapErr;
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{
    Auth, ChannelOpenHandle, Handler, Msg, PublicKeyOffer, Session, VerifiedPublicKey,
};
use russh::{Channel, ChannelId, ChannelMsg, MethodKind, MethodSet};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

/// A login method the server offers, or a client tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `none`: a Tailscale SSH server takes it on the tailnet's word.
    None,
    /// `publickey`.
    PublicKey,
    /// `password`.
    Password,
    /// `keyboard-interactive`, which the server never offers.
    KeyboardInteractive,
}

/// The server's switches. A change applies to the next connection.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The host key it proves itself with.
    pub host_key: PrivateKey,
    /// The methods it offers, and lists when it refuses one.
    pub offers: Vec<Method>,
    /// The public key it takes, if any.
    pub key: Option<PublicKey>,
    /// The password it takes, if any.
    pub password: Option<String>,
    /// An auth banner, sent before the first login attempt is answered.
    pub banner: Option<String>,
    /// Text written on each command's stderr before the command runs.
    pub stderr: Option<String>,
    /// Whether an accepted `none` login waits for [`DirectServer::release`] before it is let in.
    ///
    /// `russh`'s server writes nothing while it waits on its handler, so the [`banner`](Self::banner) reaches the
    /// client with the login's answer, just before it, not while the login is held. A URL that must arrive while the
    /// client waits goes on stderr instead, with [`holds_command`](Self::holds_command).
    pub holds_login: bool,
    /// Whether each command waits for [`DirectServer::release`], after its [`stderr`](Self::stderr) text, before it
    /// runs.
    pub holds_command: bool,
}

impl Settings {
    /// A new host key, offering `publickey` and `password` and taking neither; no banner, nothing held.
    pub fn new() -> Self {
        Self {
            host_key: host_key(),
            offers: vec![Method::PublicKey, Method::Password],
            key: None,
            password: None,
            banner: None,
            stderr: None,
            holds_login: false,
            holds_command: false,
        }
    }
}

/// A new Ed25519 host key.
pub fn host_key() -> PrivateKey {
    PrivateKey::random(&mut UnwrapErr(getrandom::SysRng), Algorithm::Ed25519).unwrap()
}

/// What clients asked the server for, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Log {
    /// The TCP connections taken.
    pub connections: usize,
    /// Each login attempt: the user and the method.
    pub attempts: Vec<(String, Method)>,
    /// Each exec request's command.
    pub commands: Vec<String>,
    /// Each request refused: `pty-req`, `x11-req`, `env`, `shell`, `subsystem`, `auth-agent-req`, `tcpip-forward`,
    /// `streamlocal-forward`, and the channels `x11`, `direct-tcpip` and `direct-streamlocal`.
    pub refused: Vec<&'static str>,
}

/// The server, listening on a loopback port until dropped.
pub struct DirectServer {
    port: u16,
    shared: Arc<ServerState>,
    accepting: JoinHandle<()>,
}

/// What the server and its connections share: its home, settings, log, release and the connections' silence flags.
struct ServerState {
    home: PathBuf,
    settings: Mutex<Settings>,
    log: Mutex<Log>,
    released: watch::Sender<bool>,
    silence_flags: Mutex<Vec<Weak<AtomicBool>>>,
}

impl DirectServer {
    /// Starts the server with `settings`, running commands in `home`.
    pub async fn start(home: &Path, settings: Settings) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(ServerState {
            home: home.to_owned(),
            settings: Mutex::new(settings),
            log: Mutex::new(Log::default()),
            released: watch::Sender::new(false),
            silence_flags: Mutex::new(Vec::new()),
        });
        let accepting = tokio::spawn(accept(listener, Arc::clone(&shared)));
        Self {
            port,
            shared,
            accepting,
        }
    }

    /// The loopback port it listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Its settings, to read or change for the next connection.
    pub fn settings(&self) -> MutexGuard<'_, Settings> {
        self.shared.settings.lock().unwrap()
    }

    /// What clients have asked for so far.
    pub fn log(&self) -> Log {
        self.shared.log.lock().unwrap().clone()
    }

    /// Lets held logins and commands go on, and those held later too.
    pub fn release(&self) {
        self.shared.released.send_replace(true);
    }

    /// Makes every connection open now stop answering, as a server that hangs or a network that drops packets: it
    /// reads nothing more and what it writes goes nowhere, and the connection stays open. Later connections answer.
    pub fn silence(&self) {
        for flag in self.shared.silence_flags.lock().unwrap().drain(..) {
            if let Some(flag) = flag.upgrade() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Drop for DirectServer {
    /// Ends the server, its connections and their commands.
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

/// Takes connections until aborted; aborting it ends them all, since the sessions are its own tasks.
async fn accept(listener: TcpListener, shared: Arc<ServerState>) {
    let mut sessions = JoinSet::new();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        stream.set_nodelay(true).unwrap();
        let silenced = Arc::new(AtomicBool::new(false));
        shared
            .silence_flags
            .lock()
            .unwrap()
            .push(Arc::downgrade(&silenced));
        shared.log.lock().unwrap().connections += 1;
        let settings = shared.settings.lock().unwrap().clone();
        let config = Arc::new(russh::server::Config {
            methods: listed(&settings.offers),
            keys: vec![settings.host_key.clone()],
            auth_rejection_time: Duration::ZERO,
            auth_rejection_time_initial: Some(Duration::ZERO),
            inactivity_timeout: None,
            ..Default::default()
        });
        let handler = Connection {
            shared: Arc::clone(&shared),
            settings,
            channels: HashMap::new(),
            commands: JoinSet::new(),
        };
        sessions.spawn(async move {
            if let Ok(session) =
                russh::server::run_stream(config, SilenceableStream { stream, silenced }, handler)
                    .await
            {
                let _ = session.await;
            }
        });
    }
}

/// The methods a refusal lists: those offered, but `none`, which a server never lists.
fn listed(offers: &[Method]) -> MethodSet {
    let kinds: Vec<MethodKind> = offers
        .iter()
        .filter_map(|method| match method {
            Method::None | Method::KeyboardInteractive => None,
            Method::PublicKey => Some(MethodKind::PublicKey),
            Method::Password => Some(MethodKind::Password),
        })
        .collect();
    MethodSet::from(kinds.as_slice())
}

/// One client's connection.
struct Connection {
    shared: Arc<ServerState>,
    /// The settings as they were when it connected.
    settings: Settings,
    /// Session channels opened and not yet given a command.
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Its commands, ended with it.
    commands: JoinSet<()>,
}

impl Connection {
    fn attempt(&self, user: &str, method: Method) {
        self.shared
            .log
            .lock()
            .unwrap()
            .attempts
            .push((user.to_owned(), method));
    }

    fn refuse(&self, what: &'static str) {
        self.shared.log.lock().unwrap().refused.push(what);
    }

    fn offers(&self, method: Method) -> bool {
        self.settings.offers.contains(&method)
    }

    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(listed(&self.settings.offers)),
            partial_success: false,
        }
    }

    fn takes_key(&self, key: &PublicKey) -> bool {
        self.offers(Method::PublicKey)
            && self
                .settings
                .key
                .as_ref()
                .is_some_and(|taken| taken.key_data() == key.key_data())
    }

    async fn released(&self) {
        let mut released = self.shared.released.subscribe();
        let _ = released.wait_for(|released| *released).await;
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "russh's handler is written as async fns; most of these answer at once"
)]
impl Handler for Connection {
    type Error = russh::Error;

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.settings.banner.clone())
    }

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.attempt(user, Method::None);
        if !self.offers(Method::None) {
            return Ok(self.reject());
        }
        if self.settings.holds_login {
            self.released().await;
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.attempt(user, Method::PublicKey);
        Ok(if self.takes_key(offer.public_key) {
            Auth::Accept
        } else {
            self.reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.takes_key(key.public_key) {
            Auth::Accept
        } else {
            self.reject()
        })
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.attempt(user, Method::Password);
        let taken =
            self.offers(Method::Password) && self.settings.password.as_deref() == Some(password);
        Ok(if taken { Auth::Accept } else { self.reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        _response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        self.attempt(user, Method::KeyboardInteractive);
        Ok(self.reject())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.shared
            .log
            .lock()
            .unwrap()
            .commands
            .push(command.clone());
        let Some(open) = self.channels.remove(&channel) else {
            return session.channel_failure(channel);
        };
        session.channel_success(channel)?;
        let held = self
            .settings
            .holds_command
            .then(|| self.shared.released.subscribe());
        self.commands.spawn(run(
            open,
            command,
            self.shared.home.clone(),
            self.settings.stderr.clone(),
            held,
        ));
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("pty-req");
        session.channel_failure(channel)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _single_connection: bool,
        _x11_auth_protocol: &str,
        _x11_auth_cookie: &str,
        _x11_screen_number: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("x11-req");
        session.channel_failure(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _variable_name: &str,
        _variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("env");
        session.channel_failure(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("shell");
        session.channel_failure(channel)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("subsystem");
        session.channel_failure(channel)
    }

    async fn agent_request(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.refuse("auth-agent-req");
        Ok(false)
    }

    async fn tcpip_forward(
        &mut self,
        _address: &str,
        _port: &mut u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.refuse("tcpip-forward");
        Ok(false)
    }

    async fn streamlocal_forward(
        &mut self,
        _socket_path: &str,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.refuse("streamlocal-forward");
        Ok(false)
    }

    async fn channel_open_x11(
        &mut self,
        _channel: Channel<Msg>,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("x11");
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("direct-tcpip");
        Ok(())
    }

    async fn channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.refuse("direct-streamlocal");
        Ok(())
    }
}

/// Runs `command` on `channel` as `sshd` would: its stdin from the channel's data, its stdout and stderr back, then
/// its exit status, EOF and close. A channel that goes away ends the command.
async fn run(
    channel: Channel<Msg>,
    command: String,
    home: PathBuf,
    stderr: Option<String>,
    held: Option<watch::Receiver<bool>>,
) {
    let (mut incoming, outgoing) = channel.split();
    if let Some(text) = stderr {
        let _ = outgoing.extended_data_bytes(1, text.into_bytes()).await;
    }
    if let Some(mut released) = held {
        let _ = released.wait_for(|released| *released).await;
    }
    let child = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            let _ = outgoing
                .extended_data_bytes(1, format!("sh: {error}\n").into_bytes())
                .await;
            let _ = outgoing.exit_status(127).await;
            let _ = outgoing.eof().await;
            let _ = outgoing.close().await;
            return;
        }
    };
    let mut input = child.stdin.take();
    let mut output = child.stdout.take().unwrap();
    let mut errors = child.stderr.take().unwrap();
    // Until the channel goes away: its data to the command's stdin, and its EOF closing it.
    let feeding = async {
        while let Some(message) = incoming.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if let Some(stdin) = input.as_mut()
                        && stdin.write_all(&data).await.is_err()
                    {
                        input = None;
                    }
                }
                ChannelMsg::Eof => input = None,
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    };
    let finishing = async {
        let mut to_output = outgoing.make_writer();
        let mut to_errors = outgoing.make_writer_ext(Some(1));
        let _ = tokio::join!(
            tokio::io::copy(&mut output, &mut to_output),
            tokio::io::copy(&mut errors, &mut to_errors),
        );
        child.wait().await
    };
    tokio::select! {
        status = finishing => {
            let code = status.ok().and_then(|status| status.code()).unwrap_or(255);
            let _ = outgoing.exit_status(u32::try_from(code).unwrap_or(255)).await;
            let _ = outgoing.eof().await;
            let _ = outgoing.close().await;
        }
        () = feeding => {}
    }
}

/// A connection's stream that can be made to stop answering: once `silenced` is set, it reads nothing more and its
/// writes go nowhere, while the TCP connection stays open.
struct SilenceableStream {
    stream: TcpStream,
    silenced: Arc<AtomicBool>,
}

impl SilenceableStream {
    fn is_silenced(&self) -> bool {
        self.silenced.load(Ordering::SeqCst)
    }
}

impl AsyncRead for SilenceableStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.is_silenced() {
            return Poll::Pending;
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for SilenceableStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.is_silenced() {
            return Poll::Ready(Ok(buf.len()));
        }
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.is_silenced() {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.is_silenced() {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
