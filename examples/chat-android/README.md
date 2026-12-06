# chat-android

The [chat](../chat/) example's client as a small Android app, reaching the chat's `chat serve` with corridor's own
SSH client (`Target::direct`), as an app on a phone does. It is `chat-direct`'s flow with screens: the desktop side
doesn't change.

| Part | What it is |
|---|---|
| `app/` | the app: one screen in Kotlin, with plain Android Views |
| `rust/` | its Rust half: corridor's client and the chat (`../chat/link.rs`), behind a small JNI API (`rust/src/lib.rs`) |

The Rust half is a `cdylib` with corridor (`direct-ssh`) and the `jni` crate. The Gradle build builds it with
`cargo ndk` for arm64 phones before it packs the app. It is a build of its own, outside corridor's workspace and its
tests, so corridor itself has no Android code.

## What it does

1. **Its key.** On its first run the app makes an Ed25519 key and keeps it in its private storage, mode 0600: the
   example's stand-in for the Android Keystore. The screen shows the command that adds the key on the host, with a
   button that copies it.
2. **The host's key.** The first time, a dialog shows the host's fingerprint, to compare with what the host prints
   (`ssh-keyscan -t ed25519 localhost | ssh-keygen -lf -`, run on the host). Trusting it pins it in corridor's
   known-hosts file, in the same storage. A key that changes later stops the app.
3. **A password,** when the host doesn't take the key yet: the status line says so and a dialog asks for it, and the
   app connects again with it. corridor keeps it in memory only.
4. **An approval,** on a Tailscale SSH host with a check-mode rule: a button opens the login's URL in the browser.

Then it chats: what you send shows as `me: …` and its ACK as `✓ (12 ms)`; the other side's messages as `them: …`.
While it isn't connected, the status line says why, as corridor's `Reconnecting` state gives it ("the server didn't
answer in time", "Connection refused"), and which attempt comes next. Android cuts an app's connections while it
is away from the screen, and corridor's backoff grows to a minute while the host stays out of reach: so the app
calls corridor's `retry()` when it comes back on screen and when Android reports a network again, and reconnects at
once rather than at the next attempt. It does so only while corridor is reconnecting: a failure waits for the user.

Every event the app shows is also in the phone's log, to follow a run from a computer with the phone on USB:

```sh
adb logcat -s corridorchat
```

The app takes its events only while it is on screen, so those from while it was away reach the log together when it
comes back, with that time.

## Building

You need:

- the Android SDK with platform 36 and an NDK (Android Studio's SDK Manager installs both);
- a JDK (17 or later) and Gradle 9;
- Rust's Android target and `cargo-ndk`:

  ```sh
  rustup target add aarch64-linux-android
  cargo install cargo-ndk
  ```

Tell Gradle where the SDK is, with `ANDROID_HOME` or a `local.properties` in this folder:

```properties
sdk.dir=/Users/you/Library/Android/sdk
```

Then, in this folder:

```sh
gradle assembleDebug
```

The app is `app/build/outputs/apk/debug/app-debug.apk`. With the phone connected over USB and its USB debugging on:

```sh
adb install app/build/outputs/apk/debug/app-debug.apk
```

## Against a Mac

The Mac is the host: turn Remote Login on (System Settings, General, Sharing), and run the chat's remote side there
in a terminal of its own, from this repository:

```sh
cargo run --example chat -- serve
```

On the phone, on the same network (or the same tailnet), open **corridor chat** and give the Mac's name
(`studio.local`, or its address), your user name on the Mac and port 22. Then:

- copy the key's command and run it once on the Mac, in a terminal; or log in with your Mac password the first time
  and add the key later;
- trust the Mac's key once you have compared its fingerprint;
- chat: type in the app, and in `chat serve`'s terminal.

corridor installs its bridge on the first connect. A build of corridor from this repository carries a bridge for the
machine it was built on, so an app built on an Apple silicon Mac installs on that Mac at once.
