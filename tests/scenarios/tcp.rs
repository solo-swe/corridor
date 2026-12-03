//! The endpoint as a loopback TCP port: the same streams as over a Unix socket, and a port nobody listens on.

use corridor::{Error, State, Update};
use tokio::io::AsyncReadExt;

use crate::fixture::{Fixture, Remote, Transport, wait_for};
use crate::protocol::{Call, NotesTcp, TCP_PORT, WINDOW, Watch, pattern};

pub async fn a_call_a_subscription_and_a_bytes_stream(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.serve_tcp();
    let client = fixture.client::<NotesTcp>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));

    let mut events = client.subscribe(Watch::Count(5)).unwrap();
    for n in 0..5 {
        assert_eq!(events.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(events.next().await, None);

    let len = 3 * WINDOW + 12_345;
    let mut data = Vec::new();
    client
        .bytes(Call::Bytes(len))
        .unwrap()
        .read_to_end(&mut data)
        .await
        .unwrap();
    assert!(data == pattern(len), "the bytes came back changed");
}

pub async fn a_port_nobody_listens_on_yet(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    let client = fixture.client::<NotesTcp>();
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason }
            if reason.contains(&format!("the loopback TCP port {TCP_PORT}"))),
        "{error:?}"
    );
    assert!(error.is_retryable());
    wait_for(&client, |s| matches!(s, State::Reconnecting { .. })).await;
    fixture.serve_tcp();
    client.retry();
    wait_for(&client, |s| matches!(s, State::Connected(_))).await;
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
}
