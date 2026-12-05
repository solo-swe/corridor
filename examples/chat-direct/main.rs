//! The chat, reached with corridor's own SSH client (`Target::direct`) instead of the system's `ssh`: what an app on a
//! phone does. The remote side is `chat`'s (`chat serve`, on its Unix socket); the client is `chat`'s once connected.
//! See this folder's README.md.
//!
//! What it adds is the first connection's steps, which an app shows as screens of its own:
//!
//! - on its first run it generates a key, keeps it in its own folder with mode 0600 (an example's stand-in for the
//!   platform's keystore), and prints the command that adds it on the host;
//! - it asks the user to confirm the host key's fingerprint, the first time;
//! - it reads a password from the terminal when the host takes one and not the key.

#[cfg(unix)]
#[path = "../chat/client.rs"]
#[allow(
    dead_code,
    reason = "shared with the chat examples that connect through a `Target` of their own"
)]
mod client;
#[cfg(unix)]
#[path = "../chat/link.rs"]
mod link;

#[cfg(unix)]
use std::io::{self, IsTerminal, Write};
#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(unix)]
use corridor::{Client, Error, SshKey, State, Target};

/// The chat, its remote side on `chat serve`'s Unix socket, as `chat` reaches it.
#[cfg(unix)]
pub struct ChatDirect;

#[cfg(unix)]
impl corridor::Protocol for ChatDirect {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/.local/share/chat/chat.sock");
    type Call = link::Call;
    type Reply = ();
    type Subscribe = link::ListenRequest;
    type Event = String;
}

/// The chat over corridor's own SSH client: run `chat serve` on the host first.
#[cfg(unix)]
#[derive(clap::Parser)]
#[command(name = "chat-direct")]
struct Cli {
    /// The host: a name (`studio.local`) or an address.
    host: String,
    /// The user to log in as on the host.
    user: String,
    /// The host's SSH port.
    #[arg(long, default_value_t = 22)]
    port: u16,
    /// The folder this client keeps its key and corridor's known-hosts file in; `~/.local/share/chat-direct` if not
    /// given.
    #[arg(long)]
    folder: Option<PathBuf>,
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    let cli: Cli = clap::Parser::parse();
    let folder = cli.folder.unwrap_or_else(|| {
        std::env::var_os("HOME")
            .map_or_else(|| PathBuf::from("."), PathBuf::from)
            .join(".local/share/chat-direct")
    });
    client::run_with(connect(cli.host, cli.user, cli.port, folder))
}

/// Connects, taking the user through the first connection's steps: the host key to confirm, and a password when the
/// host takes no key. Gives the client once those are done, connected or on its way.
#[cfg(unix)]
async fn connect(
    host: String,
    user: String,
    port: u16,
    folder: PathBuf,
) -> io::Result<Client<ChatDirect>> {
    keep_key(&folder)?;
    let mut password: Option<String> = None;
    loop {
        let mut target = Target::direct(&host, &user, &folder)
            .port(port)
            .key(read_key(&folder)?);
        if let Some(password) = &password {
            target = target.password(password.as_str());
        }
        let client = Client::<ChatDirect>::connect(target).map_err(io::Error::other)?;
        loop {
            let state = client
                .state()
                .wait_for(|s| !matches!(s, State::Connecting))
                .await
                .map_err(io::Error::other)?
                .clone();
            match state {
                State::Failed(Error::HostKeyUnknown { fingerprint }) => {
                    println!("-- the host's key is {fingerprint}");
                    println!(
                        "   check it on the host (ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub on a Mac)"
                    );
                    if ask("type yes to trust it: ").await?.trim() != "yes" {
                        client.close().await;
                        return Err(io::Error::other("the host's key wasn't trusted"));
                    }
                    client.trust_host_key(&fingerprint).await?;
                    // Until the client connects again with the key trusted.
                    client
                        .state()
                        .wait_for(|s| !matches!(s, State::Failed(Error::HostKeyUnknown { .. })))
                        .await
                        .map_err(io::Error::other)?;
                }
                State::Failed(Error::AuthFailed { reason })
                    if password.is_none() && reason.contains("password") =>
                {
                    println!("-- the host didn't take the key ({reason})");
                    password = Some(ask_password(&format!("{user}@{host}'s password: ")).await?);
                    client.close().await;
                    break;
                }
                _ => return Ok(client),
            }
        }
    }
}

/// The key's file in `folder`.
#[cfg(unix)]
fn key_file(folder: &Path) -> PathBuf {
    folder.join("key")
}

/// Makes this client's key on its first run, in `folder` (mode 0700) as `key` (mode 0600), and prints the command
/// that adds it on the host.
#[cfg(unix)]
fn keep_key(folder: &Path) -> io::Result<()> {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let file = key_file(folder);
    if file.exists() {
        return Ok(());
    }
    fs::create_dir_all(folder)?;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    let key = SshKey::generate().map_err(io::Error::other)?;
    let mut written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?;
    written.write_all(key.to_openssh().as_bytes())?;
    let command = key
        .authorized_keys_command("chat-direct")
        .map_err(io::Error::other)?;
    println!(
        "-- a new key, {}, kept in {}",
        key.fingerprint(),
        file.display()
    );
    println!("   to log in with it, run this once on the host:");
    println!("   {command}");
    Ok(())
}

/// Reads this client's key back.
#[cfg(unix)]
fn read_key(folder: &Path) -> io::Result<SshKey> {
    let text = zeroize::Zeroizing::new(std::fs::read_to_string(key_file(folder))?);
    SshKey::from_openssh(&text, None).map_err(io::Error::other)
}

/// Asks the user `question` and gives the line they type.
#[cfg(unix)]
async fn ask(question: &str) -> io::Result<String> {
    print!("{question}");
    io::stdout().flush()?;
    // The standard library's own input, which the chat's reader shares, so no line typed here is lost to it.
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        match io::stdin().read_line(&mut line)? {
            0 => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "no answer")),
            _ => Ok(line),
        }
    })
    .await?
}

/// Asks for a password, with the terminal's echo off while it is typed.
#[cfg(unix)]
async fn ask_password(question: &str) -> io::Result<String> {
    let terminal = io::stdin().is_terminal();
    if terminal {
        echo(false);
    }
    let line = ask(question).await;
    if terminal {
        echo(true);
        println!();
    }
    Ok(line?.trim_end_matches(['\r', '\n']).to_owned())
}

/// Turns the terminal's echo off or on, with `stty`.
#[cfg(unix)]
fn echo(on: bool) {
    let _ = std::process::Command::new("stty")
        .arg(if on { "echo" } else { "-echo" })
        .stdin(std::process::Stdio::inherit())
        .status();
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the chat example runs on Linux and macOS");
}
