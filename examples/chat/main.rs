//! A small chat over corridor, for an imaginary chat app. One binary plays both parts:
//!
//! - `chat --local` or `chat <ssh destination>`: the client;
//! - `chat serve [--local]`: the chat's remote side, run by the person on the remote machine in a terminal of their
//!   own.
//!
//! Between them runs corridor's bridge, which corridor installs and starts on the remote. See this folder's README.md.

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod link;
#[cfg(unix)]
mod serve;

/// A small chat over corridor: the client, or with `serve` the person on the remote side.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "chat",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    override_usage = "chat <--local | DESTINATION>\n       chat serve [--local]"
)]
struct Cli {
    /// Both sides on this machine, with no SSH: the remote's home in the temporary folder.
    #[arg(long, global = true)]
    local: bool,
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
        (Some(Command::Serve), _) => serve::run(cli.local),
        (None, Some(destination)) => client::run(client::Remote::Ssh(destination)),
        (None, None) => client::run(client::Remote::Local),
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
