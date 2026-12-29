package io.github.michaelmassoni.chainmail

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.ContextThemeWrapper
import android.view.ViewGroup.LayoutParams
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView

/**
 * Shows HTML mail without trusting it. The page's own content policy forbids everything but inline
 * styles and images. Separately, the view has no network unless `images` is set.
 */
@Composable
fun Page(html: String, images: Boolean, dark: Boolean) {
    val context = LocalContext.current
    var held by remember { mutableStateOf<String?>(null) }
    key(html, dark) {
        AndroidView(
            factory = { view(it, images, dark) { link -> held = link }.apply { show(html) } },
            modifier = Modifier.fillMaxWidth(),
            onRelease = WebView::destroy,
        )
    }
    held?.let { link ->
        // Where a link really goes, before going there.
        AlertDialog(
            onDismissRequest = { held = null },
            text = { Text(link) },
            confirmButton = {
                TextButton(onClick = { held = null; openLink(context, link) }) { Text("Open") }
            },
            dismissButton = {
                TextButton(onClick = {
                    held = null
                    context.getSystemService(ClipboardManager::class.java)
                        .setPrimaryClip(ClipData.newPlainText("Link", link))
                }) { Text("Copy") }
            },
        )
    }
}

/** Android can recolour pages itself, from version 13. */
val canDarken = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU

/** What white becomes when it does. */
const val DARK = 0xFF121212.toInt()

/** The web view only recolours pages if its theme is dark, and otherwise leaves them alone. */
private fun themed(context: Context, dark: Boolean) = ContextThemeWrapper(
    context,
    if (dark) android.R.style.Theme_Material_NoActionBar
    else android.R.style.Theme_Material_Light_NoActionBar,
)

fun WebView.show(html: String) = loadDataWithBaseURL(null, html, "text/html", "utf-8", null)

@SuppressLint("ClickableViewAccessibility")
fun view(
    context: Context,
    images: Boolean,
    dark: Boolean,
    hold: (String) -> Unit,
) = WebView(themed(context, dark)).apply {
    layoutParams = LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT)
    isVerticalScrollBarEnabled = false
    settings.apply {
        javaScriptEnabled = false
        blockNetworkLoads = !images
        allowFileAccess = false
        allowContentAccess = false
        domStorageEnabled = false
        cacheMode = WebSettings.LOAD_NO_CACHE
        setGeolocationEnabled(false)
        mediaPlaybackRequiresUserGesture = true
        // Wide designs are shrunk to fit, and can be zoomed.
        useWideViewPort = true
        loadWithOverviewMode = true
        builtInZoomControls = true
        displayZoomControls = false
        if (canDarken) isAlgorithmicDarkeningAllowed = dark
    }
    if (dark) setBackgroundColor(DARK)
    android.webkit.CookieManager.getInstance().setAcceptCookie(false)
    webViewClient = object : WebViewClient() {
        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest) =
            // The message itself, and pictures inside it, come as data.
            if (images || request.url.scheme == "data") null
            else WebResourceResponse("text/plain", "utf-8", null)

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            // Without a tap, it's the message trying to go somewhere by itself.
            if (request.hasGesture()) openLink(context, request.url.toString())
            return true
        }
    }
    setOnLongClickListener {
        val kind = hitTestResult.type
        val link = kind == WebView.HitTestResult.SRC_ANCHOR_TYPE ||
            kind == WebView.HitTestResult.SRC_IMAGE_ANCHOR_TYPE
        if (link) {
            val answer = Handler(Looper.getMainLooper()) { message ->
                message.data.getString("url")?.let(hold)
                true
            }
            requestFocusNodeHref(answer.obtainMessage())
        }
        link
    }
}
