//! An exported handler, driven as the C functions drive it: from plain threads, blocking.

use std::sync::atomic::Ordering;
use std::time::Duration;

use super::*;
use crate::remote::testing::{Handler, Notes};
use crate::wire::flow::WINDOW;
use crate::wire::messages::EndError;

fn serve() -> (Box<dyn Serve>, Handler) {
    let handler = Handler::default();
    (exported::<Notes, _>(handler.clone()), handler)
}

fn json(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn error_code(bytes: &[u8]) -> String {
    serde_json::from_slice::<EndError>(bytes).unwrap().code
}

#[test]
fn the_app_is_the_protocols_name_version_and_compatible() {
    let (served, _) = serve();
    assert_eq!(
        served.app(),
        br#"{"name":"notes","version":3,"compatible":3}"#
    );
}

#[test]
fn a_call_gives_its_reply_then_ends() {
    let (served, _) = serve();
    let stream = served.open(abi::CALL, &json(&serde_json::json!({"Echo": "hi"})));
    assert_eq!(stream.next(), (abi::REPLY, b"\"hi\"".to_vec()));
    assert_eq!(stream.next(), (abi::END, Vec::new()));
    assert_eq!(stream.next(), (abi::END, Vec::new()), "and stays ended");
}

#[test]
fn a_handler_error_a_bad_request_and_an_unknown_kind_end_with_an_error() {
    let (served, _) = serve();
    let (kind, error) = served.open(abi::CALL, br#""Fail""#).next();
    assert_eq!(kind, abi::ERROR);
    assert_eq!(
        serde_json::from_slice::<EndError>(&error).unwrap(),
        EndError {
            code: "nope".into(),
            message: "it failed".into(),
            retryable: true,
            ..EndError::default()
        }
    );
    for (kind, request) in [(abi::CALL, &b"not json"[..]), (9, br#""Fail""#)] {
        let (got, error) = served.open(kind, request).next();
        assert_eq!(
            (got, error_code(&error)),
            (abi::ERROR, "bad_request".into())
        );
    }
}

#[test]
fn a_subscription_gives_its_events_then_ends() {
    let (served, _) = serve();
    let stream = served.open(abi::SUBSCRIBE, &json(&serde_json::json!({"Count": 3})));
    let items: Vec<_> = std::iter::from_fn(|| Some(stream.next()))
        .take_while(|(kind, _)| *kind != abi::END)
        .collect();
    assert_eq!(
        items,
        [b"0", b"1", b"2"].map(|event| (abi::EVENT, event.to_vec()))
    );
}

#[test]
fn a_bytes_stream_gives_its_data_past_the_window_as_it_is_taken() {
    let (served, _) = serve();
    let len = 3 * WINDOW as usize + 7;
    let stream = served.open(abi::BYTES, &json(&serde_json::json!({"Bytes": len})));
    let mut data = Vec::new();
    loop {
        match stream.next() {
            (abi::DATA, piece) => data.extend_from_slice(&piece),
            (abi::END, _) => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(data.len(), len);
    assert!(
        data.iter()
            .enumerate()
            .all(|(n, b)| usize::from(*b) == n % 251)
    );
}

#[test]
fn canceling_while_next_waits_ends_it_and_drops_the_handlers_future() {
    let (served, handler) = serve();
    let stream: Arc<Stream> = Arc::from(served.open(abi::SUBSCRIBE, br#""Forever""#));
    assert_eq!(stream.next(), (abi::EVENT, b"0".to_vec()));
    let waiting = {
        let stream = stream.clone();
        std::thread::spawn(move || stream.next())
    };
    std::thread::sleep(Duration::from_millis(20));
    stream.cancel();
    assert_eq!(waiting.join().unwrap(), (abi::END, Vec::new()));
    let dropped = std::time::Instant::now();
    while handler.dropped.load(Ordering::SeqCst) == 0 {
        assert!(dropped.elapsed() < Duration::from_secs(10), "never dropped");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_panicking_handler_ends_its_stream_with_library_failed() {
    struct PanickingHandler;

    impl Handle<Notes> for PanickingHandler {
        async fn call(
            &self,
            _call: crate::remote::testing::Call,
            _ctx: &Ctx,
        ) -> Result<String, RemoteError> {
            // After a suspension, as a handler's bug would come mid-task.
            tokio::task::yield_now().await;
            panic!("the handler's bug")
        }
    }

    let served = exported::<Notes, _>(PanickingHandler);
    let (kind, error) = served.open(abi::CALL, br#""Fail""#).next();
    assert_eq!(
        (kind, error_code(&error)),
        (abi::ERROR, "library_failed".into())
    );
    let (kind, reply) = served.open(abi::CALL, br#"{"Echo":"x"}"#).next();
    assert_eq!(kind, abi::ERROR, "{reply:?}");
}

#[test]
fn a_protocol_whose_name_breaks_the_pattern_names_no_app() {
    struct MisnamedProtocol;

    impl Protocol for MisnamedProtocol {
        const NAME: &'static str = "Not A Name";
        const VERSION: u32 = 1;
        const ENDPOINT: crate::Endpoint = crate::Endpoint::library("/lib/x.so");
        type Call = ();
        type Reply = ();
        type Subscribe = ();
        type Event = ();
    }

    struct EmptyHandler;

    impl Handle<MisnamedProtocol> for EmptyHandler {
        fn call(&self, (): (), _ctx: &Ctx) -> impl Future<Output = Result<(), RemoteError>> + Send {
            std::future::ready(Ok(()))
        }
    }

    assert_eq!(exported::<MisnamedProtocol, _>(EmptyHandler).app(), b"");
}

#[test]
fn buffers_are_handed_over_whole_and_an_empty_one_as_null() {
    assert_eq!(into_raw(Vec::new()), (std::ptr::null_mut(), 0));
    let (pointer, len) = into_raw(vec![1, 2, 3]);
    assert!(!pointer.is_null());
    assert_eq!(len, 3);
}
