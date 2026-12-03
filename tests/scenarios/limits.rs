//! Limits: the message size, the open streams, and flow control.

use std::time::{Duration, Instant};

use corridor::Error;
use tokio::io::AsyncReadExt;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::fixture::{Fixture, Remote, Transport};
use crate::protocol::{Call, MAX_MSG, Notes, WINDOW, pattern};

/// The longest text an `Echo` request can carry: 4 MiB less its envelope.
fn longest_echo() -> usize {
    let envelope = serde_json::to_vec(&serde_json::json!({
        "kind": "call",
        "body": Call::Echo(String::new()),
    }))
    .unwrap();
    MAX_MSG - envelope.len()
}

pub async fn a_request_of_4_mib_and_one_byte_more(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let longest = "x".repeat(longest_echo());
    assert_eq!(
        client
            .call(Call::Echo(longest.clone()))
            .await
            .map(|r| r.len()),
        Ok(longest.len())
    );
    assert_eq!(
        client.call(Call::Echo(longest + "x")).await,
        Err(Error::TooLarge)
    );
}

pub async fn a_reply_of_4_mib_and_one_byte_more(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    // A reply is a JSON string: its text and two quotes.
    assert_eq!(
        client.call(Call::Big(MAX_MSG - 2)).await.map(|r| r.len()),
        Ok(MAX_MSG - 2)
    );
    assert_eq!(
        client.call(Call::Big(MAX_MSG - 1)).await,
        Err(Error::TooLarge)
    );
    assert_eq!(
        client.call(Call::Echo("after".into())).await,
        Ok("after".into())
    );
}

pub async fn sixty_four_open_streams_and_the_65th(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    client.call(Call::Echo("hi".into())).await.unwrap();
    let mut hanging = JoinSet::new();
    let handles: Vec<_> = (0..64)
        .map(|_| {
            let client = client.clone();
            hanging.spawn(async move { client.call(Call::Hang).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waiting = client.call(Call::Echo("65th".into()));
    tokio::pin!(waiting);
    assert!(
        timeout(Duration::from_millis(300), &mut waiting)
            .await
            .is_err(),
        "the 65th waits for a slot"
    );
    handles[0].abort();
    assert_eq!(
        timeout(Duration::from_secs(10), waiting).await,
        Ok(Ok("65th".into())),
        "dropping one call frees its slot"
    );
    assert_eq!(hanging.len(), 64, "the other 63 still hang");
    hanging.abort_all();
}

pub async fn a_slow_reader_holds_back_a_bytes_stream(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let len = 8 * WINDOW;
    let mut stream = client.bytes(Call::Bytes(len)).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let written: usize = client.call(Call::Written).await.unwrap().parse().unwrap();
    assert!(
        written > 0 && written <= WINDOW,
        "the bridge wrote {written} bytes with nothing read"
    );
    let mut data = Vec::new();
    stream.read_to_end(&mut data).await.unwrap();
    assert!(data == pattern(len), "the bytes came back changed");
}

pub async fn a_call_answered_while_a_download_runs(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Installed);
    let client = fixture.client::<Notes>();
    let len = 32 * WINDOW;
    let mut stream = client.bytes(Call::Bytes(len)).unwrap();
    let reading = tokio::spawn(async move {
        let mut data = Vec::new();
        stream.read_to_end(&mut data).await.map(|_| data.len())
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    assert_eq!(
        client.call(Call::Echo("quick".into())).await,
        Ok("quick".into())
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a call waited {:?} behind the download",
        started.elapsed()
    );
    assert_eq!(reading.await.unwrap().unwrap(), len);
}
