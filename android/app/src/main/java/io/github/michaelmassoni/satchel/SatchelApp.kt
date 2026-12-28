package io.github.michaelmassoni.satchel

import android.Manifest
import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.PackageManager
import android.app.Notification
import android.os.PowerManager
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import uniffi.satchel_ffi.Arrival
import uniffi.satchel_ffi.Listener
import uniffi.satchel_ffi.Satchel
import uniffi.satchel_ffi.Status

/** Owns the mail core, which runs for as long as the process does. */
class SatchelApp : Application(), Listener {
    /** Null until it has opened, or if it couldn't. */
    val mail = MutableStateFlow<Satchel?>(null)
    val failure = MutableStateFlow<String?>(null)
    val statuses = MutableStateFlow(emptyMap<String, Status>())

    /** Goes up whenever there may be something new to show. */
    val changes = MutableStateFlow(0)
    lateinit var journal: Journal
        private set

    /** For calls into the core, which may block. */
    val background = Executors.newCachedThreadPool()
    private lateinit var awake: PowerManager.WakeLock

    override fun onCreate() {
        super.onCreate()
        journal = Journal(File(filesDir, "journal.txt"))
        awake = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "satchel:sync")
            .apply { setReferenceCounted(false) }
        getSystemService(NotificationManager::class.java).createNotificationChannels(
            listOf(
                NotificationChannel(NEW_MAIL, "New mail", NotificationManager.IMPORTANCE_DEFAULT),
                NotificationChannel(CONNECTED, "Connection", NotificationManager.IMPORTANCE_MIN)
                    .apply { description = "You can hide this one. Mail still arrives." },
            ),
        )
        Native.start(this)
        journal.note("App started")
        background.execute {
            try {
                val satchel = Satchel(filesDir.path, Vault(this), this)
                mail.value = satchel
                if (satchel.accounts().isNotEmpty()) MailService.start(this)
            } catch (e: Exception) {
                failure.value = e.message
            }
        }
    }

    /** Keeps the phone awake long enough to check for mail. */
    fun check() {
        awake.acquire(60_000)
        background.execute { mail.value?.check() }
    }

    override fun changed(account: String) = changes.update { it + 1 }

    override fun status(account: String, status: Status) {
        val before = statuses.value[account]
        statuses.update { it + (account to status) }
        when (status) {
            is Status.Syncing -> awake.acquire(60_000)
            is Status.UpToDate -> if (before.isTrouble()) journal.note("$account: back online")
            is Status.Offline -> if (!before.isTrouble()) journal.note("$account: ${status.why}")
            is Status.SignInNeeded -> journal.note("$account: needs signing in")
        }
        if (statuses.value.values.none { it is Status.Syncing } && awake.isHeld) awake.release()
    }

    override fun newMail(mail: List<Arrival>) {
        for (m in mail) {
            val late = System.currentTimeMillis() / 1000 - m.date
            journal.note("${m.account}: new mail, ${late}s after it was sent")
        }
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
            != PackageManager.PERMISSION_GRANTED
        ) return
        val manager = getSystemService(NotificationManager::class.java)
        for (m in mail) {
            val notification = Notification.Builder(this, NEW_MAIL)
                .setSmallIcon(R.drawable.ic_mail)
                .setContentTitle(m.from)
                .setContentText(m.subject)
                .setContentIntent(open())
                .setAutoCancel(true)
                .build()
            // Another reply in the same conversation replaces the last one.
            manager.notify("${m.account} ${m.thread}", 1, notification)
        }
    }

    override fun problem(message: String) = journal.note(message)

    fun open(): PendingIntent = PendingIntent.getActivity(
        this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
    )

    private fun Status?.isTrouble() = this is Status.Offline || this is Status.SignInNeeded

    companion object {
        const val NEW_MAIL = "new-mail"
        const val CONNECTED = "connected"
    }
}
