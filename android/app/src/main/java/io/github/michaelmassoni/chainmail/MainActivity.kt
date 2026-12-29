package io.github.michaelmassoni.chainmail

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.Surface
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import androidx.core.content.IntentCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Place

class MainActivity : ComponentActivity() {
    private val model by viewModels<Model>()

    @OptIn(ExperimentalMaterial3ExpressiveApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) {
            openFrom(intent)
        } else if (model.writing == null && savedInstanceState.containsKey(WRITING)) {
            lifecycleScope.launch {
                model.app.mail.filterNotNull().first()
                model.resume(savedInstanceState.getLong(WRITING))
            }
        }
        setContent {
            val scheme = if (isSystemInDarkTheme()) dynamicDarkColorScheme(this)
            else dynamicLightColorScheme(this)
            MaterialExpressiveTheme(scheme, MotionScheme.expressive()) {
                Surface(Modifier.fillMaxSize()) { Screens(model) }
            }
        }
        lifecycleScope.launch { repeatOnLifecycle(Lifecycle.State.STARTED) { model.watch() } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        openFrom(intent)
    }

    override fun onSaveInstanceState(state: Bundle) {
        super.onSaveInstanceState(state)
        model.writing?.let { state.putLong(WRITING, it.id) }
    }

    /**
     * Opens the conversation a notification was about, or the inbox for several. Other apps can ask
     * for a new message, which the user then sends or doesn't.
     */
    private fun openFrom(intent: Intent) {
        // Opened again from the list of recent apps, it isn't being asked again.
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        when (intent.action) {
            ChainmailApp.INBOX -> model.show(Place.All(Kind.INBOX))
            ChainmailApp.UNSENT -> model.showUnsent()
            Intent.ACTION_SENDTO, Intent.ACTION_VIEW, Intent.ACTION_SEND,
            Intent.ACTION_SEND_MULTIPLE -> {
                val shared = shared(intent)
                lifecycleScope.launch {
                    model.app.mail.filterNotNull().first()
                    model.write(shared)
                }
                return
            }
        }
        val account = intent.getStringExtra(ChainmailApp.ACCOUNT) ?: return
        val thread = intent.getStringExtra(ChainmailApp.THREAD) ?: return
        val subject = intent.getStringExtra(ChainmailApp.SUBJECT)
        lifecycleScope.launch {
            model.app.mail.filterNotNull().first()
            model.open(account, thread, subject, Place.All(Kind.INBOX))
        }
    }

    override fun onStart() {
        super.onStart()
        model.app.visible = true
    }

    override fun onStop() {
        super.onStop()
        model.saveWriting()
        if (isChangingConfigurations) return
        model.app.visible = false
        model.settle()
    }

    override fun onResume() {
        super.onResume()
        // For when Android refused to start it in the background.
        val app = model.app
        app.background.execute {
            if (app.mail.value?.accounts()?.isNotEmpty() == true) MailService.start(this)
        }
    }

    private companion object {
        const val WRITING = "writing"
    }
}

/** Puts what another app sent into the form of a mail link, plus files. */
private fun shared(intent: Intent): Shared {
    val link = intent.data?.takeIf { it.scheme.equals("mailto", ignoreCase = true) }?.toString()
    val query = buildList {
        fun put(key: String, value: String?) {
            if (!value.isNullOrBlank()) add("$key=${Uri.encode(value)}")
        }
        // Some apps give these in both places. What's in the link counts.
        fun missing(key: String) = link?.contains("$key=", ignoreCase = true) != true
        if (link == null || link.length == "mailto:".length) {
            put("to", intent.getStringArrayExtra(Intent.EXTRA_EMAIL)?.joinToString())
        }
        if (missing("cc")) put("cc", intent.getStringArrayExtra(Intent.EXTRA_CC)?.joinToString())
        if (missing("bcc")) put("bcc", intent.getStringArrayExtra(Intent.EXTRA_BCC)?.joinToString())
        if (missing("subject")) put("subject", intent.getStringExtra(Intent.EXTRA_SUBJECT))
        if (missing("body")) put("body", intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString())
    }.joinToString("&")
    val base = link ?: "mailto:"
    val files = when (intent.action) {
        Intent.ACTION_SEND -> listOfNotNull(
            IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java),
        )
        Intent.ACTION_SEND_MULTIPLE -> IntentCompat
            .getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        else -> emptyList()
    }
    val all = if (query.isEmpty()) base else base + (if ('?' in base) "&" else "?") + query
    return Shared(all, files)
}

@Composable
private fun Screens(model: Model) {
    val failure by model.app.failure.collectAsState()
    failure?.let {
        Box(Modifier.safeDrawingPadding().padding(16.dp)) { Problem("Chainmail couldn't open: $it") }
        return
    }
    val accounts = model.accounts ?: return
    if (accounts.isEmpty() || model.setup.unfinished) return SetupScreen(model)

    val covered = model.opened != null || model.screen != Screen.MAIL || model.writing != null
    // Stays there underneath, so it keeps its place. Screen readers shouldn't find it, though.
    Box(if (covered) Modifier.clearAndSetSemantics {} else Modifier) { MailList(model) }
    BackHandler(model.search != null && !covered) { model.stopSearch() }
    BackHandler(model.picked.isNotEmpty() && !covered) { model.unselect() }
    BackHandler(covered) {
        when (model.screen) {
            Screen.MAIL -> model.close()
            Screen.SETTINGS, Screen.UNSENT -> model.screen = Screen.MAIL
            else -> model.screen = Screen.SETTINGS
        }
    }
    Cover(model.opened) { Reader(model, it) }
    Cover(model.screen.takeIf { it != Screen.MAIL }) {
        when (it) {
            Screen.SETTINGS -> SettingsScreen(model)
            Screen.ADD_ACCOUNT -> AddAccountScreen(model)
            Screen.JOURNAL -> JournalScreen(model)
            Screen.ACCOUNT -> AccountScreen(model)
            Screen.UNSENT -> UnsentScreen(model)
            Screen.MAIL -> {}
        }
    }
    BackHandler(model.writing != null) { model.closeWriting() }
    Cover(model.writing) { Composer(model, it) }
    MoveSheet(model)
    model.folderChange?.let { FolderDialog(model, it) }
    // Clear of the buttons at the bottom.
    Box(Modifier.fillMaxSize().safeDrawingPadding().padding(bottom = 72.dp), Alignment.BottomCenter) {
        UndoBar(model)
    }
}

/** Slides over what's there, and still shows its last content while sliding away. */
@Composable
private fun <T : Any> Cover(shown: T?, content: @Composable (T) -> Unit) {
    val last = remember { arrayOfNulls<Any>(1) }
    if (shown != null) last[0] = shown
    AnimatedVisibility(
        shown != null,
        enter = slideInHorizontally { it / 4 } + fadeIn(),
        exit = slideOutHorizontally { it / 4 } + fadeOut(),
    ) {
        @Suppress("UNCHECKED_CAST")
        Surface(Modifier.fillMaxSize()) { (last[0] as T?)?.let { content(it) } }
    }
}
