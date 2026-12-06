use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use tokio::task::JoinHandle;

use super::*;
use crate::names::AppName;
use crate::remote::testing::{CallOnlyHandler, Handler, Notes};
use crate::wire::flow::WINDOW;
use crate::wire::streams::MAX_OPEN;

fn app(name: &str, version: u32) -> App {
    App {
        name: AppName::new(name).unwrap(),
        version,
        compatible: version,
    }
}

fn id(n: u32) -> StreamId {
    StreamId::from_wire(n)
}

/// The client's end of a served connection, speaking frames by hand.
struct Client {
    writer: Option<FrameWriter<DuplexStream>>,
    reader: FrameReader<DuplexStream>,
    served: JoinHandle<Result<(), Failure>>,
}

impl Client {
    fn start<H: Handle<Notes>>(handler: H) -> Self {
        Self::start_as(handler, app("notes", 3))
    }

    /// Starts an endpoint that names `app`.
    fn start_as<H: Handle<Notes>>(handler: H, app: App) -> Self {
        let (client_out, host_in) = duplex(1 << 20);
        let (host_out, client_in) = duplex(1 << 20);
        let served = tokio::spawn(serve::<Notes, H, _, _>(
            Arc::new(handler),
            app,
            host_in,
            host_out,
        ));
        Self {
            writer: Some(FrameWriter::new(client_out)),
            reader: FrameReader::new(client_in),
            served,
        }
    }

    /// Starts, reads the endpoint's greeting and sends the client's HELLO, as the bridge passes it on.
    async fn connect<H: Handle<Notes>>(handler: H) -> Self {
        let mut client = Self::start(handler);
        client.greeting().await;
        client.queue(
            Kind::Hello,
            0,
            &json!({"corridor": 3, "app": {"name": "notes", "version": 3}, "endpoint": {"unix": "~/notes.sock"}}),
        );
        client
    }

    async fn greeting(&mut self) -> Hello {
        let frame = self.next().await.unwrap();
        assert_eq!(frame.kind(), Kind::Hello);
        from_payload(frame.payload()).unwrap()
    }

    fn queue_frame(&mut self, frame: &Frame) {
        self.writer.as_mut().unwrap().queue(frame);
    }

    fn queue(&mut self, kind: Kind, stream: u32, json: &Value) {
        self.queue_frame(&Frame::new(kind, id(stream), serde_json::to_vec(json).unwrap()).unwrap());
    }

    fn open(&mut self, stream: u32, kind: &str, body: &Value) {
        self.queue(Kind::Open, stream, &json!({"kind": kind, "body": body}));
    }

    async fn flush(&mut self) {
        self.writer.as_mut().unwrap().flush().await.unwrap();
    }

    async fn next(&mut self) -> Option<Frame> {
        self.reader.read().await.unwrap()
    }

    /// The next frame, as (kind, stream, payload as text).
    async fn expect(&mut self) -> (Kind, u32, String) {
        let frame = self.next().await.expect("a frame");
        (
            frame.kind(),
            frame.stream().get(),
            String::from_utf8_lossy(frame.payload()).into_owned(),
        )
    }

    /// Ends the input and waits for the bridge to finish serving.
    async fn close(mut self) -> Result<(), Failure> {
        self.writer.take().unwrap().close().await.unwrap();
        self.served.await.unwrap()
    }
}

fn msg(stream: u32, text: &str) -> (Kind, u32, String) {
    (Kind::Msg, stream, text.to_owned())
}

fn end_ok(stream: u32) -> (Kind, u32, String) {
    (Kind::End, stream, "{}".to_owned())
}

fn error_code(payload: &str) -> String {
    let end: End = serde_json::from_str(payload).unwrap();
    end.error.expect("an error").code
}

fn reset(stream: u32) -> (Kind, u32, String) {
    (Kind::Reset, stream, String::new())
}

async fn eventually(counter: &AtomicUsize, expected: usize, what: &str) {
    for _ in 0..1000 {
        if counter.load(Ordering::SeqCst) == expected {
            return;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), expected, "{what}");
}

async fn dropped_eventually(handler: &Handler, expected: usize) {
    eventually(&handler.dropped, expected, "handler futures dropped").await;
}

async fn started_eventually(handler: &Handler, expected: usize) {
    eventually(&handler.started, expected, "Hang calls started").await;
}

#[tokio::test]
async fn the_endpoint_greets_first_with_its_hello_and_no_preamble() {
    let mut client = Client::start(Handler::default());
    let hello = client.greeting().await;
    assert_eq!(
        hello,
        Hello {
            corridor: 3,
            app: app("notes", 3),
            endpoint: None,
            host: None,
            error: None,
        }
    );
    assert!(client.close().await.is_ok());
}

#[tokio::test]
async fn a_pipelined_call_is_answered_then_ended() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "call", &json!({"Echo": "hi"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(1, "\"hi\""));
    assert_eq!(client.expect().await, end_ok(1));
    assert!(client.close().await.is_ok());
}

#[tokio::test]
async fn a_handler_error_ends_the_stream_with_it() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "call", &json!("Fail"));
    client.flush().await;
    let (kind, stream, payload) = client.expect().await;
    assert_eq!((kind, stream), (Kind::End, 1));
    assert_eq!(
        payload,
        r#"{"error":{"code":"nope","message":"it failed","retryable":true}}"#
    );
}

#[tokio::test]
async fn a_request_that_doesnt_decode_is_a_bad_request() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "call", &json!({"Delete": "everything"}));
    client.open(3, "subscribe", &json!(42));
    client.open(5, "bytes", &json!(null));
    client.queue_frame(&Frame::new(Kind::Open, id(7), b"{not json".to_vec()).unwrap());
    client.queue(Kind::Open, 9, &json!({"kind": "exec", "body": "rm -rf /"}));
    client.flush().await;
    let mut answers = Vec::new();
    for _ in 0..5 {
        let (kind, stream, payload) = client.expect().await;
        assert_eq!(kind, Kind::End);
        answers.push((stream, error_code(&payload)));
    }
    answers.sort();
    let bad = "bad_request".to_owned();
    assert_eq!(
        answers,
        [
            (1, bad.clone()),
            (3, bad.clone()),
            (5, bad.clone()),
            (7, bad.clone()),
            (9, bad)
        ]
    );
}

#[tokio::test]
async fn an_answer_over_4_mib_is_refused_as_too_large() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "call", &json!("TooBig"));
    client.flush().await;
    let (kind, stream, payload) = client.expect().await;
    assert_eq!(
        (kind, stream, error_code(&payload)),
        (Kind::End, 1, "too_large".to_owned())
    );
}

#[tokio::test]
async fn a_subscription_sends_its_events_then_ends() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "subscribe", &json!({"Count": 3}));
    client.flush().await;
    for event in ["0", "1", "2"] {
        assert_eq!(client.expect().await, msg(1, event));
    }
    assert_eq!(client.expect().await, end_ok(1));
}

#[tokio::test(start_paused = true)]
async fn a_bytes_stream_waits_for_credit_and_ends_after_its_data() {
    let window = usize::try_from(WINDOW).unwrap();
    let mut client = Client::connect(Handler::default()).await;
    client.open(1, "bytes", &json!({"Bytes": window + 1000}));
    client.flush().await;
    let mut data = Vec::new();
    while data.len() < window {
        let frame = client.next().await.unwrap();
        assert_eq!((frame.kind(), frame.stream()), (Kind::Data, id(1)));
        data.extend_from_slice(frame.payload());
    }
    assert_eq!(data.len(), window);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .is_err(),
        "sent past the window"
    );
    client.queue_frame(&Frame::credit(id(1), 1000).unwrap());
    client.flush().await;
    loop {
        let frame = client.next().await.unwrap();
        if frame.kind() == Kind::End {
            break;
        }
        data.extend_from_slice(frame.payload());
    }
    let expected: Vec<u8> = (0..window + 1000)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    assert!(data == expected, "the data arrived changed");
}

#[tokio::test]
async fn a_handler_without_subscriptions_or_bytes_says_unsupported() {
    let mut client = Client::connect(CallOnlyHandler).await;
    client.open(1, "subscribe", &json!("Forever"));
    client.open(3, "bytes", &json!({"Bytes": 1}));
    client.flush().await;
    for stream in [1, 3] {
        let (kind, got, payload) = client.expect().await;
        assert_eq!(
            (kind, got, error_code(&payload)),
            (Kind::End, stream, "unsupported".to_owned())
        );
    }
}

#[tokio::test]
async fn a_call_is_answered_while_another_hangs() {
    let handler = Handler::default();
    let mut client = Client::connect(handler.clone()).await;
    client.open(1, "call", &json!("Hang"));
    client.open(3, "call", &json!({"Echo": "still here"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(3, "\"still here\""));
    assert_eq!(client.expect().await, end_ok(3));
    started_eventually(&handler, 1).await;
    assert!(client.close().await.is_ok());
    assert_eq!(handler.dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_reset_from_the_client_drops_the_handler_and_says_nothing() {
    let handler = Handler::default();
    let mut client = Client::connect(handler.clone()).await;
    client.open(1, "call", &json!("Hang"));
    client.flush().await;
    started_eventually(&handler, 1).await;
    client.queue_frame(&Frame::reset(id(1)).unwrap());
    client.open(3, "call", &json!({"Echo": "after"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(3, "\"after\""));
    dropped_eventually(&handler, 1).await;
    assert_eq!(client.expect().await, end_ok(3));
}

#[tokio::test]
async fn an_end_from_the_client_stops_a_subscription_and_is_answered() {
    let handler = Handler::default();
    let mut client = Client::connect(handler.clone()).await;
    client.open(1, "subscribe", &json!("Forever"));
    client.flush().await;
    assert_eq!(client.expect().await, msg(1, "0"));
    client.queue(Kind::End, 1, &json!({}));
    client.flush().await;
    assert_eq!(client.expect().await, end_ok(1));
    dropped_eventually(&handler, 1).await;
}

#[tokio::test]
async fn the_65th_open_stream_is_reset_and_a_freed_slot_is_used_again() {
    let mut client = Client::connect(Handler::default()).await;
    let max = u32::try_from(MAX_OPEN).unwrap();
    for n in 0..max {
        client.open(2 * n + 1, "call", &json!("Hang"));
    }
    client.open(2 * max + 1, "call", &json!({"Echo": "65th"}));
    client.flush().await;
    assert_eq!(client.expect().await, reset(2 * max + 1));
    client.queue_frame(&Frame::reset(id(1)).unwrap());
    client.open(2 * max + 3, "call", &json!({"Echo": "freed"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(2 * max + 3, "\"freed\""));
}

#[tokio::test]
async fn a_ping_is_ended_at_once_even_with_every_other_slot_taken() {
    let mut client = Client::connect(Handler::default()).await;
    let max = u32::try_from(MAX_OPEN).unwrap();
    for n in 0..max - 1 {
        client.open(2 * n + 1, "call", &json!("Hang"));
    }
    client.open(2 * max - 1, "ping", &Value::Null);
    client.open(2 * max + 1, "ping", &Value::Null);
    client.flush().await;
    assert_eq!(client.expect().await, end_ok(2 * max - 1));
    assert_eq!(client.expect().await, end_ok(2 * max + 1));
}

#[tokio::test]
async fn a_finished_streams_slot_is_free_again() {
    let mut client = Client::connect(Handler::default()).await;
    let max = u32::try_from(MAX_OPEN).unwrap();
    for n in 0..max - 1 {
        client.open(2 * n + 1, "call", &json!("Hang"));
    }
    client.open(2 * max - 1, "call", &json!({"Echo": "64th"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(2 * max - 1, "\"64th\""));
    assert_eq!(client.expect().await, end_ok(2 * max - 1));
    client.open(
        2 * max + 1,
        "call",
        &json!({"Echo": "65th, once the 64th ended"}),
    );
    client.flush().await;
    assert_eq!(
        client.expect().await,
        msg(2 * max + 1, "\"65th, once the 64th ended\"")
    );
}

#[tokio::test]
async fn an_even_or_repeated_stream_id_is_reset() {
    let mut client = Client::connect(Handler::default()).await;
    client.open(2, "call", &json!({"Echo": "even"}));
    client.open(3, "call", &json!({"Echo": "odd"}));
    client.flush().await;
    assert_eq!(client.expect().await, reset(2));
    assert_eq!(client.expect().await, msg(3, "\"odd\""));
    assert_eq!(client.expect().await, end_ok(3));
    client.open(3, "call", &json!({"Echo": "again"}));
    client.open(1, "call", &json!({"Echo": "lower"}));
    client.flush().await;
    assert_eq!(client.expect().await, reset(3));
    assert_eq!(client.expect().await, reset(1));
}

#[tokio::test]
async fn the_client_sending_on_a_running_stream_is_reset() {
    let handler = Handler::default();
    let mut client = Client::connect(handler.clone()).await;
    client.open(1, "call", &json!("Hang"));
    client.open(3, "call", &json!("Hang"));
    client.open(5, "call", &json!("Hang"));
    client.flush().await;
    started_eventually(&handler, 3).await;
    client.queue(Kind::Msg, 1, &json!("more"));
    client.queue_frame(&Frame::new(Kind::Data, id(3), vec![1]).unwrap());
    client.queue_frame(&Frame::credit(id(5), 1).unwrap());
    client.flush().await;
    for stream in [1, 3, 5] {
        assert_eq!(client.expect().await, reset(stream));
    }
    dropped_eventually(&handler, 3).await;
}

#[tokio::test]
async fn frames_for_streams_not_running_are_ignored() {
    let mut client = Client::connect(Handler::default()).await;
    client.queue(Kind::Msg, 99, &json!("late"));
    client.queue_frame(&Frame::credit(id(5), 1).unwrap());
    client.queue(Kind::End, 7, &json!({}));
    client.queue_frame(&Frame::reset(id(9)).unwrap());
    client.open(11, "call", &json!({"Echo": "fine"}));
    client.flush().await;
    assert_eq!(client.expect().await, msg(11, "\"fine\""));
}

#[tokio::test]
async fn the_input_ending_mid_stream_drops_every_handler() {
    let handler = Handler::default();
    let mut client = Client::connect(handler.clone()).await;
    client.open(1, "call", &json!("Hang"));
    client.open(3, "subscribe", &json!("Forever"));
    client.flush().await;
    assert_eq!(client.expect().await, msg(3, "0"));
    started_eventually(&handler, 1).await;
    assert!(client.close().await.is_ok());
    dropped_eventually(&handler, 2).await;
}

#[tokio::test]
async fn an_input_that_ends_before_the_hello_is_a_clean_end() {
    let mut client = Client::start(Handler::default());
    client.greeting().await;
    assert!(client.close().await.is_ok());
}

async fn fails_with(hello: Option<&Value>, then: Option<Frame>) -> Failure {
    let mut client = Client::start(Handler::default());
    client.greeting().await;
    if let Some(hello) = hello {
        client.queue(Kind::Hello, 0, hello);
    }
    if let Some(frame) = then {
        client.queue_frame(&frame);
    }
    client.close().await.unwrap_err()
}

#[tokio::test]
async fn a_client_of_another_wire_or_app_is_refused() {
    let failure = fails_with(
        Some(&json!({"corridor": 1, "app": {"name": "notes", "version": 3}})),
        None,
    )
    .await;
    assert!(
        matches!(failure, Failure::OtherWire { wire: 1 }),
        "{failure}"
    );
    let failure = fails_with(
        Some(&json!({"corridor": 3, "app": {"name": "todo", "version": 3}})),
        None,
    )
    .await;
    assert_eq!(failure.to_string(), "the client is the app todo, not notes");
}

/// Answers every call with the client's version, as its `Ctx` says it.
struct ClientVersion;

impl Handle<Notes> for ClientVersion {
    fn call(
        &self,
        _call: crate::remote::testing::Call,
        ctx: &Ctx,
    ) -> impl Future<Output = Result<String, RemoteError>> + Send {
        std::future::ready(Ok(format!("{:?}", ctx.client_version())))
    }
}

fn ranged(version: u32, compatible: u32) -> App {
    App {
        compatible,
        ..app("notes", version)
    }
}

/// Serves `endpoint`, greets with `client`'s app (version and compatible), and gives what came of it: the handler's
/// answer to a call, or the failure.
async fn serve_client(endpoint: App, client: (u32, u32)) -> (Hello, Result<String, Failure>) {
    let mut connection = Client::start_as(ClientVersion, endpoint);
    let greeting = connection.greeting().await;
    connection.queue(
        Kind::Hello,
        0,
        &json!({"corridor": 3, "app": {"name": "notes", "version": client.0, "compatible": client.1}}),
    );
    connection.open(1, "call", &json!({"Echo": "which"}));
    connection.flush().await;
    let answer = match connection.reader.read().await {
        Ok(Some(frame)) if frame.kind() == Kind::Msg => {
            Ok(serde_json::from_slice::<String>(frame.payload()).unwrap())
        }
        _ => Err(connection.close().await.unwrap_err()),
    };
    (greeting, answer)
}

#[tokio::test]
async fn a_client_within_the_range_on_either_side_is_served_and_its_version_known() {
    // An older client the endpoint still works with, and a newer one that still works with this endpoint.
    for (endpoint, client) in [
        (ranged(3, 2), (2, 2)),
        (ranged(3, 3), (4, 3)),
        (ranged(3, 3), (3, 3)),
    ] {
        let (greeting, answer) = serve_client(endpoint.clone(), client).await;
        assert_eq!(greeting.app, endpoint);
        assert_eq!(answer.unwrap(), format!("Some({})", client.0), "{client:?}");
    }
}

#[tokio::test]
async fn a_client_outside_the_range_gets_the_hello_and_is_closed_naming_the_side_too_old() {
    for (endpoint, client, fix, words) in [
        (
            ranged(3, 3),
            (2, 2),
            Fix::UpdateClient,
            "the client is too old",
        ),
        (
            ranged(3, 3),
            (5, 4),
            Fix::UpdateRemote,
            "this endpoint is too old",
        ),
    ] {
        let (greeting, answer) = serve_client(endpoint.clone(), client).await;
        assert_eq!(
            greeting.app, endpoint,
            "the client gets the HELLO to report it"
        );
        let failure = answer.unwrap_err();
        assert!(
            matches!(failure, Failure::OutOfRange { fix: found, .. } if found == fix),
            "{failure}"
        );
        assert!(failure.to_string().contains(words), "{failure}");
    }
}

#[tokio::test]
async fn a_client_hello_without_compatible_is_taken_as_its_exact_version() {
    let mut connection = Client::connect(ClientVersion).await;
    connection.open(1, "call", &json!({"Echo": "which"}));
    connection.flush().await;
    assert_eq!(connection.expect().await, msg(1, "\"Some(3)\""));
}

#[tokio::test]
async fn a_first_frame_that_isnt_a_good_hello_is_refused() {
    let open = Frame::new(Kind::Open, id(1), b"{}".to_vec()).unwrap();
    assert!(matches!(
        fails_with(None, Some(open)).await,
        Failure::NoHello(Kind::Open)
    ));
    assert!(matches!(
        fails_with(Some(&json!({"corridor": 3})), None).await,
        Failure::BadHello(_)
    ));
}

#[tokio::test]
async fn a_second_hello_is_refused() {
    let hello = json!({"corridor": 3, "app": {"name": "notes", "version": 3}});
    let again = Frame::new(
        Kind::Hello,
        StreamId::CONNECTION,
        serde_json::to_vec(&hello).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        fails_with(Some(&hello), Some(again)).await,
        Failure::SecondHello
    ));
}

#[tokio::test]
async fn a_malformed_frame_is_refused() {
    let (mut client_out, host_in) = duplex(1024);
    let (host_out, _client_in) = duplex(1 << 20);
    let hello = json!({"corridor": 3, "app": {"name": "notes", "version": 3}});
    let mut bytes = Vec::new();
    Frame::new(
        Kind::Hello,
        StreamId::CONNECTION,
        serde_json::to_vec(&hello).unwrap(),
    )
    .unwrap()
    .encode(&mut bytes);
    bytes.extend_from_slice(&[5, 0, 0, 0, 99, 1, 0, 0, 0]);
    client_out.write_all(&bytes).await.unwrap();
    drop(client_out);
    let served = serve::<Notes, Handler, _, _>(
        Arc::new(Handler::default()),
        app("notes", 3),
        host_in,
        host_out,
    );
    let failure = served.await.unwrap_err();
    assert!(
        matches!(failure, Failure::Read(ReadError::Frame(_))),
        "{failure}"
    );
}
