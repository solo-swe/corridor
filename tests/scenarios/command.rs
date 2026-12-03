//! The endpoint as a command the bridge runs once per stream: each stream kind, a failing command, output that isn't
//! JSON, a canceled stream, and a command nobody installed.

use std::time::Duration;

use corridor::{Error, RemoteError, Update};
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use crate::fixture::{Fixture, Remote, Transport};
use crate::protocol::{COMMAND_SCRIPT, Call, NotesCommand, NotesNoCommand, WINDOW, Watch};

fn fixture(transport: Transport) -> Fixture {
    let fixture = Fixture::new(transport, Remote::NoEndpoint);
    fixture.write_program("notes-command", COMMAND_SCRIPT);
    fixture
}

pub async fn each_stream_kind(transport: Transport) {
    let fixture = fixture(transport);
    let client = fixture.client::<NotesCommand>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));

    let mut events = client.subscribe(Watch::Count(5)).unwrap();
    for n in 0..5 {
        assert_eq!(events.next().await, Some(Ok(Update::Event(n))));
    }
    assert_eq!(events.next().await, None);

    // Several windows, so the command is held back by flow control on the way.
    let len = 3 * WINDOW + 12_345;
    let mut data = Vec::new();
    client
        .bytes(Call::Fill(len))
        .unwrap()
        .read_to_end(&mut data)
        .await
        .unwrap();
    assert_eq!(data.len(), len);
    assert!(
        data.iter().all(|&byte| byte == 7),
        "the bytes came back changed"
    );
}

pub async fn a_failing_command(transport: Transport) {
    let fixture = fixture(transport);
    let client = fixture.client::<NotesCommand>();
    let typed = client.call(Call::Fail).await.unwrap_err();
    assert_eq!(
        typed,
        Error::Remote(RemoteError::new("nope", "it failed").retryable())
    );
    assert!(typed.is_retryable());
    assert_eq!(
        client.call(Call::Big(1)).await,
        Err(Error::Remote(RemoteError::new(
            "command_failed",
            "plain words"
        )))
    );
}

pub async fn output_that_isnt_json(transport: Transport) {
    let fixture = fixture(transport);
    let client = fixture.client::<NotesCommand>();
    let reply = client.call(Call::Written).await.unwrap_err();
    assert!(
        matches!(&reply, Error::Remote(error) if error.code() == "bad_reply"),
        "{reply:?}"
    );
    let mut events = client.subscribe(Watch::Forever).unwrap();
    assert_eq!(events.next().await, Some(Ok(Update::Event(0))));
    let event = events.next().await;
    assert!(
        matches!(&event, Some(Err(Error::Remote(error))) if error.code() == "bad_event"),
        "{event:?}"
    );
}

pub async fn a_canceled_stream_terminates_the_command(transport: Transport) {
    let fixture = fixture(transport);
    let client = fixture.client::<NotesCommand>();
    assert!(
        timeout(Duration::from_millis(300), client.call(Call::Hang))
            .await
            .is_err(),
        "the command answered"
    );
    let terminated = fixture.home().join("terminated");
    for _ in 0..500 {
        if terminated.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(terminated.exists(), "the command wasn't sent SIGTERM");
    assert_eq!(
        client.call(Call::Echo("still".into())).await,
        Ok("still".into()),
        "the connection stays"
    );
}

pub async fn a_command_nobody_installed(transport: Transport) {
    let fixture = fixture(transport);
    let client = fixture.client::<NotesNoCommand>();
    let error = client.call(Call::Echo("hi".into())).await.unwrap_err();
    assert!(
        matches!(&error, Error::EndpointUnavailable { reason }
            if reason.contains("the command ~/no-such-command")),
        "{error:?}"
    );
    assert!(error.is_retryable());
}
