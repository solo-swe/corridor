package com.example.corridorchat

import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.View
import android.view.WindowInsets
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/**
 * The chat's one screen: where to connect, the first connection's steps (the key to add on the host, the host key to
 * confirm, a password, a login to approve), then the chat with the desktop's `chat serve`.
 */
class MainActivity : Activity() {
    private lateinit var host: EditText
    private lateinit var user: EditText
    private lateinit var port: EditText
    private lateinit var status: TextView
    private lateinit var keyCommand: TextView
    private lateinit var copyKey: Button
    private lateinit var approve: Button
    private lateinit var transcript: TextView
    private lateinit var scroll: ScrollView
    private lateinit var message: EditText

    private var approveUrl: String? = null

    /** Whether the Rust half's events are handed to this screen: while it shows. */
    @Volatile private var pumping = false
    private var pump: Thread? = null

    /**
     * A network that comes back (Wi-Fi on again, another network taking over) ends the wait for the next attempt:
     * corridor doesn't watch the network itself.
     */
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = Native.retry()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val saved = getPreferences(MODE_PRIVATE)
        host = field("host (studio.local)", saved.getString("host", "")!!)
        user = field("user", saved.getString("user", "")!!)
        port = field("port", saved.getString("port", "22")!!).apply {
            inputType = InputType.TYPE_CLASS_NUMBER
        }
        val connect = button("Connect") { connect(null) }
        status = TextView(this).apply { text = "not connected" }
        keyCommand = TextView(this).apply {
            setTextIsSelectable(true)
            visibility = View.GONE
        }
        copyKey = button("Copy the command that adds this app's key") {
            val clipboard = getSystemService(ClipboardManager::class.java)
            clipboard.setPrimaryClip(ClipData.newPlainText("authorized_keys command", keyCommand.text))
        }.apply { visibility = View.GONE }
        approve = button("Approve the login") {
            approveUrl?.let { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(it))) }
        }.apply { visibility = View.GONE }
        transcript = TextView(this).apply { setTextIsSelectable(true) }
        scroll = ScrollView(this).apply { addView(transcript) }
        message = field("message", "")
        val send = button("Send") { send() }

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(32, 32, 32, 32)
            for (view in listOf(host, user, port, connect, status, keyCommand, copyKey, approve)) {
                addView(view)
            }
            addView(scroll, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
            addView(message)
            addView(send)
        }
        keepClearOfBars(column)
        setContentView(column)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
    }

    /**
     * Keeps [view] clear of the status and navigation bars and the keyboard: from Android 15 an app is drawn edge to
     * edge, under them.
     */
    private fun keepClearOfBars(view: View) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            view.setOnApplyWindowInsetsListener { v, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime())
                v.setPadding(32 + bars.left, 32 + bars.top, 32 + bars.right, 32 + bars.bottom)
                WindowInsets.CONSUMED
            }
        } else {
            view.fitsSystemWindows = true
        }
    }

    override fun onStart() {
        super.onStart()
        pumping = true
        // One thread at a time: one from before the screen last stopped may still be waiting.
        if (pump?.isAlive != true) {
            pump = Thread {
                while (pumping) {
                    val event = Native.nextEvent(500) ?: continue
                    runOnUiThread { handle(event) }
                }
            }.apply { start() }
        }
        // Back on screen: Android may have cut the connection while the app was away, and the backoff may have grown
        // long since. A connection waiting to reconnect tries now.
        Native.retry()
    }

    override fun onStop() {
        pumping = false
        super.onStop()
    }

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        Native.stop()
        super.onDestroy()
    }

    private fun field(hint: String, value: String) = EditText(this).apply {
        this.hint = hint
        setText(value)
        isSingleLine = true
    }

    private fun button(label: String, onClick: () -> Unit) = Button(this).apply {
        text = label
        setOnClickListener { onClick() }
    }

    /** Connects with the form's host, user and port, and [password] when the user gave one. */
    private fun connect(password: String?) {
        getPreferences(MODE_PRIVATE).edit()
            .putString("host", host.text.toString())
            .putString("user", user.text.toString())
            .putString("port", port.text.toString())
            .apply()
        approve.visibility = View.GONE
        Native.start(
            filesDir.absolutePath,
            host.text.toString().trim(),
            user.text.toString().trim(),
            port.text.toString().toIntOrNull() ?: 22,
            password,
        )
    }

    private fun send() {
        val text = message.text.toString().trim()
        if (text.isEmpty()) return
        say("me: $text")
        Native.send(text)
        message.setText("")
    }

    /** Adds a line to the transcript, and scrolls to it. */
    private fun say(line: String) {
        transcript.append(line + "\n")
        scroll.post { scroll.fullScroll(View.FOCUS_DOWN) }
    }

    private fun handle(event: String) {
        // For following a session from a computer: adb logcat -s corridorchat
        Log.i("corridorchat", event)
        val kind = event.substringBefore('\t')
        val text = event.substringAfter('\t')
        when (kind) {
            "key" -> {
                keyCommand.text = text
                keyCommand.visibility = View.VISIBLE
                copyKey.visibility = View.VISIBLE
            }
            "hostkey" -> confirmHostKey(text)
            "password" -> askPassword(text)
            "approve" -> {
                approveUrl = text
                approve.visibility = View.VISIBLE
                status.text = "approve the login in the browser"
            }
            "state" -> {
                status.text = text
                if (text.startsWith("connected")) approve.visibility = View.GONE
            }
            "them" -> say("them: $text")
            "ack" -> say("✓ ($text ms)")
            else -> say("-- $text")
        }
    }

    private fun confirmHostKey(fingerprint: String) {
        AlertDialog.Builder(this)
            .setTitle("Trust this host?")
            .setMessage(
                "Its key is\n$fingerprint\n\nCheck it on the host first: " +
                    "ssh-keyscan -t ed25519 localhost | ssh-keygen -lf -",
            )
            .setPositiveButton("Trust") { _, _ -> Native.trust(fingerprint) }
            .setNegativeButton("Cancel") { _, _ ->
                Native.stop()
                status.text = "the host's key wasn't trusted"
            }
            .setCancelable(false)
            .show()
    }

    private fun askPassword(reason: String) {
        val password = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        AlertDialog.Builder(this)
            .setTitle("${user.text}@${host.text}'s password")
            .setMessage("The host didn't take this app's key ($reason).")
            .setView(password)
            .setPositiveButton("Log in") { _, _ -> connect(password.text.toString()) }
            .setNegativeButton("Cancel") { _, _ -> Native.stop() }
            .setCancelable(false)
            .show()
    }
}
