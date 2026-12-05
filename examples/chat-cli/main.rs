//! The chat, its remote side a command the bridge runs once per stream. One binary plays every part:
//!
//! - `chat-cli --local` or `chat-cli <ssh destination>`: the client;
//! - `chat-cli say [--local]`: the person on the remote, in a terminal of their own;
//! - `chat-cli endpoint <call | subscribe>`: the command, which corridor's bridge runs for each stream, with the
//!   request on its standard input. It keeps no process running: the messages wait in files (`../chat/files.rs`).
//!
//! See this folder's README.md.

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
#[path = "../chat/say.rs"]
mod say;

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitCode;

/// Where the command is in the remote's home, as the endpoint names it.
#[cfg(unix)]
const PROGRAM: &str = ".local/bin/chat-cli";

/// The chat, its remote side the command `~/.local/bin/chat-cli endpoint`, with the stream's kind after it.
#[cfg(unix)]
pub struct ChatCli;

#[cfg(unix)]
impl corridor::Protocol for ChatCli {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint =
        corridor::Endpoint::command(&["~/.local/bin/chat-cli", "endpoint"]);
    type Call = link::Call;
    type Reply = ();
    type Subscribe = link::ListenRequest;
    type Event = String;
}

/// The chat through a command: the client, the person on the remote with `say`, or the command itself.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "chat-cli",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    override_usage = "chat-cli <--local [--home DIR] | DESTINATION>\n       chat-cli say [--local [--home DIR]]"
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
    /// Be the person on the remote, in this terminal.
    Say,
    /// The command corridor's bridge runs for each stream.
    #[command(hide = true)]
    Endpoint {
        /// The stream's kind: `call`, `subscribe` or `bytes`.
        kind: String,
    },
}

#[cfg(unix)]
fn main() -> ExitCode {
    let cli: Cli = clap::Parser::parse();
    match (cli.command, cli.destination) {
        (Some(Command::Say), _) => say::run(&home::here(cli.local, cli.home)),
        (Some(Command::Endpoint { kind }), _) => endpoint(&kind, &home::here(false, None)),
        (None, Some(destination)) => client::run::<ChatCli>(client::Remote::Ssh(destination)),
        (None, None) => {
            let home = home::local(cli.home);
            if let Err(error) = install_here(&home) {
                eprintln!(
                    "chat-cli: putting the command in {}: {error}",
                    home.display()
                );
                return ExitCode::FAILURE;
            }
            client::run::<ChatCli>(client::Remote::Local(home))
        }
    }
}

/// With `--local`, puts this binary where the endpoint names it in the remote's home, as the person on a real remote
/// does by hand.
#[cfg(unix)]
fn install_here(home: &Path) -> std::io::Result<()> {
    let program = home.join(PROGRAM);
    if let Some(folder) = program.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // A new file renamed into place, since a stream's command may still be running from the old one.
    let part = program.with_extension("part");
    std::fs::copy(std::env::current_exe()?, &part)?;
    std::fs::rename(&part, &program)
}

/// The command, for one stream of `kind`: the request is on standard input. A failure is a JSON error on the last line
/// of standard error, which the bridge passes to the client.
#[cfg(unix)]
fn endpoint(kind: &str, home: &Path) -> ExitCode {
    let answered = match kind {
        "call" => call(home),
        "subscribe" => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
            .and_then(|runtime| runtime.block_on(subscribe(home))),
        other => Err(format!("this chat has no {other} streams")),
    };
    match answered {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let error =
                serde_json::json!({"code": "chat_failed", "message": message, "retryable": false});
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// A message from the client: into the inbox, and the ACK, `null`, out.
#[cfg(unix)]
fn call(home: &Path) -> Result<(), String> {
    let link::Call::Send(text) =
        serde_json::from_reader(std::io::stdin()).map_err(|error| error.to_string())?;
    files::append(&files::inbox(home), &text).map_err(|error| error.to_string())?;
    println!("null");
    Ok(())
}

/// The person's messages, each a line of JSON, until the bridge stops the command.
#[cfg(unix)]
async fn subscribe(home: &Path) -> Result<(), String> {
    use std::io::Write;

    let mut outbox =
        files::Follower::new(&files::outbox(home)).map_err(|error| error.to_string())?;
    let mut out = std::io::stdout();
    loop {
        let message = outbox.next().await.map_err(|error| error.to_string())?;
        let line = serde_json::to_string(&message).map_err(|error| error.to_string())?;
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            // The bridge stopped reading: the stream is over.
            return Ok(());
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
