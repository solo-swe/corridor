//! corridor's bridge: one program of corridor's own, the same for every app (ADR 0002). `sshd` starts it for the
//! connection as `<bridge> corridor`; it reads the client's HELLO on standard input, reaches the endpoint the HELLO
//! names, and relays bytes between the two until either ends. It runs no app code, opens no port and listens on no
//! socket.
//!
//! The program itself is the `corridor-bridge` crate's `main`, which calls [`main`]; corridor's own tests reach it
//! the same way, through `__private`.

mod process;
mod prune;
mod relay;

use std::process::ExitCode;

/// corridor's version, which names the installed bridge (`bridge-<version>`) and which a client starts exactly.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The bridge's `main`: `corridor-bridge corridor` relays one connection; `corridor-bridge --version` prints
/// [`VERSION`].
///
/// Exit codes: 0 when the connection ends; 64 for bad usage; 69 when the endpoint couldn't be reached (the client is
/// told in the HELLO); 70 for a protocol failure (the reason on standard error). (65 is the start command's, when
/// the bridge isn't installed.)
pub(crate) fn main() -> ExitCode {
    ExitCode::from(process::main_with(
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
    ))
}

/// Puts `program` where a client of this corridor version starts the bridge, in the home folder `home`: what
/// installing does, for tests and examples that run the bridge from a build of their own.
pub(crate) fn put(home: &std::path::Path, program: &std::path::Path) -> std::io::Result<()> {
    let folder = home.join(".local/share/corridor");
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{}{VERSION}", prune::PREFIX));
    let _ = std::fs::remove_file(&path);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(program, path)
    }
    #[cfg(not(unix))]
    {
        std::fs::copy(program, path).map(|_| ())
    }
}
