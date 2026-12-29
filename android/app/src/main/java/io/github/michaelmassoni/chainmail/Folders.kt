package io.github.michaelmassoni.chainmail

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import uniffi.chainmail_ffi.Folder
import uniffi.chainmail_ffi.Kind

/** Asks for a folder's name, its place, or both if it's new. */
@Composable
fun FolderDialog(model: Model, change: FolderChange) {
    val new = change as? FolderChange.New
    val old = when (change) {
        is FolderChange.New -> null
        is FolderChange.Rename -> change.folder
        is FolderChange.Move -> change.folder
    }
    // A title can also hold a parent that isn't in the list.
    val oldName = old?.title?.substringAfterLast('/').orEmpty()
    val scope = rememberCoroutineScope()
    val focus = remember { FocusRequester() }
    var name by rememberSaveable(stateSaver = TextFieldValue.Saver) {
        mutableStateOf(TextFieldValue(oldName, TextRange(0, oldName.length)))
    }
    // Folders can only go inside your own ones: Gmail's special folders don't allow it.
    val own = model.folders.filter { it.account == change.account && it.kind == Kind.OTHER }
    val parentNow = remember { new?.inside ?: old?.let { parentOf(it, own) } }
    var inside by rememberSaveable { mutableStateOf(parentNow) }
    var busy by remember { mutableStateOf(false) }
    val title = name.text.trim()
    val ready = !busy && when (change) {
        is FolderChange.New -> title.isNotEmpty()
        is FolderChange.Rename -> title.isNotEmpty() && title != oldName
        is FolderChange.Move -> inside != parentNow
    }
    fun go() {
        if (!ready) return
        busy = true
        scope.launch {
            model.change(change, inside, title)
            busy = false
        }
    }
    LaunchedEffect(Unit) { if (change !is FolderChange.Move) focus.requestFocus() }
    AlertDialog(
        onDismissRequest = { if (!busy) model.folderChange = null },
        title = {
            Text(
                when (change) {
                    is FolderChange.New -> "New folder"
                    is FolderChange.Rename -> "Rename folder"
                    is FolderChange.Move -> "Move $oldName"
                },
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Dim(change.account)
                if (change !is FolderChange.Move) {
                    OutlinedTextField(
                        name,
                        { name = it },
                        Modifier.fillMaxWidth().focusRequester(focus),
                        enabled = !busy,
                        label = { Text("Name") },
                        singleLine = true,
                        shape = MaterialTheme.shapes.large,
                        keyboardOptions = KeyboardOptions(
                            KeyboardCapitalization.Sentences,
                            imeAction = ImeAction.Done,
                        ),
                        keyboardActions = KeyboardActions { go() },
                    )
                }
                if (change !is FolderChange.Rename && own.isNotEmpty()) {
                    Box {
                        var open by remember { mutableStateOf(false) }
                        val parent = own.find { it.id == inside }?.title
                        OutlinedButton(onClick = { open = true }, enabled = !busy) {
                            Text(
                                if (parent == null) "Not inside another folder" else "Inside $parent",
                                Modifier.weight(1f, fill = false),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Icon(
                                painterResource(R.drawable.lu_down),
                                null,
                                Modifier.padding(start = 8.dp).size(18.dp),
                            )
                        }
                        DropdownMenu(open, { open = false }) {
                            DropdownMenuItem(
                                text = { Text("Not inside another folder") },
                                onClick = { inside = null; open = false },
                            )
                            for (f in if (old == null) own else outside(old, own)) {
                                DropdownMenuItem(
                                    text = { Text(f.title) },
                                    onClick = { inside = f.id; open = false },
                                    modifier = Modifier.padding(start = 16.dp * f.depth.toInt().coerceAtMost(4)),
                                )
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = ::go, enabled = ready) {
                Text(
                    when {
                        busy -> "Working…"
                        change is FolderChange.Rename -> "Rename"
                        change is FolderChange.Move -> "Move"
                        new?.chosen.isNullOrEmpty() -> "Create"
                        else -> "Create and move"
                    },
                )
            }
        },
        dismissButton = {
            TextButton(onClick = { model.folderChange = null }, enabled = !busy) { Text("Cancel") }
        },
    )
}

/** The folder it's in now. They're listed with each folder after the one it's in. */
private fun parentOf(folder: Folder, all: List<Folder>): Long? =
    all.takeWhile { it.id != folder.id }.findLast { it.depth < folder.depth }?.id

/** Leaves out the folder and everything in it, because it can't go inside itself. */
private fun outside(folder: Folder, all: List<Folder>): List<Folder> {
    val before = all.takeWhile { it.id != folder.id }
    return before + all.drop(before.size + 1).dropWhile { it.depth > folder.depth }
}
