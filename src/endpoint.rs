//! The endpoint: where the bridge reaches the app's remote side (ADR 0002). The protocol names it; the client sends it
//! in its HELLO; the bridge checks it again, since it comes from the client, and reaches it.

use std::fmt;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The longest Unix-socket path the pattern allows, before `~/` is expanded; also the longest program.
const MAX_PATH: usize = 255;
/// The most arguments a command endpoint has, besides its program.
const MAX_ARGS: usize = 32;
/// The longest argument of a command endpoint.
const MAX_ARG: usize = 1024;

/// Where the bridge reaches the app's remote side, named by the protocol's [`ENDPOINT`](crate::Protocol::ENDPOINT).
///
/// - [`Endpoint::unix`]: a Unix socket, where the app's remote side listens with
///   [`remote::serve`](crate::remote::serve) (or speaks corridor's wire itself).
/// - [`Endpoint::tcp`]: a TCP port on the remote's loopback address, the same over TCP.
/// - [`Endpoint::command`]: a program the bridge runs once per stream, for an app whose remote side is a CLI.
/// - [`Endpoint::library`]: a shared library the bridge loads, exported with [`export!`](crate::remote::export).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint(Kind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unix(&'static str),
    Tcp(u16),
    Command(&'static [&'static str]),
    Library(&'static str),
}

impl Endpoint {
    /// A Unix socket on the remote: an absolute path, or one under the SSH user's home folder (`~/…`). Each part of
    /// the path is letters, digits, `.`, `_`, `-` or spaces, and none is `.` or `..`; the whole is at most 255 bytes.
    #[must_use]
    pub const fn unix(path: &'static str) -> Self {
        Self(Kind::Unix(path))
    }

    /// A TCP port on the remote's loopback address: the bridge connects to `127.0.0.1:<port>`, or `[::1]:<port>`,
    /// and never to another address. The port isn't 0.
    #[must_use]
    pub const fn tcp(port: u16) -> Self {
        Self(Kind::Tcp(port))
    }

    /// A command on the remote, `[program, args…]`, which the bridge runs once per stream, as an argument list and
    /// never through a shell, with the stream's kind (`call`, `subscribe` or `bytes`) as its last argument. The request
    /// is JSON on its standard input; a call's reply is JSON on its standard output, a subscription's events are lines
    /// of JSON, and a bytes stream's data is its raw output. An exit other than 0 ends the stream with a
    /// [`RemoteError`](crate::RemoteError): the last line of its standard error, if that is
    /// `{"code": …, "message": …, "retryable": …}`, else `command_failed`.
    ///
    /// The program is an absolute path, a path under the SSH user's home (`~/…`), each part as for
    /// [`Endpoint::unix`], or a name found on `PATH` (letters, digits, `.`, `_` and `-`, not starting with `-`). At most
    /// 32 arguments, each at most 1024 bytes with no control characters.
    #[must_use]
    pub const fn command(line: &'static [&'static str]) -> Self {
        Self(Kind::Command(line))
    }

    /// A shared library on the remote, which the bridge loads once per connection and calls through corridor's C ABI
    /// (the design's §3.4): a Rust app exports it with [`export!`](crate::remote::export). The path is as for
    /// [`Endpoint::unix`]: absolute, or under the SSH user's home (`~/…`).
    ///
    /// It is the one endpoint whose code runs in the bridge's process, as the SSH user.
    #[must_use]
    pub const fn library(path: &'static str) -> Self {
        Self(Kind::Library(path))
    }

    /// The endpoint as the HELLO carries it, once checked.
    pub(crate) fn spec(self) -> Result<EndpointSpec, InvalidEndpoint> {
        match self.0 {
            Kind::Unix(path) => UnixPath::new(path).map(EndpointSpec::Unix),
            Kind::Tcp(port) => NonZeroU16::new(port)
                .map(EndpointSpec::Tcp)
                .ok_or(InvalidEndpoint),
            Kind::Command(line) => {
                CommandLine::new(line.iter().map(|part| (*part).to_owned()).collect())
                    .map(EndpointSpec::Command)
            }
            Kind::Library(path) => UnixPath::new(path).map(EndpointSpec::Library),
        }
    }
}

/// Where, in words for a message: "the Unix socket ~/…", "the loopback TCP port …", "the command …" (its program)
/// or "the library …".
impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Kind::Unix(path) => write!(f, "the Unix socket {path}"),
            Kind::Tcp(port) => write!(f, "the loopback TCP port {port}"),
            Kind::Command(line) => write!(f, "the command {}", line.first().unwrap_or(&"")),
            Kind::Library(path) => write!(f, "the library {path}"),
        }
    }
}

/// An endpoint outside its pattern. It doesn't carry the string, which may be the client's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "endpoint isn't a Unix-socket path that is absolute or under ~/, of letters, digits, '.', '_', '-' and spaces, \
     a TCP port other than 0, a command whose program is such a path or a plain name, or a library at such a path"
)]
pub(crate) struct InvalidEndpoint;

/// The endpoint in the client's HELLO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EndpointSpec {
    Unix(UnixPath),
    /// A port on the loopback address.
    Tcp(NonZeroU16),
    Command(CommandLine),
    /// A shared library's path.
    Library(UnixPath),
}

impl fmt::Display for EndpointSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(path) => write!(f, "the Unix socket {}", path.0),
            Self::Tcp(port) => write!(f, "the loopback TCP port {port}"),
            Self::Command(line) => write!(f, "the command {}", line.program()),
            Self::Library(path) => write!(f, "the library {}", path.0),
        }
    }
}

/// A command endpoint's program and arguments, checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub(crate) struct CommandLine(Vec<String>);

impl CommandLine {
    pub(crate) fn new(line: Vec<String>) -> Result<Self, InvalidEndpoint> {
        let Some((program, args)) = line.split_first() else {
            return Err(InvalidEndpoint);
        };
        let plain_name = !program.starts_with('-')
            && program != "."
            && program != ".."
            && (1..=MAX_PATH).contains(&program.len())
            && program
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        let program_fits = plain_name || UnixPath::new(program).is_ok();
        let args_fit = args.len() <= MAX_ARGS
            && args
                .iter()
                .all(|arg| arg.len() <= MAX_ARG && !arg.chars().any(char::is_control));
        if program_fits && args_fit {
            Ok(Self(line))
        } else {
            Err(InvalidEndpoint)
        }
    }

    pub(crate) fn program(&self) -> &str {
        &self.0[0]
    }

    pub(crate) fn args(&self) -> &[String] {
        &self.0[1..]
    }

    /// The program as a path on this machine, `~/` being `home`, or `None` when it is a plain name, which `PATH`
    /// finds. `Err` for a path under `~/` with no home.
    pub(crate) fn program_path(
        &self,
        home: Option<&Path>,
    ) -> Result<Option<PathBuf>, InvalidEndpoint> {
        match UnixPath::new(self.program()) {
            Ok(path) => path.resolve(home).map(Some).ok_or(InvalidEndpoint),
            Err(_) => Ok(None),
        }
    }
}

impl TryFrom<Vec<String>> for CommandLine {
    type Error = InvalidEndpoint;

    fn try_from(value: Vec<String>) -> Result<Self, InvalidEndpoint> {
        Self::new(value)
    }
}

impl From<CommandLine> for Vec<String> {
    fn from(value: CommandLine) -> Vec<String> {
        value.0
    }
}

/// A Unix socket's path, checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct UnixPath(String);

impl UnixPath {
    pub(crate) fn new(path: &str) -> Result<Self, InvalidEndpoint> {
        let rest = path
            .strip_prefix("~/")
            .or_else(|| path.strip_prefix('/'))
            .ok_or(InvalidEndpoint)?;
        let part_fits = |part: &str| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
        };
        if path.len() > MAX_PATH || !rest.split('/').all(part_fits) {
            return Err(InvalidEndpoint);
        }
        Ok(Self(path.to_owned()))
    }

    /// The path on this machine: `~/` is `home`. `None` for a path under `~/` with no home.
    pub(crate) fn resolve(&self, home: Option<&Path>) -> Option<PathBuf> {
        match self.0.strip_prefix("~/") {
            Some(rest) => home
                .filter(|home| !home.as_os_str().is_empty())
                .map(|home| home.join(rest)),
            None => Some(PathBuf::from(&self.0)),
        }
    }
}

impl TryFrom<String> for UnixPath {
    type Error = InvalidEndpoint;

    fn try_from(value: String) -> Result<Self, InvalidEndpoint> {
        Self::new(&value)
    }
}

impl From<UnixPath> for String {
    fn from(value: UnixPath) -> String {
        value.0
    }
}

/// The send and receive buffers asked for on each end of an endpoint's socket.
#[cfg(unix)]
const SOCKET_BUFFER: usize = 64 * 1024;

/// Sets a connected endpoint socket's buffers to [`SOCKET_BUFFER`]. Large enough that a large message or a bytes
/// stream crosses in large pieces (macOS's default for Unix sockets is 8 KiB, and each piece costs the bridge a copy
/// and a flush); small enough that a call's reply, which the endpoint sends before queued bulk data, waits behind
/// little of what is already in the socket. The system may give other than asked; a refusal leaves its default, which
/// still works.
#[cfg(unix)]
pub(crate) fn widen_buffers(socket: &impl std::os::fd::AsFd) {
    use rustix::net::sockopt;

    for widened in [
        sockopt::set_socket_send_buffer_size(socket, SOCKET_BUFFER),
        sockopt::set_socket_recv_buffer_size(socket, SOCKET_BUFFER),
    ] {
        if let Err(error) = widened {
            tracing::debug!(%error, "widening the endpoint socket's buffers failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_says_where_it_is() {
        for (endpoint, shown) in [
            (
                Endpoint::unix("~/.local/share/chat/chat.sock"),
                "the Unix socket ~/.local/share/chat/chat.sock",
            ),
            (Endpoint::tcp(7420), "the loopback TCP port 7420"),
            (
                Endpoint::command(&["chat-remote", "--json"]),
                "the command chat-remote",
            ),
            (Endpoint::command(&[]), "the command "),
            (
                Endpoint::library("~/lib/libchat.so"),
                "the library ~/lib/libchat.so",
            ),
        ] {
            assert_eq!(endpoint.to_string(), shown);
        }
    }

    #[test]
    fn paths_matching_the_pattern_are_accepted() {
        for path in [
            "/run/notes.sock",
            "~/.local/share/notes/notes.sock",
            "~/Library/Application Support/notes/notes.sock",
            "/tmp/notes-1_2.sock",
            "~/a",
        ] {
            assert_eq!(
                Endpoint::unix(path).spec(),
                Ok(EndpointSpec::Unix(UnixPath(path.to_owned()))),
                "{path}"
            );
        }
    }

    #[test]
    fn paths_outside_the_pattern_are_refused() {
        let long = format!("/{}", "a".repeat(MAX_PATH));
        for path in [
            "",
            "notes.sock",
            "./notes.sock",
            "~",
            "~/",
            "~me/notes.sock",
            "/",
            "/run//notes.sock",
            "/run/notes.sock/",
            "/run/../etc/notes.sock",
            "~/./notes.sock",
            "/run/$(reboot).sock",
            "/run/notes;rm.sock",
            "/run/no\ntes.sock",
            "/run/nötes.sock",
            long.as_str(),
        ] {
            assert_eq!(UnixPath::new(path), Err(InvalidEndpoint), "{path:?}");
        }
    }

    #[test]
    fn the_hello_carries_the_endpoint_as_a_tagged_path_and_refuses_one_outside_the_pattern() {
        let spec = Endpoint::unix("~/notes.sock").spec().unwrap();
        assert_eq!(
            serde_json::to_string(&spec).unwrap(),
            r#"{"unix":"~/notes.sock"}"#
        );
        assert!(serde_json::from_str::<EndpointSpec>(r#"{"unix":"../notes.sock"}"#).is_err());
    }

    #[test]
    fn a_tcp_port_travels_as_a_number_and_0_or_one_out_of_range_is_refused() {
        let spec = Endpoint::tcp(7340).spec().unwrap();
        assert_eq!(serde_json::to_string(&spec).unwrap(), r#"{"tcp":7340}"#);
        assert_eq!(
            serde_json::from_str::<EndpointSpec>(r#"{"tcp":65535}"#).unwrap(),
            EndpointSpec::Tcp(NonZeroU16::MAX)
        );
        assert_eq!(Endpoint::tcp(0).spec(), Err(InvalidEndpoint));
        for refused in [
            r#"{"tcp":0}"#,
            r#"{"tcp":65536}"#,
            r#"{"tcp":-1}"#,
            r#"{"tcp":"7340"}"#,
            r#"{"tcp":"127.0.0.1:7340"}"#,
            r#"{"tcp":7340.5}"#,
            r#"{"host":"10.0.0.1"}"#,
        ] {
            assert!(
                serde_json::from_str::<EndpointSpec>(refused).is_err(),
                "{refused}"
            );
        }
    }

    fn line(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn command_lines_matching_the_pattern_are_accepted_and_travel_as_a_list() {
        let long_arg = "a".repeat(MAX_ARG);
        let many_args = vec!["--flag"; MAX_ARGS];
        for parts in [
            vec!["notes"],
            vec!["notes", "--corridor"],
            vec![
                "notes-cli_2.1",
                "serve",
                "--format=json",
                "two words",
                "ünïcode",
                "",
            ],
            vec!["/usr/local/bin/notes"],
            vec!["~/.local/bin/notes", "--corridor"],
            vec!["notes", long_arg.as_str()],
            [vec!["notes"], many_args].concat(),
        ] {
            assert!(CommandLine::new(line(&parts)).is_ok(), "{parts:?}");
        }
        let spec = Endpoint::command(&["notes", "--corridor"]).spec().unwrap();
        assert_eq!(
            serde_json::to_string(&spec).unwrap(),
            r#"{"command":["notes","--corridor"]}"#
        );
        assert_eq!(spec.to_string(), "the command notes");
    }

    #[test]
    fn command_lines_outside_the_pattern_are_refused() {
        let long_arg = "a".repeat(MAX_ARG + 1);
        let long_name = "a".repeat(MAX_PATH + 1);
        let too_many = vec!["--flag"; MAX_ARGS + 1];
        for parts in [
            vec![],
            vec![""],
            vec!["-notes"],
            vec!["."],
            vec![".."],
            vec!["bin/notes"],
            vec!["./notes"],
            vec!["../notes"],
            vec!["/usr/../bin/notes"],
            vec!["~/../notes"],
            vec!["notes;reboot"],
            vec!["$(reboot)"],
            vec!["no tes"],
            vec!["nötes"],
            vec![long_name.as_str()],
            vec!["notes", long_arg.as_str()],
            vec!["notes", "line\nbreak"],
            vec!["notes", "nul\0byte"],
            vec!["notes", "escape\u{1b}[2J"],
            [vec!["notes"], too_many].concat(),
        ] {
            assert_eq!(
                CommandLine::new(line(&parts)),
                Err(InvalidEndpoint),
                "{parts:?}"
            );
        }
        for refused in [
            r#"{"command":[]}"#,
            r#"{"command":"notes --corridor"}"#,
            r#"{"command":["sh -c reboot"]}"#,
            r#"{"command":["notes",7]}"#,
        ] {
            assert!(
                serde_json::from_str::<EndpointSpec>(refused).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_command_program_resolves_under_home_as_it_is_or_to_path() {
        let home = Path::new("/home/me");
        let under = CommandLine::new(line(&["~/bin/notes"])).unwrap();
        assert_eq!(
            under.program_path(Some(home)),
            Ok(Some(PathBuf::from("/home/me/bin/notes")))
        );
        assert_eq!(under.program_path(None), Err(InvalidEndpoint));
        let absolute = CommandLine::new(line(&["/usr/bin/notes", "--corridor"])).unwrap();
        assert_eq!(
            absolute.program_path(None),
            Ok(Some(PathBuf::from("/usr/bin/notes")))
        );
        assert_eq!(absolute.args(), ["--corridor"]);
        let named = CommandLine::new(line(&["notes"])).unwrap();
        assert_eq!(named.program_path(Some(home)), Ok(None));
    }

    #[test]
    fn a_library_travels_as_a_tagged_path_checked_as_a_sockets_is() {
        let spec = Endpoint::library("~/.local/lib/libnotes.so")
            .spec()
            .unwrap();
        assert_eq!(
            serde_json::to_string(&spec).unwrap(),
            r#"{"library":"~/.local/lib/libnotes.so"}"#
        );
        assert_eq!(spec.to_string(), "the library ~/.local/lib/libnotes.so");
        for refused in ["libnotes.so", "~/../libnotes.so", "/lib/$(reboot).so", ""] {
            assert_eq!(
                Endpoint::library(refused).spec(),
                Err(InvalidEndpoint),
                "{refused:?}"
            );
        }
        for refused in [
            r#"{"library":"libnotes.so"}"#,
            r#"{"library":"/usr/lib/../lib/libnotes.so"}"#,
            r#"{"library":["/usr/lib/libnotes.so"]}"#,
        ] {
            assert!(
                serde_json::from_str::<EndpointSpec>(refused).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_tcp_endpoint_describes_itself_as_on_the_loopback_address() {
        assert_eq!(
            Endpoint::tcp(7340).spec().unwrap().to_string(),
            "the loopback TCP port 7340"
        );
    }

    #[test]
    fn a_path_under_home_resolves_there_and_an_absolute_one_as_it_is() {
        let under = UnixPath::new("~/run/notes.sock").unwrap();
        assert_eq!(
            under.resolve(Some(Path::new("/home/me"))),
            Some(PathBuf::from("/home/me/run/notes.sock"))
        );
        assert_eq!(under.resolve(None), None);
        assert_eq!(under.resolve(Some(Path::new(""))), None);
        let absolute = UnixPath::new("/run/notes.sock").unwrap();
        assert_eq!(
            absolute.resolve(None),
            Some(PathBuf::from("/run/notes.sock"))
        );
    }
}
