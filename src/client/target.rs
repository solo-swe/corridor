//! Where a client connects.

use std::fmt;
use std::path::PathBuf;

use crate::bridge::library::Opener;

/// The machine a client connects to, and how it is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target(pub(super) Reach);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reach {
    Local {
        home: PathBuf,
    },
    Ssh {
        destination: String,
    },
    /// This machine through a bridge in this process (`__private::in_memory_target`).
    InMemory {
        home: PathBuf,
        opener: Option<LibraryOpener>,
    },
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

    /// This machine, with no SSH: the bridge runs as a child process, through `sh -c` as `sshd` would run it,
    /// with `home` as its home folder and no environment but `PATH`. For tests, and for an app's own machine.
    pub fn local(home: impl Into<PathBuf>) -> Self {
        Self(Reach::Local { home: home.into() })
    }
}

/// This machine through a bridge in this process, which loads library endpoints with `opener`.
pub(crate) fn in_memory_target(home: PathBuf, opener: Option<Opener>) -> Target {
    Target(Reach::InMemory {
        home,
        opener: opener.map(LibraryOpener),
    })
}

/// A library loader, compared by address.
#[derive(Clone, Copy)]
pub(super) struct LibraryOpener(pub(super) Opener);

impl fmt::Debug for LibraryOpener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LibraryOpener")
    }
}

impl PartialEq for LibraryOpener {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl Eq for LibraryOpener {}
