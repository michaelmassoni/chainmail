package io.github.michaelmassoni.chainmail

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.os.PowerManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import com.google.android.gms.auth.api.identity.AuthorizationResult
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.ApiException
import com.google.android.gms.common.api.CommonStatusCodes
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Place
import uniffi.chainmail_ffi.Servers
import uniffi.chainmail_ffi.findServers

/** The pages of the first start, in order. Adding an account later uses the middle three. */
enum class SetupPage { WELCOME, NOTIFICATIONS, BATTERY, ADDRESS, PASSWORD, NAME, ACCOUNTS }

/**
 * Where setting up has got to. It outlives the screen, so turning the phone halfway through
 * signing in loses nothing.
 */
class Setup(
    private val model: Model,
    private val scope: CoroutineScope,
    private val saved: SavedStateHandle,
) {
    private val app = model.app
    private val choices = app.getSharedPreferences("choices", Context.MODE_PRIVATE)

    /** Null while there's nothing to set up. */
    var page by mutableStateOf<SetupPage?>(null)
        private set

    /** Still true if the app was closed before the last page. */
    var unfinished by mutableStateOf(choices.getBoolean(UNFINISHED, false))
        private set

    /** Said "Not now" to one of Android's permissions. Only the settings offer them after that. */
    var declined by mutableStateOf(choices.getBoolean(DECLINED, false))
        private set

    var address by mutableStateOf(saved[ADDRESS] ?: "")
        private set

    /** Kept here and not by the screen, which would let Android write it to disk. */
    var password by mutableStateOf("")
    var servers by mutableStateOf<Servers?>(null)

    /** The servers were looked up, so they only need checking. */
    var found by mutableStateOf(false)
        private set
    var name by mutableStateOf("")
    var busy by mutableStateOf<String?>(null)
        private set
    var problem by mutableStateOf<String?>(null)
        private set

    /** Google doesn't know the address on this phone, so it has to be added to Android first. */
    var stranger by mutableStateOf(false)
        private set

    /** Google's sign-in didn't work out, so there's another way in to offer. */
    var refused by mutableStateOf(false)
        private set

    /** Signing in to Gmail with an app password, which needs nothing from Google Cloud. */
    var appPassword by mutableStateOf(false)
        private set

    /** Google's own page, to be opened by the screen. */
    var consent by mutableStateOf<PendingIntent?>(null)
    private var job: Job? = null

    /** Goes up with each task, so one that was called off changes nothing any more. */
    private var turn = 0

    /** Signing in can't be called off once the password is on its way. */
    private var committed = false

    /** For the first start, or after the last account was removed. */
    fun begin() {
        if (unfinished && page != null) return
        val some = model.accounts.orEmpty().isNotEmpty()
        val before = saved.get<String>(PAGE)?.let(SetupPage::valueOf)
        choices.edit().putBoolean(UNFINISHED, true).apply()
        unfinished = true
        when {
            // Android stopped the app, perhaps while a password was being looked up elsewhere.
            before != null && before < SetupPage.ADDRESS -> show(before)
            before == SetupPage.PASSWORD && saved.get<Boolean>(APP) == true -> useAppPassword()
            before in SIGNING_IN && address.isNotBlank() -> show(SetupPage.ADDRESS)
            some -> show(SetupPage.ACCOUNTS)
            choices.getBoolean(FINISHED, false) -> start()
            else -> show(SetupPage.WELCOME)
        }
    }

    /** To add an account, the first or another. */
    fun start() {
        type("")
        password = ""
        servers = null
        name = ""
        problem = null
        show(SetupPage.ADDRESS)
    }

    private fun show(next: SetupPage) {
        page = next
        problem = null
        saved[PAGE] = next.name.takeIf { unfinished }
    }

    fun type(text: String) {
        address = text
        problem = null
        stranger = false
        refused = false
        saved[ADDRESS] = text
    }

    /** Leaves out what Android already allows. */
    fun afterPermission(now: SetupPage) = show(
        when {
            now < SetupPage.NOTIFICATIONS && !mayNotify(app) -> SetupPage.NOTIFICATIONS
            now < SetupPage.BATTERY && !mayStayConnected(app) -> SetupPage.BATTERY
            else -> SetupPage.ADDRESS
        },
    )

    fun decline(now: SetupPage) {
        declined = true
        choices.edit().putBoolean(DECLINED, true).apply()
        afterPermission(now)
    }

    /** Whether there's a page to go back to. Otherwise, back leaves. */
    fun hasBack(): Boolean = when (page) {
        null, SetupPage.WELCOME, SetupPage.ACCOUNTS -> false
        SetupPage.ADDRESS -> busy != null || (unfinished &&
            (model.accounts.orEmpty().isNotEmpty() || !choices.getBoolean(FINISHED, false)))
        else -> true
    }

    fun back() {
        if (committed) return
        if (busy != null) {
            turn++
            job?.cancel()
            busy = null
            return
        }
        when (page) {
            SetupPage.PASSWORD -> show(SetupPage.ADDRESS)
            SetupPage.NAME -> saveName()
            SetupPage.ADDRESS ->
                show(if (model.accounts.orEmpty().isEmpty()) SetupPage.WELCOME else SetupPage.ACCOUNTS)
            SetupPage.BATTERY ->
                show(if (mayNotify(app)) SetupPage.WELCOME else SetupPage.NOTIFICATIONS)
            else -> show(SetupPage.WELCOME)
        }
    }

    fun finish() {
        choices.edit().putBoolean(FINISHED, true).putBoolean(UNFINISHED, false).apply()
        unfinished = false
        saved[PAGE] = null
        model.show(Place.All(Kind.INBOX))
    }

    fun hasAddress() = address.trim().let { it.indexOf('@') in 1..<it.lastIndex }

    private fun domain() = address.trim().substringAfterLast('@').lowercase()

    /** Works out how this address signs in: with Google, or with a password. */
    fun findOut() {
        if (!hasAddress()) return
        if (domain() in GMAIL) return google()
        work("Finding your mail servers…") {
            // Without a connection, the lookup would only say that there's nothing to find.
            check(app.getSystemService(ConnectivityManager::class.java).activeNetwork != null) {
                "There's no internet connection. Try again once you're online."
            }
            val who = address.trim()
            val servers = withContext(Dispatchers.IO) { findServers(who) }
            // A company's or school's own address, run by Google.
            if (servers?.imapHost.equals("imap.gmail.com", ignoreCase = true)) return@work askGoogle()
            found = servers != null
            this.servers = servers ?: Servers(who, "", 993u, "", 465u, true)
            password = ""
            appPassword = false
            saved[APP] = false
            show(SetupPage.PASSWORD)
        }
    }

    fun google() = work("Asking Google…") { askGoogle() }

    fun useAppPassword() {
        val who = address.trim()
        servers = Servers(who, "imap.gmail.com", 993u, "smtp.gmail.com", 465u, true)
        found = true
        password = ""
        appPassword = true
        stranger = false
        refused = false
        saved[APP] = true
        show(SetupPage.PASSWORD)
    }

    private suspend fun askGoogle() {
        busy = "Asking Google…"
        val asked = Identity.getAuthorizationClient(app).authorize(Vault.mailAccess(address.trim()))
        val result = try {
            suspendCancellableCoroutine<AuthorizationResult> { done ->
                asked.addOnSuccessListener { done.resume(it) }
                    .addOnFailureListener { done.resumeWithException(it) }
            }
        } catch (e: ApiException) {
            // Its own words are "Cannot find a matching credential".
            refused = e.statusCode != CommonStatusCodes.NETWORK_ERROR
            if (e.statusCode != CommonStatusCodes.CANCELED) throw e
            stranger = true
            error("This phone doesn't have ${address.trim()} as a Google account yet. Add it, then try again.")
        }
        val prompt = result.pendingIntent
        if (result.hasResolution() && prompt != null) consent = prompt else addGoogle()
    }

    /** Back from Google's page, perhaps after Android stopped the app behind it. */
    fun answered(allowed: Boolean, reply: Intent?) {
        if (allowed) return work("Signing in…") { addGoogle() }
        // Being turned away by Google and closing its page look the same from here.
        val why = runCatching {
            Identity.getAuthorizationClient(app).getAuthorizationResultFromIntent(reply)
        }.exceptionOrNull() as? ApiException
        refused = why?.statusCode != CommonStatusCodes.NETWORK_ERROR
        problem = why?.takeIf { it.statusCode != CommonStatusCodes.CANCELED }?.message
            ?: "Google's sign-in didn't finish."
    }

    private suspend fun addGoogle() {
        committed = true
        busy = "Signing in…"
        val mail = app.mail.filterNotNull().first()
        withContext(Dispatchers.IO) { mail.addGoogle(address.trim()) }
        added()
    }

    fun canSignIn() = busy == null && password.isNotEmpty() &&
        servers?.run { imapHost.isNotEmpty() && smtpHost.isNotEmpty() } == true

    fun signIn() {
        val to = servers ?: return
        if (!canSignIn()) return
        work("Signing in…") {
            committed = true
            val mail = app.mail.filterNotNull().first()
            // Google shows app passwords in groups of four, with spaces that aren't part of them.
            val secret = if (appPassword) password.filterNot(Char::isWhitespace) else password
            withContext(Dispatchers.IO) { mail.addPassword(address.trim(), secret, to) }
            added()
        }
    }

    private suspend fun added() {
        password = ""
        app.changed("")
        val all = withContext(Dispatchers.IO) {
            MailService.start(app)
            app.mail.value?.accounts().orEmpty()
        }
        // Signing in again keeps the name.
        val own = all.find { it.address.equals(address.trim(), ignoreCase = true) }?.name.orEmpty()
        name = own.ifEmpty { all.firstOrNull { it.name.isNotEmpty() }?.name.orEmpty() }
        if (own.isEmpty()) show(SetupPage.NAME) else afterAccount()
    }

    fun saveName() {
        if (busy != null) return
        work("Saving…") {
            val now = withContext(Dispatchers.IO) { app.mail.value?.accounts().orEmpty() }
                .find { it.address.equals(address.trim(), ignoreCase = true) }
            if (now != null && name.isNotBlank()) {
                model.setAccount(now.address, name, now.signature, now.anyAddress, now.colour)
            }
            afterAccount()
        }
    }

    private fun afterAccount() {
        if (unfinished) return show(SetupPage.ACCOUNTS)
        model.show(Place.All(Kind.INBOX))
    }

    private fun work(what: String, task: suspend () -> Unit) {
        if (busy != null) return
        busy = what
        problem = null
        stranger = false
        refused = false
        val mine = ++turn
        job = scope.launch {
            val failure = runCatching { task() }.exceptionOrNull()
            if (turn != mine) return@launch
            committed = false
            busy = null
            if (failure != null) problem = failure.message ?: failure.javaClass.simpleName
        }
    }

    private companion object {
        const val UNFINISHED = "setup-unfinished"
        const val FINISHED = "setup-finished"
        const val DECLINED = "permissions-declined"
        const val PAGE = "setup-page"
        const val ADDRESS = "setup-address"
        const val APP = "setup-app-password"
        val GMAIL = setOf("gmail.com", "googlemail.com")
        val SIGNING_IN = setOf(SetupPage.ADDRESS, SetupPage.PASSWORD)
    }
}

fun mayNotify(context: Context) =
    context.getSystemService(NotificationManager::class.java).areNotificationsEnabled()

/** Without this, Android cuts the connection when the phone sleeps. */
fun mayStayConnected(context: Context) =
    context.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(context.packageName)
