//! A real library endpoint, built from `bridge/test-library` with `corridor::remote::export!`, loaded by [`open`] and
//! reached by a client through the bridge's relay running in this process (the in-memory route): the C functions
//! both sides of the ABI, end to end.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use corridor::__private::abi;
use corridor::{Client, Endpoint, Error, Fix, Protocol, RemoteError, Update, Versions};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use super::open;

/// The test library's protocol, as its clients write it.
struct TestLink;

impl Protocol for TestLink {
    const NAME: &'static str = "library-test";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::library("~/lib/libtest.so");
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[derive(Debug, Serialize, Deserialize)]
enum Call {
    Echo(String),
    Fail,
    Panic,
    Bytes(usize),
}

#[derive(Debug, Serialize, Deserialize)]
enum Watch {
    Count(u32),
    Forever,
}

/// The test library's builds: the exported handler, and one of another ABI version.
struct Builds {
    exported: PathBuf,
    wrong_abi: PathBuf,
}

/// Builds the test library twice, once per process, with a nested `cargo build` into a target folder of its own
/// (the outer build holds its own).
fn builds() -> &'static Builds {
    static BUILDS: OnceLock<Builds> = OnceLock::new();
    BUILDS.get_or_init(|| {
        // target/<profile>/deps/<this test>
        let exe = std::env::current_exe().unwrap();
        let target = exe.ancestors().nth(3).unwrap().join("test-library");
        Builds {
            exported: build(&target, false),
            wrong_abi: build(&target, true),
        }
    })
}

fn build(target: &Path, wrong_abi: bool) -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args([
            "build",
            "--package",
            "corridor-test-library",
            "--manifest-path",
        ])
        .arg(workspace.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR");
    if wrong_abi {
        cargo.args(["--features", "wrong-abi"]);
    }
    let status = cargo.status().unwrap();
    assert!(status.success(), "building the test library: {status}");
    let built = target.join("debug").join(format!(
        "{}corridor_test_library{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    // Kept under its own name: the next build writes the same file.
    let kept = target.join(if wrong_abi {
        "wrong-abi.so"
    } else {
        "exported.so"
    });
    std::fs::copy(&built, &kept).unwrap();
    kept
}

/// A temporary home folder, removed when dropped.
struct Home(PathBuf);

impl Home {
    /// A home with `library`, if given, where the protocol's endpoint is.
    fn with(library: Option<&Path>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "corridor-bridge-library-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("lib")).unwrap();
        if let Some(library) = library {
            std::fs::copy(library, path.join("lib/libtest.so")).unwrap();
        }
        Self(path)
    }

    fn client(&self) -> Client<TestLink> {
        Client::connect(corridor::__private::in_memory_target(&self.0, Some(open))).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn each_stream_kind_reaches_the_library_and_back() {
    let home = Home::with(Some(&builds().exported));
    let client = home.client();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));

    let mut changes = client.subscribe(Watch::Count(3)).unwrap();
    for n in 0..3 {
        assert_eq!(changes.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(changes.next().await, None);

    // Past the 1 MiB window, so the library waits for credit along the way.
    let len = 3 * 1024 * 1024 + 7;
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
async fn a_handler_error_and_a_panic_end_their_streams_and_the_connection_goes_on() {
    let home = Home::with(Some(&builds().exported));
    let client = home.client();
    assert_eq!(
        client.call(Call::Fail).await,
        Err(Error::Remote(RemoteError::new(
            "refused",
            "the library says no"
        )))
    );
    let panicked = client.call(Call::Panic).await.unwrap_err();
    assert!(
        matches!(&panicked, Error::Remote(error) if error.code() == "library_failed"),
        "{panicked:?}"
    );
    assert_eq!(client.call(Call::Echo("on".into())).await, Ok("on".into()));
    client.close().await;
}

#[tokio::test]
async fn a_canceled_subscription_is_canceled_in_the_library() {
    let home = Home::with(Some(&builds().exported));
    let client = home.client();
    for _ in 0..3 {
        let mut changes = client.subscribe(Watch::Forever).unwrap();
        assert_eq!(changes.next().await, Some(Ok(Update::Event(0))));
        drop(changes);
    }
    let answered = tokio::time::timeout(
        Duration::from_secs(10),
        client.call(Call::Echo("still here".into())),
    );
    assert_eq!(answered.await.unwrap(), Ok("still here".into()));
    client.close().await;
}

#[tokio::test]
async fn a_library_of_another_abi_version_is_a_version_mismatch() {
    let home = Home::with(Some(&builds().wrong_abi));
    let error = home
        .client()
        .call(Call::Echo("hi".into()))
        .await
        .unwrap_err();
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
async fn a_file_that_isnt_a_library_is_not_corridor() {
    let home = Home::with(None);
    std::fs::write(home.0.join("lib/libtest.so"), b"not a library").unwrap();
    let error = home
        .client()
        .call(Call::Echo("hi".into()))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::NotCorridor { reason, .. } if reason.contains("doesn't load")),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_library_that_isnt_there_is_unavailable_and_retryable() {
    let home = Home::with(None);
    let error = home
        .client()
        .call(Call::Echo("hi".into()))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason } if reason.contains("~/lib/libtest.so")),
        "{error:?}"
    );
    assert!(error.is_retryable());
}
