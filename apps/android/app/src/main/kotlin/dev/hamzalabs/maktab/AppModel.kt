package dev.hamzalabs.maktab

import android.app.Application
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.viewModelScope
import dev.hamzalabs.maktab.auth.SignIn
import dev.hamzalabs.maktab.core.generated.DocumentSource
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.FailureCode
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.SampleDocument
import dev.hamzalabs.maktab.scan.ScanModel
import dev.hamzalabs.maktab.viewer.ViewerModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Where the person is. It lives through a rotation, and [saved] through the end of the process. */
class AppModel(application: Application, private val saved: SavedStateHandle) : AndroidViewModel(application) {
    private val app = application as MaktabApp
    val core = app.core.also { core ->
        val place = saved.get<String>(PLACE)
        core.retainOnStartup(place?.takeIf { it.startsWith("staged:") }?.removePrefix("staged:"))
    }
    val settings = app.settings
    val signIn = SignIn(app, viewModelScope)

    var samples: List<SampleDocument> by mutableStateOf(emptyList())
        private set
    var viewer: ViewerModel? by mutableStateOf(null)
        private set
    var scan: ScanModel? by mutableStateOf(null)
        private set
    var opening by mutableStateOf(false)
        private set
    var failure: FailureCode? by mutableStateOf(null)

    private var loading: Job? = null

    init {
        // An opaque name and nothing about the content, which is all the system may keep.
        when (val place = saved.get<String>(PLACE)) {
            null -> Unit
            SCAN -> startScan()
            else -> restore(place)
        }
    }

    fun loadSamples() {
        val arabic = settings.language.rtl
        viewModelScope.launch {
            try {
                samples = withContext(Dispatchers.IO) { core.runtime.samples(arabic) }
            } catch (error: MobileException) {
                failure = ViewerModel.code(error)
            }
        }
    }

    fun openShared(item: dev.hamzalabs.maktab.auth.SharedDocument) = open(null, item.title, item) {
        try {
            val bytes = signIn.resource("/v1/mobile/documents/"+item.id+"/content", limit = 64 * 1024 * 1024)
            DocumentSource.Staged(core.stageBytes(bytes))
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: java.io.IOException) {
            throw MobileException.Offline()
        } catch (error: Exception) {
            throw if (error is MobileException) error else MobileException.PermissionLost()
        }
    }

    fun openSample(sample: SampleDocument) = open("sample:${sample.engine.name}:${sample.arabic}", sample.title) {
        DocumentSource.Sample(sample.engine, sample.arabic)
    }

    /** A file that the person picked, or that another app sent. */
    fun openUri(uri: Uri) = open(null, null) {
        val title = core.displayName(uri)
        val name = core.stage(uri)
        saved[TITLE] = title
        saved[PLACE] = "staged:$name"
        DocumentSource.Staged(name)
    }

    var inbox by mutableStateOf<List<Pair<String, String>>>(emptyList())
        private set

    fun openText(text: CharSequence, markdown: Boolean) =
        open(null, if (markdown) "shared.md" else "shared.txt") {
            val name = core.stageText(text)
            saved[PLACE] = "staged:$name"
            DocumentSource.Staged(name)
        }

    fun openUris(uris: List<Uri>) {
        if (uris.isEmpty()) return
        if (uris.size == 1) return openUri(uris.first())
        viewModelScope.launch {
            try {
                val names = core.stageBatch(uris)
                inbox = inbox + names.zip(uris.distinct().map { core.displayName(it).orEmpty() })
                if (viewer == null && !opening) openInbox(inbox.first())
            } catch (error: MobileException) {
                failure = ViewerModel.code(error)
            }
        }
    }

    fun openInbox(item: Pair<String, String>) {
        inbox = inbox - item
        openStaged(item.first, item.second)
    }

    fun openStaged(name: String, title: String) = open("staged:$name", title) { DocumentSource.Staged(name) }

    private fun restore(place: String) {
        val parts = place.split(':')
        val title = saved.get<String>(TITLE).orEmpty()
        when {
            parts.size == 3 && parts[0] == "sample" -> {
                val engine = EngineKind.entries.find { it.name == parts[1] } ?: return
                open(place, title) { DocumentSource.Sample(engine, parts[2].toBoolean()) }
            }
            parts.size == 2 && parts[0] == "staged" -> openStaged(parts[1], title)
        }
    }

    private fun open(place: String?, title: String?, shared: dev.hamzalabs.maktab.auth.SharedDocument? = null, source: suspend () -> DocumentSource) {
        closeAll()
        if (place != null) saved[PLACE] = place
        if (title != null) saved[TITLE] = title
        opening = true
        loading = viewModelScope.launch {
            var staged: String? = null
            try {
                val from = source()
                staged = (from as? DocumentSource.Staged)?.id
                val ext = saved.get<String>(TITLE)?.substringAfterLast('.', "")?.lowercase()
                val typed = if (from is DocumentSource.Staged && ext in setOf("md", "txt", "tsv", "csv")) {
                    DocumentSource.Typed(from.id, ext.orEmpty())
                } else from
                val session = core.open(typed, shared?.id)
                viewer = ViewerModel(core, session, saved.get<String>(TITLE).orEmpty(), staged, viewModelScope, shared, signIn)
            } catch (error: MobileException) {
                staged?.let(core::discard)
                saved.remove<String>(PLACE)
                failure = ViewerModel.code(error)
            } finally {
                opening = false
            }
        }
    }

    fun startScan() {
        closeAll()
        saved[PLACE] = SCAN
        scan = ScanModel(core, saved, viewModelScope)
    }

    /** Back to the first screen. */
    fun goHome() {
        closeAll()
        saved.remove<String>(PLACE)
        saved.remove<String>(TITLE)
    }

    private fun closeAll() {
        loading?.cancel()
        loading = null
        opening = false
        viewer?.close()
        viewer = null
        scan = null
    }

    override fun onCleared() {
        viewer?.close()
        inbox.forEach { core.discard(it.first) }
    }

    private companion object {
        const val PLACE = "place"
        const val TITLE = "title"
        const val SCAN = "scan"
    }
}
