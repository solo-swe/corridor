//! One connection: the pipelined start, the bridge's HELLO, the app's streams on it, the keep-alive ping, and how it
//! ended. A reader task and a writer task move the frames; this loop decides.

use std::collections::HashMap;
use std::io;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use super::{Command, Error, Outcome, State, StreamEvent, Supervisor, Ticket};
use crate::client::{HostInfo, LinkLoss};
use crate::protocol::{Range, agree};
use crate::transport::{Channel, Transport};
use crate::wire::flow::RecvWindow;
use crate::wire::frame::{Frame, Kind};
use crate::wire::io::{FrameReader, FrameWriter, PreambleError, ReadError};
use crate::wire::messages::{
    ENDPOINT_UNAVAILABLE, End, EndError, Hello, NO_ANSWER, NOT_CORRIDOR, OTHER_CORRIDOR, Open,
    StreamKind, WIRE_VERSION, from_payload, to_payload,
};
use crate::{Fix, RemoteError, Versions};

/// The bridge's exit code for a protocol failure, before or after its HELLO.
const PROTOCOL_EXIT: i32 = 70;
use crate::wire::streams::{Opener, StreamError, StreamId};

/// Frames read ahead of the loop; beyond them, the reader waits and the bridge's writes with it.
const INBOUND: usize = 64;
/// Frames written in one flush.
const BATCH: usize = 32;
/// How much of the bridge's standard error is kept, to log when the connection ends.
const STDERR_TAIL: usize = 4096;
/// How much of one stderr line, before the HELLO, is read for an approval URL.
const LINE_MAX: usize = 4096;

/// What the reader task tells the loop.
#[derive(Debug)]
enum ReaderMessage {
    /// The bridge's preamble came: it runs.
    Started,
    Frame(Frame),
    NoPreamble(PreambleError),
    /// Reading failed, or the stream ended inside a frame.
    Broken(String),
    /// What came isn't frames.
    Garbled(String),
    Ended,
}

/// Why the loop stopped.
#[derive(Debug)]
enum StopReason {
    Closed(Option<tokio::sync::oneshot::Sender<()>>),
    Offline,
    Failed(Error),
    /// The bridge couldn't reach the endpoint, or it didn't answer: its calls fail with this error, and the client
    /// tries again, saying why.
    Unavailable(Error, LinkLoss),
    Lost(LinkLoss),
    /// Reading from or writing to the bridge failed. Before its HELLO, how the start command exited says why: a
    /// missing bridge's exit can come after the client's first write already failed.
    Broken(String),
    /// The bridge's output isn't frames. Before its HELLO, as `Broken`.
    Garbled(String),
    NoPreamble(PreambleError),
    Ended,
}

/// A stream open on this connection.
#[derive(Debug)]
struct OpenStream {
    /// The app's stream; `None` for the keep-alive ping.
    ticket: Option<Ticket>,
    kind: StreamKind,
    /// Whether a call's reply has come.
    replied: bool,
    /// A bytes stream's flow control.
    window: Option<RecvWindow>,
}

/// The connection's own state.
struct Link {
    out: mpsc::UnboundedSender<Frame>,
    opener: Opener,
    live: HashMap<StreamId, OpenStream>,
    by_ticket: HashMap<Ticket, StreamId>,
    /// Whether the bridge's HELLO has come.
    hello: bool,
    /// When a frame last came.
    heard: Instant,
    /// When the outstanding ping went out.
    ping: Option<Instant>,
    /// Whether the login waits for the user's approval: a held login isn't silence, so no deadline runs until the
    /// next frame (the design's §4.4).
    held: bool,
    /// Why the connection can't go on, found while handling an event.
    broken: Option<String>,
}

impl Link {
    fn send(&mut self, frame: Frame) {
        if self.out.send(frame).is_err() {
            self.broken
                .get_or_insert_with(|| "writing to the bridge failed".into());
        }
    }

    fn open(&mut self, kind: StreamKind, ticket: Option<Ticket>, payload: Vec<u8>) -> bool {
        let id = match self.opener.open() {
            Ok(id) => id,
            Err(StreamError::Exhausted) => {
                self.broken
                    .get_or_insert_with(|| "the connection used up its stream IDs".into());
                return false;
            }
            Err(_) => return false,
        };
        match Frame::new(Kind::Open, id, payload) {
            Ok(frame) => self.send(frame),
            Err(error) => {
                tracing::error!(%error, "an OPEN over the limit reached the connection");
                self.opener.close(id);
                return false;
            }
        }
        self.live.insert(
            id,
            OpenStream {
                ticket,
                kind,
                replied: false,
                window: (kind == StreamKind::Bytes).then(RecvWindow::new),
            },
        );
        if let Some(ticket) = ticket {
            self.by_ticket.insert(ticket, id);
        }
        true
    }

    /// Forgets a stream that ended; it frees its slot.
    fn remove(&mut self, id: StreamId) -> Option<OpenStream> {
        let live = self.live.remove(&id)?;
        self.opener.close(id);
        if let Some(ticket) = live.ticket {
            self.by_ticket.remove(&ticket);
        }
        Some(live)
    }

    /// When the loop should act if nothing comes: send a ping, or, with one out, give the link up.
    fn deadline(&self, after: std::time::Duration) -> Instant {
        match self.ping {
            None => self.heard + after,
            Some(sent) => self.heard.max(sent) + after,
        }
    }

    fn on_deadline(&mut self) -> Option<StopReason> {
        if self.ping.is_some() {
            return Some(StopReason::Lost(LinkLoss::BridgeSilent));
        }
        let payload = to_payload(&Open {
            kind: StreamKind::Ping,
            body: serde_json::Value::Null,
        })
        .expect("an OPEN always serializes");
        if self.open(StreamKind::Ping, None, payload) {
            tracing::trace!("ping");
            self.ping = Some(Instant::now());
        } else {
            self.heard = Instant::now();
        }
        None
    }
}

impl<T: Transport> Supervisor<T> {
    /// Runs one connection, to its end; and whether it got as far as the bridge's HELLO.
    pub(super) async fn connection(&mut self) -> (Outcome, bool) {
        let channel = match self.transport.open(&self.start.command).await {
            Ok(channel) => channel,
            Err(error) => {
                tracing::warn!(%error, "starting the bridge failed");
                return (Outcome::Lost(LinkLoss::Network(error.to_string())), false);
            }
        };
        let Channel {
            input,
            output,
            errors,
            exit,
        } = channel;
        let (inbound_tx, mut inbound) = mpsc::channel(INBOUND);
        let reading = TaskGuard(tokio::spawn(read(output, inbound_tx)));
        let (lines_tx, lines_rx) = mpsc::unbounded_channel();
        let mut lines = Some(lines_rx);
        let stderr = TaskGuard(tokio::spawn(tail(errors, lines_tx)));
        let (out, frames) = mpsc::unbounded_channel();
        let writing = tokio::spawn(write(input, frames));
        let mut link = Link {
            out,
            opener: Opener::new(),
            live: HashMap::new(),
            by_ticket: HashMap::new(),
            hello: false,
            heard: Instant::now(),
            ping: None,
            held: false,
            broken: None,
        };
        link.send(
            Frame::new(
                Kind::Hello,
                StreamId::CONNECTION,
                to_payload(&self.hello).expect("a HELLO always serializes"),
            )
            .expect("a HELLO is far under the 4 MiB limit"),
        );
        self.open_waiting(&mut link);

        let stop = loop {
            let deadline = link.deadline(self.timing.ping_after);
            let stop = tokio::select! {
                command = self.commands.recv() => self.on_command(&mut link, command),
                inbound = inbound.recv() => match inbound {
                    Some(ReaderMessage::Started) => {
                        self.on_started(&mut link);
                        None
                    }
                    Some(ReaderMessage::Frame(frame)) => self.on_frame(&mut link, frame),
                    Some(ReaderMessage::NoPreamble(error)) => Some(StopReason::NoPreamble(error)),
                    Some(ReaderMessage::Broken(why)) => Some(StopReason::Broken(why)),
                    Some(ReaderMessage::Garbled(why)) => Some(StopReason::Garbled(why)),
                    Some(ReaderMessage::Ended) | None => Some(StopReason::Ended),
                },
                () = tokio::time::sleep_until(deadline), if !link.held => link.on_deadline(),
                said = next_line(&mut lines), if !link.hello => {
                    match said {
                        Some(said) => self.on_stderr_line(&mut link, &said),
                        None => lines = None,
                    }
                    None
                }
            };
            if let Some(stop) = stop.or_else(|| link.broken.take().map(StopReason::Broken)) {
                break stop;
            }
            if link.hello {
                // Past the HELLO a line asks nothing: the tail stops handing them over.
                lines = None;
            }
        };
        drop(reading);
        let connected = link.hello;
        let ending = Teardown {
            writing,
            exit,
            stderr,
        };
        (self.wrap_up(stop, link, ending).await, connected)
    }

    /// What a stopped connection's end comes to. A bridge that ended, or whose pipes broke, before its HELLO is
    /// asked how it exited.
    async fn wrap_up(&mut self, stop: StopReason, mut link: Link, ending: Teardown) -> Outcome {
        let Teardown {
            writing,
            exit,
            stderr,
        } = ending;
        let outcome = match stop {
            StopReason::Closed(reply) => {
                drop(link);
                let _ = timeout(self.timing.exit_wait, writing).await;
                let _ = timeout(self.timing.exit_wait, exit).await;
                return Outcome::Closed(reply);
            }
            StopReason::Offline => Outcome::Offline,
            StopReason::Failed(error) => Outcome::Failed(error),
            StopReason::Unavailable(error, loss) => {
                tracing::warn!(%loss, "the endpoint is unavailable");
                self.lose(&mut link, &error);
                return Outcome::Lost(loss);
            }
            StopReason::Lost(why) => {
                tracing::warn!(%why, "the link was lost");
                Outcome::Lost(why)
            }
            StopReason::Broken(why) if link.hello => {
                tracing::warn!(why, "the link was lost");
                Outcome::Lost(LinkLoss::Network(why))
            }
            StopReason::Garbled(why) if link.hello => {
                tracing::warn!(why, "the link was lost");
                Outcome::Lost(LinkLoss::BridgeMisbehaved(format!(
                    "the bridge's output isn't corridor's wire: {why}"
                )))
            }
            StopReason::NoPreamble(PreambleError::TooMuchNoise { .. }) => Outcome::Failed(
                Error::violation("no preamble in the first 64 KiB of the remote's output"),
            ),
            stop @ (StopReason::Broken(_)
            | StopReason::Garbled(_)
            | StopReason::NoPreamble(_)
            | StopReason::Ended) => {
                let ended = match stop {
                    StopReason::Broken(why) | StopReason::Garbled(why) => why,
                    _ if link.hello => "the bridge ended".to_owned(),
                    _ => "the connection ended before the bridge answered".to_owned(),
                };
                drop(std::mem::replace(
                    &mut link.out,
                    mpsc::unbounded_channel().0,
                ));
                let exited = timeout(self.timing.exit_wait, exit).await.ok();
                let code = match &exited {
                    Some(Ok(code)) => *code,
                    _ => None,
                };
                let tail = timeout(self.timing.exit_wait, stderr.join())
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                tracing::debug!(?code, stderr = %tail.escape_ascii(), "the bridge ended");
                if link.hello {
                    Outcome::Lost(self.ended(true, exited.as_ref(), &tail, &ended))
                } else if code == Some(crate::client::start::MISSING) {
                    Outcome::Missing
                } else if code == Some(PROTOCOL_EXIT) {
                    let said = String::from_utf8_lossy(&tail);
                    let said = said.trim().lines().last().unwrap_or("").trim();
                    Outcome::Failed(Error::violation(format!(
                        "the bridge refused the connection: {}",
                        said.chars().take(500).collect::<String>()
                    )))
                } else if let Some(error) = self.transport.explain(code, &tail).await {
                    Outcome::Failed(error)
                } else {
                    Outcome::Lost(self.ended(false, exited.as_ref(), &tail, &ended))
                }
            }
        };
        let error = match &outcome {
            // No bridge ran, so nothing the client sent was seen: its streams wait for the next connection.
            Outcome::Missing => return outcome,
            Outcome::Failed(error) => error.clone(),
            _ => Error::LinkLost,
        };
        self.lose(&mut link, &error);
        outcome
    }

    /// Which side ended a connection whose start command has exited (or not, in time), past its HELLO or not:
    /// `ended` says what the client saw. The bridge exits 0 only once its endpoint has closed its side: past the HELLO,
    /// the app's remote side closed the connection.
    fn ended(
        &self,
        hello: bool,
        exited: Option<&io::Result<Option<i32>>>,
        stderr: &[u8],
        ended: &str,
    ) -> LinkLoss {
        let why = ended_why(exited, stderr, ended);
        let code = match exited {
            Some(Err(_)) => return LinkLoss::Network(why),
            Some(Ok(code)) => *code,
            None => None,
        };
        if hello && code == Some(0) {
            LinkLoss::RemoteSideClosed
        } else if self.transport.failed_itself(code, stderr) {
            LinkLoss::Network(why)
        } else {
            LinkLoss::BridgeEnded { code, why }
        }
    }

    /// Opens the streams the app wants that aren't open yet, while slots are free.
    fn open_waiting(&mut self, link: &mut Link) {
        for (ticket, wanted) in &mut self.wanted {
            if link.by_ticket.contains_key(ticket) {
                continue;
            }
            if !link.open(wanted.kind, Some(*ticket), wanted.payload.clone()) {
                return;
            }
            // Before the HELLO the connection may yet fail: the app hears of it once the bridge is reached.
            if link.hello && std::mem::take(&mut wanted.resubscribe) {
                let _ = wanted.to_app.send(StreamEvent::Resubscribed);
            }
        }
    }

    /// Tells each subscription opened again on this connection, now that it reached the bridge, that it was.
    fn tell_resubscribed(&mut self, link: &Link) {
        for (ticket, wanted) in &mut self.wanted {
            if link.by_ticket.contains_key(ticket) && std::mem::take(&mut wanted.resubscribe) {
                let _ = wanted.to_app.send(StreamEvent::Resubscribed);
            }
        }
    }

    /// The connection is gone: its calls and bytes streams fail with `error`; its subscriptions wait to be opened
    /// again.
    fn lose(&mut self, link: &mut Link, error: &Error) {
        for (_, live) in link.live.drain() {
            let Some(ticket) = live.ticket else { continue };
            if live.kind == StreamKind::Subscribe {
                // Only one that ran can have missed events; one whose connection never reached the bridge didn't.
                if link.hello
                    && let Some(wanted) = self.wanted.get_mut(&ticket)
                {
                    wanted.resubscribe = true;
                }
            } else if let Some(wanted) = self.wanted.remove(&ticket) {
                wanted.fail(error.clone());
            }
        }
    }

    /// A line of the start command's stderr before the HELLO: a login waiting for the user's approval, when the
    /// transport says it is one. The link then waits as long as the server holds the login.
    fn on_stderr_line(&self, link: &mut Link, said: &str) {
        if let Some(url) = self.transport.approval_url(said) {
            tracing::info!(url, "the login waits for the user's approval");
            link.held = true;
            self.state.send_replace(State::AwaitingApproval { url });
        }
    }

    /// The bridge runs: the login went through (any approval with it), and the bridge reaches the endpoint, whose
    /// answer it passes on, or why there is none, within its wait.
    fn on_started(&self, link: &mut Link) {
        link.heard = Instant::now();
        link.held = false;
        self.state.send_replace(State::WaitingForRemoteSide);
    }

    fn on_command(&mut self, link: &mut Link, command: Option<Command>) -> Option<StopReason> {
        match command {
            None => return Some(StopReason::Closed(None)),
            Some(Command::Close(reply)) => return Some(StopReason::Closed(Some(reply))),
            Some(Command::GoOffline) => return Some(StopReason::Offline),
            Some(Command::Retry) => {}
            Some(Command::Trust(_, reply)) => {
                let _ = reply.send(Err(crate::transport::no_key_waiting()));
            }
            Some(Command::Open(request)) => {
                self.want(request);
                self.open_waiting(link);
            }
            Some(Command::Cancel(ticket)) => {
                self.wanted.remove(&ticket);
                if let Some(id) = link.by_ticket.get(&ticket).copied() {
                    link.remove(id);
                    link.send(Frame::reset(id).expect("an app's stream is never stream 0"));
                    self.open_waiting(link);
                }
            }
            Some(Command::Consumed(ticket, len)) => {
                if let Some(id) = link.by_ticket.get(&ticket).copied()
                    && let Some(window) = link.live.get_mut(&id).and_then(|l| l.window.as_mut())
                    && let Some(grant) = window.consume(len)
                {
                    link.send(Frame::credit(id, grant).expect("a CREDIT is never on stream 0"));
                }
            }
        }
        None
    }

    fn on_frame(&mut self, link: &mut Link, frame: Frame) -> Option<StopReason> {
        link.heard = Instant::now();
        link.held = false;
        if !link.hello {
            return self.on_hello(link, &frame);
        }
        let id = frame.stream();
        match frame.kind() {
            Kind::Hello => {
                return Some(StopReason::Lost(LinkLoss::BridgeMisbehaved(
                    "the bridge sent a second HELLO".into(),
                )));
            }
            Kind::Open => {
                return Some(StopReason::Lost(LinkLoss::BridgeMisbehaved(
                    "the bridge opened a stream".into(),
                )));
            }
            Kind::Credit => {}
            Kind::Msg => self.on_msg(link, id, frame.into_payload()),
            Kind::Data => self.on_data(link, id, frame.into_payload()),
            Kind::End => self.on_end(link, id, frame.payload()),
            Kind::Reset => {
                if let Some(live) = link.remove(id) {
                    self.finish(
                        &live,
                        StreamEvent::Failed(Error::Remote(RemoteError::new(
                            "reset",
                            "the bridge reset the stream",
                        ))),
                    );
                    if live.ticket.is_none() {
                        link.ping = None;
                    }
                    self.open_waiting(link);
                }
            }
        }
        None
    }

    fn on_hello(&mut self, link: &mut Link, frame: &Frame) -> Option<StopReason> {
        if frame.kind() != Kind::Hello {
            return Some(StopReason::Failed(Error::violation(format!(
                "the bridge's first frame was a {:?}, not a HELLO",
                frame.kind()
            ))));
        }
        let hello: Hello = match from_payload(frame.payload()) {
            Ok(hello) => hello,
            Err(error) => {
                return Some(StopReason::Failed(Error::violation(format!(
                    "the bridge's HELLO didn't decode: {error}"
                ))));
            }
        };
        if let Some(error) = hello.error {
            return Some(self.refused(error));
        }
        if hello.corridor != WIRE_VERSION {
            return Some(StopReason::Failed(Error::VersionMismatch {
                versions: Versions::Corridor {
                    client: WIRE_VERSION,
                    remote: hello.corridor,
                },
                fix: lower(WIRE_VERSION, hello.corridor),
            }));
        }
        let ours = &self.hello.app;
        if hello.app.name != ours.name {
            return Some(StopReason::Failed(Error::WrongApp {
                endpoint: self.start.endpoint,
                expected: ours.name.to_string(),
                found: hello.app.name.to_string(),
            }));
        }
        let client = Range {
            version: ours.version,
            compatible: ours.compatible,
        };
        let remote = Range {
            version: hello.app.version,
            compatible: hello.app.compatible,
        };
        if let Err(fix) = agree(client, remote) {
            return Some(StopReason::Failed(Error::VersionMismatch {
                versions: Versions::App {
                    client: ours.version,
                    remote: hello.app.version,
                },
                fix,
            }));
        }
        let Some(host) = hello.host else {
            return Some(StopReason::Failed(Error::violation(
                "the bridge's HELLO doesn't describe its machine",
            )));
        };
        link.hello = true;
        tracing::debug!(host = %host.hostname, "connected");
        self.state
            .send_replace(State::Connected(HostInfo::new(host, hello.app.version)));
        self.tell_resubscribed(link);
        None
    }

    /// What the bridge's HELLO `error` says of the endpoint (the design's §3.4).
    fn refused(&self, error: EndError) -> StopReason {
        let endpoint = self.start.endpoint;
        match error.code.as_str() {
            ENDPOINT_UNAVAILABLE => {
                let unavailable = Error::EndpointUnavailable {
                    reason: error.message,
                };
                let loss = LinkLoss::EndpointUnavailable(unavailable.to_string());
                StopReason::Unavailable(unavailable, loss)
            }
            // The app's waiting calls fail as with nothing there; the state says what the bridge saw.
            NO_ANSWER => StopReason::Unavailable(
                Error::EndpointUnavailable {
                    reason: error.message.clone(),
                },
                LinkLoss::NoAnswer(format!(
                    "the app's remote side didn't answer: {}",
                    error.message
                )),
            ),
            NOT_CORRIDOR => StopReason::Failed(Error::NotCorridor {
                endpoint,
                reason: error.message,
            }),
            OTHER_CORRIDOR => StopReason::Failed(match (error.bridge, error.endpoint) {
                (Some(bridge), Some(library)) if bridge != library => Error::VersionMismatch {
                    versions: Versions::Corridor {
                        client: bridge,
                        remote: library,
                    },
                    fix: lower(bridge, library),
                },
                _ => Error::violation(format!(
                    "the bridge said {endpoint} is of another corridor without two different versions: {}",
                    error.message
                )),
            }),
            code => StopReason::Failed(Error::violation(format!(
                "the bridge refused {endpoint} with the unknown code {code}: {}",
                error.message
            ))),
        }
    }

    fn on_msg(&mut self, link: &mut Link, id: StreamId, payload: Bytes) {
        let Some(live) = link.live.get_mut(&id) else {
            return;
        };
        match live.kind {
            StreamKind::Call if !live.replied => live.replied = true,
            StreamKind::Subscribe => {}
            _ => return self.refuse(link, id, "the bridge sent a MSG the stream doesn't take"),
        }
        let live = &link.live[&id];
        self.deliver(live, StreamEvent::Msg(payload));
    }

    fn on_data(&mut self, link: &mut Link, id: StreamId, payload: Bytes) {
        let Some(live) = link.live.get_mut(&id) else {
            return;
        };
        let Some(window) = live.window.as_mut() else {
            return self.refuse(
                link,
                id,
                "the bridge sent DATA on a stream that isn't a bytes stream",
            );
        };
        if window.receive(payload.len()).is_err() {
            return self.refuse(link, id, "the bridge sent DATA past its credit");
        }
        let live = &link.live[&id];
        self.deliver(live, StreamEvent::Data(payload));
    }

    fn on_end(&mut self, link: &mut Link, id: StreamId, payload: &[u8]) {
        let Some(live) = link.remove(id) else {
            return;
        };
        if live.ticket.is_none() {
            link.ping = None;
            return;
        }
        let incoming = match from_payload::<End>(payload) {
            Err(error) => StreamEvent::Failed(Error::violation(format!(
                "the bridge's END didn't decode: {error}"
            ))),
            Ok(End { error: Some(error) }) => StreamEvent::Failed(remote(error)),
            Ok(End { error: None }) if live.kind == StreamKind::Call && !live.replied => {
                StreamEvent::Failed(Error::violation("the bridge ended a call without a reply"))
            }
            Ok(End { error: None }) => StreamEvent::End,
        };
        self.finish(&live, incoming);
        self.open_waiting(link);
    }

    /// Resets a stream whose host broke its rules, and fails it.
    fn refuse(&mut self, link: &mut Link, id: StreamId, why: &str) {
        tracing::debug!(stream = %id, why, "stream reset");
        if let Some(live) = link.remove(id) {
            link.send(Frame::reset(id).expect("an app's stream is never stream 0"));
            self.finish(&live, StreamEvent::Failed(Error::violation(why)));
            self.open_waiting(link);
        }
    }

    fn deliver(&self, live: &OpenStream, incoming: StreamEvent) {
        if let Some(wanted) = live.ticket.and_then(|ticket| self.wanted.get(&ticket)) {
            let _ = wanted.to_app.send(incoming);
        }
    }

    /// The stream is over: the app gets `incoming` last, and the stream isn't opened again.
    fn finish(&mut self, live: &OpenStream, incoming: StreamEvent) {
        if let Some(wanted) = live.ticket.and_then(|ticket| self.wanted.remove(&ticket)) {
            let _ = wanted.to_app.send(incoming);
        }
    }
}

/// The handler's error from an END; corridor's own `too_large` is the client's [`Error::TooLarge`].
fn remote(error: EndError) -> Error {
    if error.code == "too_large" {
        return Error::TooLarge;
    }
    let remote = RemoteError::new(error.code, error.message);
    Error::Remote(if error.retryable {
        remote.retryable()
    } else {
        remote
    })
}

/// What's left of a connection's process and tasks once its loop stops.
struct Teardown {
    writing: JoinHandle<io::Result<()>>,
    exit: crate::transport::Exit,
    stderr: TaskGuard<Vec<u8>>,
}

/// Aborts its task when dropped.
struct TaskGuard<T>(JoinHandle<T>);

impl<T> TaskGuard<T> {
    async fn join(mut self) -> Option<T> {
        (&mut self.0).await.ok()
    }
}

impl<T> Drop for TaskGuard<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn read(output: Box<dyn AsyncRead + Send + Unpin>, inbound: mpsc::Sender<ReaderMessage>) {
    let mut reader = FrameReader::new(output);
    if let Err(error) = reader.read_preamble().await {
        let _ = inbound.send(ReaderMessage::NoPreamble(error)).await;
        return;
    }
    if inbound.send(ReaderMessage::Started).await.is_err() {
        return;
    }
    loop {
        let (next, last) = match reader.read().await {
            Ok(Some(frame)) => (ReaderMessage::Frame(frame), false),
            Ok(None) => (ReaderMessage::Ended, true),
            Err(error @ ReadError::Frame(_)) => (ReaderMessage::Garbled(error.to_string()), true),
            Err(error) => (ReaderMessage::Broken(error.to_string()), true),
        };
        if inbound.send(next).await.is_err() || last {
            return;
        }
    }
}

async fn write(
    input: Box<dyn AsyncWrite + Send + Unpin>,
    mut frames: mpsc::UnboundedReceiver<Frame>,
) -> io::Result<()> {
    let mut writer = FrameWriter::new(input);
    while let Some(frame) = frames.recv().await {
        writer.queue(&frame);
        for _ in 1..BATCH {
            let Ok(frame) = frames.try_recv() else { break };
            writer.queue(&frame);
        }
        writer.flush().await?;
    }
    writer.close().await
}

/// Reads the bridge's standard error to its end, so it never blocks on it; keeps the last part, and hands each line
/// to `lines` (its first [`LINE_MAX`] bytes) while the loop still listens.
async fn tail(
    mut errors: Box<dyn AsyncRead + Send + Unpin>,
    lines: mpsc::UnboundedSender<String>,
) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut line = Vec::new();
    let mut buf = [0_u8; 4096];
    loop {
        match errors.read(&mut buf).await {
            Ok(0) | Err(_) => {
                if !line.is_empty() {
                    let _ = lines.send(String::from_utf8_lossy(&line).into_owned());
                }
                return tail;
            }
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > STDERR_TAIL {
                    tail.drain(..tail.len() - STDERR_TAIL);
                }
                if lines.is_closed() {
                    continue;
                }
                for &byte in &buf[..n] {
                    if byte == b'\n' {
                        let _ = lines.send(String::from_utf8_lossy(&line).into_owned());
                        line.clear();
                    } else if line.len() < LINE_MAX {
                        line.push(byte);
                    }
                }
            }
        }
    }
}

/// Why a connection ended, in words to show: the transport's error, else the last line its command wrote to stderr
/// (`ssh`'s reason), else `ended` with how the command exited.
fn ended_why(exited: Option<&io::Result<Option<i32>>>, stderr: &[u8], ended: &str) -> String {
    if let Some(Err(error)) = exited {
        return error.to_string();
    }
    let said = String::from_utf8_lossy(stderr);
    if let Some(line) = said.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        return line.chars().take(500).collect();
    }
    match exited {
        Some(Ok(Some(code))) => format!("{ended} (exit status {code})"),
        Some(Ok(None)) => format!("{ended} (killed by a signal)"),
        _ => ended.to_owned(),
    }
}

/// Which side to update when corridor's versions differ (exactly, for the wire and the ABI): the lower one.
fn lower(client: u32, remote: u32) -> Fix {
    if client < remote {
        Fix::UpdateClient
    } else {
        Fix::UpdateRemote
    }
}

/// The next stderr line, or never once there are none.
async fn next_line(lines: &mut Option<mpsc::UnboundedReceiver<String>>) -> Option<String> {
    match lines {
        Some(lines) => lines.recv().await,
        None => std::future::pending().await,
    }
}
