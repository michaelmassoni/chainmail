package io.github.michaelmassoni.chainmail

import android.content.ActivityNotFoundException
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.core.content.FileProvider
import java.io.File
import uniffi.chainmail_ffi.Attachment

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

/** More than any mail server takes. */
private const val MOST = 100_000_000L

class TooLarge(name: String?) : Exception("${name ?: "That file"} is too large to send by mail.")

/** Copies a file from another app to where the core can read it. */
fun copyIn(context: Context, from: Uri, use: (name: String, kind: String, path: String) -> Unit) {
    // A path instead could point at Chainmail's own files, and other apps can ask for this.
    check(from.scheme == "content") { "That file can't be attached" }
    val resolver = context.contentResolver
    val name = resolver.query(from, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
        ?.use { if (it.moveToFirst()) it.getString(0) else null }
    val kind = resolver.getType(from)
    val copy = File.createTempFile("attach", null, context.cacheDir)
    try {
        val input = checkNotNull(resolver.openInputStream(from)) { "That file can't be opened" }
        input.use { source ->
            copy.outputStream().use { to ->
                val buffer = ByteArray(64 * 1024)
                var size = 0L
                while (true) {
                    val n = source.read(buffer)
                    if (n < 0) break
                    size += n
                    if (size > MOST) throw TooLarge(name)
                    to.write(buffer, 0, n)
                }
            }
        }
        use(name ?: "attachment", kind ?: "application/octet-stream", copy.path)
    } finally {
        copy.delete()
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

/** Saves them all in Downloads. Android gives a second file of the same name a number. */
fun saveAll(model: Model, message: Long, files: List<Attachment>) = model.withMail { mail ->
    val resolver = model.app.contentResolver
    var saved = 0
    for (a in files) {
        val part = File.createTempFile("save", null, model.app.cacheDir)
        model.io {
            val about = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, a.name)
                put(MediaStore.Downloads.MIME_TYPE, typeOf(a))
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            var to: Uri? = null
            try {
                mail.saveAttachment(message, a.index, part.path)
                to = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, about)
                val out = to?.let { resolver.openOutputStream(it) }
                checkNotNull(out) { "${a.name} couldn't be saved" }
                    .use { part.inputStream().use { from -> from.copyTo(it) } }
                about.put(MediaStore.Downloads.IS_PENDING, 0)
                resolver.update(to, about, null, null)
                saved++
            } catch (e: Exception) {
                // Half a file is no use to anyone.
                to?.let { resolver.delete(it, null, null) }
                throw e
            } finally {
                part.delete()
            }
        }
    }
    if (saved == files.size) model.say("$saved files saved in Downloads")
    else model.say("Only $saved of ${files.size} files were saved in Downloads")
}

/** Opens web links in the browser and mail links here, and does nothing else. */
fun openLink(context: Context, link: String) {
    val uri = Uri.parse(link)
    val action = when (uri.scheme?.lowercase()) {
        "http", "https" -> Intent.ACTION_VIEW
        "mailto" -> Intent.ACTION_SENDTO
        else -> return
    }
    val intent = Intent(action, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    // Mail links in mail are answered here.
    if (action == Intent.ACTION_SENDTO) intent.setPackage(context.packageName)
    try {
        context.startActivity(intent)
    } catch (e: ActivityNotFoundException) {
        Toast.makeText(context, "No app can open this link", Toast.LENGTH_LONG).show()
    }
}
