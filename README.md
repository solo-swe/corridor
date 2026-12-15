# corridor

A Rust library for an app to reach its remote side over SSH.

The app declares the messages it exchanges with its remote side, and the endpoint where that side listens (a Unix
socket, a TCP port on the loopback address, a command run once per stream, or a shared library the bridge loads), and
corridor takes care of the rest:

- **connecting over SSH**, with the user's own SSH setup;
- **its own bridge** on the remote machine, which corridor installs, keeps at its version and starts, and which the
  app never sees. It runs on the connection's standard input and output (no port, no daemon) and carries the
  streams to the app's endpoint, which a Rust app serves with `corridor::remote::serve`;
- **one connection per machine** carrying many streams (calls, subscriptions, bytes), with flow control;
- **a dropped connection**: corridor notices, backs off, reconnects, and tells the app what was lost.

The design is in [docs/design.md](docs/design.md).

## Status: 1.0.0

| | In 1.0.0 | Not yet |
|---|---|---|
| **The client** | Linux and macOS, through the system's `ssh`; and, with the `direct-ssh` feature, corridor's own SSH client in the app's process (`Target::direct`), for Android and iOS, which have no `ssh` command (checked by hand on an Android phone; iOS builds in CI) | |
| **The remote** | Linux (x86-64, arm64) and macOS (arm64, x86-64), with `sshd` (on a Mac, Remote Login), or with Tailscale SSH and no `sshd` at all | Windows, FreeBSD |
| **Routes** | plain SSH, with the user's own config, keys and agent; a direct target over the LAN or a tailnet, with the app's own key or password, or the tailnet's login. A Tailscale SSH host is a machine like any other, reached by its MagicDNS name with `Target::ssh` or `Target::direct`, its check-mode approval handed to the app over either | |
| **Endpoints** | a Unix socket, a loopback TCP port, a command, a shared library | |

**From a phone to a desktop,** the setup to recommend is Tailscale SSH on the desktop: `tailscaled` answers SSH on
its tailnet address itself, so the desktop needs no Remote Login or `sshd`, no port is open on any network, and the
tailnet's policy says who logs in (on macOS this needs the open-source `tailscaled`; the Tailscale apps from the App
Store and Tailscale's site can't serve SSH). A phone app should call `retry()` when it comes back on screen and when
the network comes back: Android cuts the network of an app that leaves the screen. The design's §4.5 has the detail.

**An app's two sides are released apart.** Each names its protocol's `VERSION` and the oldest version of the other
side it still works with (`COMPATIBLE`); they connect when each is new enough for the other. Otherwise the error says
which side to update (`Error::VersionMismatch`), and a wrong endpoint says what is there instead: another app
(`WrongApp`) or something that isn't corridor (`NotCorridor`). Once connected, each side knows the other's version
(`HostInfo::app_version`, `Ctx::client_version()`).

From 1.0, corridor follows semantic versions: anything that would break an app's build or behavior (the API, a new
variant of `State`, `Error` or another public enum, the wire, the install) waits for a major version. Its enums are
exhaustive on purpose, so a `match` covers every case and the compiler names what a new major version adds.

## Security

The remote machine is trusted as far as the user's SSH login to it is, and no further: its answers are data. Each rule
below is checked by the tests named beside it (the design's §8 has the detail).

| Rule | Tested by |
|---|---|
| **No credentials stored:** keys and passphrases stay with `ssh` and the user's agent; with `Target::direct`, the key and the password are the app's, held in memory only, wiped when the last client that uses them is dropped, never written, logged or shown | `reading_a_key_accepts_it_into_the_scratch_file_alone_and_offers_no_credential` (`src/transport/ssh/open_ssh/tests.rs`); `a_targets_debug_shows_no_password`, `the_key_and_the_password_are_wiped_once_the_transport_is_dropped` (`src/transport/direct/tests.rs`); `debug_shows_no_private_key`, `every_kind_of_key_held_wipes_its_private_part_when_dropped`, `the_private_key_given_to_the_app_wipes_itself_when_dropped` (`src/transport/direct/key/tests.rs`) |
| **Host keys pinned on first use; a changed key is a hard stop:** an unknown key waits for the user to confirm its fingerprint, and only that key is written, to corridor's own known-hosts file; with `Target::direct`, the key is read before any credential is offered, and a fingerprint pinned in advance is taken only when it matches | `an_unknown_host_waits_for_the_user_to_confirm_its_fingerprint`, `a_changed_key_is_a_hard_stop_and_cant_be_trusted` (`src/client/tests/over_ssh.rs`); `the_key_is_written_only_for_the_fingerprint_the_user_confirmed` (`src/transport/ssh/open_ssh/tests.rs`); `an_unknown_host_key_gives_its_fingerprint_and_is_written_only_once_confirmed`, `a_changed_host_key_is_a_hard_stop`, `a_fingerprint_pinned_in_advance_is_written_when_it_matches_and_stops_when_it_doesnt` (`src/client/tests/over_direct.rs`) |
| **Direct SSH asks for nothing but its exec channels:** no pty, agent, X11 or port forwarding; `none`, the app's key and the app's password as the only login methods, each only when the server offers it; no RSA keys | `nothing_but_exec_channels_is_asked_for`, `none_is_taken_with_no_key_or_password_tried` (`src/client/tests/over_direct.rs`); `keys_of_other_algorithms_are_refused_by_name` (`src/transport/direct/key/tests.rs`) |
| **An approval URL is only handed over:** the first `https:` URL the server sends before the HELLO (in its auth banner or on stderr), over either SSH transport; corridor never fetches it, the app opens it on the user's click, and a held login is never timed out by corridor | `an_approval_url_is_the_first_https_one_without_its_punctuation` (`src/transport/tests.rs`); `a_url_of_another_scheme_is_no_approval`, `a_login_held_for_approval_past_the_silence_deadline_still_connects` (`src/client/tests/over_direct.rs`); `system_ssh_hands_over_an_https_url_from_stderr_only`, `a_tailscale_check_waits_for_the_users_approval_however_long_then_connects` (`src/client/tests/over_ssh.rs`); `a_login_held_for_approval_isnt_silence_however_long_it_waits` (`src/client/tests.rs`) |
| **No command built from untrusted strings:** the install and start commands are fixed, with only corridor's version (and a checked sum or target) in them; an SSH destination (and a direct target's host or user) can't be an option; the command that adds the app's key on the host is a fixed line around the public key; a command endpoint runs as an argument list, never through a shell, its program and arguments checked against their pattern | `the_commands_are_fixed_but_for_the_version_and_sum`, `the_download_command_is_fixed_but_for_the_version_and_target` (`src/client/install/tests.rs`); `a_destination_is_never_an_option_or_more_than_one_argument` (`src/transport/ssh/open_ssh/tests.rs`); `an_ssh_destination_that_could_be_an_option_is_refused` (`src/client/tests/over_ssh.rs`); `a_host_or_user_that_could_be_an_option_is_refused` (`src/client/tests/over_direct.rs`); `authorized_keys_command_is_the_fixed_line_around_the_public_line`, `comments_with_a_quote_or_a_control_character_are_refused` (`src/transport/direct/key/tests.rs`); `command_lines_outside_the_pattern_are_refused` (`src/endpoint.rs`) |
| **What's installed is what was released:** every bridge build is checked against the SHA-256 sums compiled into the client, before it is uploaded and again on the remote; a build without a sum is never installed; it stays a `.part` file until checked | `a_build_whose_sum_doesnt_match_the_compiled_in_one_is_never_uploaded`, `a_build_with_no_compiled_in_sum_is_never_uploaded`, `an_upload_whose_sum_doesnt_match_is_removed`, `a_cut_upload_leaves_only_a_part_file_which_the_next_install_replaces` (`src/client/install/tests.rs`) |
| **Downloads come only from corridor's release:** from an HTTPS address fixed in the client, only for builds whose sums the client carries, and checked before they run, are cached or are uploaded | `a_build_the_remote_downloads_with_curl_is_checked_and_put_in_place`, `a_download_whose_sum_doesnt_match_is_removed`, `the_download_is_offered_only_for_platforms_the_release_has_a_build_for`, `a_build_the_client_downloads_is_checked_cached_and_uploaded`, `a_fetched_build_whose_sum_doesnt_match_is_neither_cached_nor_uploaded` (`src/client/install/tests.rs`) |
| **The bridge reaches only the endpoint the protocol names:** checked against its pattern by the client and again by the bridge; a TCP endpoint only on the loopback address, and `serve` refuses a listener on any other | `paths_outside_the_pattern_are_refused`, `the_hello_carries_the_endpoint_as_a_tagged_path_and_refuses_one_outside_the_pattern` (`src/endpoint.rs`); `a_tcp_endpoint_is_reached_on_the_loopback_address` (`src/bridge/process/tests.rs`); `a_tcp_listener_on_a_loopback_address_is_served_and_any_other_refused` (`src/remote.rs`) |
| **A library endpoint is called only through the checked ABI:** its ABI version first, and nothing else unless it matches; all of corridor's `unsafe` is one module of the `corridor-bridge` program, and the `corridor` crate has none (`unsafe_code = "forbid"`) | `a_library_of_another_abi_version_is_a_version_mismatch` (`bridge/src/library/tests.rs`); `a_library_of_another_abi_is_a_version_mismatch_naming_the_side_to_update` and `a_library_naming_no_app_is_not_corridor` (`src/bridge/library/tests.rs`) |
| **The bridge runs as the SSH user, opens no port, and ends with its channel;** a stray print can't reach the wire | `close_ends_the_bridge` (`tests/scenarios/happy.rs`); `a_relayed_connection_keeps_stray_prints_off_the_wire_and_exits_0` (`src/bridge/process/tests.rs`) |
| **Every frame is untrusted,** the endpoint's HELLO at the bridge and every frame at the client and at `serve`: typed decoding, the size and stream limits, errors from a closed set | `malformed_payloads_are_refused` (`src/wire/messages.rs`); `a_length_past_the_limit_is_refused_from_its_4_bytes` (`src/wire/frame.rs`); `the_host_accepts_64_open_streams_and_refuses_the_65th` (`src/wire/streams.rs`); `a_first_frame_that_isnt_a_good_hello_is_refused` (`src/remote/connection/tests.rs`); `an_endpoint_of_another_version_is_passed_on_for_the_client_to_refuse` (`src/bridge/relay/tests.rs`) |

These tests run in every CI build, against a fake `ssh` and an SSH server in the test process; CI's Linux job also
runs the client against a real `sshd` in a container, over the system's `ssh` and over `Target::direct`, a login held
behind a banner with an approval URL included.

## Examples

Small apps in [examples/](examples/), each runnable on one machine with `--local`:

- [chat](examples/chat/): one binary as the client and the person on the remote side. A message goes out
  as a call and comes back with an ACK, and the client subscribes to the other side's messages. Its remote side
  listens on a Unix socket; the same chat comes with each other endpoint kind, to compare them side by side:
  [chat-tcp](examples/chat-tcp/) (a loopback TCP port), [chat-cli](examples/chat-cli/) (a command run once per
  stream) and [chat-lib](examples/chat-lib/) (a shared library the bridge loads).
- [chat-direct](examples/chat-direct/) and [chat-android](examples/chat-android/): the chat's client over
  corridor's own SSH client (`--features direct-ssh`), in a terminal and as a small Android app.
- [fetch](examples/fetch/): lists a remote folder and downloads a remote file as a bytes stream, with flow control,
  the install's progress, and the app's own rules for paths.

## License

Apache-2.0, see [LICENSE](LICENSE).
