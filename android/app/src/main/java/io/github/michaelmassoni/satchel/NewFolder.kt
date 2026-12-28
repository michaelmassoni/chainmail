package io.github.michaelmassoni.satchel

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
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import uniffi.satchel_ffi.Kind

/** Asks for a new folder's name and place. */
@Composable
fun NewFolderDialog(model: Model, new: NewFolder) {
    val scope = rememberCoroutineScope()
    val focus = remember { FocusRequester() }
    var name by rememberSaveable { mutableStateOf("") }
    var inside by rememberSaveable { mutableStateOf<Long?>(null) }
    var busy by remember { mutableStateOf(false) }
    // Folders can only go inside your own ones: Gmail's special folders don't allow it.
    val own = model.folders.filter { it.account == new.account && it.kind == Kind.OTHER }
    fun create() {
        if (busy || name.isBlank()) return
        busy = true
        scope.launch {
            model.create(new, inside, name.trim())
            busy = false
        }
    }
    LaunchedEffect(Unit) { focus.requestFocus() }
    AlertDialog(
        onDismissRequest = { if (!busy) model.newFolder = null },
        title = { Text("New folder") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Dim(new.account)
                OutlinedTextField(
                    name,
                    { name = it },
                    Modifier.fillMaxWidth().focusRequester(focus),
                    enabled = !busy,
                    label = { Text("Name") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(
                        KeyboardCapitalization.Sentences,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions { create() },
                )
                if (own.isNotEmpty()) {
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
                            for (f in own) {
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
            TextButton(onClick = ::create, enabled = !busy && name.isNotBlank()) {
                Text(
                    when {
                        busy -> "Creating…"
                        new.chosen.isEmpty() -> "Create"
                        else -> "Create and move"
                    },
                )
            }
        },
        dismissButton = {
            TextButton(onClick = { model.newFolder = null }, enabled = !busy) { Text("Cancel") }
        },
    )
}
