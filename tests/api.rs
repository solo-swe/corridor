//! The public API's promises that the compiler checks: what an app may move between threads and share. From 1.0, losing
//! one is a breaking change, so this file fails to build first.

use corridor::remote::{ByteSink, Ctx, EventSink, SendError};
use corridor::{
    BuildSource, ByteStream, Client, Endpoint, Error, Fix, HostInfo, LinkLoss, Protocol,
    RemoteError, State, Subscription, Target, Update, Versions,
};

struct Notes;

impl Protocol for Notes {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 1;
    const ENDPOINT: Endpoint = Endpoint::unix("~/notes.sock");
    type Call = String;
    type Reply = String;
    type Subscribe = String;
    type Event = String;
}

fn send_and_sync<T: Send + Sync>() {}
fn send<T: Send>() {}

#[test]
fn what_an_app_shares_between_tasks_is_send_and_sync() {
    send_and_sync::<Client<Notes>>();
    send_and_sync::<Target>();
    send_and_sync::<State>();
    send_and_sync::<Error>();
    send_and_sync::<LinkLoss>();
    send_and_sync::<BuildSource>();
    send_and_sync::<HostInfo>();
    send_and_sync::<Endpoint>();
    send_and_sync::<Fix>();
    send_and_sync::<Versions>();
    send_and_sync::<RemoteError>();
    send_and_sync::<Update<String>>();
    send_and_sync::<Ctx>();
    send_and_sync::<SendError>();
    send_and_sync::<EventSink<String>>();
    #[cfg(feature = "direct-ssh")]
    {
        send_and_sync::<corridor::DirectTarget>();
        send_and_sync::<corridor::SshKey>();
        send_and_sync::<corridor::SshKeyError>();
    }
}

#[test]
fn a_stream_moves_to_the_task_that_reads_it() {
    send::<Subscription<String>>();
    send::<ByteStream>();
    send::<ByteSink>();
}

#[test]
fn the_errors_are_std_errors() {
    fn std_error<T: std::error::Error + Send + Sync + 'static>() {}
    std_error::<Error>();
    std_error::<RemoteError>();
    std_error::<SendError>();
    #[cfg(feature = "direct-ssh")]
    std_error::<corridor::SshKeyError>();
}
