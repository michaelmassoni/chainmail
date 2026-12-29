package io.github.michaelmassoni.satchel

import android.app.Application
import android.content.Context
import android.net.Uri
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.satchel_ffi.AccountInfo
import uniffi.satchel_ffi.Action
import uniffi.satchel_ffi.Answer
import uniffi.satchel_ffi.Body
import uniffi.satchel_ffi.Chosen
import uniffi.satchel_ffi.Conversation
import uniffi.satchel_ffi.Folder
import uniffi.satchel_ffi.Kind
import uniffi.satchel_ffi.Listing
import uniffi.satchel_ffi.Message
import uniffi.satchel_ffi.Place
import uniffi.satchel_ffi.Progress
import uniffi.satchel_ffi.Satchel
import uniffi.satchel_ffi.Status
import uniffi.satchel_ffi.Unsent
import uniffi.satchel_ffi.isLarge

enum class Screen { MAIL, SETTINGS, ADD_ACCOUNT, JOURNAL, ACCOUNT, UNSENT }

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
) {
    fun chosen() = Chosen(account, thread, place)
}

/** A conversation in the list, and where it is: that's what anything done to it applies to. */
data class Listed(val c: Conversation, val place: Place, val title: String? = null) {
    val key = "${c.account} ${c.thread}"

    fun chosen() = Chosen(c.account, c.thread, place)
}

/** Something that can still be undone. */
data class Done(
    val id: ULong,
    val title: String,
    /** The message being sent, if that's what it is. */
    val letter: Long? = null,
)

/** Conversations waiting for a folder to be chosen. */
data class Moving(val chosen: List<Chosen>, val folders: List<Folder>)

/** What's being done to a folder. */
sealed interface FolderChange {
    val account: String

    /** What's chosen then goes into it. */
    data class New(
        override val account: String,
        val chosen: List<Chosen> = emptyList(),
        val inside: Long? = null,
    ) : FolderChange

    data class Rename(val folder: Folder) : FolderChange {
        override val account get() = folder.account
    }

    data class Move(val folder: Folder) : FolderChange {
        override val account get() = folder.account
    }
}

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
    var done by mutableStateOf<Done?>(null)
        private set
    var search by mutableStateOf<Search?>(null)
        private set

    /** The keys of what's selected. */
    var picked by mutableStateOf(emptySet<String>())
        private set
    var writing by mutableStateOf<Writing?>(null)
        private set
    var unsent by mutableStateOf(emptyList<Unsent>())
        private set

    /** The account whose settings are open. */
    var account by mutableStateOf<String?>(null)
    var moving by mutableStateOf<Moving?>(null)
    var folderChange by mutableStateOf<FolderChange?>(null)

    private val choices = application.getSharedPreferences("choices", Context.MODE_PRIVATE)
    var swipeRight by mutableStateOf(savedSwipe("swipe-right", Swipe.MOVE))
        private set
    var swipeLeft by mutableStateOf(savedSwipe("swipe-left", Swipe.ARCHIVE))
        private set
    private var most by mutableIntStateOf(PAGE)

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
            val unsent: List<Unsent>,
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
            val listing = mail.list(place, most.toUInt())
            Now(mail.accounts(), folders, combined, place, listing, mail.unsent())
        } ?: return
        accounts = now.accounts
        folders = now.folders
        combined = now.combined
        unsent = now.unsent
        if (unsent.none(::isStuck)) app.forgetNotSent()
        if (place == wanted) {
            place = now.place
            listing = now.listing
        }
        search?.let { find(it) }
        opened?.let { refreshOpened(mail, it) }
    }

    /** What's in the list now. */
    fun rows(): List<Listed> {
        val searching = search
            ?: return listing?.conversations.orEmpty().map { Listed(it, place) }
        return searching.results?.found.orEmpty().map { Listed(it.conversation, it.place, it.title) }
    }

    fun selected(): List<Listed> =
        if (picked.isEmpty()) emptyList() else rows().filter { it.key in picked }

    fun pick(row: Listed) {
        picked = if (row.key in picked) picked - row.key else picked + row.key
    }

    /** Everything on the phone, not just as far as the list has been scrolled. */
    fun selectAll() = withMail {
        if (search == null && listing?.more == true) {
            most = 100_000
            reload(it)
        }
        picked = rows().map { row -> row.key }.toSet()
    }

    fun unselect() {
        picked = emptySet()
    }

    fun startSearch() {
        unselect()
        search = Search(place)
    }

    fun stopSearch() {
        unselect()
        search = null
    }

    suspend fun find(s: Search) {
        val mail = app.mail.value ?: return
        if (s.isEmpty()) {
            s.results = null
            return
        }
        val wanted = s.wanted()
        val (text, narrowed) = s.text to s.narrowed(opened)
        val results = io { mail.search(text, narrowed) } ?: return
        if (s.wanted() == wanted) s.results = results
    }

    fun searchServer(s: Search) = withMail { mail ->
        val wanted = s.wanted()
        val (text, narrowed) = s.text to s.narrowed(opened)
        s.server = OnServer.BUSY
        val found = io { mail.searchServer(text, narrowed) }
        // By now it may be about something else.
        if (s.wanted() != wanted) return@withMail
        s.server = if (found == 0u) OnServer.NOTHING else OnServer.READY
        find(s)
    }

    fun readAll() = withMail {
        val now = place
        io { it.readAll(now) }
        reload(it)
    }

    fun emptySpam() = withMail { mail ->
        val now = place
        val acted = io { mail.emptySpam(now) } ?: return@withMail
        done = Done(acted.number, moved(acted.count, "moved to Trash", "Moved to Trash"))
        reload(mail)
    }

    fun show(next: Place) {
        screen = Screen.MAIL
        opened = null
        stopSearch()
        if (next == place) return
        place = next
        listing = null
        most = PAGE
        withMail {
            io { it.open(next) }
            reload(it)
        }
    }

    fun showUnsent() {
        opened = null
        screen = Screen.UNSENT
    }

    /** Never recolour formatted mail. */
    var originalColours by mutableStateOf(choices.getBoolean("original-colours", false))
        private set

    /** The one message shown in its original colours anyway. */
    var original by mutableStateOf<Long?>(null)

    fun keepColours(on: Boolean) {
        originalColours = on
        choices.edit().putBoolean("original-colours", on).apply()
    }

    private fun savedSwipe(key: String, usual: Swipe) =
        Swipe.entries.find { it.name == choices.getString(key, null) } ?: usual

    fun setSwipe(right: Boolean, swipe: Swipe) {
        if (right) swipeRight = swipe else swipeLeft = swipe
        choices.edit().putString(if (right) "swipe-right" else "swipe-left", swipe.name).apply()
    }

    /** What's folded away in the list of folders. */
    var closed by mutableStateOf(choices.getStringSet("closed", null).orEmpty().toSet())
        private set

    fun toggle(key: String) {
        closed = if (key in closed) closed - key else closed + key
        choices.edit().putStringSet("closed", closed).apply()
    }

    /** What kind of folder a place shows. */
    fun kindOf(of: Place): Kind = when (of) {
        is Place.All -> of.kind
        is Place.Folder -> folders.find { it.id == of.id }?.kind ?: Kind.OTHER
    }

    fun title(of: Place = place): String = when (of) {
        is Place.All -> allOf(of.kind)
        is Place.Folder -> folders.find { it.id == of.id }?.title ?: ""
    }

    /** The end of the list is near, so shows more. There may be some on the phone, and only then on the server. */
    fun more() {
        val now = listing ?: return
        when {
            now.more -> withMail {
                most = maxOf(most, now.conversations.size + PAGE)
                reload(it)
            }
            // What's been asked for has to come first.
            now.missing > 0u && now.pending.isEmpty() -> withMail {
                io { it.loadOlder(place) }
                reload(it)
            }
        }
    }

    fun refresh() = withMail {
        refreshing = true
        io {
            // Puts what's being looked at first.
            it.open(place)
            it.refresh()
        }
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
        original = null
        opened = Opened(account, thread, from, title, messages, messages.last().id)
        load(it, messages.last(), images = false)
        markRead(it, account, thread, from)
    }

    private suspend fun markRead(mail: Satchel, account: String, thread: String, from: Place) {
        app.dismiss(account, thread)
        io { mail.setUnread(listOf(Chosen(account, thread, from)), false) }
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
        val now = opened ?: return
        val body = io { mail.body(now.account, message.id, message.address, images) } ?: return
        opened?.takeIf { it.current == message.id }?.let { opened = it.copy(body = body) }
    }

    fun markUnread() {
        val now = opened ?: return
        opened = null
        withMail {
            io { it.setUnread(listOf(now.chosen()), true) }
            reload(it)
        }
    }

    /**
     * Moves conversations out of where they are, and offers Undo. True if they're gone from there.
     * Finishes even if the row that asked is gone by then.
     */
    suspend fun act(chosen: List<Chosen>, action: Action): Boolean {
        val mail = app.mail.value ?: return false
        return viewModelScope.async {
            val acted = io { mail.act(chosen, action) } ?: return@async false
            for (c in chosen) app.dismiss(c.account, c.thread)
            if (chosen.any { it.account == opened?.account && it.thread == opened?.thread }) opened = null
            picked = picked - chosen.map { "${it.account} ${it.thread}" }.toSet()
            done = Done(acted.number, describe(action, acted.count))
            reload(mail)
            true
        }.await()
    }

    fun actLater(chosen: List<Chosen>, action: Action) {
        viewModelScope.launch { act(chosen, action) }
    }

    private fun describe(action: Action, count: UInt): String {
        val to = (action as? Action.Move)?.let { move -> folders.find { it.id == move.folder }?.title }
        return when (action) {
            is Action.Archive -> moved(count, "archived", "Archived")
            is Action.Delete -> moved(count, "moved to Trash", "Moved to Trash")
            is Action.Spam -> moved(count, "marked as spam", "Marked as spam")
            is Action.NotSpam -> moved(count, "moved to Inbox", "Moved to Inbox")
            is Action.Move -> "moved to ${to ?: "folder"}".let {
                moved(count, it, it.replaceFirstChar(Char::uppercase))
            }
        }
    }

    private fun moved(count: UInt, several: String, one: String) =
        if (count > 1u) "$count conversations $several" else one

    fun undo(what: Done) = withMail {
        val undone = io { it.undo(what.id) } ?: return@withMail
        if (done == what) done = null
        if (!undone) say("It's too late to undo that") else what.letter?.let(::edit)
        reload(it)
    }

    /** Ends the chance to undo. Also called when leaving the app, so nothing is left waiting. */
    fun settle(what: Done? = done) {
        if (what == null) return
        if (done == what) done = null
        val mail = app.mail.value ?: return
        // Not tied to this screen, which may be on its way out.
        app.background.execute {
            if (what.letter != null) app.stayAwakeToSend()
            runCatching { mail.settle(what.id) }
        }
    }

    /** Returns when it's done, or when it couldn't be, which has then been said. */
    suspend fun change(change: FolderChange, inside: Long?, title: String) {
        val mail = app.mail.value ?: return
        // Not tied to the dialog: turning the phone mustn't stop this halfway.
        viewModelScope.launch {
            var id: Long? = null
            io {
                when (change) {
                    is FolderChange.New -> id = mail.createFolder(change.account, inside, title)
                    is FolderChange.Rename -> mail.renameFolder(change.folder.id, title)
                    is FolderChange.Move -> mail.moveFolder(change.folder.id, inside)
                }
            } ?: return@launch
            if (folderChange == change) folderChange = null
            reload(mail)
            if (change !is FolderChange.New) return@launch
            val to = id
            when {
                change.chosen.isEmpty() -> say("Created $title")
                to != null -> act(change.chosen, Action.Move(to))
                else -> say("Created $title, but nothing was moved")
            }
        }.join()
    }

    /** Null until the settings have been opened. */
    var days by mutableStateOf<Long?>(null)
        private set
    var combinedChoices by mutableStateOf(emptyList<Kind>())
        private set

    suspend fun loadPreferences() {
        val mail = app.mail.value ?: return
        days = io { mail.days() }
        combinedChoices = io { mail.combinedChoices() } ?: return
    }

    fun download(wanted: Long) = withMail {
        io { it.setDays(wanted) }
        loadPreferences()
    }

    fun combine(kind: Kind, on: Boolean) = withMail {
        io { it.combine(kind, on) }
        loadPreferences()
        reload(it)
    }

    fun chooseFolder(chosen: List<Chosen>) = withMail {
        val folders = io { it.destinations(chosen) } ?: return@withMail
        moving = Moving(chosen, folders)
    }

    fun setUnread(chosen: List<Chosen>, unread: Boolean) = withMail {
        io { it.setUnread(chosen, unread) }
        if (!unread) for (c in chosen) app.dismiss(c.account, c.thread)
        unselect()
        reload(it)
    }

    fun setStarred(chosen: List<Chosen>, starred: Boolean) = withMail {
        io { it.setStarred(chosen, starred) }
        unselect()
        reload(it)
    }

    /** Leaves the mailing list a message came from, once that's been agreed to. */
    fun unsubscribe(message: Message) = withMail { mail ->
        say("Unsubscribing…")
        io { mail.unsubscribe(message.id) } ?: return@withMail
        say("Unsubscribed. It can take a few days to stop.")
    }

    fun unsubscribeByMail(message: Message) = withMail { mail ->
        val now = opened ?: return@withMail
        val letter = io { mail.unsubscribeLetter(now.account, message.id) } ?: return@withMail
        start(Writing(letter, reopened = false))
    }

    /** Starts a message, from what another app gave or from nothing. */
    fun write(shared: Shared = Shared("", emptyList())) = withMail { mail ->
        val letter = io { mail.write(shared.link, place) } ?: return@withMail
        start(Writing(letter, reopened = false))
        writing?.let { attach(it, shared.files) }
    }

    fun answer(kind: Answer) = withMail { mail ->
        val now = opened ?: return@withMail
        val message = now.messages.find { it.id == now.current } ?: now.messages.last()
        val letter = io {
            val when_ = Instant.ofEpochSecond(mail.writtenAt(message.id) ?: message.date)
                .atZone(ZoneId.systemDefault())
                .format(DateTimeFormatter.ofPattern("d MMMM yyyy 'at' HH:mm", Locale.ENGLISH))
            mail.answer(now.account, message.id, kind, when_)
        } ?: return@withMail
        start(Writing(letter, reopened = false))
    }

    /** Opens a draft or unsent message again. */
    fun edit(id: Long) = withMail { mail ->
        if (writing?.id == id) return@withMail
        val letter = io { mail.edit(id) } ?: return@withMail
        start(Writing(letter, reopened = true))
        reload(mail)
    }

    /** Android stopped the app while this was being written. */
    fun resume(id: Long) = withMail { mail ->
        val letter = withContext(Dispatchers.IO) { runCatching { mail.edit(id) } }.getOrNull()
        if (letter != null) start(Writing(letter, reopened = true))
    }

    private suspend fun start(next: Writing) {
        // Another app can start one while this is open.
        writing?.let { if (it.changed() || it.reopened) putAwayNow(it) else drop(it) }
        writing = next
    }

    suspend fun keep(w: Writing) {
        val mail = app.mail.value ?: return
        val typed = w.typed()
        io { mail.save(w.id, typed) }
    }

    fun closeWriting() = withMail { mail ->
        val w = writing ?: return@withMail
        val typed = w.typed()
        val blank = w.copying == 0 && (io { mail.isBlank(w.id, typed) } ?: return@withMail)
        when {
            blank -> drop(w)
            w.changed() -> w.asking = Ask.CLOSE
            w.reopened -> putAwayNow(w)
            else -> drop(w)
        }
    }

    fun putAway(w: Writing) = withMail { putAwayNow(w) }

    private suspend fun putAwayNow(w: Writing) {
        val mail = app.mail.value ?: return
        val typed = w.typed()
        io { mail.save(w.id, typed) } ?: return
        if (writing === w) writing = null
        say("Draft saved in Unsent")
        reload(mail)
    }

    fun discard(w: Writing) = withMail { drop(w) }

    private suspend fun drop(w: Writing) {
        val mail = app.mail.value ?: return
        io { mail.discard(w.id) } ?: return
        if (writing === w) writing = null
        reload(mail)
    }

    fun send(w: Writing, sure: Boolean = false) {
        if (w.busy) return
        if (w.copying > 0) return say("Files are still being attached")
        if (!sure && isLarge(w.files.fold(0uL) { all, f -> all + f.size })) {
            w.asking = Ask.LARGE
            return
        }
        w.busy = true
        val typed = w.typed()
        withMail { mail ->
            if (!sure && io { mail.lacksAttachment(w.id, typed) } == true) {
                w.asking = Ask.NO_FILE
                w.busy = false
                return@withMail
            }
            withContext(Dispatchers.IO) { runCatching { mail.send(w.id, typed) } }.onSuccess {
                if (writing === w) writing = null
                done = Done(it, "Sending…", w.id)
            }.onFailure { e ->
                w.problem = e.message?.replaceFirstChar(Char::uppercase) ?: "It couldn't be sent"
            }
            w.busy = false
            reload(mail)
        }
    }

    fun attach(w: Writing, files: List<Uri>) {
        if (files.isNotEmpty()) w.problem = null
        for (file in files) {
            w.copying++
            withMail { mail ->
                withContext(Dispatchers.IO) {
                    runCatching {
                        copyIn(app, file) { name, kind, path -> mail.attach(w.id, name, kind, path) }
                    }
                }.onFailure {
                    // Stays on screen, so the message doesn't go without it unnoticed.
                    w.problem = if (it is TooLarge) it.message
                    else "A file couldn't be attached. Try attaching it again."
                }
                io { mail.enclosed(w.id) }?.let { w.files = it }
                w.copying--
            }
        }
    }

    fun detach(w: Writing, file: Long) = withMail { mail ->
        io { mail.detach(w.id, file) }
        io { mail.enclosed(w.id) }?.let { w.files = it }
    }

    fun leaveOut(w: Writing) = withMail { mail ->
        val typed = w.typed()
        io { mail.leaveOut(w.id, typed) } ?: return@withMail
        w.original = null
    }

    fun quoteAsText(w: Writing) = withMail { mail ->
        val typed = w.typed()
        w.fill(io { mail.quoteAsText(w.id, typed) } ?: return@withMail)
        w.original = null
    }

    fun sendFrom(w: Writing, address: String) = withMail { mail ->
        val typed = w.typed()
        w.fill(io { mail.changeSender(typed, address) } ?: return@withMail)
    }

    suspend fun senders(current: String) = app.mail.value?.let { mail ->
        io { mail.senders(current) }
    }

    suspend fun suggest(text: String, cursor: UInt) = app.mail.value?.let { mail ->
        io { mail.suggest(text, cursor) }
    }

    suspend fun setAccount(address: String, name: String, signature: String, any: Boolean, colour: UInt) {
        val mail = app.mail.value ?: return
        io { mail.setAccount(address, name, signature, any, colour) }
        accounts = io { mail.accounts() } ?: return
    }

    /** Leaving the app: nothing should be lost if Android stops it. */
    fun saveWriting() {
        val w = writing ?: return
        val mail = app.mail.value ?: return
        val typed = w.typed()
        app.background.execute { runCatching { mail.save(w.id, typed) } }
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

/** It needs the user to decide what to do. */
fun isStuck(m: Unsent) = m.progress == Progress.FAILED || m.progress == Progress.UNSURE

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
