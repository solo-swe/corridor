//! The client: lists a remote folder, or downloads a remote file with a progress line.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use corridor::{Bridge, Client, Error, State, Target};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::link::{Call, FetchLink};

/// Where the remote is.
pub enum Remote {
    /// This machine, under the temporary folder, with the workspace's build of corridor's bridge, and the remote side
    /// served by this process.
    Local,
    /// An SSH destination, with the folder of builds of corridor's bridge to install from.
    Ssh {
        destination: String,
        bridges: PathBuf,
    },
}

/// What to do there.
pub enum Command {
    List(String),
    Get { remote: String, local: PathBuf },
}

pub async fn run(remote: Remote, command: Command) -> io::Result<()> {
    let (target, bridges) = match remote {
        Remote::Local => {
            let home = crate::link::local_home();
            seed(&home)?;
            // The remote side, which `fetch serve` would be on a real remote, served here for the run.
            tokio::spawn(crate::files::serve(home.clone()));
            // A fresh install each time, so the bridge is the workspace's build, and the install shows.
            let _ = fs::remove_dir_all(home.join(".local/share/corridor"));
            (Target::local(&home), workspace_bridge_as_bridges(&home)?)
        }
        Remote::Ssh {
            destination,
            bridges,
        } => (Target::ssh(destination), bridges),
    };
    let client = Client::<FetchLink>::builder(target)
        .bridge(Bridge::bundled(bridges))
        .connect()
        .map_err(io::Error::other)?;
    let done = tokio::select! {
        done = act(&client, command) => done,
        failed = show_states(&client) => Err(failed),
    };
    client.close().await;
    done
}

async fn act(client: &Client<FetchLink>, command: Command) -> io::Result<()> {
    match command {
        Command::List(folder) => {
            let entries = client
                .call(Call::List(folder))
                .await
                .map_err(io::Error::other)?;
            for entry in entries {
                if entry.is_folder {
                    println!("{:>12}  {}/", "", entry.name);
                } else {
                    println!("{:>12}  {}", entry.size, entry.name);
                }
            }
            Ok(())
        }
        Command::Get { remote, local } => get(client, remote, &local).await,
    }
}

/// Downloads `remote` to `local`, through a `.part` file renamed at the end, so a failed download leaves nothing that
/// looks whole.
async fn get(client: &Client<FetchLink>, remote: String, local: &Path) -> io::Result<()> {
    let mut part = local.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut stream = client.bytes(Call::Get(remote)).map_err(io::Error::other)?;
    let mut file = tokio::fs::File::create(&part).await?;
    let mut piece = vec![0; 64 * 1024];
    let (started, mut shown, mut got) = (Instant::now(), Instant::now(), 0_u64);
    let result = loop {
        match stream.read(&mut piece).await {
            Ok(0) => break Ok(()),
            // Not reading while the disk is busy is what holds the remote back: the bridge waits for credit.
            Ok(n) => {
                if let Err(error) = file.write_all(&piece[..n]).await {
                    break Err(error);
                }
                got += n as u64;
                if shown.elapsed() >= Duration::from_millis(100) {
                    progress(got, started);
                    shown = Instant::now();
                }
            }
            Err(error) => break Err(error),
        }
    };
    let result = match result {
        Ok(()) => file.flush().await,
        Err(error) => Err(error),
    };
    drop(file);
    match result {
        Ok(()) => {
            progress(got, started);
            println!();
            tokio::fs::rename(&part, local).await
        }
        Err(error) => {
            println!();
            let _ = tokio::fs::remove_file(&part).await;
            if matches!(corridor_error(&error), Some(Error::LinkLost)) {
                Err(io::Error::other(
                    "the link dropped during the download, and corridor doesn't resend on its own: run get again",
                ))
            } else {
                Err(error)
            }
        }
    }
}

/// The corridor error inside an error a bytes stream gave.
fn corridor_error(error: &io::Error) -> Option<&Error> {
    error.get_ref()?.downcast_ref::<Error>()
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a rate shown to one decimal place"
)]
fn progress(got: u64, started: Instant) {
    let mib = got as f64 / (1024.0 * 1024.0);
    let rate = mib / started.elapsed().as_secs_f64().max(0.001);
    print!("\r{mib:.1} MiB, {rate:.1} MiB/s   ");
    let _ = io::stdout().flush();
}

/// Shows the connection's state as it changes, on standard error so a listing stays clean; returns once it fails.
async fn show_states(client: &Client<FetchLink>) -> io::Error {
    let mut states = client.state();
    let mut shown_percent = None;
    loop {
        let state = states.borrow_and_update().clone();
        match state {
            State::Installing { sent, total } => {
                let percent = sent.saturating_mul(100) / total.max(1);
                if shown_percent != Some(percent) {
                    eprint!(
                        "\rinstalling the bridge: {percent}% of {} KiB",
                        total / 1024
                    );
                    shown_percent = Some(percent);
                }
                if sent == total {
                    eprintln!();
                }
            }
            State::Connected(host) if host.user.is_empty() => {
                eprintln!("connected to {}", host.hostname);
            }
            State::Connected(host) => eprintln!("connected to {}@{}", host.user, host.hostname),
            State::Reconnecting { attempt, .. } => {
                eprintln!("link lost; reconnecting (attempt {attempt})");
            }
            State::Failed(error) => return io::Error::other(error),
            State::Connecting | State::AwaitingApproval { .. } | State::Offline => {}
        }
        if states.changed().await.is_err() {
            return io::Error::other("the client stopped");
        }
    }
}

/// A few files to fetch in the `--local` home.
fn seed(home: &Path) -> io::Result<()> {
    fs::create_dir_all(home.join("photos"))?;
    fs::write(home.join("notes.txt"), "Buy milk.\nCall the plumber.\n")?;
    fs::write(
        home.join("photos/sunset.raw"),
        (0..24 * 1024 * 1024_u32)
            .map(|n| u8::try_from(n % 251).unwrap_or(0))
            .collect::<Vec<_>>(),
    )?;
    Ok(())
}

/// A folder of bridge builds holding only the workspace's, under its platform's name, for `--local`. It is built
/// beside this example by `cargo build -p corridor-bridge`.
fn workspace_bridge_as_bridges(home: &Path) -> io::Result<PathBuf> {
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
    let name = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        (os, arch) => {
            return Err(io::Error::other(format!(
                "no bridge build name for {os} on {arch}"
            )));
        }
    };
    let bridges = home.with_file_name("corridor-fetch-example-bridges");
    fs::create_dir_all(&bridges)?;
    let build = bridges.join(name);
    let _ = fs::remove_file(&build);
    std::os::unix::fs::symlink(bridge, &build)?;
    Ok(bridges)
}
