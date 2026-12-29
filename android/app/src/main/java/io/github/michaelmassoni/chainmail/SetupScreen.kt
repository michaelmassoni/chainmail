@file:OptIn(ExperimentalMaterial3ExpressiveApi::class)

package io.github.michaelmassoni.chainmail

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearWavyProgressIndicator
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialShapes
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.toShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.colorResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import uniffi.chainmail_ffi.AccountInfo
import uniffi.chainmail_ffi.Servers

/** The first start: what it is, Android's permissions, and the accounts. */
@Composable
fun SetupScreen(model: Model) {
    LaunchedEffect(Unit) { model.setup.begin() }
    if (model.setup.unfinished) Pages(model, leave = null)
}

/** The same pages, for just the account. */
@Composable
fun AddAccountScreen(model: Model) = Pages(model) { model.screen = Screen.SETTINGS }

@Composable
private fun Pages(model: Model, leave: (() -> Unit)?) {
    val setup = model.setup
    val now = setup.page ?: return
    val consent = rememberLauncherForActivityResult(
        ActivityResultContracts.StartIntentSenderForResult(),
    ) { setup.answered(it.resultCode == Activity.RESULT_OK, it.data) }
    LaunchedEffect(setup.consent) {
        val prompt = setup.consent ?: return@LaunchedEffect
        setup.consent = null
        consent.launch(IntentSenderRequest.Builder(prompt.intentSender).build())
    }
    val back = if (setup.hasBack()) setup::back else leave
    BackHandler(setup.hasBack()) { setup.back() }
    Column(Modifier.fillMaxSize().safeDrawingPadding().imePadding()) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 64.dp).padding(start = 4.dp, end = 24.dp),
            Arrangement.spacedBy(8.dp),
            Alignment.CenterVertically,
        ) {
            Box(Modifier.size(48.dp)) {
                if (back != null) {
                    IconButton(onClick = back) { Icon(painterResource(R.drawable.lu_back), "Back") }
                }
            }
            if (leave == null && now != SetupPage.WELCOME) {
                val far by animateFloatAsState(
                    now.ordinal.toFloat() / SetupPage.entries.last().ordinal,
                    MaterialTheme.motionScheme.slowEffectsSpec(),
                )
                LinearWavyProgressIndicator({ far }, Modifier.weight(1f))
            }
        }
        val motion = MaterialTheme.motionScheme
        AnimatedContent(
            now,
            Modifier.weight(1f),
            transitionSpec = {
                val way = if (targetState > initialState) 1 else -1
                (slideInHorizontally(motion.defaultSpatialSpec()) { way * it / 4 } +
                    fadeIn(motion.defaultEffectsSpec())) togetherWith
                    (slideOutHorizontally(motion.defaultSpatialSpec()) { -way * it / 4 } +
                        fadeOut(motion.fastEffectsSpec()))
            },
        ) {
            when (it) {
                SetupPage.WELCOME -> Welcome(setup)
                SetupPage.NOTIFICATIONS -> Notifications(setup)
                SetupPage.BATTERY -> Battery(setup)
                SetupPage.ADDRESS -> Address(setup, another = !model.accounts.isNullOrEmpty())
                SetupPage.PASSWORD -> Password(setup)
                SetupPage.NAME -> Name(setup)
                SetupPage.ACCOUNTS -> Accounts(setup, model.accounts.orEmpty())
            }
        }
    }
}

@Composable
private fun Welcome(setup: Setup) = Page(
    { Logo() },
    "Welcome to Chainmail",
    "Your mail, straight from your own accounts. No ads, no tracking, and nothing in between: " +
        "this phone talks directly to your mail provider.",
    buttons = { Big("Get started") { setup.afterPermission(SetupPage.WELCOME) } },
)

@Composable
private fun Notifications(setup: Setup) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val here = SetupPage.NOTIFICATIONS
    // Android won't ask again after a second no. Only its settings can change it then.
    var refused by rememberSaveable { mutableStateOf(false) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        if (it) {
            setup.afterPermission(here)
        } else {
            refused = activity
                ?.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS) != true
        }
    }
    val settings = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { if (mayNotify(context)) setup.afterPermission(here) }
    Page(
        { Hero(R.drawable.lu_bell, MaterialShapes.Cookie9Sided.toShape()) },
        "Know when mail arrives",
        if (refused) "Notifications are turned off for Chainmail. You can turn them on in Android's settings."
        else "Get a notification for new mail, and if a message couldn't be sent.",
        body = {
            Hint(
                "Android also shows a small “Connection” notification while Chainmail waits for " +
                    "mail. You can hide that one.",
            )
        },
        buttons = {
            if (refused) {
                Big("Open settings") {
                    settings.launch(
                        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName),
                    )
                }
            } else {
                Big("Allow notifications") { ask.launch(Manifest.permission.POST_NOTIFICATIONS) }
            }
            Small("Not now") { setup.decline(here) }
        },
    )
}

@Composable
private fun Battery(setup: Setup) {
    val context = LocalContext.current
    val ask = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { if (mayStayConnected(context)) setup.afterPermission(SetupPage.BATTERY) }
    Page(
        { Hero(R.drawable.lu_battery, MaterialShapes.Clover4Leaf.toShape()) },
        "Get mail while your phone sleeps",
        "Chainmail stays connected to your mail provider, so mail arrives at once. To save battery, " +
            "Android cuts that connection when the phone sleeps, unless you let Chainmail run in " +
            "the background.",
        buttons = {
            Big("Allow in the background") { ask.launch(batteryPrompt(context)) }
            Small("Not now") { setup.decline(SetupPage.BATTERY) }
        },
    )
}

@SuppressLint("BatteryLife") // Without this, Android cuts the connection when the phone sleeps.
fun batteryPrompt(context: Context) = Intent(
    Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
    Uri.parse("package:${context.packageName}"),
)

@Composable
private fun Address(setup: Setup, another: Boolean) = Page(
    { Hero(R.drawable.lu_at, MaterialShapes.Cookie6Sided.toShape(), small = true) },
    if (another) "Add another account" else "Add your account",
    "Type your email address and Chainmail finds the rest. Gmail opens Google's own sign-in.",
    body = {
        Field(
            setup.address,
            setup::type,
            "Email address",
            Modifier.semantics { contentType = ContentType.EmailAddress },
            icon = R.drawable.lu_at,
            enabled = setup.busy == null,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Next),
            go = setup::findOut,
        )
        Trouble(setup.problem)
        OtherWays(setup)
    },
    buttons = { Big("Continue", setup.busy, setup.hasAddress(), setup::findOut) },
)

/** What to do when Google's sign-in doesn't work out. */
@Composable
private fun OtherWays(setup: Setup) {
    val context = LocalContext.current
    if (setup.stranger) {
        Small("Add a Google account to this phone") {
            context.startActivity(
                Intent(Settings.ACTION_ADD_ACCOUNT)
                    .putExtra(Settings.EXTRA_ACCOUNT_TYPES, arrayOf("com.google")),
            )
        }
    }
    if (!setup.refused) return
    Hint(
        if (setup.stranger) "Or sign in without adding it, using an app password."
        else "Did it say access is blocked? Google only lets approved accounts sign in to Chainmail " +
            "that way. Any other Gmail account can use an app password.",
    )
    FilledTonalButton(
        onClick = setup::useAppPassword,
        modifier = Modifier.fillMaxWidth().heightIn(min = TALL),
        shapes = ButtonDefaults.shapesFor(TALL),
    ) { Text("Use an app password", style = ButtonDefaults.textStyleFor(TALL)) }
}

@Composable
private fun AppPasswordSteps(address: String) = Surface(
    Modifier.fillMaxWidth(),
    MaterialTheme.shapes.large,
    MaterialTheme.colorScheme.secondaryContainer,
) {
    val context = LocalContext.current
    Column(Modifier.padding(16.dp), Arrangement.spacedBy(12.dp)) {
        val steps = listOf(
            "Open Google's page below, signed in as $address.",
            "Make an app password. Call it Chainmail.",
            "Copy the 16 letters and paste them here. Your normal password won't work.",
        )
        steps.forEachIndexed { n, step ->
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("${n + 1}", style = MaterialTheme.typography.titleMediumEmphasized)
                Text(step, style = MaterialTheme.typography.bodyMedium)
            }
        }
        Button(
            onClick = { openLink(context, "https://myaccount.google.com/apppasswords") },
            shapes = ButtonDefaults.shapes(),
        ) { Text("Open Google's page") }
        Dim(
            "If Google says it isn't available, turn on 2-Step Verification for the account first. " +
                "Some work and school accounts don't allow app passwords.",
        )
    }
}

@Composable
private fun Password(setup: Setup) {
    val servers = setup.servers ?: return
    val app = setup.appPassword
    Page(
        { Hero(R.drawable.lu_key, MaterialShapes.Cookie4Sided.toShape(), small = true) },
        if (app) "Use an app password" else if (setup.found) "Enter your password" else "Enter your mail servers",
        if (setup.found) "For ${setup.address.trim()}"
        else "Chainmail couldn't find them for ${setup.address.trim()}. Your provider's help pages list them.",
        body = {
            if (app) AppPasswordSteps(setup.address.trim())
            ServerCard(servers, setup.found, setup.busy == null) { setup.servers = it }
            PasswordField(if (app) "App password" else "Password", setup.password, { setup.password = it }, setup.busy == null, setup::signIn)
            Trouble(setup.problem)
            OtherWays(setup)
            if (!app) Hint("Some providers want an app password instead, made in their security settings.")
            Small("Sign in with Google instead", setup.busy == null, setup::google)
        },
        buttons = { Big("Sign in", setup.busy, setup.canSignIn(), setup::signIn) },
    )
}

/** Shown before the password is sent, because lookups can be forged. */
@Composable
private fun ServerCard(servers: Servers, found: Boolean, enabled: Boolean, change: (Servers) -> Unit) {
    var editing by rememberSaveable { mutableStateOf(!found) }
    if (editing) {
        Field(
            servers.imapHost,
            { change(servers.copy(imapHost = it.trim())) },
            "Incoming server, port ${servers.imapPort}",
            icon = R.drawable.lu_server,
            enabled = enabled,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
        )
        Field(
            servers.smtpHost,
            { change(servers.copy(smtpHost = it.trim())) },
            "Outgoing server, port ${servers.smtpPort}",
            icon = R.drawable.lu_server,
            enabled = enabled,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
        )
        return
    }
    Surface(
        Modifier.fillMaxWidth(),
        MaterialTheme.shapes.large,
        MaterialTheme.colorScheme.surfaceContainerHigh,
    ) {
        Row(
            Modifier.padding(start = 16.dp, top = 12.dp, end = 4.dp, bottom = 12.dp),
            Arrangement.spacedBy(16.dp),
            Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.lu_server), null)
            Column(Modifier.weight(1f)) {
                Dim("Your password goes only to")
                for (host in listOf(servers.imapHost, servers.smtpHost).distinct()) {
                    Text(host, style = MaterialTheme.typography.bodyLarge)
                }
            }
            TextButton(onClick = { editing = true }, enabled = enabled) { Text("Change") }
        }
    }
}

@Composable
private fun Name(setup: Setup) = Page(
    { Hero(R.drawable.lu_person, MaterialShapes.Sunny.toShape(), small = true) },
    "What's your name?",
    "People see it beside ${setup.address.trim()} when you write to them. You can leave it empty.",
    body = {
        Field(
            setup.name,
            { setup.name = it },
            "Your name",
            Modifier.semantics { contentType = ContentType.PersonFullName },
            icon = R.drawable.lu_person,
            keyboard = KeyboardOptions(KeyboardCapitalization.Words, imeAction = ImeAction.Done),
            go = setup::saveName,
        )
    },
    buttons = { Big("Continue", setup.busy, onClick = setup::saveName) },
)

@Composable
private fun Accounts(setup: Setup, accounts: List<AccountInfo>) = Page(
    { Hero(R.drawable.lu_check, MaterialShapes.Cookie12Sided.toShape()) },
    "You're all set",
    "Your mail is on its way. You can add another account now, or later in Settings.",
    body = {
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            accounts.forEachIndexed { n, account ->
                val top = if (n == 0) 20.dp else 4.dp
                val bottom = if (n == accounts.lastIndex) 20.dp else 4.dp
                Surface(
                    Modifier.fillMaxWidth(),
                    RoundedCornerShape(top, top, bottom, bottom),
                    MaterialTheme.colorScheme.surfaceContainerHigh,
                ) { AccountLine(account) }
            }
        }
    },
    buttons = {
        Big("Go to your mail", onClick = setup::finish)
        FilledTonalButton(
            onClick = setup::start,
            modifier = Modifier.fillMaxWidth().heightIn(min = TALL),
            shapes = ButtonDefaults.shapesFor(TALL),
        ) {
            Icon(painterResource(R.drawable.lu_plus), null, Modifier.size(20.dp))
            Text("Add another account", Modifier.padding(start = 8.dp), style = ButtonDefaults.textStyleFor(TALL))
        }
    },
)

@Composable
private fun AccountLine(account: AccountInfo) = Row(
    Modifier.padding(16.dp),
    Arrangement.spacedBy(16.dp),
    Alignment.CenterVertically,
) {
    val rgb = rgbOf(account.colour)
    Box(Modifier.size(40.dp).background(Color(rgb), CircleShape), Alignment.Center) {
        Text(
            account.address.take(1).uppercase(),
            color = if (isLight(rgb)) Color.Black else Color.White,
            style = MaterialTheme.typography.titleMedium,
        )
    }
    Column(Modifier.weight(1f)) {
        Text(account.address, style = MaterialTheme.typography.bodyLarge)
        if (account.name.isNotEmpty()) Dim(account.name)
    }
}

/** What every page shares: a picture, what it's about, what there is to fill in, and the buttons. */
@Composable
private fun Page(
    picture: @Composable () -> Unit,
    title: String,
    text: String,
    body: (@Composable ColumnScope.() -> Unit)? = null,
    buttons: @Composable ColumnScope.() -> Unit,
) = BoxWithConstraints(Modifier.fillMaxSize()) {
    // The buttons stay in reach above the keyboard, unless there's hardly any room left for the rest.
    val pinned = maxHeight >= 340.dp
    val bottom = @Composable {
        Column(
            Modifier.widthIn(max = 480.dp).fillMaxWidth().padding(24.dp, 16.dp),
            Arrangement.spacedBy(8.dp),
            Alignment.CenterHorizontally,
            buttons,
        )
    }
    Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(
                Modifier.widthIn(max = 480.dp).fillMaxWidth().padding(horizontal = 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(Modifier.padding(vertical = 24.dp)) { picture() }
                Text(
                    title,
                    Modifier.semantics { heading() },
                    textAlign = TextAlign.Center,
                    style = MaterialTheme.typography.headlineLargeEmphasized,
                )
                Text(
                    text,
                    Modifier.padding(top = 12.dp, bottom = 24.dp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                    style = MaterialTheme.typography.bodyLarge,
                )
                if (body != null) {
                    Column(
                        Modifier.fillMaxWidth().animateContentSize(MaterialTheme.motionScheme.defaultSpatialSpec()),
                        Arrangement.spacedBy(12.dp),
                        content = body,
                    )
                }
            }
            if (!pinned) bottom()
        }
        if (pinned) bottom()
    }
}

/** An icon on one of Material's shapes, which turns into place as the page opens. */
@Composable
private fun Hero(icon: Int, shape: Shape, small: Boolean = false) {
    val turn = remember { Animatable(-60f) }
    val motion = MaterialTheme.motionScheme.slowSpatialSpec<Float>()
    LaunchedEffect(Unit) { turn.animateTo(0f, motion) }
    Box(Modifier.size(if (small) 88.dp else 136.dp), Alignment.Center) {
        Box(
            Modifier
                .fillMaxSize()
                .graphicsLayer { rotationZ = turn.value }
                .background(MaterialTheme.colorScheme.primaryContainer, shape),
        )
        Icon(
            painterResource(icon),
            null,
            Modifier.size(if (small) 36.dp else 56.dp),
            MaterialTheme.colorScheme.onPrimaryContainer,
        )
    }
}

/** The app's icon, on the same background as on the home screen. */
@Composable
private fun Logo() = Box(
    Modifier
        .size(152.dp)
        .clip(MaterialShapes.Cookie12Sided.toShape())
        .background(colorResource(R.color.icon_background)),
    Alignment.Center,
) {
    // Its picture has room around it, for launchers to cut into.
    Image(painterResource(R.mipmap.ic_launcher_foreground), null, Modifier.requiredSize(208.dp))
}

private val TALL = ButtonDefaults.MediumContainerHeight

/** The main thing to do on a page. While that's going on, it says so. */
@Composable
private fun Big(text: String, busy: String? = null, enabled: Boolean = true, onClick: () -> Unit) = Button(
    onClick,
    modifier = Modifier.fillMaxWidth().heightIn(min = TALL).semantics { liveRegion = LiveRegionMode.Polite },
    enabled = enabled && busy == null,
    shapes = ButtonDefaults.shapesFor(TALL),
) {
    if (busy != null) LoadingIndicator(Modifier.padding(end = 8.dp).size(32.dp))
    Text(busy ?: text, style = ButtonDefaults.textStyleFor(TALL))
}

@Composable
private fun Small(text: String, enabled: Boolean = true, onClick: () -> Unit) = TextButton(
    onClick,
    modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
    enabled = enabled,
    shapes = ButtonDefaults.shapes(),
) { Text(text) }

@Composable
private fun Hint(text: String) = Text(
    text,
    Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    textAlign = TextAlign.Center,
    style = MaterialTheme.typography.bodyMedium,
)

@Composable
private fun Trouble(text: String?) {
    val last = remember { arrayOf("") }
    if (text != null) last[0] = text
    AnimatedVisibility(text != null, Modifier.inView(text)) {
        Surface(
            Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite },
            MaterialTheme.shapes.large,
            MaterialTheme.colorScheme.errorContainer,
        ) {
            Text(last[0].replaceFirstChar(Char::uppercase), Modifier.padding(16.dp), style = MaterialTheme.typography.bodyMedium)
        }
    }
}

/** A box to type in, with the app's rounded corners. */
@Composable
fun Field(
    value: String,
    change: (String) -> Unit,
    label: String,
    modifier: Modifier = Modifier,
    icon: Int? = null,
    enabled: Boolean = true,
    lines: Int = 1,
    keyboard: KeyboardOptions = KeyboardOptions.Default,
    go: (() -> Unit)? = null,
    shows: VisualTransformation = VisualTransformation.None,
    end: (@Composable () -> Unit)? = null,
) {
    var focused by remember { mutableStateOf(false) }
    OutlinedTextField(
        value,
        change,
        modifier.fillMaxWidth().inView(true.takeIf { focused }).onFocusChanged { focused = it.isFocused },
        enabled = enabled,
        label = { Text(label) },
        leadingIcon = icon?.let { { Icon(painterResource(it), null) } },
        trailingIcon = end,
        singleLine = lines == 1,
        minLines = lines,
        shape = MaterialTheme.shapes.large,
        visualTransformation = shows,
        keyboardOptions = keyboard,
        keyboardActions = if (go == null) KeyboardActions.Default else KeyboardActions { go() },
    )
}

/** Not Material's own password box, which tells accessibility services what was typed. */
@Composable
private fun PasswordField(label: String, value: String, change: (String) -> Unit, enabled: Boolean, go: () -> Unit) {
    var shown by remember { mutableStateOf(false) }
    Field(
        value,
        change,
        label,
        Modifier.semantics { contentType = ContentType.Password },
        icon = R.drawable.lu_key,
        enabled = enabled,
        keyboard = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Go),
        go = go,
        shows = if (shown) VisualTransformation.None else PasswordVisualTransformation(),
        end = {
            IconButton(onClick = { shown = !shown }) {
                if (shown) Icon(painterResource(R.drawable.lu_eye_off), "Hide password")
                else Icon(painterResource(R.drawable.lu_eye), "Show password")
            }
        },
    )
}

/** Scrolls all of something into view, once the keyboard has taken its share of the screen. */
@Composable
private fun Modifier.inView(wanted: Any?): Modifier {
    val view = remember { BringIntoViewRequester() }
    LaunchedEffect(wanted) {
        if (wanted != null) {
            delay(400)
            view.bringIntoView()
        }
    }
    return bringIntoViewRequester(view)
}
