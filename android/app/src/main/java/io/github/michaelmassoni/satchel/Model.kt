package io.github.michaelmassoni.satchel

import android.app.Application
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.satchel_ffi.AccountInfo
import uniffi.satchel_ffi.Body
import uniffi.satchel_ffi.Folder
import uniffi.satchel_ffi.Kind
import uniffi.satchel_ffi.Listing
import uniffi.satchel_ffi.Message
import uniffi.satchel_ffi.Place
import uniffi.satchel_ffi.Satchel
import uniffi.satchel_ffi.Status

enum class Screen { MAIL, SETTINGS, ADD_ACCOUNT, JOURNAL }

/** A conversation being read. */
data class Opened(
    val account: String,
    val thread: String,
    val place: Place,
    val subject: String,
    val messages: List<Message> = emptyList(),
    /** The message shown in full. */
    val current: Long? = null,
    val body: Body? = null,
)

/** What's on screen. Everything slow happens in the core, off the main thread. */
class Model(application: Application) : AndroidViewModel(application) {
    val app = application as SatchelApp

    var screen by mutableStateOf(Screen.MAIL)
    var accounts by mutableStateOf<List<AccountInfo>?>(null)
        private set
    var folders by mutableStateOf(emptyList<Folder>())
        private set
    var combined by mutableStateOf(emptyList<Kind>())
        private set
    var place by mutableStateOf<Place>(Place.All(Kind.INBOX))
        private set
    var listing by mutableStateOf<Listing?>(null)
        private set
    var refreshing by mutableStateOf(false)
        private set
    var opened by mutableStateOf<Opened?>(null)
        private set
    private var most by mutableIntStateOf(PAGE)

    /** How long the list was when older mail was last asked for, so it's asked once. */
    private var askedAt = -1

    /** Keeps the screen up to date for as long as it's visible. */
    suspend fun watch() {
        combine(app.mail.filterNotNull(), app.changes) { mail, _ -> mail }.collectLatest {
            reload(it)
            // While mail pours in, once in a while is enough.
            delay(250)
        }
    }

    private suspend fun reload(mail: Satchel) {
        val wanted = place
        class Now(
            val accounts: List<AccountInfo>,
            val folders: List<Folder>,
            val combined: List<Kind>,
            val place: Place,
            val listing: Listing,
        )
        val now = io {
            val folders = mail.folders()
            val combined = mail.combined()
            // It may have gone, or there may now be one account where there were two.
            val valid = when (wanted) {
                is Place.All -> wanted.kind in combined
                is Place.Folder -> folders.any { it.id == wanted.id }
            }
            val place = when {
                valid -> wanted
                Kind.INBOX in combined -> Place.All(Kind.INBOX)
                else -> folders.find { it.kind == Kind.INBOX }?.let { Place.Folder(it.id) }
                    ?: Place.All(Kind.INBOX)
            }
            Now(mail.accounts(), folders, combined, place, mail.list(place, most.toUInt()))
        } ?: return
        accounts = now.accounts
        folders = now.folders
        combined = now.combined
        if (place == wanted) {
            place = now.place
            listing = now.listing
        }
        opened?.let { refreshOpened(mail, it) }
    }

    fun show(next: Place) {
        screen = Screen.MAIL
        opened = null
        if (next == place) return
        place = next
        listing = null
        most = PAGE
        askedAt = -1
        withMail {
            io { it.open(next) }
            reload(it)
        }
    }

    fun title(of: Place = place): String = when (of) {
        is Place.All -> allOf(of.kind)
        is Place.Folder -> folders.find { it.id == of.id }?.title ?: ""
    }

    /** The end of the list is near. */
    fun more() {
        val size = listing?.conversations?.size ?: return
        if (listing?.more != true || size == askedAt) return
        askedAt = size
        withMail {
            // There may be more on the phone, and only then on the server.
            if (size >= most) most += PAGE else io { it.loadOlder(place) }
            reload(it)
        }
    }

    fun refresh() = withMail {
        refreshing = true
        askedAt = -1
        io { it.refresh() }
        delay(700)
        withTimeoutOrNull(30_000) {
            app.statuses.first { all -> all.values.none { it is Status.Syncing } }
        }
        refreshing = false
    }

    fun open(account: String, thread: String, subject: String?, from: Place = place) = withMail {
        val messages = io { it.messages(account, thread, from) } ?: return@withMail
        if (messages.isEmpty()) return@withMail say("That message isn't in the inbox any more")
        screen = Screen.MAIL
        val title = subject ?: ""
        opened = Opened(account, thread, from, title, messages, messages.last().id)
        load(it, messages.last(), images = false)
        markRead(it, account, thread, from)
    }

    private suspend fun markRead(mail: Satchel, account: String, thread: String, from: Place) {
        app.dismiss(account, thread)
        io { mail.setUnread(account, thread, from, false) }
        app.changed(account)
    }

    /** Replies that arrive while it's open are added, and the one being read stays put. */
    private suspend fun refreshOpened(mail: Satchel, was: Opened) {
        val messages = io { mail.messages(was.account, was.thread, was.place) } ?: return
        if (messages == was.messages || messages.isEmpty()) return
        val now = opened ?: return
        if (now.thread != was.thread || now.account != was.account) return
        opened = now.copy(messages = messages)
        if (messages.size > was.messages.size) markRead(mail, was.account, was.thread, was.place)
    }

    fun choose(message: Message) {
        val now = opened ?: return
        if (now.current == message.id) {
            opened = now.copy(current = null, body = null)
            return
        }
        opened = now.copy(current = message.id, body = null)
        withMail { load(it, message, images = false) }
    }

    fun loadImages(message: Message) = withMail { load(it, message, images = true) }

    fun trust(message: Message, sender: String) = withMail {
        io { it.trustImages(sender) }
        load(it, message, images = true)
    }

    private suspend fun load(mail: Satchel, message: Message, images: Boolean) {
        val body = io { mail.body(message.id, message.address, images) } ?: return
        opened?.takeIf { it.current == message.id }?.let { opened = it.copy(body = body) }
    }

    fun markUnread() {
        val now = opened ?: return
        opened = null
        withMail {
            io { it.setUnread(now.account, now.thread, now.place, true) }
            reload(it)
        }
    }

    fun close() {
        opened = null
    }

    fun remove(account: AccountInfo) = withMail {
        io { it.remove(account.address) }
        app.changed(account.address)
    }

    fun say(text: String) = Toast.makeText(app, text, Toast.LENGTH_LONG).show()

    fun withMail(work: suspend (Satchel) -> Unit) {
        val mail = app.mail.value ?: return
        viewModelScope.launch { work(mail) }
    }

    /** Null if it failed, which has then been said. */
    suspend fun <T> io(work: () -> T): T? = withContext(Dispatchers.IO) { runCatching(work) }
        .onFailure { say(it.message ?: "Something went wrong") }
        .getOrNull()

    private companion object {
        const val PAGE = 100
    }
}

fun allOf(kind: Kind) = when (kind) {
    Kind.INBOX -> "All Inboxes"
    Kind.DRAFTS -> "All Drafts"
    Kind.SENT -> "All Sent"
    Kind.ARCHIVE -> "All Archive"
    Kind.SPAM -> "All Spam"
    Kind.TRASH -> "All Trash"
    Kind.OTHER -> ""
}

fun iconOf(kind: Kind) = when (kind) {
    Kind.INBOX -> R.drawable.lu_inbox
    Kind.DRAFTS -> R.drawable.lu_drafts
    Kind.SENT -> R.drawable.lu_sent
    Kind.ARCHIVE -> R.drawable.lu_archive
    Kind.SPAM -> R.drawable.lu_junk
    Kind.TRASH -> R.drawable.lu_trash
    Kind.OTHER -> R.drawable.lu_folder
}
