//! The client half: one [`Client`] per remote machine, carrying the app's calls, subscriptions and bytes streams on
//! one connection, and reconnecting when it drops (the design's §3.2 and §7).

mod backoff;
mod error;
mod install;
mod start;
mod state;
mod supervisor;
mod target;

use std::io;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::{mpsc, oneshot, watch};

pub(crate) use backoff::random;
pub use error::Error;
pub use install::Bridge;
pub use state::{HostInfo, State};
pub use target::Target;

use std::path::PathBuf;

use self::install::Source;
use self::supervisor::{Command, Incoming, Request, Start, Supervisor, Ticket, Timing};
use self::target::Reach;
use crate::Protocol;
use crate::bridge::VERSION as BRIDGE_VERSION;
use crate::names::{AppName, Version};
use crate::transport::Transport;
use crate::transport::local::Local;
use crate::transport::ssh::SystemSsh;
use crate::transport::ssh::open_ssh::{self, OpenSsh};
use crate::wire::frame::MAX_MSG;
use crate::wire::messages::{App, Hello, Open, StreamKind, WIRE_VERSION, from_payload, to_payload};

/// The app's link to one remote machine.
///
/// The connection comes up in the background and comes back by itself when it drops; [`state`](Self::state) says
/// where it stands. A request made before it is up waits for it (the first ones go with the HELLO, in one write); one
/// made while it is [`Offline`](State::Offline) or [`Failed`](State::Failed) fails at once. Cloning a client gives
/// another handle on the same connection, which ends once every handle is dropped.
///
/// # Examples
///
/// A client over [`Target::local`], with the app's remote side listening at its endpoint in the same program. (This
/// example puts corridor's bridge in the remote's home first, as corridor's install would.)
///
/// ```rust,standalone_crate,ignore-windows
/// # use serde::{Deserialize, Serialize};
/// # pub struct NotesLink;
/// # impl corridor::Protocol for NotesLink {
/// #     const NAME: &'static str = "notes";
/// #     const VERSION: u32 = 1;
/// #     const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/notes.sock");
/// #     type Call = Call;
/// #     type Reply = Vec<String>;
/// #     type Subscribe = ();
/// #     type Event = ();
/// # }
/// # #[derive(Serialize, Deserialize)]
/// # pub enum Call { Notebooks }
/// # struct Handler;
/// # impl corridor::remote::Handle<NotesLink> for Handler {
/// #     async fn call(&self, _: Call, _: &corridor::remote::Ctx) -> Result<Vec<String>, corridor::RemoteError> {
/// #         Ok(vec!["work".into(), "home".into()])
/// #     }
/// # }
/// use corridor::{Client, State, Target};
///
/// fn main() -> std::process::ExitCode {
/// #   if std::env::args().nth(1).as_deref() == Some("corridor") {
/// #       return corridor::__private::bridge_main();
/// #   }
/// #   let home = std::env::temp_dir().join(format!("notes-example-{}", std::process::id()));
/// #   corridor::__private::put_bridge(&home, &std::env::current_exe().unwrap()).unwrap();
///     let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
///     runtime.block_on(async {
///         let listener = tokio::net::UnixListener::bind(home.join("notes.sock")).unwrap();
///         tokio::spawn(corridor::remote::serve::<NotesLink, _>(listener, Handler));
///
///         let remote = Client::<NotesLink>::builder(Target::local(&home)).connect().unwrap();
///         assert_eq!(remote.call(Call::Notebooks).await.unwrap(), ["work", "home"]);
///         assert!(matches!(*remote.state().borrow(), State::Connected(_)));
///         remote.close().await;
///     });
/// #   std::fs::remove_dir_all(&home).unwrap();
///     std::process::ExitCode::SUCCESS
/// }
/// ```
pub struct Client<P: Protocol> {
    shared: Arc<Shared>,
    protocol: PhantomData<fn() -> P>,
}

struct Shared {
    commands: mpsc::UnboundedSender<Command>,
    state: watch::Receiver<State>,
    tickets: AtomicU64,
}

impl<P: Protocol> Clone for Client<P> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
            protocol: PhantomData,
        }
    }
}

impl<P: Protocol> std::fmt::Debug for Client<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("protocol", &P::NAME)
            .field("state", &*self.shared.state.borrow())
            .finish()
    }
}

impl<P: Protocol> Client<P> {
    /// A client for `target`, to configure and [`connect`](Builder::connect).
    #[must_use]
    pub fn builder(target: Target) -> Builder<P> {
        Builder {
            target,
            bridge: None,
            known_hosts: None,
            timing: Timing::default(),
            #[cfg(test)]
            programs: None,
            protocol: PhantomData,
        }
    }

    /// The connection's state, to watch.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<State> {
        self.shared.state.clone()
    }

    /// Sends a call and waits for its reply. Dropping the future cancels the call: its stream is reset, and the
    /// connection stays.
    ///
    /// # Errors
    ///
    /// [`Error::LinkLost`] when the connection dropped before the reply came (the call isn't resent); the handler's
    /// [`Error::Remote`]; [`Error::TooLarge`] for a request or a reply over 4 MiB; [`Error::ProtocolMismatch`] for a
    /// request that doesn't serialize or a reply that doesn't decode; when [`Offline`](State::Offline),
    /// [`Error::LinkLost`], and when [`Failed`](State::Failed), its error; [`Error::Canceled`] once the client is
    /// closed.
    pub async fn call(&self, call: P::Call) -> Result<P::Reply, Error> {
        let mut stream = self.open(StreamKind::Call, call)?;
        let incoming = stream.next().await;
        stream.done = true;
        match incoming {
            Some(Incoming::Msg(payload)) => from_payload(&payload)
                .map_err(|error| Error::mismatch(format!("the reply didn't decode: {error}"))),
            Some(Incoming::Failed(error)) => Err(error),
            Some(other) => Err(Error::mismatch(format!(
                "a call got {other:?} instead of a reply"
            ))),
            None => Err(Error::Canceled),
        }
    }

    /// Opens a subscription: its events, until the bridge ends it. After a reconnect corridor opens it again, and it
    /// yields [`Update::Resubscribed`] first, since events may have been missed. Dropping it ends it.
    ///
    /// # Errors
    ///
    /// [`Error::TooLarge`] for a request over 4 MiB, [`Error::ProtocolMismatch`] for one that doesn't serialize, and
    /// [`Error::Canceled`] once the client is closed. The rest come from [`Subscription::next`].
    pub fn subscribe(&self, request: P::Subscribe) -> Result<Subscription<P::Event>, Error> {
        Ok(Subscription {
            stream: self.open(StreamKind::Subscribe, request)?,
            ended: false,
            event: PhantomData,
        })
    }

    /// Opens a bytes stream: the bridge's raw data for `call`, read with flow control, so the bridge sends only as fast
    /// as the app reads. Dropping it ends it.
    ///
    /// # Errors
    ///
    /// As [`subscribe`](Self::subscribe). The rest come from reading, as an [`io::Error`] carrying the [`Error`].
    pub fn bytes(&self, call: P::Call) -> Result<ByteStream, Error> {
        Ok(ByteStream {
            stream: self.open(StreamKind::Bytes, call)?,
            chunk: Vec::new(),
            read: 0,
            finished: false,
            after: None,
        })
    }

    /// Connects again now: from [`Offline`](State::Offline) or [`Failed`](State::Failed) once the user has acted,
    /// or while [`Reconnecting`](State::Reconnecting), without waiting out the backoff (when the network is back,
    /// say).
    pub fn retry(&self) {
        let _ = self.shared.commands.send(Command::Retry);
    }

    /// Drops the connection and stays [`Offline`](State::Offline) until [`retry`](Self::retry). Calls in flight
    /// fail with [`Error::LinkLost`]; subscriptions are opened again on the next connection.
    pub fn go_offline(&self) {
        let _ = self.shared.commands.send(Command::GoOffline);
    }

    /// Trusts the host key the client [`Failed`](State::Failed) on, [`Error::HostKeyUnknown`] with `fingerprint`, once
    /// the user has confirmed that fingerprint, and connects again. The key goes in corridor's own known-hosts file
    /// ([`Builder::known_hosts`]), never the user's `~/.ssh/known_hosts`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] when no host key with that fingerprint waits for the user (the client isn't
    /// failed on one, or on another key); the error writing the file.
    pub async fn trust_host_key(&self, fingerprint: &str) -> io::Result<()> {
        let (reply, trusted) = oneshot::channel();
        self.shared
            .commands
            .send(Command::Trust(fingerprint.to_owned(), reply))
            .map_err(|_| crate::transport::no_key_waiting())?;
        trusted
            .await
            .unwrap_or_else(|_| Err(crate::transport::no_key_waiting()))
    }

    /// Ends the connection: the bridge's input closes and it exits. Requests in flight, and any made after,
    /// fail with [`Error::Canceled`].
    pub async fn close(&self) {
        let (reply, closed) = oneshot::channel();
        if self.shared.commands.send(Command::Close(reply)).is_ok() {
            let _ = closed.await;
        }
    }

    fn open<T: Serialize>(&self, kind: StreamKind, body: T) -> Result<AppStream, Error> {
        let body = serde_json::to_value(body)
            .map_err(|error| Error::mismatch(format!("the request didn't serialize: {error}")))?;
        let payload = to_payload(&Open { kind, body })
            .map_err(|error| Error::mismatch(format!("the request didn't serialize: {error}")))?;
        if payload.len() > MAX_MSG {
            return Err(Error::TooLarge);
        }
        let ticket = Ticket(self.shared.tickets.fetch_add(1, Ordering::Relaxed));
        let (to_app, incoming) = mpsc::unbounded_channel();
        self.shared
            .commands
            .send(Command::Open(Request {
                ticket,
                kind,
                payload,
                to_app,
            }))
            .map_err(|_| Error::Canceled)?;
        Ok(AppStream {
            ticket,
            incoming,
            commands: self.shared.commands.downgrade(),
            done: false,
        })
    }
}

/// How a [`Client`] connects; [`Client::builder`] makes one.
#[derive(Debug)]
pub struct Builder<P> {
    target: Target,
    bridge: Option<Bridge>,
    known_hosts: Option<PathBuf>,
    timing: Timing,
    /// The `ssh` and `ssh-keygen` to run, in place of those on `PATH`.
    #[cfg(test)]
    programs: Option<(PathBuf, PathBuf)>,
    protocol: PhantomData<fn() -> P>,
}

impl<P: Protocol> Builder<P> {
    /// Where corridor keeps the host keys the user confirmed, for [`Target::ssh`]. By default, a file of the app's
    /// own: `<config folder>/<NAME>/corridor/known_hosts`, the config folder being `$XDG_CONFIG_HOME` or `~/.config`
    /// on Linux, `~/Library/Application Support` on macOS and `%APPDATA%` on Windows.
    #[must_use]
    pub fn known_hosts(mut self, path: impl Into<PathBuf>) -> Self {
        self.known_hosts = Some(path.into());
        self
    }

    /// Where corridor's bridge comes from when the remote doesn't have this corridor version's ([`Bridge`]).
    /// Without one, a remote that doesn't have it is [`Error::InstallFailed`].
    #[must_use]
    pub fn bridge(mut self, program: Bridge) -> Self {
        self.bridge = Some(program);
        self
    }

    /// Starts connecting, in the background, and returns the client at once.
    ///
    /// # Errors
    ///
    /// [`Error::ProtocolMismatch`] when the protocol's `NAME` doesn't match `^[a-z0-9][a-z0-9.-]{0,63}$`, or its
    /// `ENDPOINT` is outside its pattern ([`Endpoint::unix`](crate::Endpoint::unix));
    /// [`Error::AuthFailed`] for an ssh destination that is empty, starts with `-` or has spaces or control
    /// characters, or when there is no home folder for the known-hosts file and none was given;
    /// [`Error::InstallFailed`] for an [`existing`](Bridge::existing) command that can't be started as it is.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub fn connect(self) -> Result<Client<P>, Error> {
        match self.target.0.clone() {
            Reach::Local { home } => self.connect_with(Local::new(home)),
            Reach::Ssh { destination } => {
                open_ssh::check_destination(&destination)
                    .map_err(|reason| Error::AuthFailed { reason })?;
                let known_hosts = self
                    .known_hosts
                    .clone()
                    .or_else(|| open_ssh::default_known_hosts(P::NAME))
                    .ok_or_else(|| Error::AuthFailed {
                        reason: "no home folder for corridor's known-hosts file".into(),
                    })?;
                #[cfg(test)]
                if let Some((ssh, keygen)) = self.programs.clone() {
                    let route = OpenSsh::with_keygen(destination, known_hosts, keygen);
                    return self.connect_with(SystemSsh::with_program(ssh, route));
                }
                self.connect_with(SystemSsh::new(OpenSsh::new(destination, known_hosts)))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    #[cfg(test)]
    pub(crate) fn programs(mut self, ssh: impl Into<PathBuf>, keygen: impl Into<PathBuf>) -> Self {
        self.programs = Some((ssh.into(), keygen.into()));
        self
    }

    pub(crate) fn connect_with<T: Transport + 'static>(
        self,
        transport: T,
    ) -> Result<Client<P>, Error> {
        let name = AppName::new(P::NAME)
            .map_err(|error| Error::mismatch(format!("the protocol's {error}")))?;
        let endpoint = P::ENDPOINT
            .spec()
            .map_err(|error| Error::mismatch(format!("the protocol's {error}")))?;
        let version =
            Version::new(BRIDGE_VERSION).expect("corridor's version matches the name pattern");
        let start = match self.bridge.map(|program| program.0) {
            Some(Source::Existing(program)) => {
                install::check_existing(&program)?;
                Start {
                    command: start::existing(&program),
                    missing: start::NOT_FOUND,
                    builds: None,
                    absent: format!("the bridge {program} isn't on the remote"),
                    version,
                }
            }
            builds => Start {
                command: start::command(&version),
                missing: start::MISSING,
                absent: "corridor's bridge isn't installed on the remote, and the client has no \
                         builds to install"
                    .into(),
                builds: match builds {
                    Some(Source::Bundled(dir)) => Some(dir),
                    _ => None,
                },
                version,
            },
        };
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let (state_tx, state) = watch::channel(State::Connecting);
        let hello = Hello {
            corridor: WIRE_VERSION,
            app: App {
                name,
                version: P::VERSION,
            },
            endpoint: Some(endpoint),
            host: None,
            error: None,
        };
        tokio::spawn(
            Supervisor::new(transport, start, hello, self.timing, commands_rx, state_tx).run(),
        );
        Ok(Client {
            shared: Arc::new(Shared {
                commands,
                state,
                tickets: AtomicU64::new(1),
            }),
            protocol: PhantomData,
        })
    }
}

/// The app's side of one stream: what the connection sends it, and a way back that doesn't keep the client alive.
#[derive(Debug)]
struct AppStream {
    ticket: Ticket,
    incoming: mpsc::UnboundedReceiver<Incoming>,
    commands: mpsc::WeakUnboundedSender<Command>,
    /// Whether the stream is over, so dropping it cancels nothing.
    done: bool,
}

impl AppStream {
    async fn next(&mut self) -> Option<Incoming> {
        self.incoming.recv().await
    }

    fn send(&self, command: Command) {
        if let Some(commands) = self.commands.upgrade() {
            let _ = commands.send(command);
        }
    }
}

impl Drop for AppStream {
    fn drop(&mut self) {
        if !self.done {
            self.send(Command::Cancel(self.ticket));
        }
    }
}

/// What a subscription yields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update<E> {
    /// An event.
    Event(E),
    /// The subscription was opened again after a reconnect: events may have been missed, so the app reloads what it
    /// shows.
    Resubscribed,
}

/// A subscription's events, from [`Client::subscribe`]. Dropping it ends the subscription.
#[derive(Debug)]
pub struct Subscription<E> {
    stream: AppStream,
    ended: bool,
    event: PhantomData<fn() -> E>,
}

impl<E: DeserializeOwned> Subscription<E> {
    /// The next update, or `None` once the subscription has ended. It waits across reconnects.
    ///
    /// # Errors
    ///
    /// The handler's [`Error::Remote`], or [`Error::Canceled`] once the client is closed, each the last item; an
    /// event that doesn't decode is [`Error::ProtocolMismatch`], and the subscription goes on.
    pub async fn next(&mut self) -> Option<Result<Update<E>, Error>> {
        if self.ended {
            return None;
        }
        let item = match self.stream.next().await {
            Some(Incoming::Msg(payload)) => from_payload(&payload)
                .map(Update::Event)
                .map_err(|error| Error::mismatch(format!("an event didn't decode: {error}"))),
            Some(Incoming::Resubscribed) => Ok(Update::Resubscribed),
            Some(Incoming::Data(_)) => Err(Error::mismatch("a subscription got DATA")),
            Some(Incoming::End) => {
                self.end();
                return None;
            }
            Some(Incoming::Failed(error)) => {
                self.end();
                Err(error)
            }
            None => {
                self.end();
                Err(Error::Canceled)
            }
        };
        Some(item)
    }

    fn end(&mut self) {
        self.ended = true;
        self.stream.done = true;
    }
}

/// A bytes stream's data, from [`Client::bytes`]. Reading gives the bridge credit to send more. A failure reads as an
/// [`io::Error`] whose inner error is the [`Error`].
#[derive(Debug)]
pub struct ByteStream {
    stream: AppStream,
    chunk: Vec<u8>,
    read: usize,
    finished: bool,
    /// What came after the data a read gave back, kept for the next read: the stream's end or its failure.
    after: Option<Incoming>,
}

impl ByteStream {
    fn finish(&mut self, error: Option<Error>) -> Poll<io::Result<()>> {
        self.finished = true;
        self.stream.done = true;
        Poll::Ready(error.map_or(Ok(()), |error| Err(io::Error::other(error))))
    }
}

impl AsyncRead for ByteStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        // Fills `buf` from every chunk already here, and gives credit back once for all of it.
        let mut given = 0;
        let outcome = loop {
            if this.read < this.chunk.len() {
                let n = (this.chunk.len() - this.read).min(buf.remaining());
                buf.put_slice(&this.chunk[this.read..this.read + n]);
                this.read += n;
                given += n;
                if buf.remaining() == 0 {
                    break Poll::Ready(Ok(()));
                }
                continue;
            }
            if this.finished {
                break Poll::Ready(Ok(()));
            }
            let incoming = match this.after.take() {
                Some(incoming) => incoming,
                None => match this.stream.incoming.poll_recv(cx) {
                    Poll::Ready(Some(incoming)) => incoming,
                    Poll::Ready(None) => Incoming::Failed(Error::Canceled),
                    Poll::Pending if given > 0 => break Poll::Ready(Ok(())),
                    Poll::Pending => break Poll::Pending,
                },
            };
            match incoming {
                Incoming::Data(data) => {
                    this.chunk = data;
                    this.read = 0;
                }
                Incoming::Msg(_) | Incoming::Resubscribed => {}
                // The data already given goes back first; the end or the failure comes with the next read.
                end @ (Incoming::End | Incoming::Failed(_)) if given > 0 => {
                    this.after = Some(end);
                    break Poll::Ready(Ok(()));
                }
                Incoming::End => break this.finish(None),
                Incoming::Failed(error) => break this.finish(Some(error)),
            }
        };
        if given > 0 {
            this.stream
                .send(Command::Consumed(this.stream.ticket, given));
        }
        outcome
    }
}

#[cfg(test)]
mod tests;
