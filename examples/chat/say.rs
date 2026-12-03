//! `say`: the person on the remote, for the endpoints that keep no process running (a command, a library). It prints
//! what the client sends, from the inbox, and appends what the person types to the outbox, which the client's
//! subscription follows.

use std::io;
use std::path::Path;
use std::process::ExitCode;

use tokio::io::{AsyncBufReadExt, BufReader};

use crate::files::{self, Follower};

pub fn run(home: &Path) -> ExitCode {
    let said = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .and_then(|runtime| runtime.block_on(say(home)));
    match said {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chat say: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn say(home: &Path) -> io::Result<()> {
    let mut inbox = Follower::new(&files::inbox(home))?;
    let outbox = files::outbox(home);
    println!(
        "chatting through {}; type to send, Ctrl-D to stop",
        outbox.parent().unwrap_or(home).display()
    );
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) => files::append(&outbox, &line)?,
                None => return Ok(()),
            },
            message = inbox.next() => println!("them: {}", message?),
        }
    }
}
