//! A small chat over corridor, for an imaginary chat app. One binary plays both parts:
//!
//! - `chat --local` or `chat <ssh destination> [bridges folder]`: the client;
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

/// Where `chat <ssh destination>` looks for builds of corridor's bridge by default.
#[cfg(unix)]
const BRIDGES: &str = "target/chat-bridges";

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => serve::run(args.get(1).is_some_and(|arg| arg == "--local")),
        Some("--local") => client::run(client::Remote::Local),
        Some(destination) if !destination.starts_with('-') => client::run(client::Remote::Ssh {
            destination: destination.to_owned(),
            bridges: args.get(1).map_or(BRIDGES, String::as_str).into(),
        }),
        _ => {
            eprintln!(
                "usage: chat --local | chat <ssh destination> [bridges folder] | chat serve [--local]"
            );
            std::process::ExitCode::from(64)
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
