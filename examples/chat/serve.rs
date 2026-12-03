//! `chat serve`: the person on the remote machine. It listens on a Unix socket in the app's folder for the bridge,
//! prints the messages that come, answers each with an ACK, and sends what the person types to every listening
//! bridge.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

/// The bridges listening for the person's messages.
type Listeners = Arc<Mutex<Vec<UnixStream>>>;

pub fn run(local: bool) -> ExitCode {
    let home = if local {
        crate::link::local_home()
    } else {
        std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
    };
    match serve(&crate::link::socket(&home)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat serve: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(socket: &std::path::Path) -> io::Result<()> {
    let folder = socket
        .parent()
        .ok_or_else(|| io::Error::other("the socket has no folder"))?;
    fs::create_dir_all(folder)?;
    // Only this user may reach the socket: its folder is theirs alone.
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    // A socket left by an earlier run that ended without cleaning up.
    let _ = fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    println!(
        "serving on {}; type to send, Ctrl-D to stop",
        socket.display()
    );

    let listeners = Listeners::default();
    let accepting = Arc::clone(&listeners);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let listeners = Arc::clone(&accepting);
            std::thread::spawn(move || answer(stream, &listeners));
        }
    });

    for line in io::stdin().lock().lines() {
        let line = line?;
        let mut listeners = listeners.lock().unwrap_or_else(PoisonError::into_inner);
        listeners.retain_mut(|bridge| writeln!(bridge, "{line}").is_ok());
        if listeners.is_empty() {
            println!("(no one is listening)");
        }
    }
    fs::remove_file(socket)
}

/// Answers one connection from the bridge.
fn answer(stream: UnixStream, listeners: &Mutex<Vec<UnixStream>>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut first = String::new();
    if BufReader::new(read_half).read_line(&mut first).is_err() {
        return;
    }
    let first = first.trim_end_matches('\n');
    if first == "LISTEN" {
        listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(stream);
    } else if let Some(text) = first.strip_prefix("SEND ") {
        println!("them: {text}");
        let _ = (&stream).write_all(b"ACK\n");
    }
}
