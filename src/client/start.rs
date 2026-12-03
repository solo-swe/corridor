//! The fixed command that starts the host program on the remote (the design's §4 and §6.2). Only the app's name and
//! its release go into it, both checked against the name pattern.

use crate::names::{AppName, Version};

/// The start command's exit code when the host program isn't installed.
pub(crate) const MISSING: i32 = 65;

/// Runs `<install folder>/<name>-<release> corridor`, or exits [`MISSING`]. The install folder is
/// `$XDG_DATA_HOME/<name>/corridor` when that is an absolute path, as the host program's pruning reads it, and
/// `$HOME/.local/share/<name>/corridor` otherwise.
pub(crate) fn command(name: &AppName, release: &Version) -> String {
    format!(
        "d=${{XDG_DATA_HOME:-}}; case $d in /*) ;; *) d=$HOME/.local/share ;; esac; \
         p=$d/{name}/corridor/{name}-{release}; [ -x \"$p\" ] || exit {MISSING}; exec \"$p\" corridor"
    )
}

/// Sets `d` to the install folder, as [`command`] finds it.
pub(crate) fn folder(name: &AppName) -> String {
    format!(
        "d=${{XDG_DATA_HOME:-}}; case $d in /*) ;; *) d=$HOME/.local/share ;; esac; d=$d/{name}/corridor"
    )
}

/// What a command that is missing exits with in `sh`.
pub(crate) const NOT_FOUND: i32 = 127;

/// Starts an existing host program, checked with `install::check_existing`, as `<program> corridor`: exits
/// [`NOT_FOUND`] when it isn't there.
pub(crate) fn existing(program: &str) -> String {
    format!("exec {program} corridor")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_fixed_but_for_the_name_and_release() {
        assert_eq!(
            command(
                &AppName::new("notes").unwrap(),
                &Version::new("1.4.0").unwrap()
            ),
            "d=${XDG_DATA_HOME:-}; case $d in /*) ;; *) d=$HOME/.local/share ;; esac; \
             p=$d/notes/corridor/notes-1.4.0; [ -x \"$p\" ] || exit 65; exec \"$p\" corridor"
        );
    }

    #[cfg(unix)]
    mod over_local {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;

        use tokio::io::AsyncReadExt;

        use super::*;
        use crate::testing::TempDir;
        use crate::transport::Transport;
        use crate::transport::local::Local;

        /// Runs the start command in `home`, with `XDG_DATA_HOME` set to `xdg` when given; its output and exit code.
        async fn start(home: &Path, xdg: Option<&str>) -> (String, Option<i32>) {
            let command = command(
                &AppName::new("notes").unwrap(),
                &Version::new("1.4.0").unwrap(),
            );
            let command = match xdg {
                Some(xdg) => format!("XDG_DATA_HOME='{xdg}'; {command}"),
                None => command,
            };
            let mut channel = Local::new(home).open(&command).await.unwrap();
            drop(channel.input);
            let mut output = String::new();
            channel.output.read_to_string(&mut output).await.unwrap();
            (output, channel.exit.await.unwrap())
        }

        /// Puts a host program at `folder/notes-1.4.0` that prints its argument and where it is.
        fn install(folder: &Path) {
            fs::create_dir_all(folder).unwrap();
            let program = folder.join("notes-1.4.0");
            fs::write(&program, "#!/bin/sh\necho \"$1 from $0\"\n").unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        }

        #[tokio::test]
        async fn a_missing_host_program_exits_65() {
            let home = TempDir::new("start");
            assert_eq!(
                start(home.path(), None).await,
                (String::new(), Some(MISSING))
            );
        }

        #[tokio::test]
        async fn a_host_program_that_isnt_executable_counts_as_missing() {
            let home = TempDir::new("start");
            let folder = home.path().join(".local/share/notes/corridor");
            install(&folder);
            fs::set_permissions(
                folder.join("notes-1.4.0"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            assert_eq!(start(home.path(), None).await.1, Some(MISSING));
        }

        #[tokio::test]
        async fn the_host_program_in_the_home_folder_is_run_with_corridor() {
            let home = TempDir::new("start");
            let folder = home.path().join(".local/share/notes/corridor");
            install(&folder);
            let expected = format!("corridor from {}\n", folder.join("notes-1.4.0").display());
            assert_eq!(start(home.path(), None).await, (expected, Some(0)));
        }

        #[tokio::test]
        async fn an_absolute_xdg_data_home_is_followed_and_a_relative_one_ignored() {
            let home = TempDir::new("start");
            let xdg = home.path().join("data");
            install(&xdg.join("notes/corridor"));
            let (output, code) = start(home.path(), Some(xdg.to_str().unwrap())).await;
            assert_eq!((output.starts_with("corridor from"), code), (true, Some(0)));
            assert_eq!(start(home.path(), Some("data")).await.1, Some(MISSING));
        }
    }
}
