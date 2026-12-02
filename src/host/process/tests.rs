use std::ffi::OsString;

use super::*;
use crate::RemoteError;
use crate::host::Ctx;
use crate::host::testing::{CallsOnly, Handler, Notes};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn bad_usage_exits_64() {
    for list in [&[][..], &["serve"], &["corridor", "extra"], &["--help"]] {
        assert_eq!(
            main_with::<Notes, _>(&args(list), CallsOnly),
            USAGE,
            "{list:?}"
        );
    }
}

#[test]
fn version_exits_0() {
    assert_eq!(main_with::<Notes, _>(&args(&["--version"]), CallsOnly), 0);
}

struct BadName;

impl Protocol for BadName {
    const NAME: &'static str = "Notes App";
    const VERSION: u32 = 1;
    const RELEASE: &'static str = "1.0.0";
    type Call = ();
    type Reply = ();
    type Subscribe = ();
    type Event = ();
}

struct BadRelease;

impl Protocol for BadRelease {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const RELEASE: &'static str = "1.0 beta";
    type Call = ();
    type Reply = ();
    type Subscribe = ();
    type Event = ();
}

struct Unit;

impl Handle<BadName> for Unit {
    fn call(&self, (): (), _ctx: &Ctx) -> impl Future<Output = Result<(), RemoteError>> + Send {
        std::future::ready(Ok(()))
    }
}

impl Handle<BadRelease> for Unit {
    fn call(&self, (): (), _ctx: &Ctx) -> impl Future<Output = Result<(), RemoteError>> + Send {
        std::future::ready(Ok(()))
    }
}

#[test]
fn a_protocol_name_or_release_outside_the_pattern_exits_70_before_anything_else() {
    assert_eq!(
        main_with::<BadName, _>(&args(&["corridor"]), Unit),
        PROTOCOL
    );
    assert_eq!(
        main_with::<BadRelease, _>(&args(&["--version"]), Unit),
        PROTOCOL
    );
}

#[test]
fn the_hello_describes_this_machine() {
    let host = host_info(Version::new("1.4.0").unwrap());
    assert_eq!(
        (host.version.as_str(), host.os.as_str(), host.cpu.as_str()),
        ("1.4.0", env::consts::OS, env::consts::ARCH)
    );
    #[cfg(unix)]
    assert_ne!(host.hostname, "");
}

/// The host program the process tests start: this test binary, run again with only this test, as `<program>
/// corridor` would run. It does nothing unless a process test started it.
#[test]
#[ignore = "the host program the process tests start"]
fn host_program() {
    let Ok(mode) = env::var("CORRIDOR_TEST_HOST") else {
        return;
    };
    let code = main_with::<Notes, _>(&args(&[mode.as_str()]), Handler::default());
    std::process::exit(i32::from(code));
}

#[cfg(unix)]
mod over_local {
    use serde_json::json;
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::transport::local::Local;
    use crate::transport::{Channel, Transport};
    use crate::wire::frame::{Frame, Kind};
    use crate::wire::io::{FrameReader, FrameWriter};
    use crate::wire::messages::{Hello, from_payload};
    use crate::wire::streams::StreamId;

    /// Starts this test binary as the host program, with `mode` as its argument. libtest prints a line or two first,
    /// as a login shell's motd would.
    async fn start(mode: &str) -> Channel {
        let exe = env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(!exe.contains('\''), "the test binary's path has a quote");
        let command = format!(
            "CORRIDOR_TEST_HOST='{mode}' exec '{exe}' host::process::tests::host_program --exact --ignored --nocapture --test-threads=1"
        );
        Local::new(env::temp_dir()).open(&command).await.unwrap()
    }

    fn frame(kind: Kind, stream: u32, json: &serde_json::Value) -> Frame {
        Frame::new(
            kind,
            StreamId::from_wire(stream),
            serde_json::to_vec(json).unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_served_connection_keeps_stray_prints_off_the_wire_and_exits_0() {
        let channel = start("corridor").await;
        let mut writer = FrameWriter::new(channel.input);
        let mut reader = FrameReader::new(channel.output);
        reader.read_preamble().await.unwrap();
        let hello: Hello = from_payload(reader.read().await.unwrap().unwrap().payload()).unwrap();
        let host = hello.host.unwrap();
        assert_eq!(
            (
                hello.app.name.as_str(),
                hello.app.version,
                host.version.as_str()
            ),
            ("notes", 3, "1.4.0")
        );
        assert_eq!(host.home, env::temp_dir().to_str().unwrap());

        writer.queue(&frame(
            Kind::Hello,
            0,
            &json!({"corridor": 1, "app": {"name": "notes", "version": 3}}),
        ));
        writer.queue(&frame(
            Kind::Open,
            1,
            &json!({"kind": "call", "body": "Print"}),
        ));
        writer.flush().await.unwrap();
        let answer = reader.read().await.unwrap().unwrap();
        assert_eq!(
            (answer.kind(), answer.payload()),
            (Kind::Msg, &b"\"printed\""[..])
        );
        assert_eq!(reader.read().await.unwrap().unwrap().kind(), Kind::End);

        writer.close().await.unwrap();
        assert_eq!(reader.read().await.unwrap(), None);
        assert_eq!(channel.exit.await.unwrap(), Some(0));
    }

    #[tokio::test]
    async fn a_client_of_another_version_makes_it_exit_70_saying_why() {
        let mut channel = start("corridor").await;
        let mut writer = FrameWriter::new(channel.input);
        writer.queue(&frame(
            Kind::Hello,
            0,
            &json!({"corridor": 1, "app": {"name": "notes", "version": 4}}),
        ));
        writer.close().await.unwrap();
        let mut errors = String::new();
        channel.errors.read_to_string(&mut errors).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(i32::from(PROTOCOL)));
        assert!(
            errors.contains("corridor: the client speaks wire 1 with notes 4"),
            "{errors}"
        );
    }

    #[tokio::test]
    async fn version_prints_the_release() {
        let mut channel = start("--version").await;
        drop(channel.input);
        let mut output = String::new();
        channel.output.read_to_string(&mut output).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(0));
        assert!(output.ends_with("1.4.0\n"), "{output:?}");
    }

    #[tokio::test]
    async fn bad_usage_exits_64_saying_how() {
        let mut channel = start("serve").await;
        drop(channel.input);
        let mut errors = String::new();
        channel.errors.read_to_string(&mut errors).await.unwrap();
        assert_eq!(channel.exit.await.unwrap(), Some(i32::from(USAGE)));
        assert!(
            errors.contains("usage: notes-1.4.0 corridor | --version"),
            "{errors}"
        );
    }
}
