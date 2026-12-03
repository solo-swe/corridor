use super::*;

#[test]
fn each_remote_platform_has_its_rust_targets() {
    assert_eq!(targets("Linux", "x86_64"), ["x86_64-unknown-linux-musl"]);
    assert_eq!(targets("Linux", "aarch64"), ["aarch64-unknown-linux-musl"]);
    assert_eq!(targets("Linux", "arm64"), ["aarch64-unknown-linux-musl"]);
    assert_eq!(
        targets("Darwin", "arm64"),
        ["aarch64-apple-darwin", "universal-apple-darwin"]
    );
    assert_eq!(
        targets("Darwin", "x86_64"),
        ["x86_64-apple-darwin", "universal-apple-darwin"]
    );
    for (os, arch) in [
        ("Linux", "armv7l"),
        ("FreeBSD", "amd64"),
        ("MINGW64_NT", "x86_64"),
        ("", ""),
    ] {
        assert!(targets(os, arch).is_empty(), "{os} {arch}");
    }
}

#[test]
fn the_sum_is_lowercase_hex() {
    assert_eq!(
        hex(&Sha256::digest(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn the_commands_are_fixed_but_for_the_version_and_sum() {
    let version = Version::new("0.4.0").unwrap();
    let folder =
        "d=${XDG_DATA_HOME:-}; case $d in /*) ;; *) d=$HOME/.local/share ;; esac; d=$d/corridor";
    assert_eq!(
        upload_command(&version),
        format!("umask 077; {folder}; mkdir -p \"$d\" && cat > \"$d/bridge-0.4.0.part\"")
    );
    let check = check_command(&version, "ab12");
    assert!(
        check.starts_with(&format!("umask 077; {folder}; p=$d/bridge-0.4.0; ")),
        "{check}"
    );
    assert!(check.contains("[ \"${s%% *}\" = ab12 ]"), "{check}");
    assert!(
        check.contains("--version 2>/dev/null)\" = 0.4.0 ]"),
        "{check}"
    );
    assert!(check.ends_with("mv -f \"$p.part\" \"$p\""), "{check}");
}

#[test]
fn an_existing_program_is_a_plain_path_or_name() {
    for good in [
        "corridor-bridge",
        "/usr/local/bin/corridor-bridge",
        "~/bin/corridor_bridge.2",
        "./x",
    ] {
        assert_eq!(check_existing(good), Ok(()), "{good}");
    }
    for bad in [
        "", "-x", "~/", "a b", "a;b", "$(x)", "a'b", "a\"b", "~user/x", "a\nb",
    ] {
        assert!(check_existing(bad).is_err(), "{bad:?}");
    }
}

#[cfg(unix)]
mod over_local {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testing::TempDir;
    use crate::transport::local::Local;

    fn version() -> Version {
        Version::new("0.4.0").unwrap()
    }

    /// A build that says it is `version` when asked for its version.
    fn build(version: &str) -> String {
        format!("#!/bin/sh\n[ \"$1\" = --version ] && echo {version}\n")
    }

    /// A folder of builds with `script` for every platform the tests may run on.
    fn builds(script: &str) -> TempDir {
        let dir = TempDir::new("builds");
        for target in [
            "x86_64-unknown-linux-musl",
            "aarch64-unknown-linux-musl",
            "universal-apple-darwin",
        ] {
            fs::write(dir.path().join(target), script).unwrap();
        }
        dir
    }

    fn program(home: &TempDir) -> std::path::PathBuf {
        home.path().join(".local/share/corridor/bridge-0.4.0")
    }

    async fn installing(home: &TempDir, builds: &TempDir) -> (Installed, State) {
        let (state, watching) = watch::channel(State::Connecting);
        let installed = install(&Local::new(home.path()), builds.path(), &version(), &state).await;
        let last = watching.borrow().clone();
        (installed, last)
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn a_missing_bridge_is_uploaded_checked_and_put_in_place() {
        let home = TempDir::new("install");
        let builds = builds(&build("0.4.0"));
        let total = build("0.4.0").len() as u64;
        assert_eq!(
            installing(&home, &builds).await,
            (Installed::Done, State::Installing { sent: total, total })
        );
        let program = program(&home);
        assert_eq!(fs::read_to_string(&program).unwrap(), build("0.4.0"));
        assert_eq!(mode(&program), 0o700);
        assert_eq!(mode(program.parent().unwrap()), 0o700);
        assert_eq!(fs::read_dir(program.parent().unwrap()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_build_for_another_platform_is_caught_by_its_version_and_removed() {
        let home = TempDir::new("install");
        for script in [build("0.3.9"), "\u{7f}ELF not for this machine".to_owned()] {
            let builds = builds(&script);
            let (installed, _) = installing(&home, &builds).await;
            assert!(
                matches!(&installed, Installed::Failed(Error::InstallFailed { reason }) if reason.contains("didn't run")),
                "{installed:?}"
            );
            assert_eq!(
                fs::read_dir(program(&home).parent().unwrap())
                    .unwrap()
                    .count(),
                0,
                "nothing is left behind"
            );
        }
    }

    #[tokio::test]
    async fn a_remote_without_its_build_is_unsupported() {
        let home = TempDir::new("install");
        let empty = TempDir::new("builds");
        let (installed, state) = installing(&home, &empty).await;
        let Installed::Failed(Error::UnsupportedPlatform { os, arch }) = installed else {
            panic!("{installed:?}");
        };
        assert!(!os.is_empty() && !arch.is_empty());
        assert_eq!(state, State::Connecting, "nothing was uploaded");
    }

    /// Runs `command` in `home` with `input`; its exit code.
    async fn run_in(home: &TempDir, command: &str, input: &[u8]) -> Option<i32> {
        let Ok(ran) = run(&Local::new(home.path()), command, input, |_| {}).await else {
            panic!("{command} didn't run");
        };
        ran.code
    }

    #[tokio::test]
    async fn an_upload_whose_sum_doesnt_match_is_removed() {
        let home = TempDir::new("install");
        let other = hex(&Sha256::digest(b"something else"));
        assert_eq!(
            run_in(
                &home,
                &upload_command(&version()),
                build("0.4.0").as_bytes()
            )
            .await,
            Some(0)
        );
        assert_eq!(
            run_in(&home, &check_command(&version(), &other), &[]).await,
            Some(BAD_SUM)
        );
        assert_eq!(
            fs::read_dir(program(&home).parent().unwrap())
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn a_cut_upload_leaves_only_a_part_file_which_the_next_install_replaces() {
        let home = TempDir::new("install");
        let whole = build("0.4.0");
        let cut = &whole.as_bytes()[..10];
        assert_eq!(
            run_in(&home, &upload_command(&version()), cut).await,
            Some(0)
        );
        let folder = program(&home).parent().unwrap().to_owned();
        let names: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["bridge-0.4.0.part"]);
        assert_eq!(
            run_in(&home, &start::command(&version()), &[]).await,
            Some(start::MISSING),
            "a .part is never started"
        );

        let builds = builds(&whole);
        assert_eq!(installing(&home, &builds).await.0, Installed::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), whole);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn the_install_folder_follows_an_absolute_xdg_data_home() {
        let home = TempDir::new("install");
        let data = home.path().join("data");
        let command = format!(
            "XDG_DATA_HOME='{}'; {}",
            data.display(),
            upload_command(&version())
        );
        assert_eq!(run_in(&home, &command, b"x").await, Some(0));
        assert!(data.join("corridor/bridge-0.4.0.part").is_file());
    }
}
