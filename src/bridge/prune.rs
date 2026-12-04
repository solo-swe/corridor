//! Keeping the install folder small: each start marks the bridge's own file as used, and all but the [`KEEP`] most
//! recently used versions are deleted (the design's §6.3). Only in the install folder: a bridge run from anywhere else
//! deletes nothing.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::names::Version;

/// How many versions stay.
pub(crate) const KEEP: usize = 3;

/// The start of each installed bridge's file name: `bridge-<version>`.
pub(crate) const PREFIX: &str = "bridge-";

/// The install folder, shared by every app on the machine: `$XDG_DATA_HOME/corridor/`, or
/// `~/.local/share/corridor/`. `XDG_DATA_HOME` counts only when it is an absolute path, as its specification says.
pub(crate) fn install_dir(
    xdg_data_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let data = match xdg_data_home.map(PathBuf::from) {
        Some(xdg) if xdg.is_absolute() => xdg,
        _ => PathBuf::from(home.filter(|home| !home.is_empty())?)
            .join(".local")
            .join("share"),
    };
    Some(data.join("corridor"))
}

/// At start: if `exe` is in `install_dir`, marks it as used and prunes the folder; returns what was deleted.
pub(crate) fn at_start(exe: &Path, install_dir: Option<&Path>) -> io::Result<Vec<PathBuf>> {
    let (Some(dir), Some(exe_dir)) = (install_dir, exe.parent()) else {
        return Ok(Vec::new());
    };
    let (Ok(dir), Ok(exe_dir)) = (dir.canonicalize(), exe_dir.canonicalize()) else {
        return Ok(Vec::new());
    };
    if dir != exe_dir {
        return Ok(Vec::new());
    }
    File::open(exe)?.set_modified(SystemTime::now())?;
    prune(&dir, exe, KEEP)
}

/// Deletes all but the `keep` most recently used `bridge-<version>` files in `dir`, never `current`. Leaves alone
/// anything else: `.part` files, other names, folders and links.
pub(crate) fn prune(dir: &Path, current: &Path, keep: usize) -> io::Result<Vec<PathBuf>> {
    let current = current.file_name();
    let mut versions = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(version) = name.to_str().and_then(|name| name.strip_prefix(PREFIX)) else {
            continue;
        };
        let metadata = entry.metadata()?;
        let is_part = Path::new(version)
            .extension()
            .is_some_and(|extension| extension == "part");
        if is_part || Version::new(version).is_err() || !metadata.file_type().is_file() {
            continue;
        }
        let is_current = Some(name.as_os_str()) == current;
        versions.push((is_current, metadata.modified()?, entry.path()));
    }
    versions.sort_by_key(|(is_current, used, _)| std::cmp::Reverse((*is_current, *used)));
    let mut removed = Vec::new();
    for (_, _, path) in versions.into_iter().skip(keep) {
        fs::remove_file(&path)?;
        tracing::debug!(path = %path.display(), "old version deleted");
        removed.push(path);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::testing::TempDir;

    /// A file in `dir` whose modified time is `age` seconds ago.
    fn file(dir: &TempDir, name: &str, age: u64) -> PathBuf {
        let path = dir.path().join(name);
        let file = File::create(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age))
            .unwrap();
        path
    }

    fn names(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    // The bridge runs on Unix remotes only: Unix paths here, and in the test of `at_start` below, a file's modified
    // time set through a handle opened to read (which Windows refuses; Unix, where the running bridge can't be
    // opened to write, allows).
    #[cfg(unix)]
    #[test]
    fn the_install_dir_follows_xdg_data_home_when_absolute() {
        let dir = |xdg: Option<&str>, home: Option<&str>| {
            install_dir(xdg.map(Into::into), home.map(Into::into))
        };
        assert_eq!(
            dir(Some("/data"), Some("/home/me")),
            Some(PathBuf::from("/data/corridor"))
        );
        assert_eq!(
            dir(None, Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/corridor"))
        );
        assert_eq!(
            dir(Some("relative"), Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/corridor"))
        );
        assert_eq!(
            dir(Some(""), Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/corridor"))
        );
        assert_eq!(dir(None, None), None);
        assert_eq!(dir(None, Some("")), None);
    }

    #[test]
    fn with_no_other_version_nothing_is_deleted() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-0.4.0", 0);
        assert_eq!(
            prune(dir.path(), &current, KEEP).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(names(&dir), ["bridge-0.4.0"]);
    }

    #[test]
    fn with_3_versions_nothing_is_deleted() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-0.4.0", 0);
        file(&dir, "bridge-0.3.0", 10);
        file(&dir, "bridge-0.2.0", 20);
        assert_eq!(prune(dir.path(), &current, KEEP).unwrap().len(), 0);
        assert_eq!(names(&dir).len(), 3);
    }

    #[test]
    fn with_5_versions_the_2_least_recently_used_are_deleted() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-1.0.0", 50);
        file(&dir, "bridge-2.0.0", 10);
        file(&dir, "bridge-1.9.0", 20);
        file(&dir, "bridge-1.8.0", 30);
        file(&dir, "bridge-1.7.0", 40);
        let mut removed = prune(dir.path(), &current, KEEP).unwrap();
        removed.sort();
        assert_eq!(
            removed,
            [
                dir.path().join("bridge-1.7.0"),
                dir.path().join("bridge-1.8.0")
            ]
        );
        assert_eq!(
            names(&dir),
            ["bridge-1.0.0", "bridge-1.9.0", "bridge-2.0.0"]
        );
    }

    #[test]
    fn only_bridge_versions_are_counted_or_deleted() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-0.4.0", 0);
        for (n, name) in [
            "bridge-0.5.0.part",
            "bridges-1.0.0",
            "notes-1.0.0",
            "bridge-Bad",
            "bridge-",
            "bridge",
            "known_hosts",
        ]
        .iter()
        .enumerate()
        {
            file(&dir, name, 100 + u64::try_from(n).unwrap());
        }
        fs::create_dir(dir.path().join("bridge-0.1.0")).unwrap();
        file(&dir, "bridge-0.3.0", 10);
        file(&dir, "bridge-0.2.0", 20);
        assert_eq!(prune(dir.path(), &current, KEEP).unwrap().len(), 0);
        assert_eq!(names(&dir).len(), 11);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_left_alone() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-0.4.0", 0);
        file(&dir, "bridge-0.3.0", 10);
        file(&dir, "bridge-0.2.0", 20);
        std::os::unix::fs::symlink(&current, dir.path().join("bridge-0.1.0")).unwrap();
        assert_eq!(prune(dir.path(), &current, KEEP).unwrap().len(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn at_start_marks_the_bridge_used_and_prunes_its_install_dir() {
        let dir = TempDir::new("prune");
        let current = file(&dir, "bridge-1.0.0", 100);
        for (name, age) in [
            ("bridge-2.0.0", 10),
            ("bridge-1.9.0", 20),
            ("bridge-1.8.0", 30),
        ] {
            file(&dir, name, age);
        }
        let removed = at_start(&current, Some(dir.path())).unwrap();
        assert_eq!(removed.len(), 1);
        assert!(removed[0].ends_with("bridge-1.8.0"));
        let used = fs::metadata(&current).unwrap().modified().unwrap();
        assert!(SystemTime::now().duration_since(used).unwrap() < Duration::from_secs(60));
    }

    #[test]
    fn at_start_outside_the_install_dir_deletes_nothing() {
        let (install, elsewhere) = (TempDir::new("prune"), TempDir::new("prune"));
        let current = file(&elsewhere, "corridor-bridge", 0);
        for name in ["bridge-1", "bridge-2", "bridge-3", "bridge-4"] {
            file(&elsewhere, name, 10);
        }
        assert_eq!(at_start(&current, Some(install.path())).unwrap().len(), 0);
        assert_eq!(at_start(&current, None).unwrap().len(), 0);
        assert_eq!(
            at_start(&current, Some(&elsewhere.path().join("missing")))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(names(&elsewhere).len(), 5);
    }
}
