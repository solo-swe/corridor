//! Failures: the handler's, the host program's, the protocol's, and the app's own cancels.

use std::time::Duration;

use corridor::{Error, RemoteError, State, Update};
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

pub async fn a_host_killed_mid_call_and_mid_subscription(transport: Transport) {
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

    assert_eq!(client.call(Call::Exit).await, Err(Error::LinkLost));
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
    let client = fixture.client::<NotesV2>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(&failed, State::Failed(Error::ProtocolMismatch { reason }) if reason.contains("notes 2")),
        "{failed:?}"
    );
    assert!(matches!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::ProtocolMismatch { .. })
    ));
}

pub async fn a_name_mismatch(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::InstalledAs("jots"));
    let client = fixture.client::<Jots>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(&failed, State::Failed(Error::ProtocolMismatch { reason }) if reason.contains("notes")),
        "{failed:?}"
    );
}

pub async fn a_missing_host_program(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Missing);
    let client = fixture.client::<Notes>();
    let failed = wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    assert!(
        matches!(failed, State::Failed(Error::InstallFailed { .. })),
        "{failed:?}"
    );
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
        matches!(failed, State::Failed(Error::ProtocolMismatch { .. })),
        "{failed:?}"
    );
}

pub async fn a_call_canceled_by_dropping_it(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let pid = client.call(Call::Pid).await.unwrap();
    assert!(
        timeout(Duration::from_millis(200), client.call(Call::Hang))
            .await
            .is_err()
    );
    assert_eq!(
        client.call(Call::Echo("still".into())).await,
        Ok("still".into())
    );
    assert_eq!(
        client.call(Call::Pid).await.unwrap(),
        pid,
        "the same connection"
    );
}
