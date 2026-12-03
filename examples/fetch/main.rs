//! A remote file fetcher over corridor, for an imaginary fetch app: it lists a remote folder and downloads a remote
//! file as a bytes stream. One binary plays both parts:
//!
//! - `fetch <--local | ssh destination> ls [folder]` and `fetch <--local | ssh destination> get <path> [local path]`:
//!   the client;
//! - `fetch serve`: the fetcher's remote side, left running on the remote machine.
//!
//! Between them runs corridor's bridge, which corridor installs and starts on the remote. See this folder's
//! README.md.

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod files;
#[cfg(unix)]
mod link;

/// A remote file fetcher over corridor: lists a remote folder or downloads a remote file, or with `serve` is the
/// remote side.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(
    name = "fetch",
    subcommand_negates_reqs = true,
    override_usage = "fetch <--local | DESTINATION> ls [FOLDER]\n       \
                      fetch <--local | DESTINATION> get <PATH> [LOCAL]\n       \
                      fetch serve"
)]
struct Cli {
    /// Both sides on this machine, with no SSH: the remote's home in the temporary folder, with a few files.
    #[arg(long, conflicts_with = "destination")]
    local: bool,
    /// The SSH destination to fetch from (user@host).
    #[arg(required_unless_present = "local")]
    destination: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[cfg(unix)]
#[derive(clap::Subcommand)]
enum Command {
    /// Lists a remote folder, under the remote user's home.
    Ls {
        /// The folder, relative to the remote user's home.
        folder: Option<String>,
    },
    /// Downloads a remote file.
    Get {
        /// The file, relative to the remote user's home.
        path: String,
        /// Where to write it: by default, the file's name in this folder.
        local: Option<std::path::PathBuf>,
    },
    /// Be the remote side, serving the remote user's home until stopped.
    Serve,
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    let cli: Cli = clap::Parser::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("fetch: {error}");
            return ExitCode::FAILURE;
        }
    };
    let command = match cli.command {
        Command::Serve => {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
            println!("serving {}; Ctrl-C to stop", home.display());
            return match runtime.block_on(files::serve(home)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("fetch serve: {error}");
                    ExitCode::FAILURE
                }
            };
        }
        Command::Ls { folder } => client::Command::List(folder.unwrap_or_default()),
        Command::Get { path, local } => client::Command::Get {
            local: local.unwrap_or_else(|| {
                Path::new(&path)
                    .file_name()
                    .map_or_else(|| PathBuf::from("download"), PathBuf::from)
            }),
            remote: path,
        },
    };
    // `serve` negates the requirement for a destination, so `ls` and `get` check for one here.
    let remote = match (cli.local, cli.destination) {
        (true, _) => client::Remote::Local,
        (false, Some(destination)) => client::Remote::Ssh(destination),
        (false, None) => <Cli as clap::CommandFactory>::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "ls and get need --local or an SSH destination",
            )
            .exit(),
    };
    match runtime.block_on(client::run(remote, command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fetch: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the fetch example runs on Linux and macOS");
}
