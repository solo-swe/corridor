//! The three wrong-endpoint cases (the design's §3.1) over each endpoint kind that has them: another app
//! (`WrongApp`), something that isn't corridor (`NotCorridor`), and a library of another ABI (`VersionMismatch`); and
//! the right app breaking the protocol (`ProtocolViolation`). Each error names its fix. The same app out of range is
//! in `versions.rs`.

use corridor::__private::abi;
use corridor::{Client, Endpoint, Error, Fix, Protocol, State, Versions};

use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{
    Call, Jots, JotsLibrary, JotsTcp, NotesLibrary, NotesTcp, NotesTextEvents, TCP_PORT, Watch,
};

/// Waits for the client to fail, and gives the error, after checking it is final and its message says what to do.
async fn failure<P: Protocol>(client: &Client<P>, fix: &str) -> Error {
    let failed = wait_for(client, |s| {
        matches!(s, State::Failed(_) | State::Connected(_))
    })
    .await;
    let State::Failed(error) = failed else {
        panic!("{failed:?}")
    };
    assert!(!error.is_retryable(), "{error:?}");
    assert!(error.to_string().ends_with(fix), "{error}");
    error
}

/// Checks the client fails as another app at `endpoint`, the app `found`.
async fn wrong_app<P: Protocol>(client: &Client<P>, endpoint: Endpoint, found: &str) {
    assert_eq!(
        failure(client, "check the endpoint").await,
        Error::WrongApp {
            endpoint,
            expected: P::NAME.into(),
            found: found.into(),
        }
    );
}

/// Checks the client fails as something that isn't corridor at its endpoint, saying `why` among its reasons.
async fn not_corridor<P: Protocol>(client: &Client<P>, why: &str) {
    let error = failure(client, "check the endpoint").await;
    assert!(
        matches!(&error, Error::NotCorridor { endpoint, reason }
            if *endpoint == P::ENDPOINT && reason.contains(why)),
        "{error:?}"
    );
}

pub async fn another_app_at_a_unix_socket(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    wrong_app(&fixture.client::<Jots>(), Jots::ENDPOINT, "notes").await;
}

pub async fn another_app_at_a_tcp_port(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_tcp();
    wrong_app(
        &fixture.client::<JotsTcp>(),
        Endpoint::tcp(TCP_PORT),
        "notes",
    )
    .await;
}

pub async fn another_app_at_a_library(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("notes");
    wrong_app(
        &fixture.client::<JotsLibrary>(),
        NotesLibrary::ENDPOINT,
        "notes",
    )
    .await;
}

pub async fn a_library_endpoint_of_the_right_app(transport: Transport) {
    // The scenarios' library loader serving the app, so the cases around it are known to reach it.
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("notes");
    let client = fixture.client::<NotesLibrary>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    // A library's handler doesn't see the client's HELLO.
    assert_eq!(client.call(Call::ClientVersion).await, Ok("None".into()));
}

pub async fn a_tcp_server_that_writes_first(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_fake_tcp("writes-first");
    not_corridor(&fixture.client::<NotesTcp>(), "corridor's wire").await;
}

pub async fn a_tcp_server_that_waits_for_the_client(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_fake_tcp("waits");
    not_corridor(&fixture.client::<NotesTcp>(), "corridor's wire").await;
}

pub async fn noise_on_a_unix_socket(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_fake("noise");
    not_corridor(
        &fixture.client::<crate::protocol::Notes>(),
        "corridor's wire",
    )
    .await;
}

pub async fn a_file_that_isnt_a_library(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("#!/bin/sh\n");
    not_corridor(&fixture.client::<NotesLibrary>(), "doesn't load").await;
}

pub async fn a_library_without_the_abis_functions(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("no-functions");
    not_corridor(&fixture.client::<NotesLibrary>(), "corridor_app").await;
}

pub async fn a_library_naming_no_app(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("no-app");
    not_corridor(&fixture.client::<NotesLibrary>(), "names its app wrongly").await;
}

pub async fn a_library_of_another_abi(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.put_library("other-abi");
    let client = fixture.client::<NotesLibrary>();
    assert_eq!(
        failure(&client, "update this app").await,
        Error::VersionMismatch {
            versions: Versions::Corridor {
                client: abi::VERSION,
                remote: abi::VERSION + 1
            },
            fix: Fix::UpdateClient,
        }
    );
}

pub async fn an_event_that_doesnt_fit_its_type(transport: Transport) {
    // The remote side sends numbers; this client expects text.
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<NotesTextEvents>();
    let mut events = client.subscribe(Watch::Count(1)).unwrap();
    let error = events.next().await.expect("an item").unwrap_err();
    assert!(
        matches!(&error, Error::ProtocolViolation { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().starts_with("the protocol was broken"),
        "{error}"
    );
}
