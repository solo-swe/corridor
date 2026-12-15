//! The Android chat example's Rust half: the chat's client over corridor's own SSH client (`Target::direct`), with the
//! first connection's steps of `chat-direct`, behind a small API the app's Kotlin calls through JNI (the class
//! `com.example.corridorchat.Native`). The other side is the desktop chat's `chat serve`, unchanged.
//!
//! The app starts a session with [`start`](Java_com_example_corridorchat_Native_start) and then asks for what
//! happened with [`nextEvent`](Java_com_example_corridorchat_Native_nextEvent), one line at a time: its kind, a tab,
//! then its text.
//!
//! | kind | text | the app |
//! |---|---|---|
//! | `key` | the command that adds this app's key on the host | shows it, with a button that copies it |
//! | `hostkey` | the host key's fingerprint | asks the user to confirm it, then calls `trust` |
//! | `password` | the host's refusal | asks for a password, then starts again with it |
//! | `approve` | a URL | shows a button that opens it in the browser |
//! | `state` | the connection's state | shows it |
//! | `them` | the other side's message | shows it |
//! | `ack` | a sent message's round trip, in milliseconds | marks it sent |
//! | `note` | anything else worth a line | shows it |

#[path = "../../../chat/link.rs"]
#[allow(
    dead_code,
    reason = "shared with the chat examples, which name any chat protocol with its `Chat` trait"
)]
mod link;

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use corridor::{BuildSource, Client, Error, SshKey, State, Target, Update};
use jni::EnvUnowned;
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong};
use tokio::sync::mpsc;

use crate::link::{Call, ListenRequest};

/// The chat, its remote side on `chat serve`'s Unix socket, as the desktop's `chat` reaches it.
pub struct ChatDirect;

impl corridor::Protocol for ChatDirect {
    const NAME: &'static str = link::NAME;
    const VERSION: u32 = link::VERSION;
    const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/.local/share/chat/chat.sock");
    type Call = Call;
    type Reply = ();
    type Subscribe = ListenRequest;
    type Event = String;
}

/// What the app hasn't heard yet, oldest first.
static EVENTS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// Wakes the app's call waiting for an event.
static HEARD: Condvar = Condvar::new();

/// The session running, if any.
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// A connection and its chat, on a runtime of its own.
struct Session {
    runtime: tokio::runtime::Runtime,
    commands: mpsc::UnboundedSender<Command>,
}

/// What the app asks of a session.
enum Command {
    Trust(String),
    Send(String),
    Retry,
}

/// Where the app connects, and how.
struct Login {
    /// The app's private folder: its key, and corridor's known-hosts file.
    folder: PathBuf,
    host: String,
    user: String,
    port: u16,
    password: Option<zeroize::Zeroizing<String>>,
}

/// Tells the app `text`, as an event of `kind`.
fn tell(kind: &str, text: &str) {
    events().push_back(format!("{kind}\t{text}"));
    HEARD.notify_all();
}

fn events() -> std::sync::MutexGuard<'static, VecDeque<String>> {
    EVENTS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the session running, if any, and starts one for `login`.
fn start(login: Login) {
    stop();
    events().clear();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tell("note", &format!("no runtime: {error}"));
            return;
        }
    };
    let (commands, received) = mpsc::unbounded_channel();
    runtime.spawn(async move {
        if let Err(error) = run(login, received).await {
            tell("state", &format!("failed: {error}"));
        }
    });
    *session() = Some(Session { runtime, commands });
}

/// Ends the session running, if any: its connection and its tasks, without waiting for them.
fn stop() {
    if let Some(session) = session().take() {
        session.runtime.shutdown_background();
    }
}

/// Hands `command` to the session running; with none, it is dropped.
fn ask(command: Command) {
    if let Some(session) = &*session() {
        let _ = session.commands.send(command);
    }
}

/// The next event, waiting up to `timeout` for one.
fn next_event(timeout: Duration) -> Option<String> {
    let events = events();
    let (mut events, _) = HEARD
        .wait_timeout_while(events, timeout, |events| events.is_empty())
        .unwrap_or_else(PoisonError::into_inner);
    events.pop_front()
}

/// Connects and chats until the app ends the session.
async fn run(login: Login, mut commands: mpsc::UnboundedReceiver<Command>) -> io::Result<()> {
    tell("key", &keep_key(&login.folder)?);
    let mut target = Target::direct(&login.host, &login.user, &login.folder)
        .port(login.port)
        .key(read_key(&login.folder)?);
    let mut shown = Shown {
        last: String::new(),
        password_given: login.password.is_some(),
    };
    if let Some(password) = &login.password {
        target = target.password(password.as_str());
    }
    let client = Arc::new(Client::<ChatDirect>::connect(target).map_err(io::Error::other)?);
    tokio::spawn(listen(Arc::clone(&client)));
    let mut states = client.state();
    shown.show(&states.borrow_and_update());
    loop {
        tokio::select! {
            changed = states.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                shown.show(&states.borrow_and_update());
            }
            command = commands.recv() => match command {
                None => {
                    client.close().await;
                    return Ok(());
                }
                Some(Command::Trust(fingerprint)) => client.trust_host_key(&fingerprint).await?,
                Some(Command::Send(text)) => {
                    tokio::spawn(send(Arc::clone(&client), text));
                }
                // Only a connection waiting out its backoff: a failure waits for the user, who may be away
                // reading their password.
                Some(Command::Retry) => {
                    if matches!(*states.borrow(), State::Reconnecting { .. }) {
                        client.retry();
                    }
                }
            },
        }
    }
}

/// What the app was told of the connection: a state line that reads the same as the last isn't told again (an
/// install's progress changes the state far more often than its tenths).
struct Shown {
    /// The last state line told.
    last: String,
    password_given: bool,
}

impl Shown {
    /// Tells the app the connection's state, and the step it asks of the user, if any.
    fn show(&mut self, state: &State) {
        let line = match state {
            State::Failed(Error::HostKeyUnknown { fingerprint }) => {
                self.line("the host's key isn't known yet: check its fingerprint");
                return tell("hostkey", fingerprint);
            }
            State::Failed(Error::AuthFailed { reason })
                if !self.password_given && reason.contains("password") =>
            {
                // It may come from a retry long after the user's tap: the status says why a dialog opens.
                self.line("the host didn't take this app's key: it asks for a password");
                return tell("password", reason);
            }
            State::AwaitingApproval { url } => {
                self.line("the login waits for approval in the browser");
                return tell("approve", url);
            }
            State::Connecting => "connecting".to_owned(),
            State::Installing {
                from: BuildSource::DownloadedByRemote,
                ..
            } => "the host is downloading the bridge".to_owned(),
            State::Installing { sent, total, .. } => {
                let tenth = sent.saturating_mul(10) / (*total).max(1);
                format!("installing the bridge: {}%", tenth * 10)
            }
            State::WaitingForRemoteSide => "waiting for the chat on the host".to_owned(),
            State::Connected(host) => format!(
                "connected to {}@{} ({} {})",
                host.user, host.hostname, host.os, host.cpu
            ),
            State::Reconnecting { attempt, why, .. } => {
                format!("not connected ({why}); reconnecting (attempt {attempt})")
            }
            State::Offline => "offline".to_owned(),
            State::Failed(error) => format!("failed: {error}"),
        };
        self.line(&line);
    }

    /// Tells the app `line` as the state, unless it was the last one told.
    fn line(&mut self, line: &str) {
        if self.last != line {
            line.clone_into(&mut self.last);
            tell("state", line);
        }
    }
}

/// Sends a message, and tells the app its round trip once the other side's ACK comes.
async fn send(client: Arc<Client<ChatDirect>>, text: String) {
    let started = Instant::now();
    match client.call(Call::Send(text)).await {
        Ok(()) => tell("ack", &started.elapsed().as_millis().to_string()),
        Err(error) => tell("note", &format!("not sent: {error}")),
    }
}

/// Tells the app the other side's messages, subscribing again whenever the subscription ends.
async fn listen(client: Arc<Client<ChatDirect>>) {
    let mut last_error = String::new();
    loop {
        let error = match client.subscribe(ListenRequest) {
            Ok(mut messages) => loop {
                match messages.next().await {
                    Some(Ok(Update::Event(text))) => tell("them", &text),
                    Some(Ok(Update::Resubscribed)) => {
                        tell("note", "reconnected; messages may have been missed");
                    }
                    Some(Err(error)) => break error.to_string(),
                    None => break "the subscription ended".to_owned(),
                }
            },
            Err(error) => error.to_string(),
        };
        if error != last_error {
            tell("note", &format!("not listening: {error}"));
            last_error = error;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// The key's file in `folder`.
fn key_file(folder: &Path) -> PathBuf {
    folder.join("key")
}

/// Makes this app's key on its first run, in `folder` as `key` (mode 0600): the example's stand-in for the
/// platform's keystore. Gives the command that adds it on the host.
fn keep_key(folder: &Path) -> io::Result<String> {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::OpenOptionsExt;

    let file = key_file(folder);
    if !file.exists() {
        fs::create_dir_all(folder)?;
        let key = SshKey::generate().map_err(io::Error::other)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)?
            .write_all(key.to_openssh().as_bytes())?;
    }
    read_key(folder)?
        .authorized_keys_command("chat-android")
        .map_err(io::Error::other)
}

/// Reads this app's key back.
fn read_key(folder: &Path) -> io::Result<SshKey> {
    let text = zeroize::Zeroizing::new(std::fs::read_to_string(key_file(folder))?);
    SshKey::from_openssh(&text, None).map_err(io::Error::other)
}

/// `Native.start(folder, host, user, port, password)`: connects, ending the session running if any. `password` may be
/// `null`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_start<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    folder: JString<'caller>,
    host: JString<'caller>,
    user: JString<'caller>,
    port: jint,
    password: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let password = if password.is_null() {
            None
        } else {
            Some(zeroize::Zeroizing::new(password.try_to_string(env)?))
        };
        start(Login {
            folder: PathBuf::from(folder.try_to_string(env)?),
            host: host.try_to_string(env)?,
            user: user.try_to_string(env)?,
            port: u16::try_from(port).unwrap_or(22),
            password,
        });
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

/// `Native.trust(fingerprint)`: the user confirmed the host key with this fingerprint.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_trust<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    fingerprint: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        ask(Command::Trust(fingerprint.try_to_string(env)?));
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

/// `Native.send(text)`: sends a message to the other side.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_send<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    text: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        ask(Command::Send(text.try_to_string(env)?));
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

/// `Native.retry()`: a connection waiting to reconnect tries now, without waiting out its backoff: for when the app
/// comes back on screen or the network comes back. Any other state is left as it is.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_retry<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    ask(Command::Retry);
}

/// `Native.stop()`: ends the session.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_stop<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    stop();
}

/// `Native.nextEvent(timeoutMs)`: the next event, or `null` when none came within `timeoutMs`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_example_corridorchat_Native_nextEvent<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    timeout_ms: jlong,
) -> JString<'caller> {
    env.with_env(|env| -> jni::errors::Result<JString<'caller>> {
        let timeout = Duration::from_millis(u64::try_from(timeout_ms).unwrap_or(0));
        match next_event(timeout) {
            Some(event) => JString::from_str(env, event),
            None => Ok(JString::default()),
        }
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
