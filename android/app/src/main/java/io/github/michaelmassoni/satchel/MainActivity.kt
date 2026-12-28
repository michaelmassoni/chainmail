package io.github.michaelmassoni.satchel

import android.content.Intent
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
import androidx.compose.material3.MaterialTheme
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
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import uniffi.satchel_ffi.Kind
import uniffi.satchel_ffi.Place

class MainActivity : ComponentActivity() {
    private val model by viewModels<Model>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) openFrom(intent)
        setContent {
            val scheme = if (isSystemInDarkTheme()) dynamicDarkColorScheme(this)
            else dynamicLightColorScheme(this)
            MaterialTheme(colorScheme = scheme) { Surface(Modifier.fillMaxSize()) { Screens(model) } }
        }
        lifecycleScope.launch { repeatOnLifecycle(Lifecycle.State.STARTED) { model.watch() } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        openFrom(intent)
    }

    /** Opens the conversation a notification was about, or the inbox for several. */
    private fun openFrom(intent: Intent) {
        if (intent.action == SatchelApp.INBOX) model.show(Place.All(Kind.INBOX))
        val account = intent.getStringExtra(SatchelApp.ACCOUNT) ?: return
        val thread = intent.getStringExtra(SatchelApp.THREAD) ?: return
        val subject = intent.getStringExtra(SatchelApp.SUBJECT)
        lifecycleScope.launch {
            model.app.mail.filterNotNull().first()
            model.open(account, thread, subject, Place.All(Kind.INBOX))
        }
    }

    override fun onStop() {
        super.onStop()
        if (!isChangingConfigurations) model.settle()
    }

    override fun onResume() {
        super.onResume()
        // For when Android refused to start it in the background.
        val app = model.app
        app.background.execute {
            if (app.mail.value?.accounts()?.isNotEmpty() == true) MailService.start(this)
        }
    }
}

@Composable
private fun Screens(model: Model) {
    val failure by model.app.failure.collectAsState()
    failure?.let {
        Box(Modifier.safeDrawingPadding().padding(16.dp)) { Problem("Satchel couldn't open: $it") }
        return
    }
    val accounts = model.accounts ?: return
    if (accounts.isEmpty()) return AddAccountScreen(model, first = true)

    val covered = model.opened != null || model.screen != Screen.MAIL
    // Stays there underneath, so it keeps its place. Screen readers shouldn't find it, though.
    Box(if (covered) Modifier.clearAndSetSemantics {} else Modifier) { MailList(model) }
    BackHandler(covered) {
        when (model.screen) {
            Screen.MAIL -> model.close()
            Screen.SETTINGS -> model.screen = Screen.MAIL
            else -> model.screen = Screen.SETTINGS
        }
    }
    Cover(model.opened) { Reader(model, it) }
    Cover(model.screen.takeIf { it != Screen.MAIL }) {
        when (it) {
            Screen.SETTINGS -> SettingsScreen(model)
            Screen.ADD_ACCOUNT -> AddAccountScreen(model, first = false)
            Screen.JOURNAL -> JournalScreen(model)
            Screen.MAIL -> {}
        }
    }
    MoveSheet(model)
    Box(Modifier.fillMaxSize().safeDrawingPadding(), Alignment.BottomCenter) { UndoBar(model) }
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
