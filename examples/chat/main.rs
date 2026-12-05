//! A small chat over corridor, for an imaginary chat app, whose remote side listens on a Unix socket. One binary plays
//! both parts:
//!
//! - `chat --local` or `chat <ssh destination>`: the client;
//! - `chat serve [--local]`: the chat's remote side, run by the person on the remote machine in a terminal of their
//!   own.
//!
//! Between them runs corridor's bridge, which corridor installs and starts on the remote. See this folder's README.md;
//! `chat-tcp`, `chat-cli` and `chat-lib` are the same chat with the other endpoint kinds, and `chat-direct` this one
//! reached with corridor's own SSH client.

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod home;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod serve;

#[cfg(unix)]
use std::path::{Path, PathBuf};

/// The chat, its remote side on a Unix socket.
#[cfg(unix)]
pub struct ChatLink;

#[cfg(unix)]
impl corridor::Protocol for ChatLink {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/.local/share/chat/chat.sock");
    type Call = link::Call;
    /// The other side's ACK.
    type Reply = ();
    type Subscribe = link::ListenRequest;
    /// A message the other side typed.
    type Event = String;
}

/// The Unix socket `chat serve` listens on under `home`: the endpoint's path.
#[cfg(unix)]
fn socket(home: &Path) -> PathBuf {
    home.join(".local/share/chat/chat.sock")
}

/// A small chat over corridor: the client, or with `serve` the person on the remote side.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "chat",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    override_usage = "chat <--local [--home DIR] | DESTINATION>\n       chat serve [--local [--home DIR]]"
)]
struct Cli {
    /// Both sides on this machine, with no SSH: the remote's home in the temporary folder.
    #[arg(long, global = true)]
    local: bool,
    /// With `--local`, the remote's home instead.
    #[arg(long, global = true, requires = "local")]
    home: Option<PathBuf>,
    /// The SSH destination to chat with (user@host).
    #[arg(required_unless_present = "local", conflicts_with = "local")]
    destination: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[cfg(unix)]
#[derive(clap::Subcommand)]
enum Command {
    /// Be the remote side, answering the client in this terminal.
    Serve,
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    let cli: Cli = clap::Parser::parse();
    match (cli.command, cli.destination) {
        (Some(Command::Serve), _) => {
            serve::run(serve_unix(socket(&home::here(cli.local, cli.home))))
        }
        (None, Some(destination)) => client::run::<ChatLink>(client::Remote::Ssh(destination)),
        (None, None) => client::run::<ChatLink>(client::Remote::Local(home::local(cli.home))),
    }
}

/// Listens on the socket, which only this user may reach, and serves the chat on it.
#[cfg(unix)]
async fn serve_unix(socket: PathBuf) -> std::io::Result<()> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let folder = socket
        .parent()
        .ok_or_else(|| std::io::Error::other("the socket has no folder"))?;
    fs::create_dir_all(folder)?;
    // Only this user may reach the socket: its folder is theirs alone.
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    // A socket left by an earlier run that ended without cleaning up.
    let _ = fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    serve::serve::<ChatLink>(listener, &socket.display().to_string()).await?;
    fs::remove_file(&socket)
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
