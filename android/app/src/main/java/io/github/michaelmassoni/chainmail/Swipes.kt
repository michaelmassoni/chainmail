package io.github.michaelmassoni.chainmail

import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.chainmail_ffi.Action
import uniffi.chainmail_ffi.Allowed

/** What a swipe can be set to do. Saved by name. */
enum class Swipe(val title: String) {
    MOVE("Move to…"),
    ARCHIVE("Archive"),
    DELETE("Delete"),
    SPAM("Mark as spam"),
    READ("Mark as read or unread"),
    STAR("Star or remove star"),
    NOTHING("Nothing"),
}

/** A swipe as it applies to one conversation. */
data class Offer(val swipe: Swipe, val title: String, val icon: Int, val action: Action?)

/** Null if it makes no sense in this folder: then the row doesn't move that way. */
fun offer(swipe: Swipe, allowed: Allowed, unread: Boolean, starred: Boolean): Offer? = when (swipe) {
    Swipe.MOVE -> Offer(swipe, "Move to…", R.drawable.lu_move, null)
    Swipe.ARCHIVE -> when {
        allowed.archive -> Offer(swipe, "Archive", R.drawable.lu_archive, Action.Archive)
        // Nobody archives spam, so there the same swipe deletes it.
        allowed.notSpam -> Offer(swipe, "Delete", R.drawable.lu_trash, Action.Delete)
        else -> null
    }
    Swipe.DELETE ->
        Offer(swipe, "Delete", R.drawable.lu_trash, Action.Delete).takeIf { allowed.delete }
    Swipe.SPAM -> when {
        allowed.notSpam -> Offer(swipe, "Not spam", R.drawable.lu_inbox, Action.NotSpam)
        allowed.spam -> Offer(swipe, "Mark as spam", R.drawable.lu_junk, Action.Spam)
        else -> null
    }
    Swipe.READ ->
        if (unread) Offer(swipe, "Mark as read", R.drawable.lu_read, null)
        else Offer(swipe, "Mark as unread", R.drawable.lu_unread, null)
    Swipe.STAR ->
        if (starred) Offer(swipe, "Remove star", R.drawable.lu_star, null)
        else Offer(swipe, "Star", R.drawable.lu_starred, null)
    Swipe.NOTHING -> null
}

/**
 * A row that can be dragged aside. Letting go past a third of the way, or flicking it, calls [act],
 * which says whether the row is leaving the list.
 */
@Composable
fun SwipeRow(
    right: Offer?,
    left: Offer?,
    others: List<Offer>,
    act: suspend (Offer) -> Boolean,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val flick = with(LocalDensity.current) { 600.dp.toPx() }
    val offset = remember { Animatable(0f) }
    var width by remember { mutableIntStateOf(1) }
    var far by remember { mutableStateOf(false) }
    var dragged by remember { mutableFloatStateOf(0f) }
    var busy by remember { mutableStateOf(false) }
    val toRight by rememberUpdatedState(right)
    val toLeft by rememberUpdatedState(left)

    val drag = rememberDraggableState { delta ->
        val low = if (toLeft != null) -width.toFloat() else 0f
        val high = if (toRight != null) width.toFloat() else 0f
        dragged = (dragged + delta).coerceIn(low, high)
        val past = abs(dragged) > width / 3f
        if (past && !far) haptics.performHapticFeedback(HapticFeedbackType.GestureThresholdActivate)
        far = past
        scope.launch { offset.snapTo(dragged) }
    }
    // Screen readers list these, since swiping means something else to them.
    val spoken = (listOfNotNull(right, left) + others).distinctBy { it.title }.map {
        CustomAccessibilityAction(it.title) { scope.launch { act(it) }; true }
    }
    Box(
        modifier
            .fillMaxWidth()
            .onSizeChanged { width = it.width.coerceAtLeast(1) }
            .semantics { customActions = spoken }
            .draggable(
                drag,
                Orientation.Horizontal,
                enabled = !busy && (right != null || left != null),
                onDragStarted = { dragged = offset.value },
                onDragStopped = { speed ->
                    val chosen = if (dragged > 0) toRight else toLeft
                    val flicked = abs(speed) > flick && speed * dragged > 0
                    val go = chosen != null && dragged != 0f && (far || flicked)
                    val side = if (dragged > 0) width.toFloat() else -width.toFloat()
                    far = false
                    scope.launch {
                        busy = true
                        // Only what leaves the list slides all the way out.
                        if (go && chosen.action != null) offset.animateTo(side)
                        // If it's still here after a while, it didn't leave after all.
                        if (go && act(chosen)) delay(1_000)
                        offset.animateTo(0f)
                        dragged = 0f
                        busy = false
                    }
                },
            ),
    ) {
        val behind = if (offset.value > 0) right else left
        if (offset.value != 0f && behind != null) Behind(behind, offset.value > 0, far || busy)
        Surface(Modifier.offset { IntOffset(offset.value.roundToInt(), 0) }) { content() }
    }
}

@Composable
private fun BoxScope.Behind(offer: Offer, onLeft: Boolean, armed: Boolean) {
    val scheme = MaterialTheme.colorScheme
    val (back, front) = when {
        !armed -> scheme.surfaceContainerHighest to scheme.onSurfaceVariant
        offer.action is Action.Delete || offer.action is Action.Spam ->
            scheme.errorContainer to scheme.onErrorContainer
        else -> scheme.primaryContainer to scheme.onPrimaryContainer
    }
    Row(
        Modifier.matchParentSize().background(back).padding(horizontal = 24.dp),
        Arrangement.spacedBy(
            12.dp,
            if (onLeft) Alignment.Start else Alignment.End,
        ),
        Alignment.CenterVertically,
    ) {
        val icon = @Composable {
            Icon(painterResource(offer.icon), null, Modifier.size(22.dp), front)
        }
        if (onLeft) icon()
        Text(offer.title, color = front, style = MaterialTheme.typography.labelLarge)
        if (!onLeft) icon()
    }
}

/** The folders of the conversation's account, to move it to. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MoveSheet(model: Model) {
    val moving = model.moving ?: return
    ModalBottomSheet(onDismissRequest = { model.moving = null }) {
        Text(
            "Move to…",
            Modifier.padding(start = 24.dp, end = 24.dp, bottom = 12.dp),
            style = MaterialTheme.typography.titleMedium,
        )
        LazyColumn {
            item(key = "new") {
                Destination("New folder…", R.drawable.lu_folder_plus, 0) {
                    model.moving = null
                    val account = moving.chosen.firstOrNull()?.account
                    if (account != null) model.folderChange = FolderChange.New(account, moving.chosen)
                }
            }
            items(moving.folders, key = { it.id }) { folder ->
                Destination(folder.title, iconOf(folder.kind), folder.depth.toInt()) {
                    model.moving = null
                    model.actLater(moving.chosen, Action.Move(folder.id))
                }
            }
        }
    }
}

@Composable
private fun Destination(title: String, icon: Int, depth: Int, go: () -> Unit) = Row(
    Modifier
        .fillMaxWidth()
        .clickable(onClick = go)
        .padding(horizontal = 24.dp, vertical = 14.dp)
        .padding(start = 20.dp * depth.coerceAtMost(4)),
    Arrangement.spacedBy(16.dp),
    Alignment.CenterVertically,
) {
    Icon(painterResource(icon), null, Modifier.size(20.dp), MaterialTheme.colorScheme.onSurfaceVariant)
    Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/** Offers Undo for a few seconds. When that ends, the server is told. */
@Composable
fun UndoBar(model: Model, modifier: Modifier = Modifier) {
    val host = remember { SnackbarHostState() }
    val context = LocalContext.current
    val done = model.done
    LaunchedEffect(done) {
        if (done == null) return@LaunchedEffect
        // Longer for people who have asked Android for more time.
        val time = context.getSystemService(AccessibilityManager::class.java)
            .getRecommendedTimeoutMillis(5_000, AccessibilityManager.FLAG_CONTENT_CONTROLS)
        val answer = withTimeoutOrNull(time.toLong()) {
            host.showSnackbar(done.title, "Undo", duration = SnackbarDuration.Indefinite)
        }
        if (answer == SnackbarResult.ActionPerformed) model.undo(done) else model.settle(done)
    }
    SnackbarHost(host, modifier)
}
