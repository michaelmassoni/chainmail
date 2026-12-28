package io.github.michaelmassoni.satchel

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.text.format.DateUtils
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.google.android.gms.auth.api.identity.Identity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import uniffi.satchel_ffi.AccountInfo
import uniffi.satchel_ffi.Satchel
import uniffi.satchel_ffi.Servers
import uniffi.satchel_ffi.Status
import uniffi.satchel_ffi.findServers
import uniffi.satchel_ffi.Row as MailRow

/** A first version, to test signing in and background mail. The real screens come after. */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as SatchelApp
        setContent {
            val scheme = if (isSystemInDarkTheme()) dynamicDarkColorScheme(this)
            else dynamicLightColorScheme(this)
            MaterialTheme(colorScheme = scheme) { Screen(app) }
        }
    }

    override fun onResume() {
        super.onResume()
        // For when Android refused to start it in the background.
        val app = application as SatchelApp
        app.background.execute {
            if (app.mail.value?.accounts()?.isNotEmpty() == true) MailService.start(this)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Screen(app: SatchelApp) {
    val mail by app.mail.collectAsState()
    val failure by app.failure.collectAsState()
    val changes by app.changes.collectAsState()
    val statuses by app.statuses.collectAsState()
    val lines by app.journal.lines.collectAsState()
    var accounts by remember { mutableStateOf(emptyList<AccountInfo>()) }
    var rows by remember { mutableStateOf(emptyList<MailRow>()) }
    LaunchedEffect(mail, changes) {
        val satchel = mail ?: return@LaunchedEffect
        withContext(Dispatchers.IO) {
            accounts = satchel.accounts()
            rows = runCatching { satchel.inbox(8u) }.getOrDefault(emptyList())
        }
    }
    val scope = rememberCoroutineScope()
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Satchel test") },
                actions = {
                    TextButton(onClick = {
                        scope.launch(Dispatchers.IO) { mail?.refresh() }
                    }) { Text("Check now") }
                },
            )
        },
    ) { inside ->
        LazyColumn(contentPadding = inside) {
            failure?.let { item { Problem(it) } }
            item { Permissions() }
            items(accounts, key = { it.address }) { account ->
                Account(app, account, statuses[account.address.lowercase()])
            }
            mail?.let { satchel ->
                item { AddAccount(app, satchel) }
            }
            item { Heading("Newest mail") }
            items(rows, key = { "${it.account} ${it.thread}" }) { Mail(it) }
            item { Heading("Journal") }
            items(lines.asReversed()) {
                Text(
                    it,
                    Modifier.padding(horizontal = 16.dp, vertical = 2.dp),
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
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
private fun Problem(text: String) = Text(
    text,
    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
    color = MaterialTheme.colorScheme.error,
)

@Composable
private fun Mail(row: MailRow) = ListItem(
    headlineContent = {
        val weight = if (row.unread) FontWeight.Bold else FontWeight.Normal
        Text(row.subject, fontWeight = weight, maxLines = 1, overflow = TextOverflow.Ellipsis)
    },
    supportingContent = { Text(row.from, maxLines = 1, overflow = TextOverflow.Ellipsis) },
    trailingContent = { Text(DateUtils.getRelativeTimeSpanString(row.date * 1000).toString()) },
)

@Composable
private fun Account(app: SatchelApp, account: AccountInfo, status: Status?) {
    val scope = rememberCoroutineScope()
    ListItem(
        headlineContent = { Text(account.address) },
        supportingContent = {
            Text(
                when (status) {
                    null, is Status.Syncing -> "Checking…"
                    is Status.UpToDate -> "Up to date"
                    is Status.Offline -> "Offline: ${status.why}"
                    is Status.SignInNeeded -> "Needs signing in again. Add it once more below."
                },
            )
        },
        trailingContent = {
            TextButton(onClick = {
                scope.launch(Dispatchers.IO) {
                    try {
                        app.mail.value?.remove(account.address)
                    } catch (e: Exception) {
                        app.journal.note("Couldn't remove: ${e.message}")
                    }
                    app.changed(account.address)
                }
            }) { Text("Remove") }
        },
    )
}

/** Android's own prompts, only while they're still needed. */
@SuppressLint("BatteryLife") // Without this, Android cuts the connection when the phone sleeps.
@Composable
private fun Permissions() {
    val context = LocalContext.current
    val power = context.getSystemService(PowerManager::class.java)
    var free by remember { mutableStateOf(power.isIgnoringBatteryOptimizations(context.packageName)) }
    var notify by remember {
        mutableStateOf(
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED,
        )
    }
    val askBattery = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { free = power.isIgnoringBatteryOptimizations(context.packageName) }
    val askNotify = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { notify = it }
    Column(Modifier.padding(horizontal = 16.dp)) {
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
private fun AddAccount(app: SatchelApp, satchel: Satchel) {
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
    }

    fun finishGoogle() = work("Checking…") {
        withContext(Dispatchers.IO) { satchel.addGoogle(address.trim()) }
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
        Heading("Add an account")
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
                            satchel.addPassword(address.trim(), password, found)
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
