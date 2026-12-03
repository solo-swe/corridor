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
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[test]
fn sums_are_read_as_sha256sum_prints_them() {
    let text = format!(
        "# a comment\n\n{ABC}  x86_64-unknown-linux-musl\n{} *aarch64-unknown-linux-musl  \n",
        ABC.to_ascii_uppercase()
    );
    let sums = Sums::parse(&text).unwrap();
    assert_eq!(sums.get("x86_64-unknown-linux-musl"), Some(ABC));
    assert_eq!(
        sums.get("aarch64-unknown-linux-musl"),
        Some(ABC),
        "lowercased"
    );
    assert_eq!(sums.get("universal-apple-darwin"), None);
    assert_eq!(Sums::parse(""), Ok(Sums::default()));
}

#[test]
fn a_line_that_isnt_a_sum_and_a_target_is_refused() {
    for (text, line) in [
        ("abc  x86_64-unknown-linux-musl".to_owned(), 1),
        (format!("{ABC}x  x86_64-unknown-linux-musl"), 1),
        (format!("{}g  x86_64-unknown-linux-musl", &ABC[..63]), 1),
        (format!("# ok\n{ABC}"), 2),
        (format!("{ABC}  "), 1),
        (format!("{ABC} x86_64-unknown-linux-musl"), 1),
    ] {
        assert_eq!(
            Sums::parse(&text),
            Err(format!("line {line} isn't a sum and a target")),
            "{text:?}"
        );
    }
    assert_eq!(
        Sums::parse(&format!("{ABC}  a\n{ABC}  a\n")),
        Err("line 2 repeats a target".into())
    );
}

#[test]
fn the_compiled_in_sums_parse() {
    assert!(Sums::parse(COMPILED_IN_SUMS).is_ok());
    let release = Builds::release();
    #[cfg(feature = "embedded-bridges")]
    assert_eq!(
        release.sources.len(),
        1,
        "the embedded builds are the one source"
    );
    for source in &release.sources {
        for target in source.builds.keys() {
            assert!(
                release.sums.get(target).is_some(),
                "{target} is embedded without its sum"
            );
        }
    }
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

#[cfg(unix)]
mod over_local {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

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

    /// Every platform the tests may run on.
    const HERE: [&str; 3] = [
        "x86_64-unknown-linux-musl",
        "aarch64-unknown-linux-musl",
        "universal-apple-darwin",
    ];

    /// A source with `script` as the build for each of `targets`.
    fn source(name: &'static str, targets: &[&str], script: &str) -> Source {
        Source::new(
            name,
            targets
                .iter()
                .map(|target| ((*target).to_owned(), Cow::Owned(script.as_bytes().to_vec()))),
        )
    }

    /// The sums of `script` as the build for every platform the tests may run on.
    fn sums_of(script: &str) -> Sums {
        Sums::of(HERE.map(|target| (target, script.as_bytes())))
    }

    /// One source with `script` for every platform the tests may run on, and its sums.
    fn builds(script: &str) -> Builds {
        Builds::new(
            vec![source("the test builds", &HERE, script)],
            sums_of(script),
        )
    }

    fn program(home: &TempDir) -> std::path::PathBuf {
        home.path().join(".local/share/corridor/bridge-0.4.0")
    }

    fn files_in_install_folder(home: &TempDir) -> usize {
        fs::read_dir(program(home).parent().unwrap()).map_or(0, Iterator::count)
    }

    async fn installing(home: &TempDir, builds: &Builds) -> (Installed, State) {
        let (state, watching) = watch::channel(State::Connecting);
        let installed = install(&Local::new(home.path()), builds, &version(), &state).await;
        let last = watching.borrow().clone();
        (installed, last)
    }

    fn failed_with(installed: &Installed, part: &str) -> bool {
        matches!(installed, Installed::Failed(Error::InstallFailed { reason }) if reason.contains(part))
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
        let script = build("0.4.0");
        let elsewhere = Builds::new(
            vec![
                source("one", &["x86_64-pc-windows-msvc"], &script),
                source("two", &["riscv64gc-unknown-linux-musl"], &script),
            ],
            Sums::default(),
        );
        let (installed, state) = installing(&home, &elsewhere).await;
        let Installed::Failed(Error::UnsupportedPlatform { os, arch }) = installed else {
            panic!("{installed:?}");
        };
        assert!(!os.is_empty() && !arch.is_empty());
        assert_eq!(state, State::Connecting, "nothing was uploaded");
    }

    #[tokio::test]
    async fn an_upload_that_fails_before_reading_its_input_is_a_failed_install_not_a_lost_link() {
        let home = TempDir::new("install");
        fs::create_dir_all(home.path().join(".local/share")).unwrap();
        fs::write(home.path().join(".local/share/corridor"), "in the way").unwrap();
        // Larger than a pipe's buffer, so writing it breaks once the command has ended.
        let large = format!("{}#{}\n", build("0.4.0"), "x".repeat(1024 * 1024));
        let (installed, _) = installing(&home, &builds(&large)).await;
        assert!(
            failed_with(&installed, "the upload failed"),
            "{installed:?}"
        );
    }

    #[tokio::test]
    async fn a_client_with_no_builds_at_all_fails_before_asking_the_remote() {
        let home = TempDir::new("install");
        for none in [
            Builds::new(Vec::new(), Sums::default()),
            Builds::new(vec![source("empty", &[], "")], Sums::default()),
        ] {
            let (installed, state) = installing(&home, &none).await;
            assert!(
                failed_with(&installed, "carries no builds"),
                "{installed:?}"
            );
            assert_eq!(state, State::Connecting);
        }
    }

    #[tokio::test]
    async fn a_build_whose_sum_doesnt_match_the_compiled_in_one_is_never_uploaded() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let tampered = Builds::new(
            vec![source("the test builds", &HERE, &script)],
            sums_of("the build that was released"),
        );
        let (installed, state) = installing(&home, &tampered).await;
        assert!(
            failed_with(&installed, "the test builds: its build for")
                && failed_with(&installed, "doesn't match the sum compiled into the client"),
            "{installed:?}"
        );
        assert_eq!(state, State::Connecting, "nothing was uploaded");
        assert_eq!(files_in_install_folder(&home), 0);
    }

    #[tokio::test]
    async fn a_build_with_no_compiled_in_sum_is_never_uploaded() {
        let home = TempDir::new("install");
        let unsummed = Builds::new(
            vec![source("the test builds", &HERE, &build("0.4.0"))],
            Sums::default(),
        );
        let (installed, state) = installing(&home, &unsummed).await;
        assert!(
            failed_with(&installed, "is compiled into the client"),
            "{installed:?}"
        );
        assert_eq!(state, State::Connecting);
    }

    #[tokio::test]
    async fn a_source_without_a_build_for_the_platform_gives_way_to_the_next() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(
            vec![
                source("elsewhere", &["riscv64gc-unknown-linux-musl"], &script),
                source("here", &HERE, &script),
            ],
            sums_of(&script),
        );
        assert_eq!(installing(&home, &builds).await.0, Installed::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
    }

    #[tokio::test]
    async fn a_source_that_fails_gives_way_to_the_next_and_all_failing_gives_each_reason() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(
            vec![
                source("tampered", &HERE, "not what was released"),
                source("released", &HERE, &script),
            ],
            sums_of(&script),
        );
        assert_eq!(installing(&home, &builds).await.0, Installed::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);

        let other = TempDir::new("install");
        let old = build("0.3.9");
        let failing = Builds::new(
            vec![
                source("tampered", &HERE, "not what was released"),
                source("too old", &HERE, &old),
            ],
            sums_of(&old),
        );
        let (installed, _) = installing(&other, &failing).await;
        let Installed::Failed(Error::InstallFailed { reason }) = installed else {
            panic!("{installed:?}");
        };
        assert!(
            reason.starts_with("tampered: its build for")
                && reason.contains("; too old: the uploaded bridge didn't run"),
            "{reason}"
        );
        assert_eq!(files_in_install_folder(&other), 0);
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
        let other = sha256(b"something else");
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
