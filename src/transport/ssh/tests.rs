use super::*;

fn strings(arguments: Vec<OsString>) -> Vec<String> {
    arguments
        .into_iter()
        .map(|argument| argument.into_string().unwrap())
        .collect()
}

#[test]
fn the_command_line_is_corridors_options_then_the_routes_then_the_command_through_sh() {
    let dial = vec![
        "-o".into(),
        "UserKnownHostsFile=\"k\"".into(),
        "--".into(),
        "box".into(),
    ];
    assert_eq!(
        strings(arguments(dial, "exec \"$p\" corridor")),
        [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "UserKnownHostsFile=\"k\"",
            "--",
            "box",
            "exec sh -c 'exec \"$p\" corridor'",
        ]
    );
}

/// A route that only explains, counting how often it is asked.
struct ExplainOnlyRoute(std::sync::atomic::AtomicUsize);

impl Route for ExplainOnlyRoute {
    fn dial(&self, _: &Path) -> impl Future<Output = io::Result<Vec<OsString>>> {
        std::future::ready(Ok(Vec::new()))
    }

    fn explain(&self, _: &Path, stderr: &str) -> impl Future<Output = Option<Error>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::future::ready(Some(Error::AuthFailed {
            reason: stderr.to_owned(),
        }))
    }

    fn trust(&self, _: &str) -> impl Future<Output = io::Result<()>> {
        std::future::ready(Ok(()))
    }
}

#[tokio::test]
async fn only_ssh_failing_itself_is_explained_by_the_route() {
    let ssh = SystemSsh::new(ExplainOnlyRoute(0.into()));
    assert_eq!(ssh.explain(Some(1), b"x").await, None);
    assert_eq!(ssh.explain(None, b"x").await, None);
    assert_eq!(
        ssh.explain(Some(255), b"denied").await,
        Some(Error::AuthFailed {
            reason: "denied".into()
        })
    );
    assert_eq!(ssh.route.0.into_inner(), 1);
}

#[test]
fn ssh_failed_itself_only_when_it_exits_255_saying_why() {
    let ssh = SystemSsh::new(ExplainOnlyRoute(0.into()));
    assert!(ssh.failed_itself(Some(255), b"Connection to studio closed by remote host.\n"));
    // A remote command killed by a signal: ssh exits 255 and says nothing.
    assert!(!ssh.failed_itself(Some(255), b""));
    assert!(!ssh.failed_itself(Some(255), b"\n  \n"));
    assert!(!ssh.failed_itself(Some(1), b"corridor: something\n"));
    assert!(!ssh.failed_itself(None, b"x\n"));
}
