package io.github.michaelmassoni.satchel

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.core.content.FileProvider
import java.io.File
import uniffi.satchel_ffi.Attachment

private fun extension(a: Attachment) = a.name.substringAfterLast('.', "").lowercase()

fun isApp(a: Attachment) = extension(a) in listOf("apk", "apks", "apkm", "xapk", "aab") ||
    a.kind.equals("application/vnd.android.package-archive", ignoreCase = true)

/** Goes by the name first, which is what people see. Senders often leave the type vague. */
fun typeOf(a: Attachment): String =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension(a)) ?: a.kind

private fun openedFolder(context: Context) = File(context.cacheDir, "opened")

/** Forgets attachments opened last time. */
fun clearOpened(context: Context) {
    openedFolder(context).deleteRecursively()
}

fun openAttachment(model: Model, message: Long, a: Attachment) = model.withMail { mail ->
    val context = model.app
    // One folder per attachment, so two called "invoice.pdf" can both be open.
    val file = File(openedFolder(context), "$message-${a.index}/${a.name}")
    model.io {
        file.parentFile?.mkdirs()
        mail.saveAttachment(message, a.index, file.path)
    } ?: return@withMail
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
    val intent = Intent(Intent.ACTION_VIEW)
        .setDataAndType(uri, typeOf(a))
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        context.startActivity(intent)
    } catch (e: ActivityNotFoundException) {
        model.say("No app can open this file. You can still save it.")
    }
}

fun saveAttachment(model: Model, message: Long, a: Attachment, to: Uri) = model.withMail { mail ->
    val context = model.app
    val part = File.createTempFile("save", null, context.cacheDir)
    model.io {
        try {
            mail.saveAttachment(message, a.index, part.path)
            val out = checkNotNull(context.contentResolver.openOutputStream(to, "wt")) {
                "The file couldn't be written"
            }
            out.use { part.inputStream().use { from -> from.copyTo(it) } }
        } finally {
            part.delete()
        }
    } ?: return@withMail
    model.say("Saved")
}

/** Opens web and mail links in their own apps, and does nothing else. */
fun openLink(context: Context, link: String) {
    val uri = Uri.parse(link)
    val action = when (uri.scheme?.lowercase()) {
        "http", "https" -> Intent.ACTION_VIEW
        "mailto" -> Intent.ACTION_SENDTO
        else -> return
    }
    try {
        context.startActivity(Intent(action, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (e: ActivityNotFoundException) {
        Toast.makeText(context, "No app can open this link", Toast.LENGTH_LONG).show()
    }
}
