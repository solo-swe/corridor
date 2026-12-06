package com.example.corridorchat

/**
 * The Rust half (`rust/src/lib.rs`): the chat's client over corridor's own SSH client. [nextEvent] gives what
 * happened, a line at a time: its kind, a tab, then its text (the kinds are listed there).
 */
object Native {
    init {
        System.loadLibrary("corridor_example_chat_android")
    }

    /** Connects to [host] as [user], ending the session running if any. [folder] keeps the app's key. */
    @JvmStatic external fun start(folder: String, host: String, user: String, port: Int, password: String?)

    /** The user confirmed the host key with this [fingerprint]. */
    @JvmStatic external fun trust(fingerprint: String)

    /** Sends a message to the other side. */
    @JvmStatic external fun send(text: String)

    /** A connection waiting to reconnect tries now, without waiting out its backoff; any other state stays. */
    @JvmStatic external fun retry()

    /** Ends the session. */
    @JvmStatic external fun stop()

    /** The next event, or null when none came within [timeoutMs]. */
    @JvmStatic external fun nextEvent(timeoutMs: Long): String?
}
