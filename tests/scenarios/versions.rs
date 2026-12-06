//! Versions (the design's §3.1): the client, the bridge and `serve` together, at versions within each other's range
//! and outside it, and an endpoint of another corridor wire.

use corridor::{Error, Fix, State, Versions};

use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{Call, Notes, NotesV2, NotesV2From1};

/// Waits for the client to connect, and gives the remote side's version as the client sees it.
async fn remote_version<P: corridor::Protocol>(client: &corridor::Client<P>) -> u32 {
    let connected = wait_for(client, |s| {
        matches!(s, State::Connected(_) | State::Failed(_))
    })
    .await;
    let State::Connected(host) = connected else {
        panic!("{connected:?}")
    };
    host.app_version
}

/// Waits for the client to fail, and gives the error.
async fn failure<P: corridor::Protocol>(client: &corridor::Client<P>) -> Error {
    let failed = wait_for(client, |s| {
        matches!(s, State::Failed(_) | State::Connected(_))
    })
    .await;
    let State::Failed(error) = failed else {
        panic!("{failed:?}")
    };
    error
}

pub async fn equal_versions(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    assert_eq!(remote_version(&client).await, 1);
    assert_eq!(client.call(Call::ClientVersion).await, Ok("Some(1)".into()));
}

pub async fn an_older_client_in_the_remote_sides_range(transport: Transport) {
    // The remote side is 2 and still works with 1; the client is 1.
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_as("notes-2-from-1");
    let client = fixture.client::<Notes>();
    assert_eq!(remote_version(&client).await, 2);
    assert_eq!(client.call(Call::ClientVersion).await, Ok("Some(1)".into()));
}

pub async fn an_older_remote_side_in_the_clients_range(transport: Transport) {
    // The client is 2 and still works with 1; the remote side is 1.
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<NotesV2From1>();
    assert_eq!(remote_version(&client).await, 1);
    assert_eq!(client.call(Call::ClientVersion).await, Ok("Some(2)".into()));
}

pub async fn a_client_too_old(transport: Transport) {
    // The remote side is 2 and works only with 2 and up; the client is 1.
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_as("notes-2");
    let client = fixture.client::<Notes>();
    let error = failure(&client).await;
    assert_eq!(
        error,
        Error::VersionMismatch {
            versions: Versions::App {
                client: 1,
                remote: 2
            },
            fix: Fix::UpdateClient,
        }
    );
    assert!(error.to_string().ends_with("update this app"), "{error}");
    assert_eq!(client.call(Call::Echo("hi".into())).await, Err(error));
}

pub async fn a_remote_side_too_old(transport: Transport) {
    // The client is 2 and works only with 2 and up; the remote side is 1.
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<NotesV2>();
    let error = failure(&client).await;
    assert_eq!(
        error,
        Error::VersionMismatch {
            versions: Versions::App {
                client: 2,
                remote: 1
            },
            fix: Fix::UpdateRemote,
        }
    );
    assert!(
        error.to_string().ends_with("update the app on the remote"),
        "{error}"
    );
    assert_eq!(client.call(Call::Echo("hi".into())).await, Err(error));
}

pub async fn another_wire_at_the_endpoint(transport: Transport) {
    // The endpoint greets with corridor's wire 99, newer than this client's.
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_fake("other-wire");
    let client = fixture.client::<Notes>();
    let error = failure(&client).await;
    assert!(
        matches!(
            error,
            Error::VersionMismatch {
                versions: Versions::Corridor { remote: 99, .. },
                fix: Fix::UpdateClient,
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().ends_with("update this app"), "{error}");
}
