//! Direct SSH (the design's §4.5): an SSH client in the app's process, for a client with no `ssh` to run, such as a
//! phone. Behind the `direct-ssh` feature.

mod key;

pub use key::{SshKey, SshKeyError};
