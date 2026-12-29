package io.github.michaelmassoni.chainmail

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarScrollBehavior
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import uniffi.chainmail_ffi.Action
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Narrowed
import uniffi.chainmail_ffi.Place
import uniffi.chainmail_ffi.Reading
import uniffi.chainmail_ffi.Results

enum class OnServer { READY, BUSY, NOTHING }

/** A search that starts in one place and can be widened to everywhere. */
class Search(val place: Place) {
    var text by mutableStateOf("")
    var everywhere by mutableStateOf(false)
    var unread by mutableStateOf(false)
    var starred by mutableStateOf(false)
    var files by mutableStateOf(false)

    /** Spam and Trash too, when looking everywhere. */
    var hidden by mutableStateOf(false)

    /** Null until there's something to look for. */
    var results by mutableStateOf<Results?>(null)
    var server by mutableStateOf(OnServer.READY)

    /** The same for as long as the same thing is being looked for. */
    fun wanted() = listOf(text.trim(), everywhere, unread, starred, files, hidden)

    fun isEmpty() = text.isBlank() && !unread && !starred && !files

    fun narrowed(reading: Opened?) = Narrowed(
        within = if (everywhere) null else place,
        unread = unread,
        starred = starred,
        files = files,
        hidden = everywhere && hidden,
        keep = reading?.let { Reading(it.account, it.thread) },
    )
}

/** The bar over the list: for the folder, for searching it, or for what's selected. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ListBar(model: Model, scroll: TopAppBarScrollBehavior, openFolders: () -> Unit) {
    val search = model.search
    val selected = model.selected()
    when {
        selected.isNotEmpty() -> SelectBar(model, selected, scroll)
        search != null -> SearchBar(model, search, scroll)
        else -> FolderBar(model, scroll, openFolders)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FolderBar(model: Model, scroll: TopAppBarScrollBehavior, openFolders: () -> Unit) {
    var asking by remember { mutableStateOf(false) }
    var emptying by remember { mutableStateOf(false) }
    TopAppBar(
        title = { Text(model.title(), maxLines = 1, overflow = TextOverflow.Ellipsis) },
        navigationIcon = {
            IconButton(onClick = openFolders) {
                Icon(painterResource(R.drawable.lu_menu), "Folders")
            }
        },
        actions = {
            IconButton(onClick = model::startSearch) {
                Icon(painterResource(R.drawable.lu_search), "Search")
            }
            if (model.kindOf(model.place) == Kind.SPAM && model.rows().isNotEmpty()) {
                IconButton(onClick = { emptying = true }) {
                    Icon(painterResource(R.drawable.lu_trash), "Empty spam")
                }
            }
            Menu(R.drawable.lu_more, "More") { choice ->
                choice("Select all", R.drawable.lu_select_all, model::selectAll)
                choice("Mark all as read", R.drawable.lu_read) { asking = true }
            }
        },
        scrollBehavior = scroll,
    )
    if (emptying) {
        AlertDialog(
            onDismissRequest = { emptying = false },
            title = { Text("Empty spam?") },
            text = { Text("Everything in ${model.title()} moves to Trash, including older messages that are only on the server.") },
            confirmButton = {
                TextButton(onClick = { emptying = false; model.emptySpam() }) { Text("Move to Trash") }
            },
            dismissButton = { TextButton(onClick = { emptying = false }) { Text("Cancel") } },
        )
    }
    if (asking) {
        AlertDialog(
            onDismissRequest = { asking = false },
            title = { Text("Mark all as read?") },
            text = { Text("Every message in ${model.title()} that's on this phone. This can't be undone.") },
            confirmButton = {
                TextButton(onClick = { asking = false; model.readAll() }) { Text("Mark as read") }
            },
            dismissButton = { TextButton(onClick = { asking = false }) { Text("Cancel") } },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SelectBar(model: Model, selected: List<Listed>, scroll: TopAppBarScrollBehavior) {
    // Only what makes sense for all of them.
    val allowed = remember(selected) {
        selected.map { uniffi.chainmail_ffi.allowed(model.kindOf(it.place)) }
    }
    val chosen = selected.map { it.chosen() }
    fun act(action: Action) = model.actLater(chosen, action)
    TopAppBar(
        title = { Text("${selected.size}") },
        navigationIcon = {
            IconButton(onClick = model::unselect) {
                Icon(painterResource(R.drawable.lu_close), "Stop selecting")
            }
        },
        actions = {
            if (allowed.all { it.archive }) {
                IconButton(onClick = { act(Action.Archive) }) {
                    Icon(painterResource(R.drawable.lu_archive), "Archive")
                }
            }
            if (allowed.all { it.delete }) {
                IconButton(onClick = { act(Action.Delete) }) {
                    Icon(painterResource(R.drawable.lu_trash), "Delete")
                }
            }
            IconButton(onClick = { model.chooseFolder(chosen) }) {
                Icon(painterResource(R.drawable.lu_move), "Move to…")
            }
            // The one that would change something is within reach, and the other in the menu.
            val unread = selected.any { it.c.unread }
            IconButton(onClick = { model.setUnread(chosen, !unread) }) {
                if (unread) Icon(painterResource(R.drawable.lu_read), "Mark as read")
                else Icon(painterResource(R.drawable.lu_unread), "Mark as unread")
            }
            Menu(R.drawable.lu_more, "More") { choice ->
                choice("Select all", R.drawable.lu_select_all, model::selectAll)
                val starred = selected.all { it.c.starred }
                choice(
                    if (starred) "Remove star" else "Star",
                    if (starred) R.drawable.lu_star else R.drawable.lu_starred,
                ) { model.setStarred(chosen, !starred) }
                if (unread) {
                    choice("Mark as unread", R.drawable.lu_unread) { model.setUnread(chosen, true) }
                }
                if (allowed.all { it.spam }) {
                    choice("Mark as spam", R.drawable.lu_junk) { act(Action.Spam) }
                }
                if (allowed.all { it.notSpam }) {
                    choice("Not spam", R.drawable.lu_inbox) { act(Action.NotSpam) }
                }
            }
        },
        scrollBehavior = scroll,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SearchBar(model: Model, search: Search, scroll: TopAppBarScrollBehavior) {
    val focus = remember { FocusRequester() }
    val keyboard = LocalFocusManager.current
    LaunchedEffect(search) { if (search.isEmpty()) focus.requestFocus() }
    val reading = model.opened != null
    LaunchedEffect(reading) { if (reading) keyboard.clearFocus() }
    LaunchedEffect(search) {
        snapshotFlow { search.wanted() }.collectLatest {
            search.server = OnServer.READY
            // Not for every letter while typing.
            delay(120)
            model.find(search)
        }
    }
    TopAppBar(
        title = {
            BasicTextField(
                search.text,
                { search.text = it },
                Modifier.fillMaxWidth().focusRequester(focus)
                    .semantics { contentDescription = "Search" },
                textStyle = MaterialTheme.typography.bodyLarge.copy(LocalContentColor.current),
                singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { keyboard.clearFocus() }),
                cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                decorationBox = { field ->
                    Box(contentAlignment = Alignment.CenterStart) {
                        if (search.text.isEmpty()) {
                            val where = if (search.everywhere) "everywhere" else model.title(search.place)
                            Text(
                                "Search $where",
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.bodyLarge,
                            )
                        }
                        field()
                    }
                },
            )
        },
        navigationIcon = {
            IconButton(onClick = model::stopSearch) {
                Icon(painterResource(R.drawable.lu_back), "Stop searching")
            }
        },
        actions = {
            if (search.text.isNotEmpty()) {
                IconButton(onClick = { search.text = ""; focus.requestFocus() }) {
                    Icon(painterResource(R.drawable.lu_close), "Clear")
                }
            }
        },
        scrollBehavior = scroll,
    )
}

/** Where to search, and for what kind of mail. */
@Composable
fun Filters(model: Model, search: Search) = Row(
    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp),
    Arrangement.spacedBy(8.dp),
) {
    @Composable
    fun chip(title: String, on: Boolean, set: () -> Unit) = FilterChip(
        on,
        set,
        { Text(title) },
        leadingIcon = if (!on) null else ({
            Icon(painterResource(R.drawable.lu_check), null, Modifier.size(16.dp))
        }),
    )
    chip(model.title(search.place), !search.everywhere) { search.everywhere = false }
    chip("Everywhere", search.everywhere) { search.everywhere = true }
    chip("Unread", search.unread) { search.unread = !search.unread }
    chip("Starred", search.starred) { search.starred = !search.starred }
    chip("Attachments", search.files) { search.files = !search.files }
    if (search.everywhere) {
        chip("Spam & Trash", search.hidden) { search.hidden = !search.hidden }
    }
}

/** After the results: ways to find more. */
@Composable
fun SearchEnd(model: Model, search: Search) = Column(
    Modifier.fillMaxWidth().padding(24.dp),
    Arrangement.spacedBy(4.dp),
    Alignment.CenterHorizontally,
) {
    val results = search.results ?: return@Column
    if (results.found.isEmpty() && results.unsent.isEmpty()) {
        Text(
            if (search.everywhere) "Nothing found on this phone"
            else "Nothing found in ${model.title(search.place)} on this phone",
            Modifier.padding(bottom = 8.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
    if (!search.everywhere) {
        TextButton(onClick = { search.everywhere = true }) { Text("Search everywhere") }
    }
    if (search.text.isNotBlank() || search.starred) {
        when (search.server) {
            OnServer.READY -> TextButton(onClick = { model.searchServer(search) }) {
                Text("Search older mail on the server")
            }
            OnServer.BUSY -> CircularProgressIndicator(Modifier.padding(8.dp).size(24.dp))
            OnServer.NOTHING -> TextButton(onClick = {}, enabled = false) {
                Text("Nothing more on the server")
            }
        }
    }
}
