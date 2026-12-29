package io.github.michaelmassoni.chainmail

import java.io.File
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.flow.MutableStateFlow

/** What happened when, to see how background mail holds up overnight. Never holds mail. */
class Journal(private val file: File) {
    val lines = MutableStateFlow(if (file.exists()) file.readLines().takeLast(MOST) else emptyList())

    @Synchronized
    fun note(text: String) {
        val time = LocalDateTime.now().format(DateTimeFormatter.ofPattern("d MMM HH:mm:ss"))
        lines.value = (lines.value + "$time  ${text.replace('\n', ' ')}").takeLast(MOST)
        file.writeText(lines.value.joinToString("\n", postfix = "\n"))
    }

    private companion object {
        const val MOST = 500
    }
}
