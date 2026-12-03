//! Helpers for the crate's tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A folder of its own under the system's temporary folder, deleted when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "corridor-{prefix}-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The command that runs this test binary as corridor's bridge, with `mode` as its argument (the process tests'
/// `bridge`). libtest prints a line or two first, as a login shell's motd would.
#[cfg(unix)]
pub(crate) fn bridge_command(mode: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap();
    assert!(!exe.contains('\''), "the test binary's path has a quote");
    format!(
        "CORRIDOR_TEST_HOST='{mode}' exec '{exe}' bridge::process::tests::bridge --exact --ignored --nocapture --test-threads=1"
    )
}

/// Serves the test protocol at `home/notes.sock` in this process, as the app's remote side would, until the runtime
/// ends.
#[cfg(unix)]
pub(crate) fn serve_endpoint(home: &Path) {
    use crate::remote::testing::{Handler, Notes};

    let listener = tokio::net::UnixListener::bind(home.join("notes.sock")).unwrap();
    tokio::spawn(crate::remote::serve::<Notes, _>(
        listener,
        Handler::default(),
    ));
}
