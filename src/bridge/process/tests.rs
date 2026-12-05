use std::ffi::OsString;

use super::*;

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn bad_usage_exits_64() {
    for list in [&[][..], &["serve"], &["corridor", "extra"], &["--help"]] {
        assert_eq!(main_with(&args(list), None), USAGE, "{list:?}");
    }
}

#[test]
fn version_exits_0() {
    assert_eq!(main_with(&args(&["--version"]), None), 0);
}

#[test]
fn the_hello_describes_this_machine_and_corridors_version() {
    let host = host_info();
    assert_eq!(
        (host.version.as_str(), host.os.as_str(), host.cpu.as_str()),
        (VERSION, env::consts::OS, env::consts::ARCH)
    );
    #[cfg(unix)]
    assert_ne!(host.hostname, "");
}

#[test]
fn an_unreachable_endpoint_exits_69_and_other_failures_70() {
    assert_eq!(exit_code(Ok(())), 0);
    assert_eq!(
        exit_code(Err(Failure::Unavailable("nothing answers".into()))),
        UNAVAILABLE
    );
    assert_eq!(exit_code(Err(Failure::NoEndpoint)), PROTOCOL);
    assert_eq!(exit_code(Err(Failure::Wire(1))), PROTOCOL);
}

#[tokio::test]
async fn a_tcp_endpoint_is_reached_on_the_loopback_address() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = EndpointSpec::Tcp(std::num::NonZeroU16::new(port).unwrap());
    let (connected, accepted) = tokio::join!(connect(endpoint, None, None), listener.accept());
    let ReachedEndpoint::Socket(EndpointSocket::Tcp(stream)) = connected.unwrap() else {
        panic!("not a TCP connection");
    };
    assert!(stream.peer_addr().unwrap().ip().is_loopback());
    assert!(stream.nodelay().unwrap(), "small frames aren't held back");
    assert_eq!(
        accepted.unwrap().1.ip(),
        std::net::Ipv4Addr::LOCALHOST,
        "IPv4's loopback first"
    );
}

#[tokio::test]
async fn a_tcp_port_nobody_listens_on_fails_naming_both_loopback_addresses() {
    // A port that was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let endpoint = EndpointSpec::Tcp(std::num::NonZeroU16::new(port).unwrap());
    let Err(error) = connect(endpoint, None, None).await else {
        panic!("connected to a port nobody listens on");
    };
    let message = error.to_string();
    assert!(
        message.contains(&format!("127.0.0.1:{port}"))
            && message.contains(&format!("[::1]:{port}")),
        "{message}"
    );
}

/// The bridge the process tests start: this test binary, run again with only this test, as `<bridge> corridor`
/// would run. It does nothing unless a process test started it.
#[test]
#[ignore = "the bridge the process tests start"]
fn bridge() {
    let Ok(mode) = env::var("CORRIDOR_TEST_HOST") else {
        return;
    };
    let code = main_with(&args(&[mode.as_str()]), None);
    std::process::exit(i32::from(code));
}

#[cfg(unix)]
mod over_local {
    use std::path::Path;

    use serde_json::json;
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::testing::{TempDir, bridge_command, serve_endpoint};
    use crate::transport::local::Local;
    use crate::transport::{Channel, Transport};
    use crate::wire::frame::{Frame, Kind};
    use crate::wire::io::{FrameReader, FrameWriter};
    use crate::wire::messages::{Hello, from_payload};
    use crate::wire::streams::StreamId;

    async fn start(home: &Path, mode: &str) -> Channel {
        Local::new(home).open(&bridge_command(mode)).await.unwrap()
    }

    fn frame(kind: Kind, stream: u32, json: &serde_json::Value) -> Frame {
        Frame::new(
            kind,
            StreamId::from_wire(stream),
            serde_json::to_vec(json).unwrap(),
        )
        .unwrap()
    }

    fn client_hello() -> serde_json::Value {
        json!({"corridor": 3, "app": {"name": "notes", "version": 3}, "endpoint": {"unix": "~/notes.sock"}})
    }

    #[tokio::test]
    async fn a_relayed_connection_keeps_stray_prints_off_the_wire_and_exits_0() {
        let home = TempDir::new("bridge");
        serve_endpoint(home.path());
        let channel = start(home.path(), "corridor").await;
        let mut writer = FrameWriter::new(channel.input);
        let mut reader = FrameReader::new(channel.output);
        writer.queue(&frame(Kind::Hello, 0, &client_hello()));
        writer.queue(&frame(
            Kind::Open,
            1,
            &json!({"kind": "call", "body": {"Echo": "hi"}}),
        ));
        writer.flush().await.unwrap();

        reader.read_preamble().await.unwrap();
        let hello: Hello = from_payload(reader.read().await.unwrap().unwrap().payload()).unwrap();
        let host = hello.host.unwrap();
        assert_eq!(
            (
                hello.app.name.as_str(),
                hello.app.version,
                host.version.as_str()
            ),
            ("notes", 3, VERSION)
        );
        assert_eq!(host.home, home.path().to_str().unwrap());
        let answer = reader.read().await.unwrap().unwrap();
        assert_eq!(
            (answer.kind(), answer.payload()),
            (Kind::Msg, &b"\"hi\""[..])
        );
        assert_eq!(reader.read().await.unwrap().unwrap().kind(), Kind::End);

        writer.close().await.unwrap();
        assert_eq!(reader.read().await.unwrap(), None);
        assert_eq!(channel.exit.await.unwrap(), Some(0));
    }

    #[tokio::test]
    async fn an_endpoint_nobody_listens_at_exits_69_after_saying_so_in_the_hello() {
        let home = TempDir::new("bridge");
        let mut channel = start(home.path(), "corridor").await;
        let mut writer = FrameWriter::new(channel.input);
        writer.queue(&frame(Kind::Hello, 0, &client_hello()));
        writer.flush().await.unwrap();
        let mut reader = FrameReader::new(channel.output);
        reader.read_preamble().await.unwrap();
        let hello: Hello = from_payload(reader.read().await.unwrap().unwrap().payload()).unwrap();
        assert_eq!(hello.error.unwrap().code, "endpoint_unavailable");
        let mut errors = String::new();
        channel.errors.read_to_string(&mut errors).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(i32::from(UNAVAILABLE)));
        assert!(errors.contains("corridor: nothing answers at"), "{errors}");
    }

    #[tokio::test]
    async fn a_client_of_another_wire_makes_it_exit_70_saying_why() {
        let home = TempDir::new("bridge");
        let mut channel = start(home.path(), "corridor").await;
        let mut writer = FrameWriter::new(channel.input);
        writer.queue(&frame(
            Kind::Hello,
            0,
            &json!({"corridor": 1, "app": {"name": "notes", "version": 3}}),
        ));
        writer.close().await.unwrap();
        let mut errors = String::new();
        channel.errors.read_to_string(&mut errors).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(i32::from(PROTOCOL)));
        assert!(
            errors.contains("corridor: the client speaks wire 1; this bridge speaks wire 3"),
            "{errors}"
        );
    }

    #[tokio::test]
    async fn version_prints_corridors_version() {
        let home = TempDir::new("bridge");
        let mut channel = start(home.path(), "--version").await;
        drop(channel.input);
        let mut output = String::new();
        channel.output.read_to_string(&mut output).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(0));
        assert!(output.ends_with(&format!("{VERSION}\n")), "{output:?}");
    }

    #[tokio::test]
    async fn bad_usage_exits_64_saying_how() {
        let home = TempDir::new("bridge");
        let mut channel = start(home.path(), "serve").await;
        drop(channel.input);
        let mut errors = String::new();
        channel.errors.read_to_string(&mut errors).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(i32::from(USAGE)));
        assert!(
            errors.contains("usage: corridor-bridge corridor | --version"),
            "{errors}"
        );
    }
}
