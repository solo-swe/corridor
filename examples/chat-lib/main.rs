//! The chat, its remote side a shared library the bridge loads (`../chat-library`). This binary plays the other
//! parts:
//!
//! - `chat-lib --local` or `chat-lib <ssh destination>`: the client;
//! - `chat-lib say [--local]`: the person on the remote, in a terminal of their own.
//!
//! The library keeps no process running: the messages wait in files (`../chat/files.rs`). See this folder's README.md.

#[cfg(unix)]
#[path = "../chat/client.rs"]
mod client;
#[cfg(unix)]
#[path = "../chat/files.rs"]
mod files;
#[cfg(unix)]
#[path = "../chat/home.rs"]
mod home;
#[cfg(unix)]
#[path = "../chat/link.rs"]
mod link;
#[cfg(unix)]
mod protocol;
#[cfg(unix)]
#[path = "../chat/say.rs"]
mod say;

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitCode;

/// The chat through a library: the client, or with `say` the person on the remote.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "chat-lib",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    override_usage = "chat-lib <--local [--home DIR] [--library FILE] | DESTINATION>\n       chat-lib say [--local [--home DIR]]"
)]
struct Cli {
    /// Both sides on this machine, with no SSH: the remote's home in the temporary folder.
    #[arg(long, global = true)]
    local: bool,
    /// With `--local`, the remote's home instead.
    #[arg(long, global = true, requires = "local")]
    home: Option<PathBuf>,
    /// With `--local`, the library to put in the remote's home, if not the one built beside this binary.
    #[arg(long, requires = "local")]
    library: Option<PathBuf>,
    /// The SSH destination to chat with (user@host).
    #[arg(required_unless_present = "local", conflicts_with = "local")]
    destination: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[cfg(unix)]
#[derive(clap::Subcommand)]
enum Command {
    /// Be the person on the remote, in this terminal.
    Say,
}

#[cfg(unix)]
fn main() -> ExitCode {
    let cli: Cli = clap::Parser::parse();
    match (cli.command, cli.destination) {
        (Some(Command::Say), _) => say::run(&home::here(cli.local, cli.home)),
        (None, Some(destination)) => {
            client::run::<protocol::ChatLib>(client::Remote::Ssh(destination))
        }
        (None, None) => {
            let home = home::local(cli.home);
            if let Err(error) = install_here(&home, cli.library) {
                eprintln!(
                    "chat-lib: putting the library in {}: {error}",
                    home.display()
                );
                return ExitCode::FAILURE;
            }
            client::run::<protocol::ChatLib>(client::Remote::Local(home))
        }
    }
}

/// With `--local`, puts the library where the endpoint names it in the remote's home, as the person on a real remote
/// does by hand: `library`, or the one `cargo build` put beside this binary's folder.
#[cfg(unix)]
fn install_here(home: &Path, library: Option<PathBuf>) -> std::io::Result<()> {
    let library = library.map_or_else(built_library, Ok)?;
    let installed = home.join(protocol::LIBRARY);
    if let Some(folder) = installed.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // A new file renamed into place: a running bridge may have the old one loaded.
    let part = installed.with_extension("part");
    std::fs::copy(library, &part)?;
    std::fs::rename(&part, &installed)
}

/// The library `cargo build` put beside this binary's folder: this binary is `target/<profile>/examples/chat-lib`,
/// the library `target/<profile>/<the library>`.
#[cfg(unix)]
fn built_library() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let built = exe.ancestors().nth(2).map(|profile| {
        profile.join(format!(
            "{}corridor_example_chat_library{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
    });
    built.filter(|path| path.is_file()).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no library built: run `cargo build -p corridor-example-chat-library` first, or give --library",
        )
    })
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
