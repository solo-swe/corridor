//! corridor's bridge: the program corridor installs on a remote machine. `sshd` starts it for each connection as
//! `corridor-bridge corridor`; it reaches the endpoint the client's protocol names and relays the connection's bytes
//! to it and back. `corridor-bridge --version` prints corridor's version.
//!
//! The code is in the `corridor` crate, so the bridge and the client of one release are built from one source.

fn main() -> std::process::ExitCode {
    corridor::__private::bridge_main()
}
