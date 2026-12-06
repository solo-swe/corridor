use super::https_url;

#[test]
fn an_approval_url_is_the_first_https_one_without_its_punctuation() {
    for (line, url) in [
        (
            "To approve, visit https://login.example.com/a/1.",
            Some("https://login.example.com/a/1"),
        ),
        ("# Tailscale SSH requires an additional check.\r", None),
        (
            "\"https://login.example.com/a/2?x=1&y=2\" (open it)",
            Some("https://login.example.com/a/2?x=1&y=2"),
        ),
        (
            "<https://login.example.com/a/3>",
            Some("https://login.example.com/a/3"),
        ),
        ("http://login.example.com/a/4", None),
        ("javascript:alert(1) https:", None),
        ("https://", None),
    ] {
        assert_eq!(https_url(line).as_deref(), url, "{line:?}");
    }
}
