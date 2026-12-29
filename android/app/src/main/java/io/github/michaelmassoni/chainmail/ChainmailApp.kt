package io.github.michaelmassoni.chainmail

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.drawable.Icon
import android.app.Notification
import android.os.PowerManager
import android.text.SpannableStringBuilder
import android.text.style.StyleSpan
import android.widget.Toast
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.chainmail_ffi.Action
import uniffi.chainmail_ffi.Arrival
import uniffi.chainmail_ffi.Chosen
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Listener
import uniffi.chainmail_ffi.Place
import uniffi.chainmail_ffi.Progress
import uniffi.chainmail_ffi.Chainmail
import uniffi.chainmail_ffi.Status
import uniffi.chainmail_ffi.colours

/** Owns the mail core, which runs for as long as the process does. */
class ChainmailApp : Application(), Listener {
    /** Null until it has opened, or if it couldn't. */
    val mail = MutableStateFlow<Chainmail?>(null)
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
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "chainmail:sync")
            .apply { setReferenceCounted(false) }
        sending = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "chainmail:send")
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
                val chainmail = Chainmail(filesDir.path, Vault(this), this)
                mail.value = chainmail
                if (chainmail.accounts().isNotEmpty()) MailService.start(this)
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
        val chainmail = mail.value ?: return
        val manager = getSystemService(NotificationManager::class.java)
        for (shown in manager.activeNotifications.filter { it.id == 1 && it.tag != null }) {
            val (account, thread) = shown.tag.split(' ', limit = 2).takeIf { it.size == 2 } ?: continue
            background.execute {
                val unread = runCatching { chainmail.isUnread(account, thread) }.getOrDefault(true)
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
        val colours = this.mail.value?.accounts().orEmpty()
            .associate { it.address.lowercase() to rgbOf(it.colour) }
        for (m in mail) {
            val subject = m.subject.ifBlank { "(no subject)" }
            // Opened out, it reads like the message: who, about what, and how it starts.
            // Newer versions of Android drop the bold.
            val whole = SpannableStringBuilder(subject)
            whole.setSpan(StyleSpan(Typeface.BOLD), 0, subject.length, 0)
            if (m.opening.isNotEmpty()) whole.append("\n").append(m.opening)
            val read = Notification.Action.Builder(
                Icon.createWithResource(this, R.drawable.lu_read), "Mark as read", button(m, READ),
            ).setSemanticAction(Notification.Action.SEMANTIC_ACTION_MARK_AS_READ).build()
            val delete = Notification.Action.Builder(
                Icon.createWithResource(this, R.drawable.lu_trash), "Delete", button(m, DELETE),
            ).setSemanticAction(Notification.Action.SEMANTIC_ACTION_DELETE).build()
            val notification = Notification.Builder(this, NEW_MAIL)
                .setSmallIcon(R.drawable.ic_mail)
                .setLargeIcon(initial(m.from, colours[m.account]))
                .setContentTitle(m.from)
                .setContentText(subject)
                .setStyle(Notification.BigTextStyle().bigText(whole))
                .setSubText(m.account)
                .setWhen(minOf(m.date * 1000, System.currentTimeMillis()))
                .setShowWhen(true)
                .addAction(read)
                .addAction(delete)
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

    private fun button(m: Arrival, what: String) = PendingIntent.getBroadcast(
        this,
        0,
        // Android tells these apart by their action, not by what's in them.
        Intent(this, Buttons::class.java)
            .setAction("$what ${tag(m.account, m.thread)}")
            .putExtra(BUTTON, what)
            .putExtra(ACCOUNT, m.account)
            .putExtra(THREAD, m.thread),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    /** From a notification, perhaps before the app has finished starting. */
    fun pressed(button: String, account: String, thread: String) {
        val chainmail = runBlocking { withTimeoutOrNull(8_000) { mail.filterNotNull().first() } } ?: return
        awake.acquire(60_000)
        val chosen = listOf(Chosen(account, thread, Place.All(Kind.INBOX)))
        when (button) {
            READ -> chainmail.setUnread(chosen, false)
            // There's nowhere to offer Undo, so the server can know at once.
            DELETE -> chainmail.act(chosen, Action.Delete)?.let { chainmail.settle(it.number) }
        }
        dismiss(account, thread)
        changed(account)
    }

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
        const val BUTTON = "button"
        const val READ = "read"
        const val DELETE = "delete"
        private const val GROUP = "mail"
        private const val SUMMARY = 2
        private const val STUCK = 3
    }
}

/** What an account's colour can be, the same as on the desktop. */
val COLOURS by lazy { colours().map { it.name to (0xFF000000 or it.rgb.toLong()).toInt() } }

fun rgbOf(colour: UInt) = COLOURS[colour.toInt()].second

/** Whether something dark is easier to see on this colour than something white. */
fun isLight(rgb: Int) = Color.luminance(rgb) > 0.35f

/** The first letter of a name, on the account's colour. */
private fun initial(name: String, rgb: Int?): Bitmap? {
    val letter = name.firstOrNull { it.isLetterOrDigit() }?.uppercase() ?: return null
    val size = 144
    val picture = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    val middle = size / 2f
    val canvas = Canvas(picture)
    paint.color = rgb ?: Color.GRAY
    canvas.drawCircle(middle, middle, middle, paint)
    paint.color = if (isLight(paint.color)) Color.BLACK else Color.WHITE
    paint.textAlign = Paint.Align.CENTER
    paint.textSize = size * 0.5f
    canvas.drawText(letter, middle, middle - (paint.ascent() + paint.descent()) / 2, paint)
    return picture
}

/** The buttons on a notification. */
class Buttons : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as ChainmailApp
        val account = intent.getStringExtra(ChainmailApp.ACCOUNT) ?: return
        val thread = intent.getStringExtra(ChainmailApp.THREAD) ?: return
        val button = intent.getStringExtra(ChainmailApp.BUTTON) ?: return
        val pending = goAsync()
        app.background.execute {
            try {
                app.pressed(button, account, thread)
            } catch (e: Exception) {
                app.journal.note("Couldn't $button from a notification: ${e.message}")
                app.mainExecutor.execute {
                    Toast.makeText(app, e.message ?: "Something went wrong", Toast.LENGTH_LONG).show()
                }
            } finally {
                pending.finish()
            }
        }
    }
}
