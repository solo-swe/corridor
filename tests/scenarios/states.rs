//! Connection states: each transition a fixture can drive. The backoff's timing on a paused clock is the client's
//! unit tests' (`src/client/tests.rs`): a real bridge runs on the real clock.

use std::time::Duration;

use corridor::{Error, State};
use tokio::time::Instant;

use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{Call, Notes};

pub async fn connecting_then_connected(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    assert_eq!(*client.state().borrow(), State::Connecting);
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
}

pub async fn a_lost_link_reconnects_after_the_first_backoff(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("hi".into())).await.unwrap();
    let lost = Instant::now();
    fixture.kill_bridge();
    let State::Reconnecting { attempt, at, why } =
        wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(attempt, 1);
    assert!(!why.is_empty(), "a reason to show");
    let wait = at.duration_since(lost);
    assert!(
        wait >= Duration::from_millis(400) && wait <= Duration::from_millis(1100),
        "the first wait was {wait:?}"
    );
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
}

pub async fn offline_and_back(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("hi".into())).await.unwrap();
    client.go_offline();
    wait_for(&client, |s| *s == State::Offline).await;
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::LinkLost)
    );
    client.retry();
    assert_eq!(
        client.call(Call::Echo("back".into())).await,
        Ok("back".into()),
        "a call right after retry waits for the connection"
    );
}

pub async fn failed_then_retried_once_the_user_acted(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Missing);
    fixture.block_install_folder();
    let client = fixture.client::<Notes>();
    wait_for(&client, |s| matches!(s, State::Failed(_))).await;
    fixture.unblock_install_folder();
    client.retry();
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
}

pub async fn closed_is_offline_for_good(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("hi".into())).await.unwrap();
    client.close().await;
    assert_eq!(*client.state().borrow(), State::Offline);
    assert_eq!(
        client.call(Call::Echo("hi".into())).await,
        Err(Error::Canceled)
    );
    client.retry();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*client.state().borrow(), State::Offline);
}
