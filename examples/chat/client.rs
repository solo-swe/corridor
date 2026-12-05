//! The client: connects to the remote, shows the connection's state, prints the other side's messages, and sends
//! what the user types, showing each ACK. The same for every endpoint kind.

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use corridor::{BuildSource, Client, State, Target, Update};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::link::{Call, Chat, ListenRequest};

/// Where the other side is.
pub enum Remote {
    /// This machine, with no SSH: the remote's home in this folder.
    Local(PathBuf),
    /// An SSH destination.
    Ssh(String),
}

pub fn run<P: Chat>(remote: Remote) -> ExitCode {
    run_with(async {
        let target = match remote {
            Remote::Local(home) => {
                std::fs::create_dir_all(&home)?;
                Target::local(&home)
            }
            Remote::Ssh(destination) => Target::ssh(destination),
        };
        Client::<P>::connect(target).map_err(io::Error::other)
    })
}

/// Chats over the client `connect` gives, once it gives one.
pub fn run_with<P: Chat>(connect: impl Future<Output = io::Result<Client<P>>>) -> ExitCode {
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
    match runtime.block_on(async { chat(connect.await?).await }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn chat<P: Chat>(client: Client<P>) -> io::Result<()> {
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
async fn type_messages<P: Chat>(client: &Client<P>) {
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
async fn show_states<P: Chat>(client: &Client<P>) {
    let mut states = client.state();
    let mut shown = String::new();
    loop {
        let line = match &*states.borrow_and_update() {
            State::Connecting => "connecting".to_owned(),
            State::Installing {
                from: BuildSource::DownloadedByRemote,
                attempt,
                ..
            } => format!(
                "the remote is downloading the bridge (attempt {attempt} of {})",
                State::INSTALL_ATTEMPTS
            ),
            // The client fetching a build, before it uploads it.
            State::Installing {
                total: 0, attempt, ..
            } => format!(
                "downloading the bridge (attempt {attempt} of {})",
                State::INSTALL_ATTEMPTS
            ),
            State::Installing { sent, total, .. } => {
                // In tenths, so a large build doesn't print a line per piece.
                let tenth = sent.saturating_mul(10) / (*total).max(1);
                format!("installing the bridge: {}%", tenth * 10)
            }
            State::AwaitingApproval { url } => format!("approve the login at {url}"),
            State::Connected(host) => format!(
                "connected to {}@{} ({} {}, bridge {})",
                host.user, host.hostname, host.os, host.cpu, host.release
            ),
            // The state carries no cause: a lost link and an endpoint nobody answers at both land here. The cause
            // shows on the `-- not listening` line.
            State::Reconnecting { attempt, .. } => {
                format!("not connected; reconnecting (attempt {attempt})")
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
async fn listen<P: Chat>(client: &Client<P>) {
    let mut last_error = String::new();
    loop {
        let error = match client.subscribe(ListenRequest) {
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
