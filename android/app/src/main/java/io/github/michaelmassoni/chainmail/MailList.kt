package io.github.michaelmassoni.chainmail

import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Badge
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DrawerState
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.NavigationDrawerItem
import androidx.compose.material3.NavigationDrawerItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch
import uniffi.chainmail_ffi.Folder
import uniffi.chainmail_ffi.Kind
import uniffi.chainmail_ffi.Listing
import uniffi.chainmail_ffi.Place
import uniffi.chainmail_ffi.Status
import uniffi.chainmail_ffi.allowed

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MailList(model: Model) {
    val drawer = rememberDrawerState(DrawerValue.Closed)
    val scope = rememberCoroutineScope()
    ModalNavigationDrawer(
        drawerState = drawer,
        drawerContent = { Folders(model, drawer) },
    ) {
        val bar = TopAppBarDefaults.pinnedScrollBehavior()
        Scaffold(
            Modifier.nestedScroll(bar.nestedScrollConnection),
            topBar = { ListBar(model, bar) { scope.launch { drawer.open() } } },
            floatingActionButton = {
                if (model.search == null && model.picked.isEmpty()) {
                    FloatingActionButton(onClick = { model.write() }) {
                        Icon(painterResource(R.drawable.lu_compose), "New message")
                    }
                }
            },
        ) { inside ->
            Column(Modifier.padding(top = inside.calculateTopPadding()).fillMaxSize()) {
                val search = model.search
                if (search != null) Filters(model, search)
                Trouble(model)
                if (search == null) Coming(model)
                if (!model.setup.declined) {
                    Permissions(Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
                }
                PullToRefreshBox(model.refreshing, model::refresh, Modifier.weight(1f)) {
                    Conversations(model, inside.calculateBottomPadding())
                }
            }
        }
    }
}

@Composable
private fun Conversations(model: Model, bottom: androidx.compose.ui.unit.Dp) {
    val listing = model.listing
    val search = model.search
    // Each place keeps its own position, and so does each search.
    val shown = if (search == null) model.place.toString() else "search ${search.wanted()}"
    val state = rememberSaveable(shown, saver = LazyListState.Saver) { LazyListState() }
    LaunchedEffect(state, listing) {
        snapshotFlow { state.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0 }
            .distinctUntilChanged()
            .collect { last ->
                if (search == null && listing != null && last >= listing.conversations.size - 15) model.more()
            }
    }
    // New mail shows up if you're at the top, and doesn't move the list if you aren't.
    val rows = model.rows()
    val first = rows.firstOrNull()?.key
    val before = remember(state) { arrayOf(first) }
    SideEffect {
        // Before the new rows are laid out, so this is still where the user was.
        if (first != before[0] && state.firstVisibleItemIndex == 0) state.requestScrollToItem(0)
        before[0] = first
    }
    val accounts = model.accounts.orEmpty()
    val selecting = model.picked.isNotEmpty()
    LazyColumn(
        Modifier.fillMaxSize(),
        state,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(bottom = bottom + 88.dp),
    ) {
        if (search != null) {
            items(search.results?.unsent.orEmpty(), key = { "unsent ${it.id}" }) {
                UnsentRow(it) { model.edit(it.id) }
            }
        } else if (listing == null) {
            return@LazyColumn
        }
        items(rows, key = { it.key }) { row ->
            val c = row.c
            val kind = model.kindOf(row.place)
            val allowed = remember(kind) { allowed(kind) }
            val mixed = search?.everywhere == true || model.place is Place.All
            val marker = accounts.find { it.address.lowercase() == c.account }
                ?.takeIf { mixed && accounts.size > 1 }
                ?.let { Color(rgbOf(it.colour)) }
            val offers = Swipe.entries.mapNotNull { offer(it, allowed, c.unread, c.starred) }
            SwipeRow(
                right = offers.find { it.swipe == model.swipeRight }.takeIf { !selecting },
                left = offers.find { it.swipe == model.swipeLeft }.takeIf { !selecting },
                others = offers,
                act = { chosen ->
                    val action = chosen.action
                    val one = listOf(row.chosen())
                    when {
                        action != null -> model.act(one, action)
                        chosen.swipe == Swipe.MOVE -> {
                            model.chooseFolder(one)
                            false
                        }
                        chosen.swipe == Swipe.STAR -> {
                            model.setStarred(one, !c.starred)
                            false
                        }
                        else -> {
                            model.setUnread(one, !c.unread)
                            false
                        }
                    }
                },
                modifier = Modifier.animateItem(),
            ) {
                ConversationRow(
                    row,
                    outgoing = kind == Kind.SENT || kind == Kind.DRAFTS,
                    marker,
                    picked = if (selecting) row.key in model.picked else null,
                    pick = { model.pick(row) },
                ) { model.open(c.account, c.thread, c.subject, row.place) }
            }
        }
        item(key = "end") {
            val whole = if (rows.isEmpty()) Modifier.fillParentMaxHeight() else Modifier
            if (search != null) SearchEnd(model, search) else listing?.let { End(model, it, whole) }
        }
    }
}

/** Says what the list doesn't show: mail on its way, or left on the server. */
@Composable
private fun End(model: Model, listing: Listing, modifier: Modifier) {
    val left by model.app.leftToGo.collectAsState()
    val statuses by model.app.statuses.collectAsState()
    val empty = listing.conversations.isEmpty()
    val stuck = listing.pending.map { statuses[it.account] }
    Column(
        modifier.fillMaxWidth().padding(24.dp),
        Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally,
    ) {
        when {
            listing.more -> CircularProgressIndicator(Modifier.size(24.dp))
            stuck.isNotEmpty() && stuck.all { it is Status.SignInNeeded } ->
                Note("Sign in again to load these messages from the server")
            stuck.isNotEmpty() && stuck.all { it is Status.Offline || it is Status.SignInNeeded } -> {
                Note("There may be messages on the server. They'll load when it can be reached.")
                TextButton(onClick = model::refresh) { Text("Try again") }
            }
            listing.pending.isNotEmpty() -> {
                CircularProgressIndicator(Modifier.size(28.dp))
                val count = listing.pending.sumOf { left[it.id] ?: 0u }
                Note(
                    when {
                        count > 0u -> "Loading messages, $count to go"
                        empty -> "Loading messages from the server"
                        else -> "Loading older messages"
                    },
                )
            }
            listing.missing > 0u -> {
                val n = listing.missing
                Note(if (n == 1u) "1 more on the server" else "$n more on the server")
                TextButton(onClick = model::more) { Text("Load more") }
            }
            empty -> Note("No messages")
        }
    }
}

@Composable
private fun Note(text: String) = Text(
    text,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    style = MaterialTheme.typography.bodyMedium,
    textAlign = TextAlign.Center,
)

@Composable
private fun ConversationRow(
    row: Listed,
    outgoing: Boolean,
    marker: Color?,
    /** Null unless some are being selected. */
    picked: Boolean?,
    pick: () -> Unit,
    open: () -> Unit,
) {
    val c = row.c
    val dim = MaterialTheme.colorScheme.onSurfaceVariant
    val weight = if (c.unread) FontWeight.Bold else FontWeight.Normal
    val small = MaterialTheme.typography.bodySmall
    Column(
        Modifier
            .fillMaxWidth()
            .combinedClickable(
                onLongClickLabel = "Select",
                onLongClick = pick,
                onClick = if (picked != null) pick else open,
            )
            .then(
                if (picked == true) Modifier.background(MaterialTheme.colorScheme.secondaryContainer)
                else Modifier,
            )
            .semantics {
                if (c.unread) stateDescription = "Unread"
                if (picked != null) selected = picked
            }
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (picked == true) {
                val check = painterResource(R.drawable.lu_check)
                Icon(check, null, Modifier.size(16.dp), MaterialTheme.colorScheme.primary)
            }
            if (c.unread) Dot(MaterialTheme.colorScheme.primary)
            Text(
                if (outgoing) "To ${c.recipients}" else c.from,
                Modifier.weight(1f),
                fontWeight = weight,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (c.starred) {
                Icon(painterResource(R.drawable.lu_starred), "Starred", Modifier.size(14.dp), STAR)
            }
            if (c.hasAttachments) {
                val clip = painterResource(R.drawable.lu_attachment)
                Icon(clip, "Has attachments", Modifier.size(14.dp), dim)
            }
            if (c.count > 1u) {
                Badge(
                    containerColor = MaterialTheme.colorScheme.surfaceContainerHighest,
                    contentColor = dim,
                ) { Text("${c.count}") }
            }
            Text(shortDate(c.date), color = dim, style = small)
        }
        Text(
            c.subject.ifEmpty { "(no subject)" },
            fontWeight = weight,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodyMedium,
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                c.preview,
                Modifier.weight(1f),
                color = dim,
                style = small,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            row.title?.let {
                Text(it, Modifier.widthIn(max = 120.dp), dim, maxLines = 1, style = small)
            }
            marker?.let { Dot(it) }
        }
    }
}

/** Amber, as stars are everywhere. */
val STAR = Color(0xFFE5A50A)

@Composable
fun Dot(color: Color) = Box(Modifier.size(8.dp).clip(CircleShape).background(color))

/** The time today, the day this year, and the full date before that. */
@Composable
fun shortDate(seconds: Long): String {
    val context = LocalContext.current
    return remember(seconds, LocalDate.now()) {
        val then = Instant.ofEpochSecond(seconds).atZone(ZoneId.systemDefault())
        val today = LocalDate.now()
        val locale = context.resources.configuration.locales[0]
        val skeleton = when {
            then.toLocalDate() == today -> if (DateFormat.is24HourFormat(context)) "Hm" else "hma"
            then.year == today.year -> "dMMM"
            else -> "dMMMy"
        }
        val pattern = DateFormat.getBestDateTimePattern(locale, skeleton)
        then.format(DateTimeFormatter.ofPattern(pattern, locale))
    }
}

/** A thin line while mail is still coming, since the end of the list may be far away. */
@Composable
private fun Coming(model: Model) {
    val listing = model.listing ?: return
    val statuses by model.app.statuses.collectAsState()
    val coming = listing.pending.any { statuses[it.account] is Status.Syncing }
    if (coming && listing.conversations.isNotEmpty()) {
        LinearProgressIndicator(Modifier.fillMaxWidth())
    }
}

/** Says when mail can't be fetched, and what to do about it. */
@Composable
private fun Trouble(model: Model) {
    if (model.unsent.any(::isStuck)) {
        Notice("A message wasn't sent. Tap to see it.", model::showUnsent)
    }
    val statuses by model.app.statuses.collectAsState()
    val known = model.accounts.orEmpty().map { it.address.lowercase() }
    val broken = statuses.entries.find { it.key in known && it.value is Status.SignInNeeded }
    val offline = known.isNotEmpty() && known.all { statuses[it] is Status.Offline }
    if (broken == null && !offline) return
    if (broken != null) {
        Notice("${broken.key} needs signing in again. Tap for settings.") {
            model.screen = Screen.SETTINGS
        }
    } else {
        Notice("Offline. New mail will arrive when you're connected.", null)
    }
}

@Composable
private fun Notice(text: String, go: (() -> Unit)?) = Surface(
    Modifier.fillMaxWidth().clickable(enabled = go != null) { go?.invoke() },
    color = MaterialTheme.colorScheme.secondaryContainer,
) {
    Text(
        text,
        Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
        style = MaterialTheme.typography.bodyMedium,
    )
}

@Composable
private fun Folders(model: Model, drawer: DrawerState) {
    val scope = rememberCoroutineScope()
    fun go(place: Place) {
        model.show(place)
        scope.launch { drawer.close() }
    }
    ModalDrawerSheet(drawer) {
        LazyColumn(Modifier.weight(1f)) {
            item {
                Text(
                    "Chainmail",
                    Modifier.padding(horizontal = 28.dp, vertical = 16.dp),
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            items(model.combined) { kind ->
                val unread = model.folders.filter { it.kind == kind }.sumOf { it.unread }
                Destination(allOf(kind), kind, 0, unread, model.place == Place.All(kind)) {
                    go(Place.All(kind))
                }
            }
            if (model.unsent.isNotEmpty()) {
                item(key = "unsent") {
                    NavigationDrawerItem(
                        label = { Text("Unsent") },
                        selected = false,
                        onClick = {
                            model.showUnsent()
                            scope.launch { drawer.close() }
                        },
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
                        icon = {
                            Icon(painterResource(R.drawable.lu_sent), null, Modifier.size(20.dp))
                        },
                        badge = { Text("${model.unsent.size}") },
                    )
                }
            }
            model.accounts.orEmpty().forEach { account ->
                val id = account.address.lowercase()
                item(key = id) {
                    val shut = id in model.closed
                    val folders = model.folders.filter { it.account == id }
                    val hidden = if (!shut) 0u
                    else folders.filter { it.kind == Kind.INBOX }.sumOf { it.unread }
                    var menu by remember { mutableStateOf(false) }
                    Box { AccountMenu(model, account.address, menu, { menu = false }) }
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .combinedClickable(
                                onLongClickLabel = "More",
                                onLongClick = { menu = true },
                            ) { model.toggle(id) }
                            .semantics { stateDescription = if (shut) "Collapsed" else "Expanded" }
                            .padding(start = 28.dp, end = 24.dp, top = 16.dp, bottom = 8.dp),
                        Arrangement.spacedBy(10.dp),
                        Alignment.CenterVertically,
                    ) {
                        Dot(Color(rgbOf(account.colour)))
                        Text(
                            account.address,
                            Modifier.weight(1f),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleSmall,
                        )
                        if (hidden > 0u) Text("$hidden", style = MaterialTheme.typography.labelLarge)
                        Arrow(shut)
                    }
                    if (!shut) {
                        Column {
                            for (line in arrange(folders, model.closed)) {
                                val f = line.folder
                                val chosen = model.place == Place.Folder(f.id)
                                var held by remember(f.id) { mutableStateOf(false) }
                                Box { FolderMenu(model, f, held) { held = false } }
                                Destination(
                                    f.title, f.kind, f.depth.toInt(), line.unread, chosen,
                                    line.shut, { model.toggle(keyOf(f)) },
                                    // Only your own ones can be changed.
                                    if (f.kind == Kind.OTHER) ({ held = true }) else null,
                                ) { go(Place.Folder(f.id)) }
                            }
                        }
                    }
                }
            }
        }
        HorizontalDivider()
        NavigationDrawerItem(
            label = { Text("Settings") },
            selected = false,
            onClick = {
                model.screen = Screen.SETTINGS
                scope.launch { drawer.close() }
            },
            modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
            icon = { Icon(painterResource(R.drawable.lu_settings), null, Modifier.size(20.dp)) },
        )
    }
}

@Composable
private fun AccountMenu(model: Model, address: String, open: Boolean, close: () -> Unit) =
    HeldMenu(open, close) { choice ->
        choice("New folder…", R.drawable.lu_folder_plus) {
            model.folderChange = FolderChange.New(address.lowercase())
        }
        choice("Account settings", R.drawable.lu_settings) {
            model.account = address
            model.screen = Screen.ACCOUNT
        }
    }

@Composable
private fun FolderMenu(model: Model, folder: Folder, open: Boolean, close: () -> Unit) =
    HeldMenu(open, close) { choice ->
        choice("New folder inside…", R.drawable.lu_folder_plus) {
            model.folderChange = FolderChange.New(folder.account, inside = folder.id)
        }
        choice("Rename…", R.drawable.lu_compose) { model.folderChange = FolderChange.Rename(folder) }
        choice("Move…", R.drawable.lu_move) { model.folderChange = FolderChange.Move(folder) }
    }

/** What a long press on a line of the sidebar offers, just below it. */
@Composable
private fun HeldMenu(
    open: Boolean,
    close: () -> Unit,
    content: @Composable (choice: @Composable (String, Int, () -> Unit) -> Unit) -> Unit,
) = DropdownMenu(open, close, offset = DpOffset(28.dp, 48.dp)) {
    content { text, icon, run ->
        DropdownMenuItem(
            text = { Text(text) },
            onClick = { close(); run() },
            leadingIcon = { Icon(painterResource(icon), null, Modifier.size(20.dp)) },
        )
    }
}

/** A folder that's listed. `shut` is null if there's nothing inside it. */
private class Line(val folder: Folder, val shut: Boolean?, val unread: UInt)

private fun keyOf(f: Folder) = "${f.account} ${f.id}"

/** Unread mail in Sent or Trash isn't waiting for anyone. */
private fun counts(kind: Kind) = kind == Kind.INBOX || kind == Kind.OTHER || kind == Kind.SPAM

/** Leaves out what's inside closed folders, and adds its unread mail to theirs. */
private fun arrange(folders: List<Folder>, closed: Set<String>): List<Line> {
    val lines = mutableListOf<Line>()
    var n = 0
    while (n < folders.size) {
        val f = folders[n++]
        val inside = folders.drop(n).takeWhile { it.depth > f.depth }
        val shut = inside.isNotEmpty() && keyOf(f) in closed
        val counted = if (shut) inside + f else listOf(f)
        val unread = counted.filter { counts(it.kind) }.sumOf { it.unread }
        lines += Line(f, shut.takeIf { inside.isNotEmpty() }, unread)
        if (shut) n += inside.size
    }
    return lines
}

@Composable
private fun Arrow(shut: Boolean) = Icon(
    painterResource(R.drawable.lu_down),
    null,
    Modifier.size(18.dp).rotate(if (shut) -90f else 0f),
    MaterialTheme.colorScheme.onSurfaceVariant,
)

@Composable
private fun Destination(
    title: String,
    kind: Kind,
    depth: Int,
    unread: UInt,
    chosen: Boolean,
    shut: Boolean? = null,
    toggle: () -> Unit = {},
    hold: (() -> Unit)? = null,
    go: () -> Unit,
) {
    // Looks like NavigationDrawerItem, which can't be long-pressed.
    val colours = MaterialTheme.colorScheme
    val front = if (chosen) colours.onSecondaryContainer else colours.onSurfaceVariant
    Row(
        Modifier
            .padding(NavigationDrawerItemDefaults.ItemPadding)
            // Past a few levels, indenting further would leave no room for the name.
            .padding(start = 16.dp * depth.coerceAtMost(4))
            .fillMaxWidth()
            .height(56.dp)
            .clip(CircleShape)
            .background(if (chosen) colours.secondaryContainer else Color.Transparent)
            .combinedClickable(onLongClickLabel = hold?.let { "More" }, onLongClick = hold, onClick = go)
            .semantics { selected = chosen }
            .padding(start = 16.dp, end = 24.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        Icon(painterResource(iconOf(kind)), null, Modifier.size(20.dp), front)
        Text(
            title,
            Modifier.weight(1f),
            color = front,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (unread > 0u && counts(kind)) Text("$unread", color = front)
        if (shut != null) {
            IconButton(
                onClick = toggle,
                // In line with the accounts' arrows.
                Modifier.offset(x = 24.dp).semantics {
                    contentDescription = if (shut) "Show folders in $title" else "Hide folders in $title"
                },
            ) { Arrow(shut) }
        }
    }
}
