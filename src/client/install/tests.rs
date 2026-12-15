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
    let names: Vec<_> = release.sources.iter().map(|source| source.name).collect();
    #[cfg(feature = "embedded-bridges")]
    assert_eq!(
        names,
        [
            "the embedded builds",
            "the download on the remote",
            "the download on this machine"
        ]
    );
    #[cfg(not(feature = "embedded-bridges"))]
    assert_eq!(
        names,
        ["the download on the remote", "the download on this machine"]
    );
    for source in &release.sources {
        match &source.kind {
            Kind::Carried(builds) => {
                for target in builds.keys() {
                    assert!(
                        release.sums.get(target).is_some(),
                        "{target} is embedded without its sum"
                    );
                }
            }
            Kind::DownloadedByRemote(targets) | Kind::DownloadedByClient(targets, _) => {
                let released = Sums::parse(COMPILED_IN_SUMS).unwrap();
                assert!(
                    targets.iter().all(|target| released.get(target).is_some())
                        && released.0.keys().all(|target| targets.contains(target)),
                    "the remote downloads exactly the release's builds, never the one built here"
                );
            }
        }
    }
}

#[test]
fn the_download_command_is_fixed_but_for_the_version_and_target() {
    let version = Version::new("0.4.0").unwrap();
    let url = "https://github.com/solo-swe/corridor/releases/download/v0.4.0/corridor-bridge-x86_64-unknown-linux-musl";
    assert_eq!(release_url(&version, "x86_64-unknown-linux-musl"), url);
    let command = download_command(&version, "x86_64-unknown-linux-musl");
    assert!(
        command.starts_with(&format!("umask 077; {}; ", start::folder())),
        "{command}"
    );
    assert!(
        command.contains(&format!(
            "curl -fsSL --proto =https --proto-redir =https --connect-timeout 20 -o \"$p\" {url} "
        )),
        "{command}"
    );
    assert!(
        command.contains(&format!("wget -q -T 20 -O \"$p\" {url} ")),
        "{command}"
    );
    assert!(
        command.contains("p=$d/bridge-0.4.0.part; rm -f \"$p\"; "),
        "{command}"
    );
    assert!(command.ends_with("else exit 71; fi"), "{command}");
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

    async fn installing(home: &TempDir, builds: &Builds) -> (InstallResult, State) {
        installing_over(&Local::new(home.path()), builds).await
    }

    async fn installing_over(local: &Local, builds: &Builds) -> (InstallResult, State) {
        let (state, watching) = watch::channel(State::Connecting);
        let installed = install(local, builds, &version(), &state).await;
        let last = watching.borrow().clone();
        (installed, last)
    }

    fn failed_with(installed: &InstallResult, part: &str) -> bool {
        matches!(installed, InstallResult::Failed(Error::InstallFailed { reason }) if reason.contains(part))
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
            (
                InstallResult::Done,
                State::Installing {
                    from: BuildSource::Embedded,
                    attempt: 1,
                    sent: total,
                    total
                }
            )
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
                matches!(&installed, InstallResult::Failed(Error::InstallFailed { reason }) if reason.contains("didn't run")),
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
        let InstallResult::Failed(Error::UnsupportedPlatform { os, arch }) = installed else {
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
    async fn what_a_login_shell_prints_before_uname_is_skipped() {
        let home = TempDir::new("install");
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("uname"))
            .find(|path| path.is_file())
            .unwrap();
        // In place before `remote_path` links the system's tools, so that it keeps this one.
        let bin = home.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            bin.join("uname"),
            format!(
                "#!/bin/sh\necho 'welcome to S'\necho\nexec '{}' \"$@\"\n",
                real.display()
            ),
        )
        .unwrap();
        fs::set_permissions(bin.join("uname"), fs::Permissions::from_mode(0o700)).unwrap();
        let local = Local::new(home.path()).with_path(remote_path(&home, &[]));
        let (installed, _) = installing_over(&local, &builds(&build("0.4.0"))).await;
        assert_eq!(installed, InstallResult::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), build("0.4.0"));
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
        assert_eq!(installing(&home, &builds).await.0, InstallResult::Done);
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
        assert_eq!(installing(&home, &builds).await.0, InstallResult::Done);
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
        let InstallResult::Failed(Error::InstallFailed { reason }) = installed else {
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
        assert_eq!(installing(&home, &builds).await.0, InstallResult::Done);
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

    // The download on the remote. Its commands find their programs in a folder of their own: the system's tools the
    // install needs, linked, and a fake `curl` or `wget`, so no test reaches the network.

    /// What the install runs besides a fetcher, and the shell that runs it.
    const TOOLS: [&str; 10] = [
        "sh",
        "wc",
        "uname",
        "mkdir",
        "rm",
        "cat",
        "chmod",
        "mv",
        "sha256sum",
        "shasum",
    ];

    /// A fetcher that notes its arguments in `~/fetches` and writes `~/served` where `-o` or `-O` says.
    const SERVING: &str = "#!/bin/sh\necho \"$@\" >> \"$HOME/fetches\"\nout=\n\
        while [ $# -gt 0 ]; do case $1 in -o|-O) out=$2; shift ;; esac; shift; done\n\
        cat \"$HOME/served\" > \"$out\"\n";

    /// A fetcher that fails as `curl -f` does on a missing file, after starting the file.
    const FAILING: &str = "#!/bin/sh\necho \"$@\" >> \"$HOME/fetches\"\n\
        while [ $# -gt 0 ]; do case $1 in -o) echo partial > \"$2\"; shift ;; esac; shift; done\n\
        echo 'curl: (22) The requested URL returned error: 404' >&2\nexit 22\n";

    /// A `PATH` of one folder in `home`: [`TOOLS`] linked from this machine's, and `fakes` (name, script).
    fn remote_path(home: &TempDir, fakes: &[(&str, &str)]) -> std::path::PathBuf {
        let bin = home.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let system = std::env::var_os("PATH").unwrap();
        for tool in TOOLS.into_iter().filter(|tool| !bin.join(tool).exists()) {
            if let Some(found) = std::env::split_paths(&system)
                .map(|dir| dir.join(tool))
                .find(|path| path.is_file())
            {
                std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
            }
        }
        for (name, script) in fakes {
            fs::write(bin.join(name), script).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
        bin
    }

    /// The remote's download of the release's builds, for every platform the tests may run on.
    fn downloads() -> Source {
        Source::downloaded_by_remote(HERE.map(str::to_owned))
    }

    /// Installs `builds` on a remote whose fetchers are `fakes`, which serve `served`.
    async fn installing_with(
        home: &TempDir,
        fakes: &[(&str, &str)],
        served: &str,
        builds: &Builds,
    ) -> (InstallResult, State) {
        fs::write(home.path().join("served"), served).unwrap();
        let local = Local::new(home.path()).with_path(remote_path(home, fakes));
        installing_over(&local, builds).await
    }

    fn fetches(home: &TempDir) -> String {
        fs::read_to_string(home.path().join("fetches")).unwrap_or_default()
    }

    const DOWNLOADING: State = State::Installing {
        from: BuildSource::DownloadedByRemote,
        attempt: 1,
        sent: 0,
        total: 0,
    };

    #[tokio::test]
    async fn a_build_the_remote_downloads_with_curl_is_checked_and_put_in_place() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        assert_eq!(
            installing_with(&home, &[("curl", SERVING)], &script, &builds).await,
            (InstallResult::Done, DOWNLOADING)
        );
        let program = program(&home);
        assert_eq!(fs::read_to_string(&program).unwrap(), script);
        assert_eq!(mode(&program), 0o700);
        assert_eq!(files_in_install_folder(&home), 1);
        let fetched = fetches(&home);
        assert!(
            fetched.starts_with("-fsSL --proto =https --proto-redir =https --connect-timeout 20 -o ")
                && HERE.iter().any(|target| fetched.trim_end().ends_with(&format!(
                    " https://github.com/solo-swe/corridor/releases/download/v0.4.0/corridor-bridge-{target}"
                ))),
            "{fetched}"
        );
    }

    #[tokio::test]
    async fn without_curl_the_remote_downloads_with_wget() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        assert_eq!(
            installing_with(&home, &[("wget", SERVING)], &script, &builds).await,
            (InstallResult::Done, DOWNLOADING)
        );
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
        assert!(
            fetches(&home).starts_with("-q -T 20 -O "),
            "{}",
            fetches(&home)
        );
    }

    #[tokio::test]
    async fn a_download_whose_sum_doesnt_match_is_removed() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        let (installed, _) = installing_with(
            &home,
            &[("curl", SERVING)],
            "#!/bin/sh\necho 0.4.0\n# not what was released\n",
            &builds,
        )
        .await;
        assert!(
            failed_with(
                &installed,
                "the download on the remote: the downloaded bridge's checksum didn't match"
            ),
            "{installed:?}"
        );
        assert_eq!(files_in_install_folder(&home), 0, "nothing is left behind");
    }

    #[tokio::test]
    async fn a_remote_with_neither_curl_nor_wget_gives_way_to_the_next_source() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        let (installed, _) = installing_with(&home, &[], &script, &builds).await;
        assert!(
            failed_with(
                &installed,
                "the download on the remote: the remote has neither curl nor wget"
            ),
            "{installed:?}"
        );
        assert_eq!(files_in_install_folder(&home), 0);

        let next = Builds::new(
            vec![downloads(), source("the next source", &HERE, &script)],
            sums_of(&script),
        );
        let (installed, state) = installing_with(&home, &[], &script, &next).await;
        assert_eq!(installed, InstallResult::Done);
        assert!(
            matches!(
                state,
                State::Installing {
                    from: BuildSource::Embedded,
                    ..
                }
            ),
            "{state:?}"
        );
    }

    #[tokio::test]
    async fn a_fetch_failing_three_times_leaves_nothing_and_names_the_url() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        let (installed, state) =
            installing_with(&home, &[("curl", FAILING)], &script, &builds).await;
        assert!(
            failed_with(
                &installed,
                "the download on the remote: fetching https://github.com/solo-swe/corridor/releases/download/v0.4.0/corridor-bridge-"
            ) && failed_with(
                &installed,
                "failed 3 times, the last: curl: (22) The requested URL returned error: 404"
            ),
            "{installed:?}"
        );
        assert_eq!(fetches(&home).lines().count(), 3);
        assert!(
            matches!(state, State::Installing { attempt: 3, .. }),
            "{state:?}"
        );
        assert_eq!(files_in_install_folder(&home), 0, "the .part is removed");
    }

    /// A fetcher that fails as a dropped connection does, until its third try.
    const FAILING_TWICE: &str = "#!/bin/sh\necho \"$@\" >> \"$HOME/fetches\"\n\
        [ \"$(wc -l < \"$HOME/fetches\")\" -ge 3 ] || { echo 'curl: (7) Failed to connect' >&2; exit 7; }\n\
        out=\nwhile [ $# -gt 0 ]; do case $1 in -o|-O) out=$2; shift ;; esac; shift; done\n\
        cat \"$HOME/served\" > \"$out\"\n";

    #[tokio::test]
    async fn a_fetch_that_fails_twice_is_tried_again_and_reports_each_attempt() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        let (installed, state) =
            installing_with(&home, &[("curl", FAILING_TWICE)], &script, &builds).await;
        assert_eq!(installed, InstallResult::Done);
        assert_eq!(
            state,
            State::Installing {
                from: BuildSource::DownloadedByRemote,
                attempt: 3,
                sent: 0,
                total: 0
            }
        );
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
    }

    #[tokio::test]
    async fn a_missing_fetcher_or_a_wrong_sum_is_not_tried_again() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(vec![downloads()], sums_of(&script));
        let (_, state) = installing_with(&home, &[], &script, &builds).await;
        assert!(
            matches!(state, State::Installing { attempt: 1, .. }),
            "{state:?}"
        );

        let other = TempDir::new("install");
        let (_, state) =
            installing_with(&other, &[("curl", SERVING)], "not released", &builds).await;
        assert!(
            matches!(state, State::Installing { attempt: 1, .. }),
            "{state:?}"
        );
        assert_eq!(fetches(&other).lines().count(), 1);
    }

    #[tokio::test]
    async fn a_failing_embedded_build_gives_way_to_the_download_and_both_failing_give_each_reason()
    {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let builds = Builds::new(
            vec![
                source("the embedded builds", &HERE, "tampered"),
                downloads(),
            ],
            sums_of(&script),
        );
        assert_eq!(
            installing_with(&home, &[("curl", SERVING)], &script, &builds).await,
            (InstallResult::Done, DOWNLOADING)
        );
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);

        let other = TempDir::new("install");
        let (installed, _) = installing_with(&other, &[("curl", FAILING)], &script, &builds).await;
        let InstallResult::Failed(Error::InstallFailed { reason }) = installed else {
            panic!("{installed:?}");
        };
        assert!(
            reason.starts_with("the embedded builds: its build for")
                && reason.contains("; the download on the remote: fetching "),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn the_download_is_offered_only_for_platforms_the_release_has_a_build_for() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let elsewhere = Builds::new(
            vec![Source::downloaded_by_remote([
                "riscv64gc-unknown-linux-musl".to_owned(),
            ])],
            sums_of(&script),
        );
        let (installed, state) =
            installing_with(&home, &[("curl", SERVING)], &script, &elsewhere).await;
        assert!(
            matches!(
                installed,
                InstallResult::Failed(Error::UnsupportedPlatform { .. })
            ),
            "{installed:?}"
        );
        assert_eq!(state, State::Connecting);
        assert_eq!(fetches(&home), "", "nothing was fetched");
    }

    // The download on this machine, with a fake `curl` for the client in a folder of its own.

    /// The client's side of a test: its fake `curl`, what that serves, and its cache.
    struct ClientSide(TempDir);

    impl ClientSide {
        /// A `curl` that notes its arguments in `fetches` and prints `served`, or fails as `curl -f` does.
        fn new(serving: Option<&str>, fails: bool) -> Self {
            Self::failing_first(serving, if fails { u32::MAX } else { 0 })
        }

        /// A `curl` that fails its first `failures` fetches, then prints `served`.
        fn failing_first(serving: Option<&str>, failures: u32) -> Self {
            let side = Self(TempDir::new("fetch"));
            let dir = side.0.path();
            let script = format!(
                "#!/bin/sh\necho \"$@\" >> '{0}/fetches'\n\
                 if [ \"$(wc -l < '{0}/fetches')\" -le {failures} ]; then \
                 echo 'curl: (22) The requested URL returned error: 404' >&2; exit 22; fi\n\
                 cat '{0}/served'\n",
                dir.display()
            );
            fs::write(dir.join("curl"), script).unwrap();
            fs::set_permissions(dir.join("curl"), fs::Permissions::from_mode(0o700)).unwrap();
            if let Some(served) = serving {
                fs::write(dir.join("served"), served).unwrap();
            }
            side
        }

        fn source(&self) -> Source {
            let dir = self.0.path();
            Source::downloaded_by_client(
                HERE.map(str::to_owned),
                ClientFetch::new(dir.join("curl"), Some(dir.join("cache"))),
            )
        }

        fn fetches(&self) -> String {
            fs::read_to_string(self.0.path().join("fetches")).unwrap_or_default()
        }

        /// Where this machine's build is cached.
        fn cached(&self) -> std::path::PathBuf {
            self.0.path().join("cache/0.4.0").join(here())
        }
    }

    /// The one of [`HERE`] this machine runs.
    fn here() -> &'static str {
        let uname = std::process::Command::new("uname")
            .arg("-sm")
            .output()
            .unwrap();
        let uname = String::from_utf8(uname.stdout).unwrap();
        let mut words = uname.split_whitespace();
        let targets = targets(words.next().unwrap(), words.next().unwrap());
        targets
            .iter()
            .copied()
            .find(|target| HERE.contains(target))
            .unwrap()
    }

    #[tokio::test]
    async fn a_build_the_client_downloads_is_checked_cached_and_uploaded() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(Some(&script), false);
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        let total = script.len() as u64;
        assert_eq!(
            installing(&home, &builds).await,
            (
                InstallResult::Done,
                State::Installing {
                    from: BuildSource::DownloadedByClient,
                    attempt: 1,
                    sent: total,
                    total
                }
            )
        );
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
        assert_eq!(fs::read_to_string(client.cached()).unwrap(), script);
        let fetched = client.fetches();
        assert_eq!(
            fetched.trim_end(),
            format!(
                "-fsSL --proto =https --proto-redir =https --connect-timeout 20 --max-filesize 67108864 -- \
                 https://github.com/solo-swe/corridor/releases/download/v0.4.0/corridor-bridge-{}",
                here()
            )
        );
    }

    #[tokio::test]
    async fn a_cached_build_is_uploaded_without_fetching() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(None, true);
        fs::create_dir_all(client.cached().parent().unwrap()).unwrap();
        fs::write(client.cached(), &script).unwrap();
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        assert_eq!(installing(&home, &builds).await.0, InstallResult::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
        assert_eq!(client.fetches(), "", "nothing was fetched");
    }

    #[tokio::test]
    async fn a_cached_build_that_doesnt_match_is_fetched_again() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(Some(&script), false);
        fs::create_dir_all(client.cached().parent().unwrap()).unwrap();
        fs::write(client.cached(), "tampered with in the cache").unwrap();
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        assert_eq!(installing(&home, &builds).await.0, InstallResult::Done);
        assert_eq!(fs::read_to_string(program(&home)).unwrap(), script);
        assert_eq!(fs::read_to_string(client.cached()).unwrap(), script);
        assert_ne!(client.fetches(), "");
    }

    #[tokio::test]
    async fn a_fetched_build_whose_sum_doesnt_match_is_neither_cached_nor_uploaded() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(Some("#!/bin/sh\necho 0.4.0\n# not released\n"), false);
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        let (installed, _) = installing(&home, &builds).await;
        assert!(
            failed_with(
                &installed,
                "the download on this machine: the build fetched from https://github.com/solo-swe/corridor/releases/download/v0.4.0/corridor-bridge-"
            ) && failed_with(&installed, "doesn't match the sum compiled into the client"),
            "{installed:?}"
        );
        assert!(!client.cached().exists(), "nothing is cached");
        assert_eq!(files_in_install_folder(&home), 0, "nothing is uploaded");
    }

    #[tokio::test]
    async fn a_client_fetch_that_fails_twice_is_tried_again_and_reports_each_attempt() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::failing_first(Some(&script), 2);
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        let total = script.len() as u64;
        assert_eq!(
            installing(&home, &builds).await,
            (
                InstallResult::Done,
                State::Installing {
                    from: BuildSource::DownloadedByClient,
                    attempt: 3,
                    sent: total,
                    total
                }
            )
        );
        assert_eq!(client.fetches().lines().count(), 3);
        assert_eq!(fs::read_to_string(client.cached()).unwrap(), script);
    }

    #[tokio::test]
    async fn a_client_fetch_with_a_wrong_sum_is_not_tried_again() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(Some("not released"), false);
        let builds = Builds::new(vec![client.source()], sums_of(&script));
        installing(&home, &builds).await;
        assert_eq!(client.fetches().lines().count(), 1);
    }

    #[tokio::test]
    async fn a_machine_without_curl_says_so() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let cache = TempDir::new("fetch");
        let builds = Builds::new(
            vec![Source::downloaded_by_client(
                HERE.map(str::to_owned),
                ClientFetch::new(
                    "/nonexistent/corridor-test/curl",
                    Some(cache.path().to_owned()),
                ),
            )],
            sums_of(&script),
        );
        let (installed, _) = installing(&home, &builds).await;
        assert!(
            failed_with(
                &installed,
                "the download on this machine: this machine has no curl"
            ),
            "{installed:?}"
        );
    }

    #[tokio::test]
    async fn all_three_sources_failing_give_each_reason() {
        let home = TempDir::new("install");
        let script = build("0.4.0");
        let client = ClientSide::new(None, true);
        let builds = Builds::new(
            vec![
                source("the embedded builds", &HERE, "tampered"),
                downloads(),
                client.source(),
            ],
            sums_of(&script),
        );
        // A remote with neither `curl` nor `wget`.
        let (installed, state) = installing_with(&home, &[], &script, &builds).await;
        let InstallResult::Failed(Error::InstallFailed { reason }) = installed else {
            panic!("{installed:?}");
        };
        let parts: Vec<_> = reason.split("; ").collect();
        assert_eq!(parts.len(), 3, "{reason}");
        assert!(
            parts[0].starts_with("the embedded builds: its build for")
                && parts[1] == "the download on the remote: the remote has neither curl nor wget"
                && parts[2].starts_with("the download on this machine: fetching https://")
                && parts[2].ends_with(
                    "failed 3 times, the last: curl: (22) The requested URL returned error: 404"
                ),
            "{reason}"
        );
        assert!(
            matches!(
                state,
                State::Installing {
                    from: BuildSource::DownloadedByClient,
                    ..
                }
            ),
            "{state:?}"
        );
        assert_eq!(files_in_install_folder(&home), 0);
    }
}
