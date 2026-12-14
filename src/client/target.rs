//! Where a client connects.

use std::fmt;
use std::path::PathBuf;
#[cfg(feature = "direct-ssh")]
use std::sync::Arc;

#[cfg(feature = "direct-ssh")]
use zeroize::Zeroizing;

use crate::bridge::library::Opener;
#[cfg(feature = "direct-ssh")]
use crate::transport::direct::SshKey;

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
    #[cfg(feature = "direct-ssh")]
    Direct(DirectTarget),
}

/// A machine reached by corridor's own SSH client ([`Target::direct`]): a host, a user and a port, the app's key and
/// password when it has them, and a host key fingerprint pinned in advance. It converts into a [`Target`].
///
/// Its [`Debug`] shows the key's fingerprint and never the password.
#[cfg(feature = "direct-ssh")]
#[derive(Clone)]
pub struct DirectTarget {
    pub(crate) host: String,
    pub(crate) user: String,
    pub(crate) folder: PathBuf,
    pub(crate) port: u16,
    pub(crate) key: Option<Arc<SshKey>>,
    pub(crate) password: Option<Arc<Zeroizing<String>>>,
    pub(crate) host_key: Option<String>,
}

#[cfg(feature = "direct-ssh")]
impl DirectTarget {
    /// The port the host's SSH server listens on: 22 unless given.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// The app's key, offered when the server takes `publickey`.
    #[must_use]
    pub fn key(mut self, key: SshKey) -> Self {
        self.key = Some(Arc::new(key));
        self
    }

    /// The user's password, offered when the server takes `password`. corridor keeps it in memory only, while a
    /// client that uses it lives, and wipes it when the last one is dropped.
    #[must_use]
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(Arc::new(Zeroizing::new(password.into())));
        self
    }

    /// The host key's SHA256 fingerprint (`SHA256:…`, as `ssh-keygen -l` prints it), known in advance: a key with
    /// that fingerprint is written to corridor's known-hosts file with no question, and any other is
    /// [`Error::HostKeyChanged`](crate::Error::HostKeyChanged).
    #[must_use]
    pub fn host_key(mut self, fingerprint: impl Into<String>) -> Self {
        self.host_key = Some(fingerprint.into());
        self
    }
}

#[cfg(feature = "direct-ssh")]
impl From<DirectTarget> for Target {
    fn from(target: DirectTarget) -> Self {
        Self(Reach::Direct(target))
    }
}

#[cfg(feature = "direct-ssh")]
impl fmt::Debug for DirectTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectTarget")
            .field("host", &self.host)
            .field("user", &self.user)
            .field("folder", &self.folder)
            .field("port", &self.port)
            .field("key", &self.key.as_ref().map(|key| key.fingerprint()))
            .field("password", &self.password.as_ref().map(|_| "…"))
            .field("host_key", &self.host_key)
            .finish()
    }
}

/// Two direct targets are the same when they reach the same machine with the same key, password and pin.
#[cfg(feature = "direct-ssh")]
impl PartialEq for DirectTarget {
    fn eq(&self, other: &Self) -> bool {
        self.host == other.host
            && self.user == other.user
            && self.folder == other.folder
            && self.port == other.port
            && self.key.as_ref().map(|key| key.fingerprint())
                == other.key.as_ref().map(|key| key.fingerprint())
            && self.password.as_deref().map(|password| password.as_str())
                == other.password.as_deref().map(|password| password.as_str())
            && self.host_key == other.host_key
    }
}

#[cfg(feature = "direct-ssh")]
impl Eq for DirectTarget {}

impl Target {
    /// A machine over plain SSH, through the system's `ssh`: `destination` as `ssh` takes it (`build-box`,
    /// `me@build-box`, or an alias from `~/.ssh/config`, with all its settings). Logging in is the user's keys and
    /// agent; an unknown host key needs the user's confirmation ([`Error::HostKeyUnknown`](crate::Error)).
    ///
    /// A port other than 22 is part of the destination: an `ssh://` URI (`ssh://me@build-box:2222`, OpenSSH 7.7 and
    /// later) or a `Port` in the alias's settings. There is no port parameter, which would override the user's
    /// config.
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

    /// A machine reached by corridor's own SSH client, in the app's process, for a client with no `ssh` to run (a
    /// phone): `host` (a name or an address) on port 22, logged in as `user`. corridor reads no `~/.ssh` and no agent;
    /// it keeps the host keys it pins in `<folder>/corridor/known_hosts`, `folder` being one the app owns.
    ///
    /// Logging in tries `none` (a Tailscale SSH server lets the user in on the tailnet's word), then the app's
    /// [`key`](DirectTarget::key), then its [`password`](DirectTarget::password), each only when the server offers
    /// it. An unknown host key needs the user's confirmation ([`Error::HostKeyUnknown`](crate::Error)), unless the
    /// app pinned its fingerprint in advance ([`host_key`](DirectTarget::host_key)).
    #[cfg(feature = "direct-ssh")]
    pub fn direct(
        host: impl Into<String>,
        user: impl Into<String>,
        folder: impl Into<PathBuf>,
    ) -> DirectTarget {
        DirectTarget {
            host: host.into(),
            user: user.into(),
            folder: folder.into(),
            port: 22,
            key: None,
            password: None,
            host_key: None,
        }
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
