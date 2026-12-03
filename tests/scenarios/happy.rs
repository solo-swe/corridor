//! Happy paths.

use std::fs;
use std::time::{Duration, SystemTime};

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

pub async fn a_missing_bridge_installed_from_the_embedded_build(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Missing);
    let client = fixture.client::<Notes>();
    let mut states = client.state();
    let mut installed = false;
    let reply = client.call(Call::Echo("hi".into()));
    tokio::pin!(reply);
    let reply = loop {
        tokio::select! {
            reply = &mut reply => break reply,
            changed = states.changed() => {
                changed.unwrap();
                installed |= matches!(*states.borrow_and_update(), State::Installing { .. });
            }
        }
    };
    assert_eq!(
        reply,
        Ok("hi".into()),
        "a call made at once waits through the install"
    );
    assert!(installed, "the install showed as Installing");
    let program = fixture
        .install_folder()
        .join(format!("bridge-{}", corridor::__private::BRIDGE_VERSION));
    assert!(program.is_file(), "{} is installed", program.display());
}

pub async fn an_installed_bridge_keeps_the_three_most_recently_used_versions(transport: Transport) {
    let fixture = Fixture::new(transport, Remote::Missing);
    fixture.install_copy();
    let folder = fixture.install_folder();
    let now = SystemTime::now();
    for (n, version) in ["0.0.1", "0.0.2", "0.0.3", "0.0.4"].iter().enumerate() {
        let old = fs::File::create(folder.join(format!("bridge-{version}"))).unwrap();
        let hours = 10 - u64::try_from(n).unwrap();
        old.set_modified(now - Duration::from_secs(hours * 3600))
            .unwrap();
    }
    fs::write(folder.join("bridge-0.0.0.part"), "an upload cut off").unwrap();

    let client = fixture.client::<Notes>();
    assert_eq!(client.call(Call::Echo("hi".into())).await, Ok("hi".into()));
    let mut names: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let current = format!("bridge-{}", corridor::__private::BRIDGE_VERSION);
    let mut kept = vec![
        "bridge-0.0.0.part".to_owned(),
        "bridge-0.0.3".to_owned(),
        "bridge-0.0.4".to_owned(),
        current,
    ];
    kept.sort();
    assert_eq!(
        names, kept,
        "the two least recently used versions are deleted, and a .part is left alone"
    );
}
