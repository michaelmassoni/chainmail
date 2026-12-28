package io.github.michaelmassoni.satchel

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.app.Notification
import android.os.PowerManager
import android.widget.Toast
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import uniffi.satchel_ffi.Arrival
import uniffi.satchel_ffi.Listener
import uniffi.satchel_ffi.Progress
import uniffi.satchel_ffi.Satchel
import uniffi.satchel_ffi.Status

/** Owns the mail core, which runs for as long as the process does. */
class SatchelApp : Application(), Listener {
    /** Null until it has opened, or if it couldn't. */
    val mail = MutableStateFlow<Satchel?>(null)
    val failure = MutableStateFlow<String?>(null)
    val statuses = MutableStateFlow(emptyMap<String, Status>())

    /** How many messages are left to download into each folder. */
    val leftToGo = MutableStateFlow(emptyMap<Long, UInt>())

    /** Goes up whenever there may be something new to show. */
    val changes = MutableStateFlow(0)
    lateinit var journal: Journal
        private set

    /** For calls into the core, which may block. */
    val background = Executors.newCachedThreadPool()
    private lateinit var awake: PowerManager.WakeLock
    private lateinit var sending: PowerManager.WakeLock

    /** Whether the app is on screen. */
    @Volatile
    var visible = false

    override fun onCreate() {
        super.onCreate()
        journal = Journal(File(filesDir, "journal.txt"))
        awake = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "satchel:sync")
            .apply { setReferenceCounted(false) }
        sending = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "satchel:send")
            .apply { setReferenceCounted(false) }
        getSystemService(NotificationManager::class.java).createNotificationChannels(
            listOf(
                NotificationChannel(NOT_SENT, "Unsent mail", NotificationManager.IMPORTANCE_DEFAULT)
                    .apply { description = "When a message couldn't be sent" },
                NotificationChannel(NEW_MAIL, "New mail", NotificationManager.IMPORTANCE_DEFAULT),
                NotificationChannel(CONNECTED, "Connection", NotificationManager.IMPORTANCE_MIN)
                    .apply { description = "You can hide this one. Mail still arrives." },
            ),
        )
        Native.start(this)
        journal.note("App started")
        clearOpened(this)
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

    /** Keeps the phone awake while a message goes, for a few minutes at most. */
    fun stayAwakeToSend() = sending.acquire(180_000)

    private fun sendingEnded() {
        if (sending.isHeld) sending.release()
        changes.update { it + 1 }
    }

    override fun sent(account: String) {
        sendingEnded()
        if (visible) mainExecutor.execute {
            Toast.makeText(this, "Message sent", Toast.LENGTH_SHORT).show()
        }
    }

    override fun notSent(account: String) {
        sendingEnded()
        val stuck = runCatching { mail.value?.unsent() }.getOrNull()?.firstOrNull(::isStuck) ?: return
        val unsure = stuck.progress == Progress.UNSURE
        val show = Intent(this, MainActivity::class.java).setAction(UNSENT)
        val notification = Notification.Builder(this, NOT_SENT)
            .setSmallIcon(R.drawable.ic_mail)
            .setContentTitle(if (unsure) "A message may not have been sent" else "Message not sent")
            .setContentText(stuck.subject.ifBlank { "To ${stuck.to}" })
            .setContentIntent(PendingIntent.getActivity(this, 0, show, PendingIntent.FLAG_IMMUTABLE))
            .setCategory(Notification.CATEGORY_ERROR)
            .setAutoCancel(true)
            .build()
        getSystemService(NotificationManager::class.java).notify(STUCK, notification)
    }

    fun forgetNotSent() = getSystemService(NotificationManager::class.java).cancel(STUCK)

    override fun changed(account: String) {
        changes.update { it + 1 }
        tidyNotifications()
    }

    /** Mail read on another device needs no notification here. */
    private fun tidyNotifications() {
        val satchel = mail.value ?: return
        val manager = getSystemService(NotificationManager::class.java)
        for (shown in manager.activeNotifications.filter { it.id == 1 && it.tag != null }) {
            val (account, thread) = shown.tag.split(' ', limit = 2).takeIf { it.size == 2 } ?: continue
            background.execute {
                val unread = runCatching { satchel.isUnread(account, thread) }.getOrDefault(true)
                if (!unread) dismiss(account, thread)
            }
        }
    }

    fun dismiss(account: String, thread: String) {
        val manager = getSystemService(NotificationManager::class.java)
        val gone = tag(account, thread)
        manager.cancel(gone, 1)
        val left = manager.activeNotifications.any { it.id == 1 && it.tag != null && it.tag != gone }
        if (!left) manager.cancel(SUMMARY)
    }

    private fun tag(account: String, thread: String) = "$account $thread"

    override fun loading(folder: Long, left: UInt) = leftToGo.update { it + (folder to left) }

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
        val manager = getSystemService(NotificationManager::class.java)
        if (!manager.areNotificationsEnabled()) return
        for (m in mail) {
            val notification = Notification.Builder(this, NEW_MAIL)
                .setSmallIcon(R.drawable.ic_mail)
                .setContentTitle(m.from)
                .setContentText(m.subject)
                .setContentIntent(open(m))
                .setCategory(Notification.CATEGORY_EMAIL)
                .setGroup(GROUP)
                .setGroupAlertBehavior(Notification.GROUP_ALERT_CHILDREN)
                .setAutoCancel(true)
                .build()
            // Another reply in the same conversation replaces the last one.
            manager.notify(tag(m.account, m.thread), 1, notification)
        }
        // What they fold into. Tapping it shows the inbox.
        val inbox = Intent(this, MainActivity::class.java).setAction(INBOX)
        val group = Notification.Builder(this, NEW_MAIL)
            .setSmallIcon(R.drawable.ic_mail)
            .setContentIntent(PendingIntent.getActivity(this, 0, inbox, PendingIntent.FLAG_IMMUTABLE))
            .setCategory(Notification.CATEGORY_EMAIL)
            .setGroup(GROUP)
            .setGroupSummary(true)
            .setGroupAlertBehavior(Notification.GROUP_ALERT_CHILDREN)
            .setAutoCancel(true)
            .build()
        manager.notify(SUMMARY, group)
    }

    override fun problem(message: String) = journal.note(message)

    /** Opens the app, at a message if there is one. */
    fun open(m: Arrival? = null): PendingIntent {
        val intent = Intent(this, MainActivity::class.java)
        if (m != null) {
            // Android tells these apart by their action, not by what's in them.
            intent.setAction(tag(m.account, m.thread))
                .putExtra(ACCOUNT, m.account)
                .putExtra(THREAD, m.thread)
                .putExtra(SUBJECT, m.subject)
        }
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return PendingIntent.getActivity(this, 0, intent, flags)
    }

    private fun Status?.isTrouble() = this is Status.Offline || this is Status.SignInNeeded

    companion object {
        const val NEW_MAIL = "new-mail"
        const val CONNECTED = "connected"
        const val NOT_SENT = "not-sent"
        const val INBOX = "inbox"
        const val UNSENT = "unsent"
        const val ACCOUNT = "account"
        const val THREAD = "thread"
        const val SUBJECT = "subject"
        private const val GROUP = "mail"
        private const val SUMMARY = 2
        private const val STUCK = 3
    }
}
