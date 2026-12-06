//! Failures: the handler's, the bridge's, the endpoint's, the protocol's, and the app's own cancels.

use std::time::Duration;

use corridor::{Endpoint, Error, Fix, RemoteError, State, Update, Versions};
use tokio::time::timeout;

use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{Call, Jots, Notes, NotesV2, Watch};

pub async fn a_handler_error(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let error = client.call(Call::Fail).await.unwrap_err();
    assert_eq!(
        error,
        Error::Remote(RemoteError::new("nope", "it failed").retryable())
    );
    assert!(error.is_retryable());
}

pub async fn a_bridge_killed_mid_call_and_mid_subscription(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let mut events = client.subscribe(Watch::Forever).unwrap();
    assert_eq!(events.next().await, Some(Ok(Update::Event(0))));
    let hanging = client.call(Call::Hang);
    tokio::pin!(hanging);
    assert!(
        timeout(Duration::from_millis(100), &mut hanging)
            .await
            .is_err()
    );

    fixture.kill_bridge();
    assert_eq!(hanging.await, Err(Error::LinkLost));
    assert_eq!(events.next().await, Some(Ok(Update::Resubscribed)));
    assert_eq!(events.next().await, Some(Ok(Update::Event(0))));
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into())
    );
}

pub async fn a_version_mismatch(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    // This app (2) works only with version 2 and up; the remote side is version 1.
    let client = fixture.client::<NotesV2>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    let mismatch = Error::VersionMismatch {
        versions: Versions::App {
            client: 2,
            remote: 1,
        },
        fix: Fix::UpdateRemote,
    };
    assert_eq!(failed, State::Failed(mismatch.clone()));
    assert_eq!(client.call(Call::Echo("hi".into())).await, Err(mismatch));
}

pub async fn a_name_mismatch(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Jots>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert_eq!(
        failed,
        State::Failed(Error::WrongApp {
            endpoint: Endpoint::unix("~/notes.sock"),
            expected: "jots".into(),
            found: "notes".into(),
        })
    );
}

pub async fn an_install_folder_that_cant_be_made(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Missing);
    fixture.block_install_folder();
    let client = fixture.client::<Notes>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(&failed, State::Failed(Error::InstallFailed { reason }) if reason.contains("the upload failed")),
        "{failed:?}"
    );
}

pub async fn an_endpoint_that_isnt_listening_yet(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    let client = fixture.client::<Notes>();
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(error, Error::EndpointUnavailable { .. }),
        "{error:?}"
    );
    assert!(error.is_retryable());
    wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    fixture.serve();
    client.retry();
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
}

pub async fn the_preamble_behind_a_banner(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Noisy(60 * 1024));
    let client = fixture.client::<Notes>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
}

pub async fn the_preamble_lost_behind_too_much_noise(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Noisy(70 * 1024));
    let client = fixture.client::<Notes>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(failed, State::Failed(Error::ProtocolViolation { .. })),
        "{failed:?}"
    );
}

pub async fn a_call_canceled_by_dropping_it(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("first".into())).await.unwrap();
    let pid = fixture.bridge_pid();
    assert!(
        timeout(Duration::from_millis(200), client.call(Call::Hang))
            .await
            .is_err()
    );
    assert_eq!(
        client.call(Call::Echo("still".into())).await,
        Ok("still".into())
    );
    assert_eq!(fixture.bridge_pid(), pid, "the same connection");
}
