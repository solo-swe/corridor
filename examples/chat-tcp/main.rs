//! The chat, its remote side listening on a TCP port on the remote's loopback address. The client and the remote side
//! are `chat`'s; only the endpoint differs. See this folder's README.md.

#[cfg(unix)]
#[path = "../chat/client.rs"]
mod client;
#[cfg(unix)]
#[path = "../chat/home.rs"]
#[allow(
    dead_code,
    reason = "shared with the chat examples whose remote side runs in a home"
)]
mod home;
#[cfg(unix)]
#[path = "../chat/link.rs"]
mod link;
#[cfg(unix)]
#[path = "../chat/serve.rs"]
mod serve;

/// The port the chat's remote side listens on, on the loopback address.
#[cfg(unix)]
const PORT: u16 = 47341;

/// The chat, its remote side on a loopback TCP port.
#[cfg(unix)]
pub struct ChatTcp;

#[cfg(unix)]
impl corridor::Protocol for ChatTcp {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint = corridor::Endpoint::tcp(PORT);
    type Call = link::Call;
    type Reply = ();
    type Subscribe = link::ListenRequest;
    type Event = String;
}

/// The chat over a loopback TCP port: the client, or with `serve` the person on the remote side.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "chat-tcp",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    override_usage = "chat-tcp <--local [--home DIR] | DESTINATION>\n       chat-tcp serve"
)]
struct Cli {
    /// Both sides on this machine, with no SSH: the remote's home in the temporary folder.
    #[arg(long, global = true)]
    local: bool,
    /// With `--local`, the remote's home instead.
    #[arg(long, global = true, requires = "local")]
    home: Option<std::path::PathBuf>,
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
        (Some(Command::Serve), _) => serve::run(async {
            // The loopback address only: `serve` refuses any other, which would open the chat to the network.
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", PORT)).await?;
            serve::serve::<ChatTcp>(listener, &format!("127.0.0.1:{PORT}")).await
        }),
        (None, Some(destination)) => client::run::<ChatTcp>(client::Remote::Ssh(destination)),
        (None, None) => client::run::<ChatTcp>(client::Remote::Local(home::local(cli.home))),
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
