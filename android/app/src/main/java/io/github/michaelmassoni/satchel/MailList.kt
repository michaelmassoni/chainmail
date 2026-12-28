package io.github.michaelmassoni.satchel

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
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch
import uniffi.satchel_ffi.Kind
import uniffi.satchel_ffi.Listing
import uniffi.satchel_ffi.Place
import uniffi.satchel_ffi.Status
import uniffi.satchel_ffi.allowed

/** The same colours as on the desktop, one for each account. */
private val MARKERS = listOf(
    Color(0xFF2EC27E), Color(0xFFFF7800), Color(0xFF9141AC), Color(0xFFE01B24),
)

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
                Permissions(Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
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
    val accounts = model.accounts.orEmpty().map { it.address.lowercase() }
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
        } else if (model.kindOf(model.place) == Kind.SPAM && rows.isNotEmpty() && !selecting) {
            item(key = "empty") {
                TextButton(onClick = model::emptySpam, Modifier.padding(horizontal = 4.dp)) {
                    Text("Empty spam")
                }
            }
        }
        items(rows, key = { it.key }) { row ->
            val c = row.c
            val kind = model.kindOf(row.place)
            val allowed = remember(kind) { allowed(kind) }
            val mixed = search?.everywhere == true || model.place is Place.All
            val marker = accounts.indexOf(c.account)
                .takeIf { it >= 0 && mixed && accounts.size > 1 }
                ?.let { MARKERS[it % MARKERS.size] }
            val offers = Swipe.entries.mapNotNull { offer(it, allowed, c.unread) }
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
                    "Satchel",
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
            model.accounts.orEmpty().forEachIndexed { n, account ->
                val id = account.address.lowercase()
                item(key = id) {
                    var shut by rememberSaveable { mutableStateOf(false) }
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .clickable { shut = !shut }
                            .semantics { stateDescription = if (shut) "Collapsed" else "Expanded" }
                            .padding(start = 28.dp, end = 24.dp, top = 16.dp, bottom = 8.dp),
                        Arrangement.spacedBy(10.dp),
                        Alignment.CenterVertically,
                    ) {
                        Dot(MARKERS[n % MARKERS.size])
                        Text(
                            account.address,
                            Modifier.weight(1f),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Icon(
                            painterResource(R.drawable.lu_down),
                            null,
                            Modifier.size(18.dp).rotate(if (shut) -90f else 0f),
                            MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (!shut) {
                        Column {
                            for (f in model.folders.filter { it.account == id }) {
                                val chosen = model.place == Place.Folder(f.id)
                                Destination(f.title, f.kind, f.depth.toInt(), f.unread, chosen) {
                                    go(Place.Folder(f.id))
                                }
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
private fun Destination(
    title: String,
    kind: Kind,
    depth: Int,
    unread: UInt,
    chosen: Boolean,
    go: () -> Unit,
) = NavigationDrawerItem(
    label = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
    selected = chosen,
    onClick = go,
    modifier = Modifier
        .padding(NavigationDrawerItemDefaults.ItemPadding)
        // Past a few levels, indenting further would leave no room for the name.
        .padding(start = 16.dp * depth.coerceAtMost(4)),
    icon = { Icon(painterResource(iconOf(kind)), null, Modifier.size(20.dp)) },
    // Unread mail in Sent or Trash isn't waiting for anyone.
    badge = {
        if (unread > 0u && (kind == Kind.INBOX || kind == Kind.OTHER || kind == Kind.SPAM)) {
            Text("$unread")
        }
    },
)
