package io.github.michaelmassoni.satchel

import android.text.format.Formatter
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import uniffi.satchel_ffi.Action
import uniffi.satchel_ffi.Attachment
import uniffi.satchel_ffi.Body
import uniffi.satchel_ffi.Message
import uniffi.satchel_ffi.Piece
import uniffi.satchel_ffi.Unsubscribe
import uniffi.satchel_ffi.allowed

/** Earlier messages beyond this many are folded away until asked for. */
private const val EARLIER = 3

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Reader(model: Model, opened: Opened) {
    val bar = TopAppBarDefaults.pinnedScrollBehavior()
    Scaffold(
        Modifier.nestedScroll(bar.nestedScrollConnection),
        topBar = {
            TopAppBar(
                title = {},
                navigationIcon = {
                    IconButton(onClick = model::close) {
                        Icon(painterResource(R.drawable.lu_back), "Back")
                    }
                },
                actions = {
                    ReaderActions(model, opened)
                },
                scrollBehavior = bar,
            )
        },
        bottomBar = {
            Box(Modifier.background(MaterialTheme.colorScheme.surfaceContainer).navigationBarsPadding()) {
                Answers(model, opened.body?.everyone == true)
            }
        },
    ) { inside ->
        key(opened.account, opened.thread) {
            var all by rememberSaveable { mutableStateOf(false) }
            val messages = opened.messages
            val folded = if (all) 0 else (messages.size - 1 - EARLIER).coerceAtLeast(0)
            Column(
                Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(inside),
            ) {
                SelectionContainer {
                    Text(
                        opened.subject.ifEmpty { "(no subject)" },
                        Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
                        style = MaterialTheme.typography.titleLarge,
                    )
                }
                if (folded > 1) {
                    TextButton(onClick = { all = true }, Modifier.padding(horizontal = 4.dp)) {
                        Text("Show $folded earlier messages")
                    }
                }
                messages.drop(if (folded > 1) folded else 0).forEach { message ->
                    key(message.id) {
                        HorizontalDivider()
                        val current = opened.current == message.id
                        Heading(
                            message,
                            current,
                            leave = {
                                opened.body?.takeIf { current }?.unsubscribe?.let {
                                    Leave(model, message, it)
                                }
                            },
                        ) { model.choose(message) }
                        if (current) opened.body?.let { Contents(model, message, it) }
                    }
                }
            }
        }
    }
}

@Composable
private fun ReaderActions(model: Model, opened: Opened) {
    val kind = model.kindOf(opened.place)
    val allowed = remember(kind) { allowed(kind) }
    fun act(action: Action) =
        model.actLater(listOf(opened.chosen()), action)
    if (allowed.archive) {
        IconButton(onClick = { act(Action.Archive) }) {
            Icon(painterResource(R.drawable.lu_archive), "Archive")
        }
    }
    if (allowed.delete) {
        IconButton(onClick = { act(Action.Delete) }) {
            Icon(painterResource(R.drawable.lu_trash), "Delete")
        }
    }
    val starred = opened.messages.any { it.starred }
    IconButton(onClick = { model.setStarred(listOf(opened.chosen()), !starred) }) {
        if (starred) Icon(painterResource(R.drawable.lu_starred), "Remove star", tint = STAR)
        else Icon(painterResource(R.drawable.lu_star), "Star")
    }
    var menu by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { menu = true }) {
            Icon(painterResource(R.drawable.lu_more), "More")
        }
        @Composable
        fun choice(title: String, icon: Int, run: () -> Unit) = DropdownMenuItem(
            text = { Text(title) },
            onClick = { menu = false; run() },
            leadingIcon = { Icon(painterResource(icon), null, Modifier.size(20.dp)) },
        )
        DropdownMenu(menu, { menu = false }) {
            choice("Move to…", R.drawable.lu_move) {
                model.chooseFolder(listOf(opened.chosen()))
            }
            choice("Mark as unread", R.drawable.lu_unread, model::markUnread)
            if (opened.body?.page != null && darkens(model)) {
                val original = model.original == opened.current
                val title = if (original) "Show dark colours" else "Show original colours"
                choice(title, R.drawable.lu_contrast) {
                    model.original = if (original) null else opened.current
                }
            }
            if (allowed.spam) {
                choice("Mark as spam", R.drawable.lu_junk) { act(Action.Spam) }
            }
            if (allowed.notSpam) {
                choice("Not spam", R.drawable.lu_inbox) { act(Action.NotSpam) }
            }
        }
    }
}

@Composable
private fun Heading(
    message: Message,
    current: Boolean,
    leave: @Composable () -> Unit,
    choose: () -> Unit,
) {
    val dim = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Column(
        Modifier
            .fillMaxWidth()
            .clickable(onClickLabel = if (current) "Close" else "Read", onClick = choose)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                message.from,
                Modifier.weight(1f),
                fontWeight = if (message.unread) FontWeight.Bold else FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (!current) Text(shortDate(message.date), color = dim, style = small)
        }
        if (current) {
            // The real address is always visible, because the name can say anything.
            if (message.address != message.from) Text(message.address, color = dim, style = small)
            if (message.recipients.isNotEmpty()) {
                Text("To ${message.recipients}", color = dim, style = small)
            }
            Text(fullDate(message.date), color = dim, style = small)
            leave()
        } else {
            Text(
                message.preview,
                color = dim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = small,
            )
        }
    }
}

/** Leaves the mailing list, in whichever way its sender offers. */
@Composable
private fun Leave(model: Model, message: Message, way: Unsubscribe) {
    val context = LocalContext.current
    var asking by remember { mutableStateOf(false) }
    TextButton(
        onClick = {
            when (way) {
                is Unsubscribe.Ask -> asking = true
                is Unsubscribe.Page -> openLink(context, way.link)
                is Unsubscribe.Write -> model.unsubscribeByMail(message)
            }
        },
        // In line with the text above it.
        Modifier.offset(x = (-12).dp),
    ) { Text("Unsubscribe") }
    if (!asking || way !is Unsubscribe.Ask) return
    AlertDialog(
        onDismissRequest = { asking = false },
        title = { Text("Unsubscribe?") },
        text = { Text("Satchel will ask ${way.site} to take you off its mailing list.") },
        confirmButton = {
            TextButton(onClick = { asking = false; model.unsubscribe(message) }) { Text("Unsubscribe") }
        },
        dismissButton = { TextButton(onClick = { asking = false }) { Text("Cancel") } },
    )
}

private fun fullDate(seconds: Long): String = Instant.ofEpochSecond(seconds)
    .atZone(ZoneId.systemDefault())
    .format(DateTimeFormatter.ofLocalizedDateTime(FormatStyle.FULL, FormatStyle.SHORT))

@Composable
private fun Contents(model: Model, message: Message, body: Body) {
    val files = body.attachments
    if (files.size == 1) {
        Surface(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
            RoundedCornerShape(12.dp),
            MaterialTheme.colorScheme.surfaceContainerHigh,
        ) { AttachmentRow(model, message.id, files[0]) }
    } else if (files.isNotEmpty()) {
        Attachments(model, message.id, files)
    }
    if (body.remote && !body.allowed) BlockedImages(model, message, body)
    val page = body.page
    if (page != null) {
        val dark = darkens(model) && model.original != message.id
        Surface(
            Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp),
            RoundedCornerShape(12.dp),
            if (dark) Color(DARK) else Color.White,
        ) { Page(page, body.allowed, dark) }
    } else {
        SelectionContainer {
            Text(
                plainText(body.text),
                Modifier.padding(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 24.dp),
            )
        }
    }
}

/** Whether formatted mail is recoloured to be dark, unless asked otherwise for one message. */
@Composable
fun darkens(model: Model) =
    canDarken && isSystemInDarkTheme() && !model.originalColours

@Composable
private fun plainText(pieces: List<Piece>) = buildAnnotatedString {
    val context = LocalContext.current
    val dim = SpanStyle(MaterialTheme.colorScheme.onSurfaceVariant)
    val link = TextLinkStyles(
        SpanStyle(MaterialTheme.colorScheme.primary, textDecoration = TextDecoration.Underline),
    )
    for (piece in pieces) {
        if (piece.link) {
            val target = LinkAnnotation.Clickable(piece.text, link) {
                openLink(context, piece.text)
            }
            withLink(target) { append(piece.text) }
        } else if (piece.quoted) {
            withStyle(dim) { append(piece.text) }
        } else {
            append(piece.text)
        }
    }
}

@Composable
private fun BlockedImages(model: Model, message: Message, body: Body) {
    var menu by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "Remote images are blocked",
            Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
        TextButton(onClick = { model.loadImages(message) }) { Text("Load images") }
        Box {
            IconButton(onClick = { menu = true }) {
                Icon(painterResource(R.drawable.lu_down), "Always load", Modifier.size(18.dp))
            }
            DropdownMenu(menu, { menu = false }) {
                for (sender in body.trust) {
                    val who = if (sender.startsWith('@')) "everyone at ${sender.drop(1)}" else sender
                    DropdownMenuItem(
                        text = { Text("Always load from $who") },
                        onClick = {
                            menu = false
                            model.trust(message, sender)
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun AttachmentRow(model: Model, message: Long, a: Attachment) {
    val context = LocalContext.current
    val save = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument(typeOf(a)),
    ) { to -> if (to != null) saveAttachment(model, message, a, to) }
    Row(
        Modifier
            .fillMaxWidth()
            .clickable(onClickLabel = "Open") {
                // It could be a program. Saving it is a separate, deliberate step.
                if (isApp(a)) model.say("Apps can't be opened from mail. Save it if you trust the sender.")
                else openAttachment(model, message, a)
            }
            .padding(start = 12.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Icon(painterResource(R.drawable.lu_attachment), null, Modifier.size(18.dp))
        Column(Modifier.weight(1f)) {
            Text(
                a.name,
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                style = MaterialTheme.typography.bodyMedium,
            )
            Dim(Formatter.formatShortFileSize(context, a.size.toLong()))
        }
        IconButton(onClick = { save.launch(a.name) }) {
            Icon(painterResource(R.drawable.lu_download), "Save", Modifier.size(20.dp))
        }
    }
}

/** Several take one line, and open in a sheet. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Attachments(model: Model, message: Long, files: List<Attachment>) {
    val context = LocalContext.current
    var open by remember { mutableStateOf(false) }
    val size = Formatter.formatShortFileSize(context, files.sumOf { it.size.toLong() })
    Row(
        Modifier
            .fillMaxWidth()
            .clickable { open = true }
            .padding(start = 16.dp, end = 4.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Icon(painterResource(R.drawable.lu_attachment), null, Modifier.size(18.dp))
        Text(
            "${files.size} attachments ($size)",
            Modifier.weight(1f),
            style = MaterialTheme.typography.bodyMedium,
        )
        TextButton(onClick = { open = true }) { Text("View all") }
    }
    if (!open) return
    ModalBottomSheet(onDismissRequest = { open = false }) {
        Row(
            Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "Attachments",
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleMedium,
            )
            TextButton(onClick = { open = false; saveAll(model, message, files) }) {
                val icon = painterResource(R.drawable.lu_download)
                Icon(icon, null, Modifier.padding(end = 8.dp).size(18.dp))
                Text("Save all")
            }
        }
        LazyColumn(Modifier.padding(horizontal = 12.dp)) {
            items(files, key = { it.index.toInt() }) { AttachmentRow(model, message, it) }
        }
    }
}
