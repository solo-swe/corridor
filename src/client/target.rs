//! Where a client connects.

use std::path::PathBuf;

/// The machine a client connects to, and how it is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target(pub(super) Reach);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reach {
    Local { home: PathBuf },
    Ssh { destination: String },
}

impl Target {
    /// A machine over plain SSH, through the system's `ssh`: `destination` as `ssh` takes it (`build-box`,
    /// `me@build-box`, or an alias from `~/.ssh/config`, with all its settings). Logging in is the user's keys and
    /// agent; an unknown host key needs the user's confirmation ([`Error::HostKeyUnknown`](crate::Error)).
    pub fn ssh(destination: impl Into<String>) -> Self {
        Self(Reach::Ssh {
            destination: destination.into(),
        })
    }

    /// This machine, with no SSH: the host program runs as a child process, through `sh -c` as `sshd` would run it,
    /// with `home` as its home folder and no environment but `PATH`. For tests, and for an app's own machine.
    pub fn local(home: impl Into<PathBuf>) -> Self {
        Self(Reach::Local { home: home.into() })
    }
}
