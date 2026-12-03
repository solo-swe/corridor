//! The client: connects to the remote, shows the connection's state, prints the other side's messages, and sends
//! what the user types, showing each ACK.

use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use corridor::{Client, State, Target, Update};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::link::{Call, ChatLink, Listen};

/// Where the other side is.
pub enum Remote {
    /// This machine, under the temporary folder, with the workspace's build of corridor's bridge.
    Local,
    /// An SSH destination.
    Ssh(String),
}

pub fn run(remote: Remote) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("chat: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(chat(remote)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn chat(remote: Remote) -> io::Result<()> {
    let target = match remote {
        Remote::Local => {
            let home = crate::link::local_home();
            fs::create_dir_all(&home)?;
            put_workspace_bridge(&home)?;
            Target::local(&home)
        }
        Remote::Ssh(destination) => Target::ssh(destination),
    };
    let client = Client::<ChatLink>::connect(target).map_err(io::Error::other)?;
    println!("type to send; /retry to connect again, /offline to disconnect, Ctrl-D to quit");
    tokio::select! {
        () = type_messages(&client) => {}
        () = show_states(&client) => {}
        () = listen(&client) => {}
    }
    client.close().await;
    Ok(())
}

/// Sends each line the user types, and shows its ACK and the round trip's time.
async fn type_messages(client: &Client<ChatLink>) {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match line.trim() {
            "" => {}
            "/retry" => client.retry(),
            "/offline" => client.go_offline(),
            text => {
                let started = Instant::now();
                match client.call(Call::Send(text.to_owned())).await {
                    Ok(()) => println!("✓ ({} ms)", started.elapsed().as_millis()),
                    Err(error) => println!("✗ {error}"),
                }
            }
        }
    }
}

/// Prints the connection's state as it changes.
async fn show_states(client: &Client<ChatLink>) {
    let mut states = client.state();
    let mut shown = String::new();
    loop {
        let line = match &*states.borrow_and_update() {
            State::Connecting => "connecting".to_owned(),
            State::Installing { sent, total } => {
                // In tenths, so a large build doesn't print a line per piece.
                let tenth = sent.saturating_mul(10) / (*total).max(1);
                format!("installing the bridge: {}%", tenth * 10)
            }
            State::AwaitingApproval { url } => format!("approve the login at {url}"),
            State::Connected(host) => format!(
                "connected to {}@{} ({} {}, bridge {})",
                host.user, host.hostname, host.os, host.cpu, host.release
            ),
            State::Reconnecting { attempt, .. } => {
                format!("link lost; reconnecting (attempt {attempt})")
            }
            State::Offline => "offline; /retry to connect".to_owned(),
            State::Failed(error) => format!("failed: {error}; /retry once it is fixed"),
        };
        if line != shown {
            println!("-- {line}");
            shown = line;
        }
        if states.changed().await.is_err() {
            return;
        }
    }
}

/// Prints the other side's messages, subscribing again whenever the subscription ends.
async fn listen(client: &Client<ChatLink>) {
    let mut last_error = String::new();
    loop {
        let error = match client.subscribe(Listen) {
            Ok(mut messages) => loop {
                match messages.next().await {
                    Some(Ok(Update::Event(text))) => println!("them: {text}"),
                    Some(Ok(Update::Resubscribed)) => {
                        println!("(reconnected; messages may have been missed)");
                    }
                    Some(Err(error)) => break error.to_string(),
                    None => break "the subscription ended".to_owned(),
                }
            },
            Err(error) => error.to_string(),
        };
        if error != last_error {
            println!("-- not listening: {error}");
            last_error = error;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// For `--local`: puts the workspace's build of corridor's bridge, built beside this example by
/// `cargo build -p corridor-bridge`, where corridor starts it. (A build of corridor from the repository carries no
/// bridge builds to install; a released one does.)
fn put_workspace_bridge(home: &Path) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let bridge = exe
        .parent()
        .and_then(Path::parent)
        .map(|profile| profile.join("corridor-bridge"))
        .filter(|bridge| bridge.is_file())
        .ok_or_else(|| {
            io::Error::other(
                "corridor's bridge isn't built: run `cargo build -p corridor-bridge` first",
            )
        })?;
    corridor::__private::put_bridge(home, &bridge)
}
