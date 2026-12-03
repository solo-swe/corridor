//! A library endpoint for the bridge program's tests: an imaginary protocol's handler, exported with
//! `corridor::remote::export!`. With the feature `wrong-abi`, it exports only an ABI version the bridge doesn't speak.
//!
//! The bridge's tests build it with a nested `cargo build`; the protocol's types are written again there, as a
//! client of another crate would.

#[cfg(not(feature = "wrong-abi"))]
mod exported {
    use corridor::remote::{ByteSink, Ctx, EventSink, Handle};
    use corridor::{Endpoint, Protocol, RemoteError};
    use serde::{Deserialize, Serialize};

    /// The test protocol.
    pub struct TestLink;

    impl Protocol for TestLink {
        const NAME: &'static str = "library-test";
        const VERSION: u32 = 1;
        const ENDPOINT: Endpoint = Endpoint::library("~/lib/libtest.so");
        type Call = Call;
        type Reply = String;
        type Subscribe = Watch;
        type Event = u32;
    }

    #[derive(Serialize, Deserialize)]
    pub enum Call {
        Echo(String),
        Fail,
        Panic,
        Bytes(usize),
    }

    #[derive(Serialize, Deserialize)]
    pub enum Watch {
        Count(u32),
        Forever,
    }

    pub struct Handler;

    impl Handle<TestLink> for Handler {
        #[allow(
            clippy::unused_async_trait_impl,
            reason = "written as an app writes a handler"
        )]
        async fn call(&self, call: Call, _ctx: &Ctx) -> Result<String, RemoteError> {
            match call {
                Call::Echo(text) => Ok(text),
                Call::Fail => Err(RemoteError::new("refused", "the library says no")),
                Call::Panic => panic!("a bug in the library"),
                Call::Bytes(_) => Err(RemoteError::new("not_a_call", "ask for bytes")),
            }
        }

        async fn subscribe(
            &self,
            watch: Watch,
            events: EventSink<u32>,
            _ctx: &Ctx,
        ) -> Result<(), RemoteError> {
            let send = async |event| {
                events
                    .send(event)
                    .await
                    .map_err(|error| RemoteError::new("send", error.to_string()))
            };
            match watch {
                Watch::Count(n) => {
                    for event in 0..n {
                        send(event).await?;
                    }
                    Ok(())
                }
                Watch::Forever => {
                    send(0).await?;
                    std::future::pending().await
                }
            }
        }

        async fn bytes(
            &self,
            call: Call,
            mut out: ByteSink,
            _ctx: &Ctx,
        ) -> Result<(), RemoteError> {
            let Call::Bytes(len) = call else {
                return Err(RemoteError::new("not_bytes", "ask for Bytes"));
            };
            let data: Vec<u8> = (0..len)
                .map(|n| u8::try_from(n % 251).expect("below 251"))
                .collect();
            out.write(&data)
                .await
                .map_err(|error| RemoteError::new("send", error.to_string()))
        }
    }

    corridor::remote::export!(TestLink, Handler);
}

/// The ABI version a library built for another version of corridor's ABI answers.
#[cfg(feature = "wrong-abi")]
#[allow(unsafe_code, reason = "a C function the bridge looks up by name")]
#[unsafe(no_mangle)]
extern "C" fn corridor_abi_version() -> u32 {
    99
}
