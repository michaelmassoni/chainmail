package io.github.michaelmassoni.chainmail

import android.net.Uri
import android.text.format.Formatter
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.drop
import uniffi.chainmail_ffi.Answer
import uniffi.chainmail_ffi.Letter
import uniffi.chainmail_ffi.Progress
import uniffi.chainmail_ffi.Senders
import uniffi.chainmail_ffi.Typed
import uniffi.chainmail_ffi.Unsent
import uniffi.chainmail_ffi.complete

/** What the user is being asked about the message they're writing. */
enum class Ask { CLOSE, DISCARD, LARGE, NO_FILE }

/** A message being written. The core keeps a copy as it goes. */
class Writing(letter: Letter, val reopened: Boolean) {
    val id = letter.id
    var from by mutableStateOf(letter.typed.from)
    var to by mutableStateOf(atEnd(letter.typed.to))
    var cc by mutableStateOf(atEnd(letter.typed.cc))
    var bcc by mutableStateOf(atEnd(letter.typed.bcc))
    var subject by mutableStateOf(atEnd(letter.typed.subject))

    /** The cursor starts above the signature and what's being answered. */
    var body by mutableStateOf(TextFieldValue(letter.typed.body))
    var files by mutableStateOf(letter.files)
    var original by mutableStateOf(letter.original)
    var problem by mutableStateOf(letter.problem)
    var asking by mutableStateOf<Ask?>(null)

    /** How many files are still being copied in. */
    var copying by mutableIntStateOf(0)
    var busy by mutableStateOf(false)
    private val before = Triple(typed(), files, original)

    fun typed() = Typed(from, to.text, cc.text, bcc.text, subject.text, body.text)

    fun changed() = copying > 0 || Triple(typed(), files, original) != before

    fun fill(typed: Typed) {
        from = typed.from
        if (typed.body != body.text) body = TextFieldValue(typed.body)
    }

    private fun atEnd(text: String) = TextFieldValue(text, TextRange(text.length))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Composer(model: Model, writing: Writing) {
    LaunchedEffect(writing) {
        snapshotFlow { writing.typed() }.drop(1).conflate().collect {
            delay(1_000)
            model.keep(writing)
        }
    }
    val files = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments(),
    ) { model.attach(writing, it) }
    val photos = rememberLauncherForActivityResult(
        ActivityResultContracts.PickMultipleVisualMedia(),
    ) { model.attach(writing, it) }
    Scaffold(
        topBar = {
            TopAppBar(
                title = {},
                navigationIcon = {
                    IconButton(onClick = model::closeWriting) {
                        Icon(painterResource(R.drawable.lu_back), "Back")
                    }
                },
                actions = {
                    Menu(R.drawable.lu_attachment, "Attach") { choice ->
                        choice("Photos", R.drawable.lu_image) {
                            photos.launch(PickVisualMediaRequest())
                        }
                        choice("Files", R.drawable.lu_folder) { files.launch(arrayOf("*/*")) }
                    }
                    IconButton(onClick = { writing.asking = Ask.DISCARD }) {
                        Icon(painterResource(R.drawable.lu_trash), "Discard")
                    }
                    IconButton(onClick = { model.send(writing) }, enabled = !writing.busy) {
                        val tint = MaterialTheme.colorScheme.primary
                        Icon(painterResource(R.drawable.lu_sent), "Send", tint = tint)
                    }
                },
            )
        },
    ) { inside ->
        Column(
            Modifier.fillMaxSize().padding(inside).consumeWindowInsets(inside).imePadding(),
        ) {
            if (writing.copying > 0) LinearProgressIndicator(Modifier.fillMaxWidth())
            writing.problem?.let {
                Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.errorContainer) {
                    Text(it, Modifier.padding(horizontal = 16.dp, vertical = 10.dp))
                }
            }
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                Form(model, writing)
            }
        }
    }
    Questions(model, writing)
}

@Composable
private fun Form(model: Model, writing: Writing) {
    val first = remember { FocusRequester() }
    val text = remember { FocusRequester() }
    LaunchedEffect(writing) {
        if (writing.to.text.isBlank()) first.requestFocus() else text.requestFocus()
    }
    var copies by remember(writing) {
        mutableStateOf(writing.cc.text.isNotEmpty() || writing.bcc.text.isNotEmpty())
    }
    Sender(model, writing)
    HorizontalDivider()
    People(model, "To", writing.to, { writing.to = it }, first) {
        if (!copies) TextButton(onClick = { copies = true }) { Text("Cc/Bcc") }
    }
    HorizontalDivider()
    if (copies) {
        People(model, "Cc", writing.cc, { writing.cc = it })
        HorizontalDivider()
        People(model, "Bcc", writing.bcc, { writing.bcc = it })
        HorizontalDivider()
    }
    val subject = remember { FocusRequester() }
    Labelled("Subject", Modifier.quietly { subject.requestFocus() }) {
        Input(
            writing.subject,
            { writing.subject = it.copy(it.text.replace('\n', ' ')) },
            "Subject",
            Modifier.weight(1f).focusRequester(subject),
            KeyboardOptions(KeyboardCapitalization.Sentences, imeAction = ImeAction.Next),
        )
    }
    HorizontalDivider()
    val context = LocalContext.current
    for (file in writing.files) {
        Row(
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp),
            Arrangement.spacedBy(12.dp),
            Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.lu_attachment), null, Modifier.size(18.dp))
            Text(
                file.name,
                Modifier.weight(1f),
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                style = MaterialTheme.typography.bodyMedium,
            )
            Dim(Formatter.formatShortFileSize(context, file.size.toLong()))
            IconButton(onClick = { model.detach(writing, file.id) }) {
                val what = "Remove ${file.name}"
                Icon(painterResource(R.drawable.lu_close), what, Modifier.size(18.dp))
            }
        }
    }
    Input(
        writing.body,
        { writing.body = it },
        "Message",
        Modifier
            .fillMaxWidth()
            .focusRequester(text)
            .padding(start = 16.dp, end = 16.dp, top = 16.dp),
        KeyboardOptions(KeyboardCapitalization.Sentences),
        lines = Int.MAX_VALUE,
    )
    // A tap below the text lands at its end.
    Box(
        Modifier
            .fillMaxWidth()
            .height(if (writing.original == null) 240.dp else 48.dp)
            .quietly {
                writing.body = writing.body.copy(selection = TextRange(writing.body.text.length))
                text.requestFocus()
            },
    )
    writing.original?.let { original ->
        HorizontalDivider()
        Row(
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.weight(1f)) {
                Dim(if (original.answers) "Original message" else "Forwarded message")
            }
            if (original.answers) {
                TextButton(onClick = { model.quoteAsText(writing) }) { Text("Quote as text") }
            }
            TextButton(onClick = { model.leaveOut(writing) }) { Text("Leave out") }
        }
        val dark = darkens(model)
        Surface(
            Modifier.fillMaxWidth().padding(8.dp),
            RoundedCornerShape(12.dp),
            if (dark) Color(DARK) else Color.White,
        ) { Page(original.page, false, dark) }
    }
}

/** For places that aren't buttons, so there's nothing to see or for a screen reader to find. */
private fun Modifier.quietly(run: () -> Unit) = pointerInput(Unit) { detectTapGestures { run() } }

@Composable
private fun Labelled(
    label: String,
    modifier: Modifier = Modifier,
    content: @Composable RowScope.() -> Unit,
) = Row(
    modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 16.dp),
    Arrangement.spacedBy(8.dp),
    Alignment.CenterVertically,
) {
    Box(Modifier.width(56.dp)) { Dim(label) }
    content()
}

@Composable
private fun Input(
    value: TextFieldValue,
    change: (TextFieldValue) -> Unit,
    label: String,
    modifier: Modifier,
    keyboard: KeyboardOptions,
    lines: Int = 4,
) = BasicTextField(
    value,
    change,
    modifier.semantics { contentDescription = label },
    textStyle = MaterialTheme.typography.bodyLarge.copy(LocalContentColor.current),
    keyboardOptions = keyboard,
    maxLines = lines,
    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
)

/** An address field, with suggestions from people in your mail. */
@Composable
private fun People(
    model: Model,
    label: String,
    value: TextFieldValue,
    change: (TextFieldValue) -> Unit,
    focus: FocusRequester = remember { FocusRequester() },
    more: @Composable () -> Unit = {},
) {
    var found by remember { mutableStateOf(emptyList<String>()) }
    // What was typed by hand, as opposed to filled in.
    var typed by remember { mutableStateOf<TextFieldValue?>(null) }
    fun cursor(at: TextFieldValue) = at.text.codePointCount(0, at.selection.start).toUInt()
    LaunchedEffect(typed) { found = typed?.let { model.suggest(it.text, cursor(it)) }.orEmpty() }
    Labelled(label, Modifier.quietly { focus.requestFocus() }) {
        Input(
            value,
            {
                if (it.text != value.text) typed = it
                change(it)
            },
            label,
            Modifier.weight(1f).padding(vertical = 8.dp).focusRequester(focus)
                .onFocusChanged { if (!it.isFocused) typed = null },
            KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Next),
        )
        more()
    }
    for (person in found) {
        Text(
            person,
            Modifier
                .fillMaxWidth()
                .clickable {
                    val done = complete(value.text, cursor(value), person)
                    val at = done.text.offsetByCodePoints(0, done.cursor.toInt())
                    typed = null
                    change(TextFieldValue(done.text, TextRange(at)))
                }
                .padding(start = 80.dp, end = 16.dp, top = 12.dp, bottom = 12.dp),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodyMedium,
        )
    }
}

@Composable
private fun Sender(model: Model, writing: Writing) {
    var senders by remember { mutableStateOf(Senders(emptyList(), emptyList())) }
    LaunchedEffect(writing.from) { model.senders(writing.from)?.let { senders = it } }
    val choice = senders.addresses.size > 1 || senders.domains.isNotEmpty()
    var menu by remember { mutableStateOf(false) }
    var other by remember { mutableStateOf<String?>(null) }
    Box(Modifier.clickable(choice, onClickLabel = "Change") { menu = true }) {
        Labelled("From") {
            Text(
                writing.from,
                Modifier.weight(1f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (choice) Icon(painterResource(R.drawable.lu_down), null, Modifier.size(18.dp))
        }
        DropdownMenu(menu, { menu = false }) {
            for (address in senders.addresses) {
                DropdownMenuItem(
                    text = { Text(address) },
                    onClick = { menu = false; model.sendFrom(writing, address) },
                )
            }
            for (domain in senders.domains) {
                DropdownMenuItem(
                    text = { Text("Other address at $domain…") },
                    onClick = { menu = false; other = domain },
                )
            }
        }
    }
    other?.let { domain ->
        var name by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { other = null },
            title = { Text("Send from another address") },
            text = {
                OutlinedTextField(
                    name,
                    { name = it.trim() },
                    label = { Text("Name before @$domain") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Email),
                )
            },
            confirmButton = {
                TextButton(enabled = name.isNotEmpty(), onClick = {
                    other = null
                    model.sendFrom(writing, if ('@' in name) name else "$name@$domain")
                }) { Text("Use") }
            },
            dismissButton = { TextButton(onClick = { other = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun Questions(model: Model, writing: Writing) {
    val asking = writing.asking ?: return
    fun done() { writing.asking = null }

    @Composable
    fun answer(title: String, run: () -> Unit) =
        TextButton(onClick = { done(); run() }) { Text(title) }
    when (asking) {
        Ask.CLOSE -> AlertDialog(
            onDismissRequest = ::done,
            title = { Text("Save as a draft?") },
            text = { Text("Drafts stay on this phone, in Unsent.") },
            confirmButton = { answer("Save draft") { model.putAway(writing) } },
            dismissButton = { answer("Discard") { model.discard(writing) } },
        )
        Ask.DISCARD -> AlertDialog(
            onDismissRequest = ::done,
            title = { Text("Discard this message?") },
            text = { Text("It will be deleted from this phone.") },
            confirmButton = { answer("Discard") { model.discard(writing) } },
            dismissButton = { answer("Keep writing") {} },
        )
        Ask.LARGE -> AlertDialog(
            onDismissRequest = ::done,
            title = { Text("Send a large message?") },
            text = { Text("Most mail servers refuse messages over 25 MB.") },
            confirmButton = { answer("Send anyway") { model.send(writing, sure = true) } },
            dismissButton = { answer("Cancel") {} },
        )
        Ask.NO_FILE -> AlertDialog(
            onDismissRequest = ::done,
            title = { Text("Forgot the attachment?") },
            text = { Text("Your message mentions one, but no file is attached.") },
            confirmButton = { answer("Send anyway") { model.send(writing, sure = true) } },
            dismissButton = { answer("Cancel") {} },
        )
    }
}

/** Reply and forward, below the conversation. */
@Composable
fun Answers(model: Model, everyone: Boolean) = Surface(
    color = MaterialTheme.colorScheme.surfaceContainer,
) {
    @Composable
    fun button(title: String, icon: Int, kind: Answer) = TextButton(
        onClick = { model.answer(kind) },
    ) {
        Icon(painterResource(icon), null, Modifier.padding(end = 8.dp).size(18.dp))
        Text(title, maxLines = 1)
    }
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
        Arrangement.SpaceEvenly,
        Alignment.CenterVertically,
    ) {
        button("Reply", R.drawable.lu_reply, Answer.REPLY)
        if (everyone) button("Reply all", R.drawable.lu_reply_all, Answer.REPLY_ALL)
        button("Forward", R.drawable.lu_forward, Answer.FORWARD)
    }
}

/** Drafts, and messages that haven't gone. */
@Composable
fun UnsentScreen(model: Model) = Sheet("Unsent", { model.screen = Screen.MAIL }) {
    LazyColumn(Modifier.fillMaxSize()) {
        if (model.unsent.isEmpty()) {
            item { Box(Modifier.padding(16.dp)) { Dim("Nothing is waiting to be sent") } }
        }
        items(model.unsent, key = { it.id }) { UnsentRow(it) { model.edit(it.id) } }
    }
}

@Composable
fun UnsentRow(m: Unsent, open: () -> Unit) = Column(
    Modifier
        .fillMaxWidth()
        .clickable(onClick = open)
        .padding(horizontal = 16.dp, vertical = 10.dp),
    Arrangement.spacedBy(2.dp),
) {
    Row(Modifier, Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
        Text(
            if (m.to.isBlank()) "(no recipients)" else "To ${m.to}",
            Modifier.weight(1f),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (m.hasFiles) {
            val clip = painterResource(R.drawable.lu_attachment)
            Icon(clip, "Has attachments", Modifier.size(14.dp))
        }
        Dim(shortDate(m.date))
    }
    Text(
        m.subject.ifBlank { "(no subject)" },
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        style = MaterialTheme.typography.bodyMedium,
    )
    when (m.progress) {
        Progress.DRAFT -> Dim("Draft")
        Progress.WAITING -> Dim("Waiting to be sent")
        Progress.SENDING -> Dim("Sending…")
        Progress.FAILED, Progress.UNSURE -> Text(
            m.problem ?: "Not sent",
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodySmall,
        )
    }
}

/** An icon that opens a menu. */
@Composable
fun Menu(
    icon: Int,
    title: String,
    content: @Composable (choice: @Composable (String, Int, () -> Unit) -> Unit) -> Unit,
) = Box {
    var open by remember { mutableStateOf(false) }
    IconButton(onClick = { open = true }) { Icon(painterResource(icon), title) }
    DropdownMenu(open, { open = false }) {
        content { text, image, run ->
            DropdownMenuItem(
                text = { Text(text) },
                onClick = { open = false; run() },
                leadingIcon = { Icon(painterResource(image), null, Modifier.size(20.dp)) },
            )
        }
    }
}

/** What another app wants to send. */
data class Shared(val link: String, val files: List<Uri>)
