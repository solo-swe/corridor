//! The client over a fake transport whose remote end each test plays, frame by frame, on tokio's paused clock.

use std::future::Future;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::{Instant, timeout};

use super::*;
use crate::remote::testing::{Call, Notes, Watch};
use crate::transport::Channel;
use crate::wire::flow::WINDOW;
use crate::wire::frame::{Frame, Kind, MAX_DATA};
use crate::wire::io::FrameReader;
use crate::wire::messages::Hello;
use crate::wire::preamble::{MAX_NOISE, PREAMBLE};
use crate::wire::streams::{MAX_OPEN, StreamId};
use crate::{Fix, RemoteError, Versions};

#[cfg(all(unix, feature = "direct-ssh"))]
mod over_direct;
#[cfg(unix)]
mod over_local;
#[cfg(unix)]
mod over_ssh;

/// A transport whose every open hands the test the remote's end, as a [`Remote`].
struct Fake {
    remotes: mpsc::UnboundedSender<Remote>,
}

impl Transport for Fake {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        let (input, remote_input) = duplex(1 << 20);
        let (remote_output, output) = duplex(1 << 20);
        let (remote_errors, errors) = duplex(4096);
        let (exit, exited) = oneshot::channel();
        let _ = self.remotes.send(Remote {
            command: command.to_owned(),
            reader: FrameReader::new(remote_input),
            output: remote_output,
            queued: Vec::new(),
            errors: remote_errors,
            exit,
        });
        std::future::ready(Ok(Channel {
            input: Box::new(input),
            output: Box::new(output),
            errors: Box::new(errors),
            exit: Box::pin(async move { Ok(exited.await.ok().flatten()) }),
        }))
    }
}

/// [`Fake`], whose logins can wait for the user's approval: a stderr line `approve <url>` asks for it.
struct Approving(Fake);

impl Transport for Approving {
    fn open(&self, command: &str) -> impl Future<Output = io::Result<Channel>> + Send {
        self.0.open(command)
    }

    fn approval_url(&self, line: &str) -> Option<String> {
        line.strip_prefix("approve ").map(str::to_owned)
    }
}

/// The remote's end of one connection, which the test plays.
struct Remote {
    command: String,
    reader: FrameReader<DuplexStream>,
    output: DuplexStream,
    /// Bytes for the next [`flush`](Remote::flush).
    queued: Vec<u8>,
    errors: DuplexStream,
    exit: oneshot::Sender<Option<i32>>,
}

fn host_hello() -> Value {
    json!({
        "corridor": 3,
        "app": {"name": "notes", "version": 3},
        "host": {"version": "1.4.0", "os": "linux", "cpu": "aarch64", "hostname": "build-box", "user": "me", "home": "/home/me"}
    })
}

impl Remote {
    async fn read(&mut self) -> Option<Frame> {
        self.reader.read().await.unwrap()
    }

    /// The client's next frame: its kind, stream and payload as text.
    async fn expect(&mut self) -> (Kind, u32, String) {
        let frame = self.read().await.expect("a frame from the client");
        (
            frame.kind(),
            frame.stream().get(),
            String::from_utf8_lossy(frame.payload()).into_owned(),
        )
    }

    /// Whether the client sends nothing more while time runs on.
    async fn quiet(&mut self) -> bool {
        timeout(Duration::from_secs(1), self.reader.read())
            .await
            .is_err()
    }

    async fn hello(&mut self) -> Hello {
        let frame = self.read().await.expect("the client's HELLO");
        assert_eq!(frame.kind(), Kind::Hello);
        from_payload(frame.payload()).unwrap()
    }

    async fn greet_with(&mut self, hello: &Value) {
        self.queued.extend_from_slice(PREAMBLE);
        self.queue(Kind::Hello, 0, serde_json::to_vec(hello).unwrap());
        self.flush().await;
    }

    async fn greet(&mut self) {
        self.greet_with(&host_hello()).await;
    }

    fn queue(&mut self, kind: Kind, stream: u32, payload: Vec<u8>) {
        Frame::new(kind, StreamId::from_wire(stream), payload)
            .unwrap()
            .encode(&mut self.queued);
    }

    async fn flush(&mut self) {
        self.output.write_all(&self.queued).await.unwrap();
        self.queued.clear();
    }

    async fn send(&mut self, kind: Kind, stream: u32, payload: &[u8]) {
        self.queue(kind, stream, payload.to_vec());
        self.flush().await;
    }

    async fn answer(&mut self, stream: u32, json: &Value) {
        self.queue(Kind::Msg, stream, serde_json::to_vec(json).unwrap());
        self.queue(Kind::End, stream, b"{}".to_vec());
        self.flush().await;
    }

    /// The bridge ends: its pipes close and it exits with `code`.
    fn exit(self, code: Option<i32>) {
        let _ = self.exit.send(code);
    }
}

fn open(stream: u32, kind: &str, body: &Value) -> (Kind, u32, String) {
    (
        Kind::Open,
        stream,
        format!(r#"{{"kind":"{kind}","body":{body}}}"#),
    )
}

/// A client of the `notes` protocol over [`Fake`], with no builds to install, and the remotes it opens.
fn client() -> (Client<Notes>, mpsc::UnboundedReceiver<Remote>) {
    let (remotes, opened) = mpsc::unbounded_channel();
    let client = Builder::new(Target::local("/unused"))
        .builds(install::Builds::new(Vec::new(), install::Sums::default()))
        .connect_with(Fake { remotes })
        .unwrap();
    (client, opened)
}

/// A client connected to a remote that has greeted it.
async fn connected() -> (Client<Notes>, Remote, mpsc::UnboundedReceiver<Remote>) {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
    (client, remote, opened)
}

/// Waits until the client's state matches, and returns it.
async fn state(client: &Client<Notes>, wanted: impl Fn(&State) -> bool) -> State {
    client.state().wait_for(wanted).await.unwrap().clone()
}

fn remote_error(code: &str) -> Error {
    Error::Remote(RemoteError::new(code, "it failed"))
}

/// Starts `call` in a task of its own.
fn spawn_call(
    client: &Client<Notes>,
    call: Call,
) -> tokio::task::JoinHandle<Result<String, Error>> {
    let client = client.clone();
    tokio::spawn(async move { client.call(call).await })
}

#[tokio::test(start_paused = true)]
async fn the_client_starts_the_bridge_and_greets_it_with_its_hello() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    assert!(remote.command.ends_with(&format!(
        "d=$d/corridor; p=$d/bridge-{}; [ -x \"$p\" ] || exit 65; exec \"$p\" corridor",
        crate::bridge::VERSION
    )));
    let hello = remote.hello().await;
    assert_eq!(
        (
            hello.corridor,
            hello.app.name.as_str(),
            hello.app.version,
            hello.endpoint,
            hello.host
        ),
        (
            3,
            "notes",
            3,
            Some(crate::Endpoint::unix("~/notes.sock").spec().unwrap()),
            None
        )
    );
    assert_eq!(*client.state().borrow(), State::Connecting);
    remote.greet().await;
    let State::Connected(host) = state(&client, |s| matches!(s, State::Connected(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (
            host.release.as_str(),
            host.os.as_str(),
            host.hostname.as_str(),
            host.home.as_str()
        ),
        ("1.4.0", "linux", "build-box", "/home/me")
    );
}

#[tokio::test(start_paused = true)]
async fn a_call_made_at_once_goes_right_behind_the_hello() {
    let (client, mut opened) = client();
    let call = spawn_call(&client, Call::Echo("hi".into()));
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(
        remote.expect().await,
        open(1, "call", &json!({"Echo": "hi"}))
    );
    remote.greet().await;
    remote.answer(1, &json!("hi")).await;
    assert_eq!(call.await.unwrap(), Ok("hi".into()));
}

#[tokio::test(start_paused = true)]
async fn a_handler_error_comes_back_as_it_was_sent() {
    let (client, mut remote, _opened) = connected().await;
    for (n, retryable) in [(1, true), (3, false)] {
        let call = spawn_call(&client, Call::Fail);
        remote.expect().await;
        let end =
            json!({"error": {"code": "nope", "message": "it failed", "retryable": retryable}});
        remote.send(Kind::End, n, end.to_string().as_bytes()).await;
        let error = call.await.unwrap().unwrap_err();
        assert_eq!(error.is_retryable(), retryable);
        assert!(
            matches!(&error, Error::Remote(e) if e.code() == "nope" && e.message() == "it failed")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_over_the_limit_is_too_large() {
    let (client, mut remote, _opened) = connected().await;
    let call = spawn_call(&client, Call::TooBig);
    remote.expect().await;
    let end = json!({"error": {"code": "too_large", "message": "", "retryable": false}});
    remote.send(Kind::End, 1, end.to_string().as_bytes()).await;
    assert_eq!(call.await.unwrap(), Err(Error::TooLarge));
}

#[tokio::test(start_paused = true)]
async fn a_request_over_4_mib_is_refused_before_it_is_sent() {
    let (client, mut remote, _opened) = connected().await;
    let big = Call::Echo("x".repeat(MAX_MSG));
    assert_eq!(client.call(big).await, Err(Error::TooLarge));
    let watch = Watch::Count(u32::try_from(MAX_MSG).unwrap());
    assert!(client.subscribe(watch).is_ok());
    assert_eq!(
        remote.expect().await.1,
        1,
        "the refused call took no stream"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reply_that_doesnt_fit_the_protocol_is_a_mismatch() {
    let (client, mut remote, _opened) = connected().await;
    let call = spawn_call(&client, Call::Echo("hi".into()));
    remote.expect().await;
    remote.answer(1, &json!(42)).await;
    assert!(matches!(
        call.await.unwrap(),
        Err(Error::ProtocolViolation { .. })
    ));

    let call = spawn_call(&client, Call::Echo("hi".into()));
    remote.expect().await;
    remote.send(Kind::End, 3, b"{}").await;
    assert_eq!(
        call.await.unwrap(),
        Err(Error::violation("the bridge ended a call without a reply"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_subscription_yields_its_events_until_the_host_ends_it() {
    let (client, mut remote, _opened) = connected().await;
    let mut changes = client.subscribe(Watch::Count(2)).unwrap();
    assert_eq!(
        remote.expect().await,
        open(1, "subscribe", &json!({"Count": 2}))
    );
    remote.queue(Kind::Msg, 1, b"0".to_vec());
    remote.queue(Kind::Msg, 1, b"1".to_vec());
    remote.queue(Kind::End, 1, b"{}".to_vec());
    remote.flush().await;
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    assert_eq!(changes.next().await, Some(Ok(Update::Event(1))));
    assert_eq!(changes.next().await, None);
    assert_eq!(changes.next().await, None);
}

#[tokio::test(start_paused = true)]
async fn a_subscription_ended_with_an_error_yields_it_last() {
    let (client, mut remote, _opened) = connected().await;
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    remote.expect().await;
    remote.send(Kind::Msg, 1, b"\"not a number\"").await;
    let end = json!({"error": {"code": "nope", "message": "it failed", "retryable": false}});
    remote.send(Kind::End, 1, end.to_string().as_bytes()).await;
    assert!(matches!(
        changes.next().await,
        Some(Err(Error::ProtocolViolation { .. }))
    ));
    assert_eq!(changes.next().await, Some(Err(remote_error("nope"))));
    assert_eq!(changes.next().await, None);
}

#[tokio::test(start_paused = true)]
async fn a_bytes_stream_reads_many_windows_giving_credit_back_at_half() {
    let (client, mut remote, _opened) = connected().await;
    let mut file = client.bytes(Call::Bytes(0)).unwrap();
    assert_eq!(
        remote.expect().await,
        open(1, "bytes", &json!({"Bytes": 0}))
    );
    let total = 3 * WINDOW as usize + 100;
    let data: Vec<u8> = (0..total).map(|n| u8::try_from(n % 251).unwrap()).collect();
    let expected = data.clone();
    let reading = tokio::spawn(async move {
        let mut read = Vec::new();
        file.read_to_end(&mut read).await.map(|_| read)
    });
    let (mut credit, mut sent, mut grants) = (WINDOW as usize, 0, Vec::new());
    while sent < total {
        if credit == 0 {
            let frame = remote.read().await.unwrap();
            let grant = frame.credit_amount().expect("a CREDIT");
            grants.push(grant);
            credit += grant as usize;
            continue;
        }
        let n = MAX_DATA.min(credit).min(total - sent);
        remote.send(Kind::Data, 1, &data[sent..sent + n]).await;
        (sent, credit) = (sent + n, credit - n);
    }
    remote.send(Kind::End, 1, b"{}").await;
    assert_eq!(reading.await.unwrap().unwrap(), expected);
    // A read gives back all it took in: at least half a window, never more than one.
    assert!(
        grants
            .iter()
            .all(|grant| (WINDOW / 2..=WINDOW).contains(grant)),
        "{grants:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_read_takes_every_chunk_already_here_and_the_end_comes_with_the_next() {
    let (client, mut remote, _opened) = connected().await;
    let mut file = client.bytes(Call::Bytes(0)).unwrap();
    remote.expect().await;
    remote.send(Kind::Data, 1, &[1; 100]).await;
    remote.send(Kind::Data, 1, &[2; 200]).await;
    remote.send(Kind::End, 1, b"{}").await;
    assert!(remote.quiet().await);
    let mut buffer = vec![0; 1000];
    assert_eq!(file.read(&mut buffer).await.unwrap(), 300);
    assert_eq!(buffer[..300], [[1; 100].as_slice(), &[2; 200]].concat());
    assert_eq!(file.read(&mut buffer).await.unwrap(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_read_fills_its_buffer_and_leaves_the_rest_for_the_next() {
    let (client, mut remote, _opened) = connected().await;
    let mut file = client.bytes(Call::Bytes(0)).unwrap();
    remote.expect().await;
    remote.send(Kind::Data, 1, &[1; 100]).await;
    remote.send(Kind::Data, 1, &[2; 100]).await;
    remote.send(Kind::End, 1, b"{}").await;
    assert!(remote.quiet().await);
    let mut buffer = vec![0; 150];
    assert_eq!(file.read(&mut buffer).await.unwrap(), 150);
    assert_eq!(file.read(&mut buffer).await.unwrap(), 50);
    assert_eq!(buffer[..50], [2; 50]);
    assert_eq!(file.read(&mut buffer).await.unwrap(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_failure_behind_data_comes_after_the_data_is_read() {
    let (client, mut remote, _opened) = connected().await;
    let mut file = client.bytes(Call::Bytes(0)).unwrap();
    remote.expect().await;
    remote.send(Kind::Data, 1, &[1; 100]).await;
    let end = json!({"error": {"code": "nope", "message": "it failed", "retryable": false}});
    remote.send(Kind::End, 1, end.to_string().as_bytes()).await;
    assert!(remote.quiet().await);
    let mut buffer = vec![0; 1000];
    assert_eq!(file.read(&mut buffer).await.unwrap(), 100);
    let error = file.read(&mut buffer).await.unwrap_err();
    assert!(
        matches!(error.get_ref().and_then(|e| e.downcast_ref::<Error>()), Some(Error::Remote(e)) if e.code() == "nope"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_host_sending_past_its_credit_has_its_stream_reset() {
    let (client, mut remote, _opened) = connected().await;
    let mut file = client.bytes(Call::Bytes(0)).unwrap();
    remote.expect().await;
    for _ in 0..WINDOW as usize / MAX_DATA {
        remote.queue(Kind::Data, 1, vec![1; MAX_DATA]);
    }
    remote.queue(Kind::Data, 1, vec![1]);
    remote.flush().await;
    assert_eq!(remote.expect().await, (Kind::Reset, 1, String::new()));
    let mut read = Vec::new();
    let error = file.read_to_end(&mut read).await.unwrap_err();
    assert_eq!(read.len(), WINDOW as usize);
    let error = error.into_inner().unwrap().downcast::<Error>().unwrap();
    assert_eq!(
        *error,
        Error::violation("the bridge sent DATA past its credit")
    );
}

#[tokio::test(start_paused = true)]
async fn dropping_a_call_resets_its_stream_and_keeps_the_connection() {
    let (client, mut remote, _opened) = connected().await;
    assert!(
        timeout(Duration::from_secs(1), client.call(Call::Hang))
            .await
            .is_err()
    );
    assert_eq!(remote.expect().await, open(1, "call", &json!("Hang")));
    assert_eq!(remote.expect().await, (Kind::Reset, 1, String::new()));
    let call = spawn_call(&client, Call::Echo("still here".into()));
    assert_eq!(remote.expect().await.1, 3);
    remote.answer(3, &json!("still here")).await;
    assert_eq!(call.await.unwrap(), Ok("still here".into()));
}

#[tokio::test(start_paused = true)]
async fn dropping_a_subscription_or_a_bytes_stream_resets_it() {
    let (client, mut remote, _opened) = connected().await;
    drop(client.subscribe(Watch::Forever).unwrap());
    drop(client.bytes(Call::Bytes(10)).unwrap());
    let frames = [
        remote.expect().await,
        remote.expect().await,
        remote.expect().await,
        remote.expect().await,
    ];
    assert_eq!(
        frames,
        [
            open(1, "subscribe", &json!("Forever")),
            (Kind::Reset, 1, String::new()),
            open(3, "bytes", &json!({"Bytes": 10})),
            (Kind::Reset, 3, String::new()),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_65th_stream_waits_for_a_free_slot() {
    let (client, mut remote, _opened) = connected().await;
    let mut subscriptions: Vec<_> = (0..MAX_OPEN)
        .map(|_| client.subscribe(Watch::Forever).unwrap())
        .collect();
    let call = spawn_call(&client, Call::Echo("65th".into()));
    for n in 0..u32::try_from(MAX_OPEN).unwrap() {
        assert_eq!(
            remote.expect().await,
            open(2 * n + 1, "subscribe", &json!("Forever"))
        );
    }
    assert!(remote.quiet().await, "a 65th stream was opened");
    remote.send(Kind::End, 1, b"{}").await;
    assert_eq!(subscriptions[0].next().await, None);
    assert_eq!(
        remote.expect().await,
        open(129, "call", &json!({"Echo": "65th"}))
    );
    remote.answer(129, &json!("65th")).await;
    assert_eq!(call.await.unwrap(), Ok("65th".into()));
}

#[tokio::test(start_paused = true)]
async fn frames_for_streams_not_open_are_ignored() {
    let (client, mut remote, _opened) = connected().await;
    let call = spawn_call(&client, Call::Echo("hi".into()));
    remote.expect().await;
    remote.send(Kind::Msg, 99, b"1").await;
    remote.send(Kind::End, 99, b"{}").await;
    remote.send(Kind::Reset, 97, b"").await;
    remote.send(Kind::Credit, 1, &5_u32.to_le_bytes()).await;
    remote.answer(1, &json!("hi")).await;
    assert_eq!(call.await.unwrap(), Ok("hi".into()));
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
}

#[tokio::test(start_paused = true)]
async fn a_host_that_breaks_a_streams_rules_has_it_reset() {
    let (client, mut remote, _opened) = connected().await;
    let call = spawn_call(&client, Call::Echo("hi".into()));
    remote.expect().await;
    remote.send(Kind::Data, 1, b"x").await;
    assert_eq!(remote.expect().await, (Kind::Reset, 1, String::new()));
    assert!(matches!(
        call.await.unwrap(),
        Err(Error::ProtocolViolation { .. })
    ));

    let call = spawn_call(&client, Call::Echo("hi".into()));
    remote.expect().await;
    remote.send(Kind::Reset, 3, b"").await;
    assert_eq!(
        call.await.unwrap(),
        Err(Error::Remote(RemoteError::new(
            "reset",
            "the bridge reset the stream"
        )))
    );
}

#[tokio::test(start_paused = true)]
async fn a_host_that_opens_a_stream_or_says_hello_twice_loses_the_link() {
    for kind in [Kind::Open, Kind::Hello] {
        let (client, mut remote, _opened) = connected().await;
        let stream = if kind == Kind::Hello { 0 } else { 2 };
        remote.send(kind, stream, b"{}").await;
        state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    }
}

/// The endpoint's HELLO, as the bridge passes it on: `corridor` and the app's name, version and compatible.
fn hello_of(corridor: u32, name: &str, version: u32, compatible: u32) -> Value {
    json!({
        "corridor": corridor,
        "app": {"name": name, "version": version, "compatible": compatible},
        "host": host_hello()["host"],
    })
}

/// Greets a new client with `hello` and gives the state it settles in, `Connected` or `Failed`.
async fn greeted_with(hello: &Value) -> State {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet_with(hello).await;
    state(&client, |s| {
        matches!(s, State::Connected(_) | State::Failed(_))
    })
    .await
}

fn app_mismatch(client: u32, remote: u32, fix: Fix) -> Error {
    Error::VersionMismatch {
        versions: Versions::App { client, remote },
        fix,
    }
}

fn corridor_mismatch(client: u32, remote: u32, fix: Fix) -> Error {
    Error::VersionMismatch {
        versions: Versions::Corridor { client, remote },
        fix,
    }
}

#[tokio::test(start_paused = true)]
async fn a_host_the_app_cant_use_fails_the_connection_until_the_app_retries() {
    // This client is `notes` 3, working with 3 and up.
    let wrong_app = Error::WrongApp {
        endpoint: Notes::ENDPOINT,
        expected: "notes".into(),
        found: "todos".into(),
    };
    let refused = [
        (
            hello_of(4, "notes", 3, 3),
            corridor_mismatch(3, 4, Fix::UpdateClient),
        ),
        (
            hello_of(2, "notes", 3, 3),
            corridor_mismatch(3, 2, Fix::UpdateRemote),
        ),
        (hello_of(3, "todos", 3, 3), wrong_app),
        (
            hello_of(3, "notes", 2, 2),
            app_mismatch(3, 2, Fix::UpdateRemote),
        ),
        (
            hello_of(3, "notes", 5, 4),
            app_mismatch(3, 5, Fix::UpdateClient),
        ),
        (
            json!({"corridor": 3, "app": {"name": "notes", "version": 3}}),
            Error::violation("the bridge's HELLO doesn't describe its machine"),
        ),
    ];
    for (hello, expected) in refused {
        let (client, mut opened) = client();
        let call = spawn_call(&client, Call::Echo("hi".into()));
        let mut remote = opened.recv().await.unwrap();
        remote.hello().await;
        remote.greet_with(&hello).await;
        let failed = state(&client, |s| matches!(s, State::Failed(_))).await;
        assert_eq!(failed, State::Failed(expected.clone()), "{hello}");
        assert!(!expected.is_retryable());
        assert_eq!(call.await.unwrap(), Err(expected.clone()));
        assert_eq!(client.call(Call::Echo("hi".into())).await, Err(expected));
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert!(opened.try_recv().is_err(), "it retried on its own");
        client.retry();
        assert!(opened.recv().await.is_some());
    }
    let undecodable = greeted_with(&json!({"corridor": 3})).await;
    assert!(
        matches!(undecodable, State::Failed(Error::ProtocolViolation { .. })),
        "{undecodable:?}"
    );
}

/// `notes` 3, which still works with a remote side of version 2.
struct NotesFrom2;

impl Protocol for NotesFrom2 {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 3;
    const COMPATIBLE: u32 = 2;
    const ENDPOINT: crate::Endpoint = Notes::ENDPOINT;
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[tokio::test(start_paused = true)]
async fn a_host_within_the_range_connects_and_its_version_is_known() {
    // Equal versions, and a newer remote side that still works with this client (3).
    for (hello, version) in [
        (hello_of(3, "notes", 3, 3), 3),
        (hello_of(3, "notes", 4, 3), 4),
    ] {
        let connected = greeted_with(&hello).await;
        let State::Connected(info) = connected else {
            panic!("{connected:?} for {hello}")
        };
        assert_eq!(info.app_version, version);
        assert_eq!(info.hostname, "build-box");
    }

    // An older remote side (2) that this client (3, from 2) still works with; and one older than that.
    for (remote_version, expected) in [(2, None), (1, Some(app_mismatch(3, 1, Fix::UpdateRemote)))]
    {
        let (remotes, mut opened) = mpsc::unbounded_channel();
        let client = Builder::<NotesFrom2>::new(Target::local("/unused"))
            .builds(install::Builds::new(Vec::new(), install::Sums::default()))
            .connect_with(Fake { remotes })
            .unwrap();
        let mut remote = opened.recv().await.unwrap();
        let ours = remote.hello().await;
        assert_eq!((ours.app.version, ours.app.compatible), (3, 2));
        remote
            .greet_with(&hello_of(3, "notes", remote_version, remote_version))
            .await;
        let settled = client
            .state()
            .wait_for(|s| matches!(s, State::Connected(_) | State::Failed(_)))
            .await
            .unwrap()
            .clone();
        match expected {
            None => assert!(
                matches!(&settled, State::Connected(info) if info.app_version == 2),
                "{settled:?}"
            ),
            Some(error) => assert_eq!(settled, State::Failed(error)),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_first_frame_other_than_a_hello_fails_the_connection() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.queued.extend_from_slice(PREAMBLE);
    remote.send(Kind::Msg, 1, b"1").await;
    assert!(matches!(
        state(&client, |s| matches!(s, State::Failed(_))).await,
        State::Failed(Error::ProtocolViolation { .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_missing_bridge_fails_as_not_installed() {
    let (client, mut opened) = client();
    let remote = opened.recv().await.unwrap();
    remote.exit(Some(65));
    assert!(matches!(
        state(&client, |s| matches!(s, State::Failed(_))).await,
        State::Failed(Error::InstallFailed { .. })
    ));
}

/// Whether the client still tries its first connection, with no outcome yet.
fn still_connecting(client: &Client<Notes>) -> bool {
    trying(&client.state().borrow())
}

/// Whether `state` is an attempt with no outcome yet.
fn trying(state: &State) -> bool {
    matches!(state, State::Connecting | State::WaitingForRemoteSide)
}

#[tokio::test(start_paused = true)]
async fn a_missing_bridge_whose_input_closed_first_fails_as_not_installed() {
    // A start command that exits 65 closes its input before its output and exit code reach the client: a write
    // fails first, and the exit code still says the bridge is missing.
    let (client, mut opened) = client();
    let Remote {
        mut reader,
        output,
        errors,
        exit,
        ..
    } = opened.recv().await.unwrap();
    assert_eq!(reader.read().await.unwrap().unwrap().kind(), Kind::Hello);
    drop(reader);
    let first = spawn_call(&client, Call::Echo("1".into()));
    // The paused clock moves only once every task waits: the writer has failed on the first call's OPEN.
    tokio::time::sleep(Duration::from_millis(1)).await;
    let second = spawn_call(&client, Call::Echo("2".into()));
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(still_connecting(&client), "it waits for the exit code");
    drop((output, errors));
    let _ = exit.send(Some(65));
    assert!(matches!(
        state(&client, |s| !matches!(s, State::Connecting)).await,
        State::Failed(Error::InstallFailed { .. })
    ));
    drop((first, second));
}

#[tokio::test(start_paused = true)]
async fn a_missing_bridge_whose_output_broke_first_fails_as_not_installed() {
    let (client, mut opened) = client();
    let Remote {
        reader: _input,
        mut output,
        errors,
        exit,
        ..
    } = opened.recv().await.unwrap();
    // The preamble, then a frame cut short by the output's end: reading fails before any HELLO.
    output.write_all(PREAMBLE).await.unwrap();
    output.write_all(&[0, 0]).await.unwrap();
    drop(output);
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(still_connecting(&client), "it waits for the exit code");
    drop(errors);
    let _ = exit.send(Some(65));
    assert!(matches!(
        state(&client, |s| !trying(s)).await,
        State::Failed(Error::InstallFailed { .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_link_broken_before_its_hello_by_a_bridge_that_exited_otherwise_is_lost_and_says_why() {
    let (client, mut opened) = client();
    let Remote {
        reader: _input,
        mut output,
        exit,
        ..
    } = opened.recv().await.unwrap();
    output.write_all(PREAMBLE).await.unwrap();
    output.write_all(&[0, 0]).await.unwrap();
    drop(output);
    let _ = exit.send(Some(1));
    assert_eq!(
        reconnecting_loss(&client).await,
        LinkLoss::BridgeEnded {
            code: Some(1),
            why: "the stream ended inside a frame (exit status 1)".into()
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_host_greeting_behind_a_motd_is_found() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.errors.write_all(b"a warning\n").await.unwrap();
    remote.queued.resize(MAX_NOISE, b'm');
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

/// A client of the `notes` protocol over [`Approving`].
fn approving_client() -> (Client<Notes>, mpsc::UnboundedReceiver<Remote>) {
    let (remotes, opened) = mpsc::unbounded_channel();
    let client = Builder::new(Target::local("/unused"))
        .builds(install::Builds::new(Vec::new(), install::Sums::default()))
        .connect_with(Approving(Fake { remotes }))
        .unwrap();
    (client, opened)
}

#[tokio::test(start_paused = true)]
async fn a_login_waiting_for_approval_shows_its_url_until_the_bridge_greets() {
    let (client, mut opened) = approving_client();
    let mut remote = opened.recv().await.unwrap();
    remote
        .errors
        .write_all(b"a motd line\napprove https://login.example.com/a/1\n")
        .await
        .unwrap();
    assert_eq!(
        state(&client, |s| matches!(s, State::AwaitingApproval { .. })).await,
        State::AwaitingApproval {
            url: "https://login.example.com/a/1".into()
        }
    );
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

#[tokio::test(start_paused = true)]
async fn a_login_held_for_approval_isnt_silence_however_long_it_waits() {
    let (client, mut opened) = approving_client();
    let mut remote = opened.recv().await.unwrap();
    remote
        .errors
        .write_all(b"approve https://login.example.com/a/1\n")
        .await
        .unwrap();
    state(&client, |s| matches!(s, State::AwaitingApproval { .. })).await;
    // Far past the 60 s a silent link is given up after: no ping, no reconnect.
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(matches!(
        *client.state().borrow(),
        State::AwaitingApproval { .. }
    ));
    assert!(opened.try_recv().is_err());
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

#[tokio::test(start_paused = true)]
async fn a_link_silent_before_its_hello_with_no_approval_is_still_given_up() {
    let (client, mut opened) = approving_client();
    let mut remote = opened.recv().await.unwrap();
    remote.errors.write_all(b"a motd line\n").await.unwrap();
    remote.hello().await;
    assert_eq!(remote.expect().await, open(1, "ping", &Value::Null));
    assert_eq!(reconnecting_loss(&client).await, LinkLoss::BridgeSilent);
}

#[tokio::test(start_paused = true)]
async fn a_line_after_the_hello_asks_for_no_approval() {
    let (client, mut opened) = approving_client();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
    remote
        .errors
        .write_all(b"approve https://login.example.com/a/2\n")
        .await
        .unwrap();
    assert!(remote.quiet().await);
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
}

#[tokio::test(start_paused = true)]
async fn a_transport_whose_logins_never_wait_reads_no_approval() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote
        .errors
        .write_all(b"approve https://login.example.com/a/3\n")
        .await
        .unwrap();
    assert!(remote.quiet().await);
    assert_eq!(*client.state().borrow(), State::Connecting);
}

#[tokio::test(start_paused = true)]
async fn a_remote_printing_more_than_64_kib_before_the_preamble_fails() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.queued.resize(MAX_NOISE + 1, b'm');
    remote.greet().await;
    assert!(matches!(
        state(&client, |s| matches!(s, State::Failed(_))).await,
        State::Failed(Error::ProtocolViolation { .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_bridge_that_ends_before_its_hello_is_tried_again() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote
        .output
        .write_all(b"sh: notes: crashed\n")
        .await
        .unwrap();
    remote.exit(Some(1));
    state(&client, |s| {
        matches!(s, State::Reconnecting { attempt: 1, .. })
    })
    .await;
}

/// The reason a [`State::Reconnecting`] gives.
async fn reconnecting_loss(client: &Client<Notes>) -> LinkLoss {
    let State::Reconnecting { why, .. } =
        state(client, |s| matches!(s, State::Reconnecting { .. })).await
    else {
        unreachable!()
    };
    why
}

/// The words a [`State::Reconnecting`] shows.
async fn reconnecting_why(client: &Client<Notes>) -> String {
    reconnecting_loss(client).await.to_string()
}

#[tokio::test(start_paused = true)]
async fn reconnecting_says_a_bridge_that_ended_ended_and_how() {
    let (client, remote, _opened) = connected().await;
    remote.exit(Some(3));
    assert_eq!(
        reconnecting_loss(&client).await,
        LinkLoss::BridgeEnded {
            code: Some(3),
            why: "the bridge ended (exit status 3)".into()
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_bridge_that_exits_0_after_its_hello_was_ended_by_the_apps_remote_side() {
    let (client, remote, _opened) = connected().await;
    remote.exit(Some(0));
    let loss = reconnecting_loss(&client).await;
    assert_eq!(loss, LinkLoss::RemoteSideClosed);
    assert_eq!(
        loss.to_string(),
        "the app's remote side closed the connection"
    );
}

#[tokio::test(start_paused = true)]
async fn what_the_remote_printed_on_stderr_doesnt_hide_that_its_side_closed() {
    let (client, mut remote, _opened) = connected().await;
    remote.errors.write_all(b"welcome to S\n").await.unwrap();
    remote.exit(Some(0));
    assert_eq!(reconnecting_loss(&client).await, LinkLoss::RemoteSideClosed);
}

#[tokio::test(start_paused = true)]
async fn a_bridge_that_exits_0_before_its_hello_only_ended() {
    let (client, mut opened) = client();
    opened.recv().await.unwrap().exit(Some(0));
    assert!(matches!(
        reconnecting_loss(&client).await,
        LinkLoss::BridgeEnded { code: Some(0), .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn output_that_isnt_frames_after_the_hello_is_the_bridge_misbehaving() {
    let (client, mut remote, _opened) = connected().await;
    // A frame's length over the 4 MiB limit.
    remote.output.write_all(&[0xff; 16]).await.unwrap();
    assert!(matches!(
        reconnecting_loss(&client).await,
        LinkLoss::BridgeMisbehaved(_)
    ));
}

#[tokio::test(start_paused = true)]
async fn reconnecting_gives_the_last_line_the_start_command_wrote_to_stderr() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote
        .errors
        .write_all(
            b"Warning: something\nssh: connect to host studio port 22: Connection refused\n\n",
        )
        .await
        .unwrap();
    remote.exit(Some(255));
    // The fake transport isn't ssh, so it doesn't claim the 255: the words are what matters here.
    assert_eq!(
        reconnecting_why(&client).await,
        "ssh: connect to host studio port 22: Connection refused"
    );
}

#[tokio::test(start_paused = true)]
async fn reconnecting_says_a_start_command_that_ended_silently_ended_before_the_bridge_answered() {
    let (client, mut opened) = client();
    opened.recv().await.unwrap().exit(None);
    assert_eq!(
        reconnecting_why(&client).await,
        "the connection ended before the bridge answered (killed by a signal)"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lost_link_fails_calls_in_flight_and_opens_subscriptions_again() {
    let (client, mut remote, mut opened) = connected().await;
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    let hanging = spawn_call(&client, Call::Hang);
    assert_eq!(remote.expect().await.1, 1);
    assert_eq!(remote.expect().await.1, 3);
    remote.send(Kind::Msg, 1, b"0").await;
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    remote.exit(None);
    assert_eq!(hanging.await.unwrap(), Err(Error::LinkLost));

    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(
        remote.expect().await,
        open(1, "subscribe", &json!("Forever"))
    );
    remote.greet().await;
    remote.send(Kind::Msg, 1, b"5").await;
    assert_eq!(changes.next().await, Some(Ok(Update::Resubscribed)));
    assert_eq!(changes.next().await, Some(Ok(Update::Event(5))));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_hears_resubscribed_once_and_only_when_the_bridge_is_reached_again() {
    let (client, mut remote, mut opened) = connected().await;
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    assert_eq!(remote.expect().await.1, 1);
    remote.exit(None);
    // Two attempts that end before the bridge's HELLO, each with the subscription's OPEN sent.
    for _ in 0..2 {
        state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
        client.retry();
        let mut remote = opened.recv().await.unwrap();
        remote.hello().await;
        assert_eq!(remote.expect().await.1, 1);
        remote.exit(None);
    }
    state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    client.retry();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(remote.expect().await.1, 1);
    remote.greet().await;
    remote.send(Kind::Msg, 1, b"7").await;
    assert_eq!(changes.next().await, Some(Ok(Update::Resubscribed)));
    assert_eq!(changes.next().await, Some(Ok(Update::Event(7))));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_whose_first_connection_never_reached_the_bridge_isnt_resubscribed() {
    let (client, mut opened) = client();
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(remote.expect().await.1, 1);
    remote.exit(None);
    state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    client.retry();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(remote.expect().await.1, 1);
    remote.greet().await;
    remote.send(Kind::Msg, 1, b"3").await;
    assert_eq!(changes.next().await, Some(Ok(Update::Event(3))));
}

#[tokio::test(start_paused = true)]
async fn the_backoff_doubles_while_the_host_stays_away_and_starts_over_once_connected() {
    let (client, mut opened) = client();
    for attempt in 1..=7 {
        opened.recv().await.unwrap().exit(None);
        let reconnecting = state(
            &client,
            |s| matches!(s, State::Reconnecting { attempt: a, .. } if *a == attempt),
        )
        .await;
        let State::Reconnecting { at, .. } = reconnecting else {
            unreachable!()
        };
        let base = Duration::from_secs(1 << (attempt - 1)).min(Duration::from_secs(60));
        let wait = at - Instant::now();
        assert!(
            wait >= base / 2 && wait <= base,
            "attempt {attempt} waits {wait:?}"
        );
    }
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
    remote.exit(None);
    state(&client, |s| {
        matches!(s, State::Reconnecting { attempt: 1, .. })
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retry_skips_the_backoff() {
    let (client, mut opened) = client();
    opened.recv().await.unwrap().exit(None);
    state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    let asked = Instant::now();
    client.retry();
    assert!(opened.recv().await.is_some());
    assert_eq!(Instant::now(), asked);
}

#[tokio::test(start_paused = true)]
async fn a_call_made_while_reconnecting_waits_for_the_connection() {
    let (client, remote, mut opened) = connected().await;
    remote.exit(None);
    state(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    let call = spawn_call(&client, Call::Echo("later".into()));
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(
        remote.expect().await,
        open(1, "call", &json!({"Echo": "later"}))
    );
    remote.greet().await;
    remote.answer(1, &json!("later")).await;
    assert_eq!(call.await.unwrap(), Ok("later".into()));
}

#[tokio::test(start_paused = true)]
async fn a_silent_host_is_pinged_after_30_s_and_given_up_30_s_later() {
    let (client, mut remote, _opened) = connected().await;
    let start = Instant::now();
    assert_eq!(remote.expect().await, open(1, "ping", &Value::Null));
    assert_eq!(start.elapsed(), Duration::from_secs(30));
    remote.send(Kind::End, 1, b"{}").await;
    assert_eq!(remote.expect().await, open(3, "ping", &Value::Null));
    assert_eq!(start.elapsed(), Duration::from_secs(60));
    assert_eq!(
        reconnecting_why(&client).await,
        "the bridge stopped answering"
    );
    assert_eq!(start.elapsed(), Duration::from_secs(90));
}

#[tokio::test(start_paused = true)]
async fn going_offline_fails_calls_and_keeps_subscriptions_for_the_retry() {
    let (client, mut remote, mut opened) = connected().await;
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    let hanging = spawn_call(&client, Call::Hang);
    remote.expect().await;
    remote.expect().await;
    client.go_offline();
    state(&client, |s| *s == State::Offline).await;
    assert_eq!(hanging.await.unwrap(), Err(Error::LinkLost));
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::LinkLost)
    );
    assert!(
        remote.read().await.is_none(),
        "the bridge's input stays open"
    );

    client.retry();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(
        remote.expect().await,
        open(1, "subscribe", &json!("Forever"))
    );
    remote.greet().await;
    assert_eq!(changes.next().await, Some(Ok(Update::Resubscribed)));
}

#[tokio::test(start_paused = true)]
async fn closing_ends_the_bridges_input_and_cancels_whats_left() {
    let (client, mut remote, _opened) = connected().await;
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    remote.expect().await;
    let closing = tokio::spawn({
        let client = client.clone();
        async move { client.close().await }
    });
    assert!(remote.read().await.is_none());
    remote.exit(Some(0));
    closing.await.unwrap();
    assert_eq!(*client.state().borrow(), State::Offline);
    assert_eq!(changes.next().await, Some(Err(Error::Canceled)));
    assert_eq!(changes.next().await, None);
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::Canceled)
    );
    assert!(matches!(
        client.subscribe(Watch::Forever),
        Err(Error::Canceled)
    ));
}

#[tokio::test(start_paused = true)]
async fn dropping_every_handle_ends_the_connection() {
    let (client, mut remote, _opened) = connected().await;
    let other = client.clone();
    drop(client);
    assert!(remote.quiet().await, "one handle is still there");
    drop(other);
    assert!(remote.read().await.is_none());
}

#[tokio::test]
async fn a_protocol_whose_name_or_endpoint_is_outside_its_pattern_is_refused() {
    struct BadName;
    impl Protocol for BadName {
        const NAME: &'static str = "notes; rm -rf ~";
        const VERSION: u32 = 1;
        const ENDPOINT: crate::Endpoint = crate::Endpoint::unix("~/notes.sock");
        type Call = ();
        type Reply = ();
        type Subscribe = ();
        type Event = ();
    }
    struct BadEndpoint;
    impl Protocol for BadEndpoint {
        const NAME: &'static str = "notes";
        const VERSION: u32 = 1;
        const ENDPOINT: crate::Endpoint = crate::Endpoint::unix("~/../$(reboot).sock");
        type Call = ();
        type Reply = ();
        type Subscribe = ();
        type Event = ();
    }
    let (remotes, mut opened) = mpsc::unbounded_channel();
    let refused = Builder::<BadName>::new(Target::local("/unused")).connect_with(Fake {
        remotes: remotes.clone(),
    });
    assert!(matches!(refused, Err(Error::ProtocolViolation { .. })));
    let refused =
        Builder::<BadEndpoint>::new(Target::local("/unused")).connect_with(Fake { remotes });
    assert!(
        matches!(&refused, Err(Error::ProtocolViolation { reason }) if reason.contains("endpoint")),
        "{refused:?}"
    );
    assert!(opened.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn an_endpoint_the_bridge_cant_reach_fails_calls_as_retryable_and_is_tried_again() {
    let (client, mut opened) = client();
    let call = spawn_call(&client, Call::Echo("hi".into()));
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    let mut refusal = host_hello();
    refusal["error"] = json!({"code": "endpoint_unavailable", "message": "nothing answers at ~/notes.sock", "retryable": true});
    remote.greet_with(&refusal).await;
    let unavailable = Error::EndpointUnavailable {
        reason: "nothing answers at ~/notes.sock".into(),
    };
    assert_eq!(call.await.unwrap(), Err(unavailable));
    state(&client, |s| {
        matches!(s, State::Reconnecting { attempt: 1, .. })
    })
    .await;
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

#[tokio::test(start_paused = true)]
async fn an_endpoint_that_didnt_answer_fails_calls_as_retryable_and_says_what_the_bridge_saw() {
    let (client, mut opened) = client();
    let call = spawn_call(&client, Call::Echo("hi".into()));
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    let said = "the loopback TCP port 8080 took the connection and sent nothing in 15 s";
    remote
        .greet_with(&refusal(
            &json!({"code": "no_answer", "message": said, "retryable": true}),
        ))
        .await;
    assert_eq!(
        call.await.unwrap(),
        Err(Error::EndpointUnavailable {
            reason: said.into()
        })
    );
    let loss = reconnecting_loss(&client).await;
    assert_eq!(
        loss,
        LinkLoss::NoAnswer(format!("the app's remote side didn't answer: {said}"))
    );
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.greet().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

#[tokio::test(start_paused = true)]
async fn the_bridge_running_shows_as_waiting_for_the_remote_side_until_its_hello() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    assert_eq!(*client.state().borrow(), State::Connecting);
    remote.output.write_all(PREAMBLE).await.unwrap();
    state(&client, |s| *s == State::WaitingForRemoteSide).await;
    remote.queue(Kind::Hello, 0, serde_json::to_vec(&host_hello()).unwrap());
    remote.flush().await;
    state(&client, |s| matches!(s, State::Connected(_))).await;
}

#[tokio::test(start_paused = true)]
async fn going_offline_stops_the_wait_for_the_remote_side() {
    let (client, mut opened) = client();
    let call = spawn_call(&client, Call::Echo("hi".into()));
    let mut remote = opened.recv().await.unwrap();
    remote.hello().await;
    remote.output.write_all(PREAMBLE).await.unwrap();
    state(&client, |s| *s == State::WaitingForRemoteSide).await;
    client.go_offline();
    state(&client, |s| *s == State::Offline).await;
    assert_eq!(call.await.unwrap(), Err(Error::LinkLost));
    assert!(opened.try_recv().is_err(), "no new attempt by itself");
}

/// The bridge's HELLO refusing the endpoint with `error`.
fn refusal(error: &Value) -> Value {
    let mut hello = host_hello();
    hello["error"] = error.clone();
    hello
}

#[tokio::test(start_paused = true)]
async fn a_bridge_refusing_the_endpoint_fails_the_connection_with_what_it_said() {
    let not_corridor = Error::NotCorridor {
        endpoint: Notes::ENDPOINT,
        reason: "began with a Msg".into(),
    };
    let refused = [
        (
            json!({"code": "not_corridor", "message": "began with a Msg", "retryable": false}),
            not_corridor,
        ),
        (
            json!({"code": "other_corridor", "message": "ABI 2", "retryable": false, "bridge": 1, "endpoint": 2}),
            corridor_mismatch(1, 2, Fix::UpdateClient),
        ),
        (
            json!({"code": "other_corridor", "message": "ABI 1", "retryable": false, "bridge": 2, "endpoint": 1}),
            corridor_mismatch(2, 1, Fix::UpdateRemote),
        ),
    ];
    for (error, expected) in refused {
        assert_eq!(
            greeted_with(&refusal(&error)).await,
            State::Failed(expected),
            "{error}"
        );
    }
    for error in [
        json!({"code": "other_corridor", "message": "?", "retryable": false}),
        json!({"code": "other_corridor", "message": "?", "retryable": false, "bridge": 1, "endpoint": 1}),
        json!({"code": "no_such_code", "message": "?", "retryable": false}),
        // The code's name before 0.4.0: a client and its bridge are one version, so none sends it.
        json!({"code": "bad_endpoint", "message": "?", "retryable": false}),
    ] {
        let failed = greeted_with(&refusal(&error)).await;
        assert!(
            matches!(failed, State::Failed(Error::ProtocolViolation { .. })),
            "{error}: {failed:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_bridge_that_exits_70_before_its_hello_fails_with_its_reason() {
    let (client, mut opened) = client();
    let mut remote = opened.recv().await.unwrap();
    remote
        .errors
        .write_all(b"corridor: the client speaks wire 2; this bridge speaks wire 3\n")
        .await
        .unwrap();
    remote.exit(Some(70));
    assert_eq!(
        state(&client, |s| matches!(s, State::Failed(_))).await,
        State::Failed(Error::violation(
            "the bridge refused the connection: corridor: the client speaks wire 2; this bridge speaks wire 3"
        ))
    );
}
