//! corridor's bridge: one program of corridor's own, the same for every app (ADR 0002). `sshd` starts it for the
//! connection as `<bridge> corridor`; it reads the client's HELLO on standard input, reaches the endpoint the HELLO
//! names, and relays bytes between the two until either ends. It opens no port and listens on no socket, and runs no
//! app code but a library endpoint's.
//!
//! The program itself is the `corridor-bridge` crate's `main`, which calls [`main`] with its library loader;
//! corridor's own tests reach it the same way, through `__private`.

mod command;
pub(crate) mod library;
pub(crate) mod process;
mod prune;
pub(crate) mod relay;

use std::process::ExitCode;

use serde_json::Value;

use crate::{Endpoint, Protocol};

/// corridor's version, which names the installed bridge (`bridge-<version>`) and which a client starts exactly.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The bridge's `main`: `corridor-bridge corridor` relays one connection; `corridor-bridge --version` prints
/// [`VERSION`]. `opener` loads a library endpoint; without one, a library endpoint is unavailable.
///
/// Exit codes: 0 when the connection ends; 64 for bad usage; 69 when the endpoint couldn't be reached (the client is
/// told in the HELLO); 70 for a protocol failure (the reason on standard error). (65 is the start command's, when
/// the bridge isn't installed.)
pub(crate) fn main(opener: Option<library::Opener>) -> ExitCode {
    ExitCode::from(process::main_with(
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
        opener,
    ))
}

/// The protocol of an endpoint the bridge serves itself, a command or a library: the bridge knows no app's types, so
/// every message is JSON as it came.
pub(crate) struct JsonProtocol;

impl Protocol for JsonProtocol {
    // Never checked: the bridge answers the client's HELLO itself.
    const NAME: &'static str = "untyped";
    const VERSION: u32 = 0;
    const ENDPOINT: Endpoint = Endpoint::command(&["untyped"]);
    type Call = Value;
    type Reply = Value;
    type Subscribe = Value;
    type Event = Value;
}
