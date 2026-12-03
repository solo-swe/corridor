//! Happy paths.

use corridor::{State, Update};
use tokio::io::AsyncReadExt;
use tokio::task::JoinSet;

use crate::fixture::{Fixture, Remote, Transport, running, wait_for};
use crate::protocol::{Call, Notes, WINDOW, Watch, pattern};

pub async fn a_call(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let State::Connected(host) = wait_for(&client, |s| matches!(s, State::Connected(_))).await
    else {
        unreachable!()
    };
    assert_eq!(host.release, corridor::__private::BRIDGE_VERSION);
}

pub async fn many_concurrent_calls(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let mut calls = JoinSet::new();
    for n in 0..200 {
        let client = client.clone();
        calls.spawn(async move { (n, client.call(Call::Echo(n.to_string())).await) });
    }
    let mut answered = 0;
    while let Some(done) = calls.join_next().await {
        let (n, reply) = done.unwrap();
        assert_eq!(reply, Ok(n.to_string()));
        answered += 1;
    }
    assert_eq!(answered, 200);
}

pub async fn a_subscription_with_events(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let mut events = client.subscribe(Watch::Count(5)).unwrap();
    for n in 0..5 {
        assert_eq!(events.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(events.next().await, None);
}

pub async fn a_bytes_stream_of_several_windows(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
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

pub async fn a_pipelined_first_call(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    assert_eq!(*client.state().borrow(), State::Connecting);
    assert_eq!(
        client.call(Call::Echo("first".into())).await,
        Ok("first".into())
    );
}

pub async fn close_ends_the_bridge(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("hi".into())).await.unwrap();
    let pid = fixture.bridge_pid();
    assert!(running(&pid));
    client.close().await;
    assert_eq!(*client.state().borrow(), State::Offline);
    for _ in 0..50 {
        if !running(&pid) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the bridge {pid} still runs after close");
}
