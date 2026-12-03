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

#[cfg(unix)]
const USAGE: &str = "usage: fetch <--local | ssh destination> ls [folder]\n       \
     fetch <--local | ssh destination> get <remote path> [local path]\n       \
     fetch serve";

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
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
    let (remote, rest) = match args.as_slice() {
        ["serve"] => {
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
        ["--local", rest @ ..] => (client::Remote::Local, rest),
        [destination, rest @ ..] if !destination.starts_with('-') => (
            client::Remote::Ssh {
                destination: (*destination).to_owned(),
                bridges: std::env::var_os("FETCH_BRIDGES")
                    .map_or_else(|| PathBuf::from("target/fetch-bridges"), PathBuf::from),
            },
            rest,
        ),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(64);
        }
    };
    let command = match rest {
        ["ls"] => client::Command::List(String::new()),
        ["ls", folder] => client::Command::List((*folder).to_owned()),
        ["get", path] | ["get", path, _] => client::Command::Get {
            remote: (*path).to_owned(),
            local: rest.get(2).map_or_else(
                || {
                    Path::new(path)
                        .file_name()
                        .map_or_else(|| PathBuf::from("download"), PathBuf::from)
                },
                PathBuf::from,
            ),
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(64);
        }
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
