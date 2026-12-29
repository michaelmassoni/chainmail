package io.github.michaelmassoni.chainmail

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.NotificationManager
import android.content.Intent
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.google.android.gms.auth.api.identity.Identity
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import uniffi.chainmail_ffi.AccountInfo
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Place
import uniffi.chainmail_ffi.Chainmail
import uniffi.chainmail_ffi.Servers
import uniffi.chainmail_ffi.dayChoices
import uniffi.chainmail_ffi.Status
import uniffi.chainmail_ffi.findServers

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Sheet(title: String, back: (() -> Unit)?, content: @Composable () -> Unit) = Scaffold(
    topBar = {
        TopAppBar(
            title = { Text(title) },
            navigationIcon = {
                if (back != null) {
                    IconButton(onClick = back) {
                        Icon(painterResource(R.drawable.lu_back), "Back")
                    }
                }
            },
        )
    },
) { inside -> Column(Modifier.padding(inside).fillMaxSize().imePadding()) { content() } }

@Composable
fun SettingsScreen(model: Model) = Sheet("Settings", { model.screen = Screen.MAIL }) {
    val statuses by model.app.statuses.collectAsState()
    LaunchedEffect(Unit) { model.loadPreferences() }
    Column(Modifier.verticalScroll(rememberScrollState())) {
        Heading("Accounts")
        for (account in model.accounts.orEmpty()) {
            Account(model, account, statuses[account.address.lowercase()])
        }
        Line("Add an account", null) { model.screen = Screen.ADD_ACCOUNT }
        Heading("Swipes")
        SwipeLine("Swipe right", model.swipeRight) { model.setSwipe(true, it) }
        SwipeLine("Swipe left", model.swipeLeft) { model.setSwipe(false, it) }
        model.days?.let { now ->
            Heading("Offline mail")
            val choices = remember { dayChoices() }
            val all = choices.last()
            ChoiceLine(
                "Download",
                choices.find { it >= now } ?: all,
                choices,
                { if (it == all) "All mail" else if (it == 365L) "1 year" else "$it days" },
                model::download,
            )
            Note(
                "For your inboxes, sent mail and the folders you open. Older mail stays on the " +
                    "server, where search can find it. Choosing less removes nothing.",
            )
        }
        if (model.accounts.orEmpty().size > 1) {
            Heading("Combined folders")
            Note("One list for all your accounts, at the top of the sidebar")
            for (kind in listOf(
                Kind.INBOX, Kind.DRAFTS, Kind.SENT, Kind.ARCHIVE, Kind.SPAM, Kind.TRASH,
            )) {
                SwitchLine(allOf(kind), null, kind in model.combinedChoices) { model.combine(kind, it) }
            }
        }
        if (canDarken) {
            Heading("Dark mode")
            SwitchLine(
                "Keep original colours",
                "Show formatted mail as it was designed, even in dark mode",
                model.originalColours,
                model::keepColours,
            )
        }
        Heading("Background mail")
        Permissions(Modifier.padding(horizontal = 16.dp))
        Line("Journal", "When mail arrived, and when the connection dropped") {
            model.screen = Screen.JOURNAL
        }
        Heading("About")
        val context = LocalContext.current
        val version = remember {
            context.packageManager.getPackageInfo(context.packageName, 0).versionName
        }
        Line("Chainmail $version", "Free software under GPL-3.0-or-later. Icons by Lucide.") {
            openLink(context, "https://github.com/michaelmassoni/chainmail")
        }
    }
}

@Composable
private fun Line(title: String, text: String?, go: () -> Unit) = Column(
    Modifier.fillMaxWidth().clickable(onClick = go).padding(horizontal = 16.dp, vertical = 12.dp),
) {
    Text(title)
    text?.let { Dim(it) }
}

@Composable
private fun Note(text: String) = Box(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) { Dim(text) }

@Composable
private fun SwitchLine(title: String, text: String?, on: Boolean, change: (Boolean) -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .toggleable(on, role = Role.Switch, onValueChange = change)
        .padding(horizontal = 16.dp, vertical = if (text == null) 6.dp else 12.dp),
    Arrangement.spacedBy(16.dp),
    Alignment.CenterVertically,
) {
    Column(Modifier.weight(1f)) {
        Text(title)
        text?.let { Dim(it) }
    }
    Switch(on, null)
}

@Composable
private fun SwipeLine(title: String, now: Swipe, choose: (Swipe) -> Unit) =
    ChoiceLine(title, now, Swipe.entries, Swipe::title, choose)

@Composable
private fun <T> ChoiceLine(
    title: String,
    now: T,
    choices: List<T>,
    name: (T) -> String,
    choose: (T) -> Unit,
) {
    var asking by remember { mutableStateOf(false) }
    Line(title, name(now)) { asking = true }
    if (!asking) return
    AlertDialog(
        onDismissRequest = { asking = false },
        title = { Text(title) },
        text = {
            Column(Modifier.selectableGroup()) {
                for (one in choices) {
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .selectable(one == now, role = Role.RadioButton) {
                                asking = false
                                choose(one)
                            }
                            .padding(vertical = 12.dp),
                        Arrangement.spacedBy(16.dp),
                        Alignment.CenterVertically,
                    ) {
                        RadioButton(one == now, null)
                        Text(name(one))
                    }
                }
            }
        },
        confirmButton = { TextButton(onClick = { asking = false }) { Text("Cancel") } },
    )
}

@Composable
fun Dim(text: String) = Text(
    text,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    style = MaterialTheme.typography.bodySmall,
)

@Composable
fun JournalScreen(model: Model) = Sheet("Journal", { model.screen = Screen.SETTINGS }) {
    val lines by model.app.journal.lines.collectAsState()
    LazyColumn {
        items(lines.asReversed()) {
            Text(
                it,
                Modifier.padding(horizontal = 16.dp, vertical = 3.dp),
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
}

/** Also the first thing a new user sees, and then there's nowhere to go back to. */
@Composable
fun AddAccountScreen(model: Model, first: Boolean) = Sheet(
    if (first) "Welcome to Chainmail" else "Add an account",
    if (first) null else ({ model.screen = Screen.SETTINGS }),
) {
    val mail by model.app.mail.collectAsState()
    Column(Modifier.verticalScroll(rememberScrollState())) {
        mail?.let { AddAccountForm(model.app, it) { model.show(Place.All(Kind.INBOX)) } }
    }
}

@Composable
private fun Heading(text: String) = Text(
    text,
    Modifier.padding(start = 16.dp, top = 24.dp, bottom = 8.dp),
    color = MaterialTheme.colorScheme.primary,
    style = MaterialTheme.typography.titleSmall,
)

@Composable
fun Problem(text: String) = Text(
    text,
    Modifier.padding(vertical = 8.dp),
    color = MaterialTheme.colorScheme.error,
)

@Composable
private fun Account(model: Model, account: AccountInfo, status: Status?) {
    var asking by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            Modifier
                .weight(1f)
                .clickable(onClickLabel = "Change") {
                    model.account = account.address
                    model.screen = Screen.ACCOUNT
                }
                .padding(vertical = 8.dp),
        ) {
            Text(account.address)
            Dim(account.name.ifEmpty { "No name yet. Tap to add yours." })
            Dim(
                when (status) {
                    null, is Status.Syncing -> "Checking for mail"
                    is Status.UpToDate -> "Up to date"
                    is Status.Offline -> "Offline: ${status.why}"
                    is Status.SignInNeeded -> "Needs signing in. Add it again to do that."
                },
            )
        }
        TextButton(onClick = { asking = true }) { Text("Remove") }
    }
    if (asking) {
        AlertDialog(
            onDismissRequest = { asking = false },
            title = { Text("Remove ${account.address}?") },
            text = { Text("Its mail is removed from this phone and stays on the server.") },
            confirmButton = {
                TextButton(onClick = { asking = false; model.remove(account) }) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { asking = false }) { Text("Cancel") } },
        )
    }
}

/** How mail from an account looks to others. Saved as you type. */
@Composable
fun AccountScreen(model: Model) = Sheet(
    model.account ?: "",
    { model.screen = Screen.SETTINGS },
) {
    val address = model.account ?: return@Sheet
    val account = remember(address) { model.accounts?.find { it.address == address } } ?: return@Sheet
    var name by remember { mutableStateOf(account.name) }
    var signature by remember { mutableStateOf(account.signature) }
    var any by remember { mutableStateOf(account.anyAddress) }
    var colour by remember { mutableIntStateOf(account.colour.toInt()) }
    LaunchedEffect(address) {
        snapshotFlow { listOf(name, signature, any, colour) }.drop(1).conflate()
            .collect { model.setAccount(address, name, signature, any, colour.toUInt()) }
    }
    Column(
        Modifier.verticalScroll(rememberScrollState()).padding(16.dp),
        Arrangement.spacedBy(16.dp),
    ) {
        OutlinedTextField(
            name,
            { name = it },
            Modifier.fillMaxWidth(),
            label = { Text("Your name, as others see it") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(KeyboardCapitalization.Words),
        )
        OutlinedTextField(
            signature,
            { signature = it },
            Modifier.fillMaxWidth(),
            label = { Text("Signature") },
            minLines = 3,
            keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences),
        )
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text("Colour")
            Dim("Shown beside this account and its mail")
            FlowRow(Modifier.selectableGroup()) {
                COLOURS.forEachIndexed { n, (title, rgb) ->
                    Box(
                        Modifier
                            .size(48.dp)
                            .clip(CircleShape)
                            .selectable(colour == n, role = Role.RadioButton) { colour = n }
                            .semantics { contentDescription = title },
                        Alignment.Center,
                    ) {
                        Box(
                            Modifier.size(34.dp).background(Color(rgb), CircleShape),
                            Alignment.Center,
                        ) {
                            if (colour == n) {
                                val tint = if (isLight(rgb)) Color.Black else Color.White
                                Icon(painterResource(R.drawable.lu_check), null, Modifier.size(20.dp), tint)
                            }
                        }
                    }
                }
            }
        }
        // Gmail replaces addresses it doesn't know.
        if (!account.google) {
            Row(
                Modifier.fillMaxWidth().toggleable(any, role = Role.Switch) { any = it },
                Arrangement.spacedBy(16.dp),
                Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text("Send from any address")
                    Dim(
                        "For when everything at ${address.substringAfterLast('@')} is yours. " +
                            "Replies come from the address the message was sent to.",
                    )
                }
                Switch(any, null)
            }
        }
    }
}

/** Android's own prompts, only while they're still needed. */
@SuppressLint("BatteryLife") // Without this, Android cuts the connection when the phone sleeps.
@Composable
fun Permissions(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val power = context.getSystemService(PowerManager::class.java)
    var free by remember { mutableStateOf(power.isIgnoringBatteryOptimizations(context.packageName)) }
    val notifications = context.getSystemService(NotificationManager::class.java)
    var notify by remember { mutableStateOf(notifications.areNotificationsEnabled()) }
    val askBattery = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { free = power.isIgnoringBatteryOptimizations(context.packageName) }
    val askNotify = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { notify = it }
    if (notify && free) return
    Column(modifier) {
        if (!notify) {
            Button(onClick = { askNotify.launch(Manifest.permission.POST_NOTIFICATIONS) }) {
                Text("Allow notifications")
            }
        }
        if (!free) {
            Button(onClick = {
                val package_ = Uri.parse("package:${context.packageName}")
                askBattery.launch(
                    Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, package_),
                )
            }) { Text("Let mail arrive while the phone sleeps") }
        }
    }
}

@Composable
private fun AddAccountForm(app: ChainmailApp, chainmail: Chainmail, finished: () -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var address by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var servers by remember { mutableStateOf<Servers?>(null) }
    var busy by remember { mutableStateOf<String?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    fun work(what: String, job: suspend () -> Unit) {
        busy = what
        problem = null
        scope.launch {
            try {
                job()
            } catch (e: Exception) {
                problem = e.message ?: e.javaClass.simpleName
            }
            busy = null
        }
    }

    suspend fun added() {
        address = ""
        password = ""
        servers = null
        app.changed("")
        withContext(Dispatchers.IO) { MailService.start(app) }
        finished()
    }

    fun finishGoogle() = work("Checking…") {
        withContext(Dispatchers.IO) { chainmail.addGoogle(address.trim()) }
        added()
    }

    val consent = rememberLauncherForActivityResult(
        ActivityResultContracts.StartIntentSenderForResult(),
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK) {
            finishGoogle()
        } else {
            // Google puts the reason, if there is one, in the reply.
            problem = runCatching {
                Identity.getAuthorizationClient(context)
                    .getAuthorizationResultFromIntent(result.data)
            }.exceptionOrNull()?.message ?: "Cancelled"
        }
    }

    Column(
        Modifier.padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        OutlinedTextField(
            address,
            { address = it; servers = null },
            Modifier.fillMaxWidth(),
            label = { Text("Email address") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val ready = busy == null && address.contains('@')
            Button(enabled = ready, onClick = {
                work("Asking Google…") {
                    val asked = Identity.getAuthorizationClient(context)
                        .authorize(Vault.mailAccess(address.trim()))
                    val result = suspendCancellableCoroutine { done ->
                        asked.addOnSuccessListener { done.resume(it) }
                            .addOnFailureListener { done.resumeWithException(it) }
                    }
                    val prompt = result.pendingIntent
                    if (result.hasResolution() && prompt != null) {
                        consent.launch(IntentSenderRequest.Builder(prompt.intentSender).build())
                    } else {
                        finishGoogle()
                    }
                }
            }) { Text("Gmail") }
            OutlinedButton(enabled = ready, onClick = {
                work("Looking up the servers…") {
                    servers = withContext(Dispatchers.IO) { findServers(address.trim()) }
                        ?: Servers(address.trim(), "", 993u, "", 465u, true)
                }
            }) { Text("Other") }
        }
        servers?.let { found ->
            // Shown before the password is sent, because lookups can be forged.
            OutlinedTextField(
                found.imapHost,
                { servers = found.copy(imapHost = it.trim()) },
                Modifier.fillMaxWidth(),
                label = { Text("Incoming server, port ${found.imapPort}") },
                singleLine = true,
            )
            OutlinedTextField(
                found.smtpHost,
                { servers = found.copy(smtpHost = it.trim()) },
                Modifier.fillMaxWidth(),
                label = { Text("Outgoing server, port ${found.smtpPort}") },
                singleLine = true,
            )
            OutlinedTextField(
                password,
                { password = it },
                Modifier.fillMaxWidth(),
                label = { Text("Password") },
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            Button(
                enabled = busy == null && password.isNotEmpty() && found.imapHost.isNotEmpty() &&
                    found.smtpHost.isNotEmpty(),
                onClick = {
                    work("Signing in…") {
                        withContext(Dispatchers.IO) {
                            chainmail.addPassword(address.trim(), password, found)
                        }
                        added()
                    }
                },
            ) { Text("Sign in") }
        }
        busy?.let { Text(it) }
        problem?.let { Problem(it) }
    }
}
