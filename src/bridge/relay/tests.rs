use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, DuplexStream, duplex};
use tokio::task::JoinHandle;

use super::*;
use crate::names::{AppName, Version};
use crate::remote::connection;
use crate::remote::testing::{Handler, Notes};
use crate::wire::flow::WINDOW;
use crate::wire::messages::{App, EndError};

fn host() -> Host {
    Host {
        version: Version::new("0.4.0").unwrap(),
        os: "linux".into(),
        cpu: "aarch64".into(),
        hostname: "build-box".into(),
        user: "me".into(),
        home: "/home/me".into(),
    }
}

fn app(version: u32) -> App {
    App {
        name: AppName::new("notes").unwrap(),
        version,
        compatible: version,
    }
}

fn client_hello() -> Value {
    json!({"corridor": 3, "app": {"name": "notes", "version": 3}, "endpoint": {"unix": "~/notes.sock"}})
}

fn frame(kind: Kind, stream: u32, json: &Value) -> Frame {
    Frame::new(
        kind,
        StreamId::from_wire(stream),
        serde_json::to_vec(json).unwrap(),
    )
    .unwrap()
}

/// What the endpoint `connect` gives the relay.
enum EndpointBehavior {
    /// An endpoint served by the test protocol's handler, at protocol version `n`.
    Served(u32),
    /// Nothing listens.
    Refused,
    /// Something corridor can't use: a library of this other ABI version, or with none, no corridor library.
    Unusable(Option<u32>),
    /// A socket that closes at once.
    Closes,
    /// A socket that answers with these bytes.
    Garbage(&'static [u8]),
}

/// The client's end of a relayed connection, and the relay.
struct RelayHarness {
    writer: Option<FrameWriter<DuplexStream>>,
    reader: FrameReader<DuplexStream>,
    relay: JoinHandle<Result<(), Failure>>,
    /// The endpoint asked for, once the relay has asked.
    asked: Arc<std::sync::Mutex<Option<EndpointSpec>>>,
    /// Whether the endpoint's connection has ended.
    endpoint_ended: Arc<AtomicBool>,
}

impl RelayHarness {
    fn start(answer: EndpointBehavior) -> Self {
        let (client_out, bridge_in) = duplex(1 << 20);
        let (bridge_out, client_in) = duplex(1 << 20);
        let asked = Arc::new(std::sync::Mutex::new(None));
        let endpoint_ended = Arc::new(AtomicBool::new(false));
        let (asking, ended) = (asked.clone(), endpoint_ended.clone());
        let connect = move |endpoint: EndpointSpec| async move {
            *asking.lock().unwrap() = Some(endpoint);
            let (bridge_side, endpoint_side) = duplex(1 << 20);
            match answer {
                EndpointBehavior::Served(version) => {
                    let (input, output) = tokio::io::split(endpoint_side);
                    tokio::spawn(async move {
                        let _ = connection::serve::<Notes, Handler, _, _>(
                            Arc::new(Handler::default()),
                            app(version),
                            input,
                            output,
                        )
                        .await;
                        ended.store(true, Ordering::SeqCst);
                    });
                }
                EndpointBehavior::Refused => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "connection refused",
                    ));
                }
                EndpointBehavior::Unusable(other_abi) => {
                    return Err(match other_abi {
                        Some(library) => {
                            io::Error::new(io::ErrorKind::InvalidData, OtherAbi { library })
                        }
                        None => {
                            io::Error::new(io::ErrorKind::InvalidData, "it has no corridor_app")
                        }
                    });
                }
                EndpointBehavior::Closes => drop(endpoint_side),
                EndpointBehavior::Garbage(bytes) => {
                    let mut endpoint_side = endpoint_side;
                    endpoint_side.write_all(bytes).await.unwrap();
                    tokio::spawn(async move {
                        let mut sink = Vec::new();
                        let _ = endpoint_side.read_to_end(&mut sink).await;
                    });
                }
            }
            Ok(ReachedEndpoint::Socket(bridge_side))
        };
        let relay = tokio::spawn(relay(bridge_in, bridge_out, host(), connect));
        Self {
            writer: Some(FrameWriter::new(client_out)),
            reader: FrameReader::new(client_in),
            relay,
            asked,
            endpoint_ended,
        }
    }

    fn queue(&mut self, frame: &Frame) {
        self.writer.as_mut().unwrap().queue(frame);
    }

    async fn flush(&mut self) {
        self.writer.as_mut().unwrap().flush().await.unwrap();
    }

    /// The bridge's preamble and HELLO.
    async fn greeting(&mut self) -> Hello {
        self.reader.read_preamble().await.unwrap();
        let frame = self.reader.read().await.unwrap().unwrap();
        assert_eq!(frame.kind(), Kind::Hello);
        from_payload(frame.payload()).unwrap()
    }

    /// The next frame: its kind, stream and payload as text.
    async fn expect(&mut self) -> (Kind, u32, String) {
        let frame = self.reader.read().await.unwrap().expect("a frame");
        (
            frame.kind(),
            frame.stream().get(),
            String::from_utf8_lossy(frame.payload()).into_owned(),
        )
    }

    async fn close_input(&mut self) {
        self.writer.take().unwrap().close().await.unwrap();
    }
}

#[tokio::test]
async fn a_pipelined_start_reaches_the_endpoint_and_its_hello_comes_back_with_the_host() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Served(3));
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.queue(&frame(
        Kind::Open,
        1,
        &json!({"kind": "call", "body": {"Echo": "hi"}}),
    ));
    relayed.flush().await;

    let hello = relayed.greeting().await;
    assert_eq!(
        hello,
        Hello {
            corridor: 3,
            app: app(3),
            endpoint: None,
            host: Some(host()),
            error: None,
        }
    );
    assert_eq!(
        relayed.asked.lock().unwrap().clone(),
        Some(crate::Endpoint::unix("~/notes.sock").spec().unwrap())
    );
    assert_eq!(relayed.expect().await, (Kind::Msg, 1, "\"hi\"".into()));
    assert_eq!(relayed.expect().await, (Kind::End, 1, "{}".into()));

    relayed.close_input().await;
    assert_eq!(relayed.reader.read().await.unwrap(), None);
    assert!(relayed.relay.await.unwrap().is_ok());
    assert!(relayed.endpoint_ended.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_bytes_stream_of_several_windows_passes_through_whole_with_its_credit() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Served(3));
    let len = 3 * WINDOW as usize + 7;
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.queue(&frame(
        Kind::Open,
        1,
        &json!({"kind": "bytes", "body": {"Bytes": len}}),
    ));
    relayed.flush().await;
    relayed.greeting().await;

    let mut data = Vec::new();
    let mut unthanked = 0_usize;
    loop {
        let frame = relayed.reader.read().await.unwrap().unwrap();
        match frame.kind() {
            Kind::Data => {
                unthanked += frame.payload().len();
                data.extend_from_slice(frame.payload());
                if unthanked >= WINDOW as usize / 2 {
                    let grant = u32::try_from(unthanked).unwrap();
                    relayed.queue(&Frame::credit(StreamId::from_wire(1), grant).unwrap());
                    relayed.flush().await;
                    unthanked = 0;
                }
            }
            Kind::End => break,
            other => panic!("a {other:?} in a bytes stream"),
        }
    }
    assert_eq!(data.len(), len);
    assert!(
        data.iter()
            .enumerate()
            .all(|(n, b)| usize::from(*b) == n % 251)
    );
}

#[tokio::test]
async fn an_endpoint_of_another_version_is_passed_on_for_the_client_to_refuse() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Served(4));
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.flush().await;
    assert_eq!(relayed.greeting().await.app, app(4));
}

#[tokio::test]
async fn an_endpoint_nobody_listens_at_is_refused_in_the_hello_as_retryable() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Refused);
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.flush().await;
    let hello = relayed.greeting().await;
    assert_eq!((hello.app, hello.host), (app(3), Some(host())));
    let error = hello.error.unwrap();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (ENDPOINT_UNAVAILABLE, true)
    );
    assert!(
        error
            .message
            .starts_with("nothing answers at the Unix socket ~/notes.sock: "),
        "{}",
        error.message
    );
    assert_eq!(relayed.reader.read().await.unwrap(), None);
    assert!(matches!(
        relayed.relay.await.unwrap(),
        Err(Failure::Unavailable(_))
    ));
}

#[tokio::test]
async fn an_endpoint_that_closes_before_its_hello_is_unavailable() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Closes);
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.flush().await;
    let error = relayed.greeting().await.error.unwrap();
    assert_eq!(
        error,
        EndError {
            code: ENDPOINT_UNAVAILABLE.into(),
            message: "the Unix socket ~/notes.sock closed before its HELLO".into(),
            retryable: true,
            ..EndError::default()
        }
    );
}

#[tokio::test]
async fn an_endpoint_that_doesnt_speak_the_wire_is_not_corridor() {
    let mut not_hello = Vec::new();
    frame(Kind::Msg, 1, &json!("hi")).encode(&mut not_hello);
    let not_hello: &'static [u8] = not_hello.leak();
    for garbage in [&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], not_hello] {
        let mut relayed = RelayHarness::start(EndpointBehavior::Garbage(garbage));
        relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
        relayed.flush().await;
        let error = relayed.greeting().await.error.unwrap();
        assert_eq!(
            (error.code.as_str(), error.retryable),
            (NOT_CORRIDOR, false),
            "{}",
            error.message
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_endpoint_that_takes_the_connection_and_never_greets_is_given_up_on_with_what_it_sent() {
    for (sent, says) in [
        (&b""[..], "sent nothing in 15 s"),
        (&[9, 0][..], "sent 2 bytes, not a whole frame, in 15 s"),
    ] {
        // It reads what comes and keeps its side open, as a server waiting for a request's line end does.
        let mut relayed = RelayHarness::start(EndpointBehavior::Garbage(sent));
        relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
        relayed.flush().await;
        let asked = tokio::time::Instant::now();
        let hello = relayed.greeting().await;
        assert_eq!(asked.elapsed(), HELLO_WAIT);
        assert_eq!((hello.app, hello.host), (app(3), Some(host())));
        assert_eq!(
            hello.error.unwrap(),
            EndError {
                code: NO_ANSWER.into(),
                message: format!("the Unix socket ~/notes.sock took the connection and {says}"),
                retryable: true,
                ..EndError::default()
            }
        );
        assert_eq!(relayed.reader.read().await.unwrap(), None);
        assert!(matches!(
            relayed.relay.await.unwrap(),
            Err(Failure::Unavailable(_))
        ));
    }
}

#[tokio::test]
async fn a_library_of_another_abi_is_other_corridor_with_both_versions_and_no_library_is_not_corridor()
 {
    let other = abi::VERSION + 1;
    for (behavior, expected) in [
        (
            EndpointBehavior::Unusable(Some(other)),
            EndError {
                code: OTHER_CORRIDOR.into(),
                message: format!(
                    "the Unix socket ~/notes.sock can't be used: it is built for corridor's C ABI {other}; this bridge speaks {}",
                    abi::VERSION
                ),
                bridge: Some(abi::VERSION),
                endpoint: Some(other),
                ..EndError::default()
            },
        ),
        (
            EndpointBehavior::Unusable(None),
            EndError {
                code: NOT_CORRIDOR.into(),
                message: "the Unix socket ~/notes.sock can't be used: it has no corridor_app"
                    .into(),
                ..EndError::default()
            },
        ),
    ] {
        let mut relayed = RelayHarness::start(behavior);
        relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
        relayed.flush().await;
        let greeting = relayed.greeting().await;
        assert_eq!(greeting.error.unwrap(), expected);
        assert_eq!(greeting.host, Some(host()));
        assert!(matches!(
            relayed.relay.await.unwrap(),
            Err(Failure::Unavailable(_))
        ));
    }
}

#[tokio::test]
async fn an_endpoint_that_ends_ends_the_relay_with_the_clients_input_still_open() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Served(3));
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.flush().await;
    relayed.greeting().await;
    relayed.queue(&frame(Kind::Hello, 0, &client_hello()));
    relayed.flush().await;
    assert_eq!(
        relayed.reader.read().await.unwrap(),
        None,
        "the endpoint refuses a second HELLO and ends"
    );
    assert!(relayed.relay.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_client_hello_the_bridge_cant_use_ends_it_with_a_protocol_failure() {
    let cases = [
        (
            frame(Kind::Open, 1, &json!({"kind": "call", "body": null})),
            "NoHello",
        ),
        (frame(Kind::Hello, 0, &json!({"corridor": 3})), "BadHello"),
        (
            frame(
                Kind::Hello,
                0,
                &json!({"corridor": 1, "app": {"name": "notes", "version": 3}}),
            ),
            "Wire",
        ),
        (
            frame(
                Kind::Hello,
                0,
                &json!({"corridor": 3, "app": {"name": "notes", "version": 3}}),
            ),
            "NoEndpoint",
        ),
        (
            frame(
                Kind::Hello,
                0,
                &json!({"corridor": 3, "app": {"name": "notes", "version": 3}, "endpoint": {"unix": "../x"}}),
            ),
            "BadHello",
        ),
    ];
    for (first, expected) in cases {
        let mut relayed = RelayHarness::start(EndpointBehavior::Served(3));
        relayed.queue(&first);
        relayed.close_input().await;
        relayed.reader.read_preamble().await.unwrap();
        assert_eq!(relayed.reader.read().await.unwrap(), None);
        let failure = relayed.relay.await.unwrap().unwrap_err();
        assert!(
            format!("{failure:?}").starts_with(expected),
            "{expected}: {failure:?}"
        );
        assert!(
            relayed.asked.lock().unwrap().is_none(),
            "no endpoint reached"
        );
    }
}

#[tokio::test]
async fn a_client_that_ends_before_its_hello_ends_the_relay_quietly() {
    let mut relayed = RelayHarness::start(EndpointBehavior::Served(3));
    relayed.close_input().await;
    relayed.reader.read_preamble().await.unwrap();
    assert!(relayed.relay.await.unwrap().is_ok());
}
