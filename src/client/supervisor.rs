//! The connection's life (the design's §7): connect and serve the app's streams while connected; between
//! connections, wait out the backoff, stay offline, or stay failed. One task per client runs it.

mod link;

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::install::{self, Builds, InstallResult};
use super::{Error, State, backoff};
use crate::Endpoint;
use crate::names::Version;
use crate::transport::{Transport, no_key_waiting};
use crate::wire::messages::{Hello, StreamKind};

/// An app's stream for the life of the client. A subscription keeps its ticket across reconnects, under a new stream
/// ID on each connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Ticket(pub(crate) u64);

/// What the app's side asks of the connection.
#[derive(Debug)]
pub(crate) enum Command {
    Open(Request),
    /// The app dropped the stream before it ended.
    Cancel(Ticket),
    /// The app read this many bytes of a bytes stream.
    Consumed(Ticket, usize),
    Retry,
    GoOffline,
    /// The user confirmed the unknown host key with this fingerprint.
    Trust(String, oneshot::Sender<io::Result<()>>),
    Close(oneshot::Sender<()>),
}

/// A stream the app opens: its OPEN's payload, checked against the size limit, and where its frames go.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) ticket: Ticket,
    pub(crate) kind: StreamKind,
    pub(crate) payload: Vec<u8>,
    pub(crate) to_app: mpsc::UnboundedSender<StreamEvent>,
}

/// What reaches the app's side of a stream.
#[derive(Debug)]
pub(crate) enum StreamEvent {
    Msg(Bytes),
    Data(Bytes),
    /// The bridge ended the stream without an error.
    End,
    /// The subscription was opened again after a reconnect: events may have been missed.
    Resubscribed,
    /// The stream failed; nothing follows.
    Failed(Error),
}

/// The supervisor's timings: the design's, which tests shorten.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) first_backoff: Duration,
    pub(crate) max_backoff: Duration,
    /// Silence after which a ping goes out, and then after which the link counts as lost.
    pub(crate) ping_after: Duration,
    /// How long a bridge that has closed its output gets to exit.
    pub(crate) exit_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            first_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
            ping_after: Duration::from_secs(30),
            exit_wait: Duration::from_secs(5),
        }
    }
}

/// A stream the app wants open: it waits for a connection, or a free slot on it.
#[derive(Debug)]
struct PendingStream {
    kind: StreamKind,
    payload: Vec<u8>,
    to_app: mpsc::UnboundedSender<StreamEvent>,
    /// A subscription that was open when the link was lost; it says [`StreamEvent::Resubscribed`] when opened again.
    resubscribe: bool,
}

impl PendingStream {
    fn fail(self, error: Error) {
        let _ = self.to_app.send(StreamEvent::Failed(error));
    }
}

/// How a connection ended.
#[derive(Debug)]
enum Outcome {
    /// The link was lost, or never came up, for the reason given: tried again after a backoff.
    Lost(String),
    /// The bridge said nothing answers at the endpoint, for the reason given: tried again after a backoff.
    Unavailable(String),
    /// The start command said the bridge isn't there.
    Missing,
    Offline,
    Failed(Error),
    Closed(Option<oneshot::Sender<()>>),
}

/// How the bridge is started, and installed when it isn't there.
#[derive(Debug)]
pub(crate) struct StartConfig {
    /// The start command.
    pub(crate) command: String,
    /// The bridge's builds to install from.
    pub(crate) builds: Builds,
    /// corridor's version, which the install names and checks.
    pub(crate) version: Version,
    /// The protocol's endpoint, which an error about it names.
    pub(crate) endpoint: Endpoint,
}

/// How an install between connections ended.
enum InstallOutcome {
    Done,
    /// The connection broke during the install, for the reason given.
    Lost(String),
    Failed(Error),
    Stopped(NextStep),
}

/// What comes after a wait between connections.
#[derive(Debug)]
enum NextStep {
    Connect,
    Offline,
    Closed(Option<oneshot::Sender<()>>),
}

pub(crate) struct Supervisor<T> {
    transport: T,
    start: StartConfig,
    /// The client's HELLO: its app and the endpoint.
    hello: Hello,
    timing: Timing,
    commands: mpsc::UnboundedReceiver<Command>,
    state: watch::Sender<State>,
    wanted: BTreeMap<Ticket, PendingStream>,
}

impl<T: Transport> Supervisor<T> {
    pub(crate) fn new(
        transport: T,
        start: StartConfig,
        hello: Hello,
        timing: Timing,
        commands: mpsc::UnboundedReceiver<Command>,
        state: watch::Sender<State>,
    ) -> Self {
        Self {
            transport,
            start,
            hello,
            timing,
            commands,
            state,
            wanted: BTreeMap::new(),
        }
    }

    pub(crate) async fn run(mut self) {
        let mut attempt = 0_u32;
        // Whether the bridge was installed since the last connection that reached the HELLO.
        let mut installed = false;
        let reply = loop {
            self.state.send_replace(State::Connecting);
            let (outcome, connected) = self.connection().await;
            if connected {
                attempt = 0;
                installed = false;
            }
            let mut next = match outcome {
                Outcome::Lost(why) | Outcome::Unavailable(why) => {
                    attempt = attempt.saturating_add(1);
                    self.backoff(attempt, why).await
                }
                Outcome::Missing => match self.install(&mut installed).await {
                    InstallOutcome::Done => NextStep::Connect,
                    InstallOutcome::Lost(why) => {
                        attempt = attempt.saturating_add(1);
                        self.backoff(attempt, why).await
                    }
                    InstallOutcome::Failed(error) => {
                        attempt = 0;
                        self.stopped(State::Failed(error.clone()), &error).await
                    }
                    InstallOutcome::Stopped(next) => next,
                },
                Outcome::Offline => NextStep::Offline,
                Outcome::Failed(error) => {
                    attempt = 0;
                    self.stopped(State::Failed(error.clone()), &error).await
                }
                Outcome::Closed(reply) => NextStep::Closed(reply),
            };
            if let NextStep::Offline = next {
                attempt = 0;
                next = self.stopped(State::Offline, &Error::LinkLost).await;
            }
            if let NextStep::Closed(reply) = next {
                break reply;
            }
        };
        self.commands.close();
        for (_, wanted) in std::mem::take(&mut self.wanted) {
            wanted.fail(Error::Canceled);
        }
        self.state.send_replace(State::Offline);
        tracing::debug!("client closed");
        if let Some(reply) = reply {
            let _ = reply.send(());
        }
    }

    /// Installs the bridge from the client's builds, as [`State::Installing`], once between connections that
    /// reach the HELLO. Streams the app opens meanwhile wait for the connection.
    async fn install(&mut self, installed: &mut bool) -> InstallOutcome {
        if *installed {
            return InstallOutcome::Failed(Error::InstallFailed {
                reason: "the bridge is still missing after it was installed".into(),
            });
        }
        let work = install::install(
            &self.transport,
            &self.start.builds,
            &self.start.version,
            &self.state,
        );
        tokio::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return match done {
                    InstallResult::Done => {
                        *installed = true;
                        InstallOutcome::Done
                    }
                    InstallResult::Lost(why) => InstallOutcome::Lost(why),
                    InstallResult::Failed(error) => InstallOutcome::Failed(error),
                },
                command = self.commands.recv() => match command {
                    None => return InstallOutcome::Stopped(NextStep::Closed(None)),
                    Some(Command::Close(reply)) => return InstallOutcome::Stopped(NextStep::Closed(Some(reply))),
                    Some(Command::GoOffline) => return InstallOutcome::Stopped(NextStep::Offline),
                    Some(Command::Retry | Command::Consumed(..)) => {}
                    Some(Command::Open(request)) => want(&mut self.wanted, request),
                    Some(Command::Cancel(ticket)) => {
                        self.wanted.remove(&ticket);
                    }
                    Some(Command::Trust(_, reply)) => {
                        let _ = reply.send(Err(no_key_waiting()));
                    }
                },
            }
        }
    }

    /// Waits before attempt `attempt`, as [`State::Reconnecting`]. Streams the app opens meanwhile wait for the
    /// connection.
    async fn backoff(&mut self, attempt: u32, why: String) -> NextStep {
        let delay = backoff::delay(
            attempt,
            self.timing.first_backoff,
            self.timing.max_backoff,
            backoff::random(),
        );
        let at = Instant::now() + delay;
        tracing::debug!(attempt, ?delay, why, "reconnecting");
        self.state
            .send_replace(State::Reconnecting { attempt, at, why });
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(at) => return NextStep::Connect,
                command = self.commands.recv() => match command {
                    None => return NextStep::Closed(None),
                    Some(Command::Close(reply)) => return NextStep::Closed(Some(reply)),
                    Some(Command::Retry) => return NextStep::Connect,
                    Some(Command::GoOffline) => return NextStep::Offline,
                    Some(Command::Open(request)) => self.want(request),
                    Some(Command::Cancel(ticket)) => {
                        self.wanted.remove(&ticket);
                    }
                    Some(Command::Consumed(..)) => {}
                    Some(Command::Trust(_, reply)) => {
                        let _ = reply.send(Err(no_key_waiting()));
                    }
                },
            }
        }
    }

    /// Stays in `state` (offline or failed) until the app retries or closes. Calls and bytes streams fail with
    /// `error`, those waiting and those the app opens meanwhile; subscriptions wait, to be opened on the next
    /// connection.
    async fn stopped(&mut self, state: State, error: &Error) -> NextStep {
        self.state.send_replace(state);
        let waiting: Vec<Ticket> = self
            .wanted
            .iter()
            .filter(|(_, wanted)| wanted.kind != StreamKind::Subscribe)
            .map(|(ticket, _)| *ticket)
            .collect();
        for ticket in waiting {
            if let Some(wanted) = self.wanted.remove(&ticket) {
                wanted.fail(error.clone());
            }
        }
        loop {
            match self.commands.recv().await {
                None => return NextStep::Closed(None),
                Some(Command::Close(reply)) => return NextStep::Closed(Some(reply)),
                Some(Command::Retry) => return NextStep::Connect,
                Some(Command::Open(request)) if request.kind == StreamKind::Subscribe => {
                    self.want(request);
                }
                Some(Command::Open(request)) => {
                    let _ = request.to_app.send(StreamEvent::Failed(error.clone()));
                }
                Some(Command::Cancel(ticket)) => {
                    self.wanted.remove(&ticket);
                }
                Some(Command::GoOffline | Command::Consumed(..)) => {}
                Some(Command::Trust(fingerprint, reply)) => {
                    let waiting = matches!(
                        error,
                        Error::HostKeyUnknown { fingerprint: waiting } if *waiting == fingerprint
                    );
                    let trusted = if waiting {
                        self.transport.trust(&fingerprint).await
                    } else {
                        Err(no_key_waiting())
                    };
                    let connect = trusted.is_ok();
                    let _ = reply.send(trusted);
                    if connect {
                        return NextStep::Connect;
                    }
                }
            }
        }
    }

    fn want(&mut self, request: Request) {
        want(&mut self.wanted, request);
    }
}

fn want(wanted: &mut BTreeMap<Ticket, PendingStream>, request: Request) {
    wanted.insert(
        request.ticket,
        PendingStream {
            kind: request.kind,
            payload: request.payload,
            to_app: request.to_app,
            resubscribe: false,
        },
    );
}
