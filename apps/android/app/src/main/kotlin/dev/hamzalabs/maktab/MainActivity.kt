package dev.hamzalabs.maktab

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.activity.SystemBarStyle
import androidx.compose.animation.Crossfade
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.core.content.IntentCompat
import androidx.fragment.app.FragmentActivity
import dev.hamzalabs.maktab.home.HomeScreen
import dev.hamzalabs.maktab.home.SettingsSheet
import dev.hamzalabs.maktab.scan.ScanScreen
import dev.hamzalabs.maktab.ui.LocalRegion
import dev.hamzalabs.maktab.ui.MaktabTheme
import dev.hamzalabs.maktab.ui.Speaking
import dev.hamzalabs.maktab.ui.isDark
import dev.hamzalabs.maktab.viewer.ViewerScreen

/** The only window. A fragment activity, because the fingerprint prompt asks for one. */
class MainActivity : FragmentActivity() {
    private val model: AppModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        // After a rotation it was taken before.
        if (savedInstanceState == null) take(intent)
        setContent {
            val dark = isDark(model.settings.appearance)
            LaunchedEffect(dark) {
                val style = SystemBarStyle.auto(0, 0) { dark }
                enableEdgeToEdge(style, style)
            }
            LaunchedEffect(model.settings.hideContent) { hide(model.settings.hideContent) }
            LaunchedEffect(model.settings.language) { model.loadSamples() }
            Speaking(model.settings.language) {
                MaktabTheme(dark) {
                    CompositionLocalProvider(LocalRegion provides model.settings.region) {
                        Surface(color = MaterialTheme.colorScheme.background) { Content() }
                    }
                }
            }
        }
    }

    @Composable
    private fun Content() {
        var settings by rememberSaveable { mutableStateOf(false) }
        val viewer = model.viewer
        val scan = model.scan
        BackHandler(viewer != null || scan != null || model.opening) { model.goHome() }
        Crossfade(targetState = viewer to scan, label = "screen") { (document, pages) ->
            when {
                document != null -> ViewerScreen(document, this, model::goHome)
                pages != null -> ScanScreen(pages, model::goHome) { name, title -> model.openStaged(name, title) }
                else -> HomeScreen(model) { settings = true }
            }
        }
        if (settings) SettingsSheet(model, this) { settings = false }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        take(intent)
    }

    override fun onResume() {
        super.onResume()
        model.signIn.returned()
    }

    private fun take(intent: Intent) {
        // From the list of open apps comes the intent of long ago. What it offered was opened then.
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        when (intent.action) {
            Intent.ACTION_VIEW -> {
                val uri = intent.data ?: return
                if (uri.scheme == "https") model.signIn.callback(uri.toString()) else model.openUri(uri)
            }
            Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> {
                val items = linkedSetOf<Uri>()
                val limit = dev.hamzalabs.maktab.core.Staging.MAX_ITEMS
                if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
                    for (uri in IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()) {
                        items.add(uri)
                        if (items.size > limit) break
                    }
                } else {
                    IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let(items::add)
                }
                intent.clipData?.let { clip ->
                    for (index in 0 until clip.itemCount) {
                        if (items.size > limit) break
                        clip.getItemAt(index).uri?.let(items::add)
                    }
                }
                if (items.isNotEmpty()) {
                    model.openUris(items.toList())
                } else if (intent.action == Intent.ACTION_SEND) {
                    val type = intent.type?.substringBefore(';')?.trim()?.lowercase()
                    if (type != "text/plain" && type != "text/markdown") return
                    val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT) ?: return
                    if (text.isNotBlank()) model.openText(text, markdown = type == "text/markdown")
                }
            }
        }
    }

    private fun hide(hidden: Boolean) {
        val flag = WindowManager.LayoutParams.FLAG_SECURE
        if (hidden) window.addFlags(flag) else window.clearFlags(flag)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) setRecentsScreenshotEnabled(!hidden)
    }
}
