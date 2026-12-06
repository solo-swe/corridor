//! A client, the bridge's relay and a library endpoint together, over the in-memory route. The library is an exported
//! handler called directly, as the bridge program calls one across the C ABI: everything but the loading and the C
//! functions, which the program's own tests cover with a real library.

use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use super::*;
use crate::client::in_memory_target;
use crate::remote::export::{Serve, Stream, exported};
use crate::remote::testing::{Call, Handler, Notes, Watch};
use crate::testing::TempDir;
use crate::wire::flow::WINDOW;
use crate::{Client, Error, Fix, Protocol, State, Update, Versions};

/// The test protocol, at a library endpoint.
struct LibNotes;

impl Protocol for LibNotes {
    const NAME: &'static str = Notes::NAME;
    const VERSION: u32 = Notes::VERSION;
    const ENDPOINT: crate::Endpoint = crate::Endpoint::library("~/lib/libnotes.so");
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

/// An exported handler, as a loaded library.
struct InProcessLibrary(Box<dyn Serve>);

impl Library for InProcessLibrary {
    fn app(&self) -> Vec<u8> {
        self.0.app().to_vec()
    }

    fn open(&self, kind: StreamKind, request: &[u8]) -> io::Result<Box<dyn LibraryStream>> {
        Ok(Box::new(InProcessStream(self.0.open(kind.code(), request))))
    }
}

struct InProcessStream(Box<Stream>);

impl LibraryStream for InProcessStream {
    fn next(&self) -> Item {
        let (code, bytes) = self.0.next();
        Item::from_abi(code, bytes)
    }

    fn cancel(&self) {
        self.0.cancel();
    }
}

/// The handler every test library serves, to count what it dropped.
fn handler() -> &'static Handler {
    static HANDLER: OnceLock<Handler> = OnceLock::new();
    HANDLER.get_or_init(Handler::default)
}

/// Loads the test library, if a file is at the path, as a loader that finds nothing there would fail.
fn open_notes(path: &Path) -> io::Result<Box<dyn Library>> {
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no such file"));
    }
    Ok(Box::new(InProcessLibrary(exported::<Notes, _>(
        handler().clone(),
    ))))
}

/// A loader that finds a library of another ABI version.
fn open_other_abi(_path: &Path) -> io::Result<Box<dyn Library>> {
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        OtherAbi { library: 99 },
    ))
}

/// A library that names no app.
struct NamelessLibrary;

impl Library for NamelessLibrary {
    fn app(&self) -> Vec<u8> {
        b"{}".to_vec()
    }

    fn open(&self, _kind: StreamKind, _request: &[u8]) -> io::Result<Box<dyn LibraryStream>> {
        Err(io::Error::other("never opened"))
    }
}

#[allow(clippy::unnecessary_wraps, reason = "an Opener's signature")]
fn open_nameless(_path: &Path) -> io::Result<Box<dyn Library>> {
    Ok(Box::new(NamelessLibrary))
}

/// A home with a file where the protocol's library is.
fn home_with_library() -> TempDir {
    let home = TempDir::new("library");
    std::fs::create_dir_all(home.path().join("lib")).unwrap();
    std::fs::write(home.path().join("lib/libnotes.so"), b"").unwrap();
    home
}

fn connect(home: &TempDir, opener: Option<Opener>) -> Client<LibNotes> {
    Client::connect(in_memory_target(home.path().to_owned(), opener)).unwrap()
}

#[tokio::test]
async fn calls_subscriptions_and_bytes_reach_the_library_and_back() {
    let home = home_with_library();
    let client = connect(&home, Some(open_notes));
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    assert!(matches!(*client.state().borrow(), State::Connected(_)));
    assert_eq!(
        client.call(Call::Fail).await,
        Err(Error::Remote(
            RemoteError::new("nope", "it failed").retryable()
        ))
    );

    let mut changes = client.subscribe(Watch::Count(3)).unwrap();
    for n in 0..3 {
        assert_eq!(changes.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(changes.next().await, None);

    let len = 3 * WINDOW as usize + 7;
    let mut data = Vec::new();
    client
        .bytes(Call::Bytes(len))
        .unwrap()
        .read_to_end(&mut data)
        .await
        .unwrap();
    assert_eq!(data.len(), len);
    assert!(
        data.iter()
            .enumerate()
            .all(|(n, b)| usize::from(*b) == n % 251)
    );
    client.close().await;
}

#[tokio::test]
async fn a_reply_over_the_limit_is_too_large() {
    let home = home_with_library();
    let client = connect(&home, Some(open_notes));
    assert_eq!(client.call(Call::TooBig).await, Err(Error::TooLarge));
    client.close().await;
}

#[tokio::test]
async fn a_canceled_stream_drops_its_handler_and_the_connection_goes_on() {
    let home = home_with_library();
    let client = connect(&home, Some(open_notes));
    let dropped = handler().dropped.clone();
    let before = dropped.load(Ordering::SeqCst);
    let mut changes = client.subscribe(Watch::Forever).unwrap();
    assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
    drop(changes);
    timeout(Duration::from_secs(10), async {
        while dropped.load(Ordering::SeqCst) == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the handler's future wasn't dropped");
    assert_eq!(client.call(Call::Echo("on".into())).await, Ok("on".into()));
    client.close().await;
}

#[tokio::test]
async fn a_library_that_isnt_there_is_unavailable_and_retryable() {
    let home = TempDir::new("library");
    let client = connect(&home, Some(open_notes));
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason } if reason.contains("~/lib/libnotes.so")),
        "{error:?}"
    );
    assert!(error.is_retryable());
}

#[tokio::test]
async fn a_bridge_without_a_loader_finds_no_library() {
    let home = home_with_library();
    let client = connect(&home, None);
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason } if reason.contains("loads no library")),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_library_of_another_abi_is_a_version_mismatch_naming_the_side_to_update() {
    let home = home_with_library();
    let client = connect(&home, Some(open_other_abi));
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert_eq!(
        error,
        Error::VersionMismatch {
            versions: Versions::Corridor {
                client: abi::VERSION,
                remote: 99
            },
            fix: Fix::UpdateClient,
        }
    );
}

#[tokio::test]
async fn a_library_naming_no_app_is_not_corridor() {
    let home = home_with_library();
    let client = connect(&home, Some(open_nameless));
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::NotCorridor { reason, .. } if reason.contains("~/lib/libnotes.so")),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_library_of_another_app_is_the_wrong_app() {
    struct Other;

    impl Protocol for Other {
        const NAME: &'static str = "other";
        const VERSION: u32 = 1;
        const ENDPOINT: crate::Endpoint = crate::Endpoint::library("~/lib/libnotes.so");
        type Call = Call;
        type Reply = String;
        type Subscribe = Watch;
        type Event = u32;
    }

    let home = home_with_library();
    let client =
        Client::<Other>::connect(in_memory_target(home.path().to_owned(), Some(open_notes)))
            .unwrap();
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert_eq!(
        error,
        Error::WrongApp {
            endpoint: crate::Endpoint::library("~/lib/libnotes.so"),
            expected: "other".into(),
            found: "notes".into(),
        }
    );
}

/// A library stream that gives one scripted item, then ends.
struct ScriptedStream(std::sync::Mutex<Vec<Item>>);

impl LibraryStream for ScriptedStream {
    fn next(&self) -> Item {
        self.0.lock().unwrap().pop().unwrap_or(Item::End)
    }

    fn cancel(&self) {}
}

/// A library whose every stream gives `item` first.
struct OneItemLibrary(Item);

impl Library for OneItemLibrary {
    fn app(&self) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"name": "notes", "version": 3})).unwrap()
    }

    fn open(&self, _kind: StreamKind, _request: &[u8]) -> io::Result<Box<dyn LibraryStream>> {
        Ok(Box::new(ScriptedStream(std::sync::Mutex::new(vec![
            self.0.clone(),
        ]))))
    }
}

#[tokio::test]
async fn what_a_library_gives_wrongly_ends_the_stream_with_an_error() {
    let endpoint = Endpoint(Arc::new(OneItemLibrary(Item::Reply(b"not json".to_vec()))));
    let ctx = Ctx::new(tokio::sync::watch::channel(false).1, None);
    let code = |error: RemoteError| error.code().to_owned();
    assert_eq!(
        endpoint
            .call(serde_json::json!(null), &ctx)
            .await
            .map_err(code),
        Err("bad_reply".to_owned())
    );
    for (item, expected) in [
        (Item::End, "library_failed"),
        (Item::Unknown(9), "library_failed"),
        (Item::Event(b"1".to_vec()), "library_failed"),
        (Item::Error(b"not an error".to_vec()), "library_failed"),
        (
            Item::Error(br#"{"code":"mine","message":"m","retryable":true}"#.to_vec()),
            "mine",
        ),
    ] {
        let endpoint = Endpoint(Arc::new(OneItemLibrary(item.clone())));
        assert_eq!(
            endpoint
                .call(serde_json::json!(null), &ctx)
                .await
                .map_err(code),
            Err(expected.to_owned()),
            "{item:?}"
        );
    }
}

#[test]
fn abi_numbers_become_items() {
    assert_eq!(Item::from_abi(0, vec![1]), Item::End);
    assert_eq!(Item::from_abi(1, vec![1]), Item::Reply(vec![1]));
    assert_eq!(Item::from_abi(2, vec![1]), Item::Event(vec![1]));
    assert_eq!(Item::from_abi(3, vec![1]), Item::Data(vec![1]));
    assert_eq!(Item::from_abi(4, vec![1]), Item::Error(vec![1]));
    assert_eq!(Item::from_abi(-7, vec![1]), Item::Unknown(-7));
    assert_eq!(
        [StreamKind::Call, StreamKind::Subscribe, StreamKind::Bytes].map(StreamKind::code),
        [1, 2, 3]
    );
}
