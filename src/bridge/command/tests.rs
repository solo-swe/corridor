use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;

use super::*;
use crate::testing::TempDir;

fn line(parts: &[&str]) -> CommandLine {
    CommandLine::new(parts.iter().map(|part| (*part).to_owned()).collect()).unwrap()
}

fn program(folder: &Path, name: &str) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn exited(code: i32) -> ExitStatus {
    ExitStatus::from_raw(code << 8)
}

#[test]
fn a_plain_name_is_found_on_path_in_order() {
    let home = TempDir::new("command");
    let (first, second) = (home.path().join("first"), home.path().join("second"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let wanted = program(&second, "notes");
    let path = std::env::join_paths([&first, &second]).unwrap();
    let found = Command::find(&line(&["notes", "--corridor"]), None, Some(&path)).unwrap();
    assert_eq!(found.program, wanted);
    assert_eq!(found.args, ["--corridor"]);
    let earlier = program(&first, "notes");
    let found = Command::find(&line(&["notes"]), None, Some(&path)).unwrap();
    assert_eq!(found.program, earlier, "the first folder on PATH wins");
}

#[test]
fn a_path_is_taken_as_it_is_and_under_home() {
    let home = TempDir::new("command");
    let under = program(home.path(), "notes");
    let found = Command::find(&line(&["~/notes"]), Some(home.path()), None).unwrap();
    assert_eq!(found.program, under);
    let absolute = under.to_str().unwrap().to_owned();
    let found = Command::find(&line(&[absolute.as_str()]), None, None).unwrap();
    assert_eq!(found.program, under);
}

#[test]
fn a_program_that_isnt_there_is_not_found() {
    let home = TempDir::new("command");
    let path = std::env::join_paths([home.path()]).unwrap();
    for (parts, home, path) in [
        (&["notes"][..], None, Some(path.as_os_str())),
        (&["notes"], None, None),
        (&["~/notes"], Some(home.path()), None),
        (&["~/notes"], None, None),
        (&["/no/such/notes"], None, None),
    ] {
        let error = Command::find(&line(parts), home, path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{parts:?}");
    }
    std::fs::create_dir_all(home.path().join("folder")).unwrap();
    let error = Command::find(&line(&["~/folder"]), Some(home.path()), None).unwrap_err();
    assert!(error.to_string().contains("isn't a file"), "{error}");
}

#[test]
fn a_failure_is_the_last_stderr_line_as_an_error_or_command_failed() {
    let typed = failure(
        exited(3),
        b"some noise\n{\"code\":\"nope\",\"message\":\"it failed\",\"retryable\":true}\n\n",
    );
    assert_eq!(typed, RemoteError::new("nope", "it failed").retryable());
    let final_ = failure(
        exited(3),
        br#"{"code":"gone","message":"no such note","retryable":false}"#,
    );
    assert_eq!(final_, RemoteError::new("gone", "no such note"));
    assert_eq!(
        failure(exited(2), b"{\"code\":\"x\"}\nplain words\n"),
        RemoteError::new("command_failed", "plain words")
    );
    assert_eq!(
        failure(
            exited(2),
            b"  {\"code\":\"half\", \"message\": \"no retryable\"}  "
        ),
        RemoteError::new(
            "command_failed",
            "{\"code\":\"half\", \"message\": \"no retryable\"}"
        )
    );
    let silent = failure(exited(7), b"");
    assert_eq!(silent.code(), "command_failed");
    assert!(silent.message().contains('7'), "{silent:?}");
}

#[tokio::test]
async fn the_stderr_tail_keeps_only_its_last_part() {
    let mut long = vec![b'a'; STDERR_TAIL * 3];
    long.extend_from_slice(b"\nthe last line");
    let kept = tail(&long[..]).await;
    assert_eq!(kept.len(), STDERR_TAIL);
    assert!(kept.ends_with(b"the last line"));
}
