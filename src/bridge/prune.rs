//! Keeping the install folder small: each start marks the program's own file as used, and all but the
//! [`KEEP`] most recently used versions are deleted (the design's §6.3). Only in the install folder: a program run
//! from anywhere else deletes nothing.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::names::{AppName, Version};

/// How many versions stay.
pub(crate) const KEEP: usize = 3;

/// The install folder: `$XDG_DATA_HOME/<app>/corridor/`, or `~/.local/share/<app>/corridor/`. `XDG_DATA_HOME` counts
/// only when it is an absolute path, as its specification says.
pub(crate) fn install_dir(
    app: &AppName,
    xdg_data_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let data = match xdg_data_home.map(PathBuf::from) {
        Some(xdg) if xdg.is_absolute() => xdg,
        _ => PathBuf::from(home.filter(|home| !home.is_empty())?)
            .join(".local")
            .join("share"),
    };
    Some(data.join(app.as_str()).join("corridor"))
}

/// At start: if `exe` is in `install_dir`, marks it as used and prunes the folder; returns what was deleted.
pub(crate) fn at_start(
    app: &AppName,
    exe: &Path,
    install_dir: Option<&Path>,
) -> io::Result<Vec<PathBuf>> {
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
    prune(&dir, app, exe, KEEP)
}

/// Deletes all but the `keep` most recently used `<app>-<version>` files in `dir`, never `current`. Leaves alone
/// anything else: `.part` files, other names, folders and links.
pub(crate) fn prune(
    dir: &Path,
    app: &AppName,
    current: &Path,
    keep: usize,
) -> io::Result<Vec<PathBuf>> {
    let prefix = format!("{app}-");
    let current = current.file_name();
    let mut versions = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(version) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) else {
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    /// A fresh folder under the system's temporary folder, deleted on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "corridor-prune-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// A file whose modified time is `age` seconds ago.
        fn file(&self, name: &str, age: u64) -> PathBuf {
            let path = self.0.join(name);
            let file = File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
            path
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn notes() -> AppName {
        AppName::new("notes").unwrap()
    }

    #[test]
    fn the_install_dir_follows_xdg_data_home_when_absolute() {
        let dir = |xdg: Option<&str>, home: Option<&str>| {
            install_dir(&notes(), xdg.map(Into::into), home.map(Into::into))
        };
        assert_eq!(
            dir(Some("/data"), Some("/home/me")),
            Some(PathBuf::from("/data/notes/corridor"))
        );
        assert_eq!(
            dir(None, Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/notes/corridor"))
        );
        assert_eq!(
            dir(Some("relative"), Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/notes/corridor"))
        );
        assert_eq!(
            dir(Some(""), Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/share/notes/corridor"))
        );
        assert_eq!(dir(None, None), None);
        assert_eq!(dir(None, Some("")), None);
    }

    #[test]
    fn with_no_other_version_nothing_is_deleted() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.4.0", 0);
        assert_eq!(
            prune(&dir.0, &notes(), &current, KEEP).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(dir.names(), ["notes-1.4.0"]);
    }

    #[test]
    fn with_3_versions_nothing_is_deleted() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.4.0", 0);
        dir.file("notes-1.3.0", 10);
        dir.file("notes-1.2.0", 20);
        assert_eq!(prune(&dir.0, &notes(), &current, KEEP).unwrap().len(), 0);
        assert_eq!(dir.names().len(), 3);
    }

    #[test]
    fn with_5_versions_the_2_least_recently_used_are_deleted() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.0.0", 50);
        dir.file("notes-2.0.0", 10);
        dir.file("notes-1.9.0", 20);
        dir.file("notes-1.8.0", 30);
        dir.file("notes-1.7.0", 40);
        let mut removed = prune(&dir.0, &notes(), &current, KEEP).unwrap();
        removed.sort();
        assert_eq!(
            removed,
            [dir.0.join("notes-1.7.0"), dir.0.join("notes-1.8.0")]
        );
        assert_eq!(dir.names(), ["notes-1.0.0", "notes-1.9.0", "notes-2.0.0"]);
    }

    #[test]
    fn only_this_apps_versions_are_counted_or_deleted() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.4.0", 0);
        for (n, name) in [
            "notes-1.5.0.part",
            "notes2-1.0.0",
            "todo-1.0.0",
            "notes-Bad",
            "notes-",
            "notes",
            "README",
        ]
        .iter()
        .enumerate()
        {
            dir.file(name, 100 + u64::try_from(n).unwrap());
        }
        fs::create_dir(dir.0.join("notes-0.1.0")).unwrap();
        dir.file("notes-1.3.0", 10);
        dir.file("notes-1.2.0", 20);
        assert_eq!(prune(&dir.0, &notes(), &current, KEEP).unwrap().len(), 0);
        assert_eq!(dir.names().len(), 11);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_left_alone() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.4.0", 0);
        dir.file("notes-1.3.0", 10);
        dir.file("notes-1.2.0", 20);
        std::os::unix::fs::symlink(&current, dir.0.join("notes-1.1.0")).unwrap();
        assert_eq!(prune(&dir.0, &notes(), &current, KEEP).unwrap().len(), 0);
    }

    #[test]
    fn at_start_marks_the_program_used_and_prunes_its_install_dir() {
        let dir = TempDir::new();
        let current = dir.file("notes-1.0.0", 100);
        for (name, age) in [
            ("notes-2.0.0", 10),
            ("notes-1.9.0", 20),
            ("notes-1.8.0", 30),
        ] {
            dir.file(name, age);
        }
        let removed = at_start(&notes(), &current, Some(&dir.0)).unwrap();
        assert_eq!(removed.len(), 1);
        assert!(removed[0].ends_with("notes-1.8.0"));
        let used = fs::metadata(&current).unwrap().modified().unwrap();
        assert!(SystemTime::now().duration_since(used).unwrap() < Duration::from_secs(60));
    }

    #[test]
    fn at_start_outside_the_install_dir_deletes_nothing() {
        let (install, elsewhere) = (TempDir::new(), TempDir::new());
        let current = elsewhere.file("notes-host", 0);
        for name in ["notes-1", "notes-2", "notes-3", "notes-4"] {
            elsewhere.file(name, 10);
        }
        assert_eq!(
            at_start(&notes(), &current, Some(&install.0))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(at_start(&notes(), &current, None).unwrap().len(), 0);
        assert_eq!(
            at_start(&notes(), &current, Some(&elsewhere.0.join("missing")))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(elsewhere.names().len(), 5);
    }
}
